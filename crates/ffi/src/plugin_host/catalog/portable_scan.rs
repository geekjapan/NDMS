// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::OsStr;
use std::fmt::Write;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ndms_plugins::{ApprovedBinary, BinaryFormat, PluginError, StagedBinary, scan_binary};

use super::scanner::{PROGRESS, ScanRun};
use super::*;
use crate::plugin_host::runtime::TrustedWorker;

#[cfg(windows)]
const SCANNER_NAME: &str = "ndms-plugin-scan.exe";
#[cfg(unix)]
const SCANNER_NAME: &str = "ndms-plugin-scan";

const TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_TIMEOUT: Duration = Duration::from_secs(120);
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
static PERMISSIONS: Mutex<Permissions> = Mutex::new(Permissions {
    scope: CatalogScope {
        directory: None,
        generation: 0,
    },
    pending: None,
    approved: BTreeMap::new(),
});

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NdmsScanSelection {
    token: u64,
    digest: [u8; 32],
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NdmsScanSelection>() == 40 && align_of::<NdmsScanSelection>() == 8);
    assert!(offset_of!(NdmsScanSelection, token) == 0);
    assert!(offset_of!(NdmsScanSelection, digest) == 8);
};

struct Pending {
    receipt: NdmsScanSelection,
    reference: PathBuf,
    worker: TrustedWorker,
    binary: StagedBinary,
}

struct Approval {
    reference: PathBuf,
    source_directory: PathBuf,
    worker: TrustedWorker,
    binary: ApprovedBinary,
}

#[derive(Default, PartialEq, Eq)]
struct CatalogScope {
    directory: Option<PathBuf>,
    generation: usize,
}

impl CatalogScope {
    fn capture() -> Option<Self> {
        let generation = crate::data_dir_generation();
        let directory = data_directory();
        (generation == crate::data_dir_generation()).then_some(Self {
            directory,
            generation,
        })
    }

    fn matches(&self, directory: &Option<PathBuf>) -> bool {
        &self.directory == directory && self.generation == crate::data_dir_generation()
    }
}

#[derive(Default)]
struct Permissions {
    scope: CatalogScope,
    pending: Option<Pending>,
    approved: BTreeMap<PathBuf, Approval>,
}

impl Permissions {
    fn select_catalog(&mut self, scope: CatalogScope) {
        if self.scope != scope {
            *self = Self {
                scope,
                ..Self::default()
            };
        }
    }
}

fn permissions(op: impl FnOnce(&mut Permissions) -> Result<(), NotaResult>) -> NotaResult {
    guarded(NotaResult::Unknown, || {
        let Ok(mut state) = PERMISSIONS.lock() else {
            return NotaResult::Unknown;
        };
        let Some(scope) = CatalogScope::capture() else {
            return NotaResult::InvalidArg;
        };
        state.select_catalog(scope);
        let result = op(&mut state).err().unwrap_or(NotaResult::Ok);
        if !state.scope.matches(&data_directory()) {
            *state = Permissions::default();
            return NotaResult::InvalidArg;
        }
        result
    })
}

/// Stages a trusted scanner and one explicitly selected artifact without executing either.
///
/// # Safety
/// Non-null text pointers point to NUL-terminated UTF-8. The output is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_stage_scan_binary(
    worker: *const c_char,
    artifact: *const c_char,
    format: *const c_char,
    output: *mut NdmsScanSelection,
) -> NotaResult {
    permissions(|state| {
        if output.is_null() || !output.is_aligned() {
            return Err(NotaResult::InvalidArg);
        }
        let worker = Path::new(unsafe { utf8(worker) }.ok_or(NotaResult::InvalidArg)?);
        let artifact = unsafe { utf8(artifact) }.ok_or(NotaResult::InvalidArg)?;
        if !catalog_text(artifact) {
            return Err(NotaResult::InvalidArg);
        }
        let artifact = Path::new(artifact);
        let format = match unsafe { utf8(format) } {
            Some("VST2") => BinaryFormat::Vst2,
            Some("VST3") => BinaryFormat::Vst3,
            _ => return Err(NotaResult::InvalidArg),
        };
        let scanner_name = Some(OsStr::new(SCANNER_NAME));
        if !artifact.is_absolute() || !worker.is_absolute() || worker.file_name() != scanner_name {
            return Err(NotaResult::InvalidArg);
        }
        let trusted = TrustedWorker::new(worker)?;
        if trusted.verified_path().ok().and_then(Path::file_name) != scanner_name {
            return Err(NotaResult::InvalidArg);
        }
        let binary = StagedBinary::stage(format, artifact).map_err(|_| NotaResult::InvalidArg)?;
        if binary
            .source_path()
            .to_str()
            .is_none_or(|path| !catalog_text(path))
        {
            return Err(NotaResult::InvalidArg);
        }
        let token = NEXT_TOKEN
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| NotaResult::Unknown)?;
        let receipt = NdmsScanSelection {
            token,
            digest: binary.digest(),
        };
        state.pending = Some(Pending {
            receipt,
            worker: trusted,
            reference: worker.to_owned(),
            binary,
        });
        unsafe { output.write(receipt) };
        Ok(())
    })
}

/// Grants catalog scanning for the caller-confirmed staged selection.
///
/// # Safety
/// A non-null receipt must point to a readable selection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_approve_scan_binary(
    selection: *const NdmsScanSelection,
) -> NotaResult {
    permissions(|state| {
        if selection.is_null() || !selection.is_aligned() {
            return Err(NotaResult::InvalidArg);
        }
        let receipt = unsafe { selection.read() };
        if state
            .pending
            .as_ref()
            .is_none_or(|pending| pending.receipt != receipt)
        {
            return Err(NotaResult::InvalidArg);
        }
        let pending = state.pending.take().expect("matching pending selection");
        pending
            .worker
            .verified_path()
            .map_err(|_| NotaResult::InvalidArg)?;
        let binary = pending.binary.approve();
        binary
            .validate_for_launch()
            .map_err(|_| NotaResult::InvalidArg)?;
        let source_directory = binary
            .source_path()
            .parent()
            .and_then(canonical_directory)
            .ok_or(NotaResult::InvalidArg)?;
        state.approved.retain(|_, approval| {
            approval.reference != pending.reference || approval.worker.verified_path().is_ok()
        });
        state.approved.insert(
            binary.source_path().to_owned(),
            Approval {
                reference: pending.reference,
                source_directory,
                worker: pending.worker,
                binary,
            },
        );
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_revoke_scan_binaries() -> NotaResult {
    permissions(|state| {
        state.pending = None;
        state.approved.clear();
        Ok(())
    })
}

struct Candidate<'a> {
    approval: &'a Approval,
    key: String,
    digest: String,
}

pub(super) fn run(worker: &Path, directory: &Path, retry_failed: bool) -> Option<i32> {
    let filtered = !directory.as_os_str().is_empty();
    if filtered && !directory.is_absolute() {
        return None;
    }
    let mut permissions = PERMISSIONS.lock().ok()?;
    permissions.select_catalog(CatalogScope::capture()?);
    let scope = &permissions.scope;
    let mut approvals = permissions
        .approved
        .values()
        .filter(|approval| approval.reference == worker)
        .peekable();
    approvals.peek()?.worker.verified_path().ok()?;
    let _scan = ScanRun::begin();
    let directory = if filtered {
        Some(canonical_directory(directory)?)
    } else {
        None
    };
    let approvals = approvals.filter(|approval| {
        directory.as_ref().is_none_or(|directory| {
            approval.binary.format() == BinaryFormat::Vst3
                && approval.source_directory.starts_with(directory)
        })
    });
    let candidates = catalog(|state| {
        if !scope.matches(&state.directory) {
            return None;
        }
        Some(
            approvals
                .filter_map(|approval| {
                    let key = format!("binary:{}", approval.binary.source_path().display());
                    let mut digest = String::with_capacity(64);
                    for byte in approval.binary.digest() {
                        let _ = write!(digest, "{byte:02x}");
                    }
                    if !retry_failed && state.failures.get(&key) == Some(&digest) {
                        return None;
                    }
                    Some(Candidate {
                        approval,
                        key,
                        digest,
                    })
                })
                .collect::<Vec<_>>(),
        )
    })??;
    PROGRESS.lock().ok()?.total = i32::try_from(candidates.len()).ok()?;
    let mut log = String::new();
    for candidate in candidates {
        let binary = &candidate.approval.binary;
        let source = binary.source_path();
        let name = source.file_name()?.to_str()?;
        PROGRESS.lock().ok()?.current = name.to_owned();
        let mut result = probe(&candidate, scope, TIMEOUT)?;
        if matches!(
            result,
            Err(PluginError::Timeout | PluginError::WorkerExit(_))
        ) {
            let mut progress = PROGRESS.lock().ok()?;
            progress.done += 1;
            progress.total = progress.total.checked_add(1)?;
            drop(progress);
            result = probe(&candidate, scope, RETRY_TIMEOUT)?;
        }
        let plugins = result.ok().filter(|plugins| {
            !plugins.is_empty() && plugins.iter().all(|plugin| catalog_text(&plugin.name))
        });
        let success = plugins.is_some();
        catalog(|state| {
            if !scope.matches(&state.directory) {
                return None;
            }
            if let Some(plugins) = plugins {
                state.failures.remove(&candidate.key);
                for plugin in plugins {
                    state.upsert(Entry::scanned(plugin, Some(source)));
                }
            } else {
                state.failures.insert(candidate.key, candidate.digest);
            }
            state.save().ok()
        })??;
        let mut progress = PROGRESS.lock().ok()?;
        progress.done += 1;
        progress.current.clear();
        let status = if success { "ok" } else { "failed" };
        let _ = writeln!(log, "{status}\t{name}");
    }
    if !scope.matches(&data_directory()) {
        return None;
    }
    if let Some(directory) = &scope.directory {
        let _ = atomic_text(&directory.join("logs"), "plugin-scan.log", &log);
    }
    catalog(|state| {
        if !scope.matches(&state.directory) {
            return None;
        }
        i32::try_from(state.entries.len()).ok()
    })?
}

fn canonical_directory(path: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return None;
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return None;
        }
    }
    let path = fs::canonicalize(path).ok()?;
    path.is_dir().then_some(path)
}

fn probe(
    candidate: &Candidate<'_>,
    scope: &CatalogScope,
    timeout: Duration,
) -> Option<Result<Vec<ndms_plugins::PluginDescriptor>, PluginError>> {
    if !scope.matches(&data_directory()) {
        return None;
    }
    let worker = candidate.approval.worker.verified_path().ok()?;
    let result = scan_binary(worker, &candidate.approval.binary, timeout);
    scope.matches(&data_directory()).then_some(result)
}
