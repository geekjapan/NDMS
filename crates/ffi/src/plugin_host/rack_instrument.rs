// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{CStr, c_char};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ndms_plugins::{ApprovedBinary, BinaryFormat, PluginHost, PluginId, PluginState, StagedBinary};

use super::runtime::TrustedWorker;
use crate::{NotaEngine, NotaResult, change};

const TIMEOUT: Duration = Duration::from_secs(2);
static NEXT_SELECTION: AtomicU64 = AtomicU64::new(1);

/// Receipt for a single pending VST3 instrument selection on this engine.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RackInstrumentSelection {
    pub token: u64,
    pub digest: [u8; 32],
}

struct Pending {
    receipt: RackInstrumentSelection,
    id: PluginId,
    binary: StagedBinary,
    worker: TrustedWorker,
}

struct Approved {
    id: PluginId,
    binary: ApprovedBinary,
    worker: TrustedWorker,
}

#[derive(Default)]
pub(super) struct Permission {
    pending: Option<Pending>,
    approved: Option<Approved>,
}

impl Permission {
    pub(super) fn id(&self) -> Option<PluginId> {
        Some(self.approved.as_ref()?.id)
    }

    pub(super) fn editor_worker_allowed(&self, id: PluginId) -> bool {
        self.approved
            .as_ref()
            .is_some_and(|grant| grant.id == id && grant.worker.check())
    }

    pub(super) fn open(
        &self,
        id: PluginId,
        rate: u32,
        bytes: &[u8],
        editor: bool,
    ) -> Result<PluginHost, NotaResult> {
        let approved = self
            .approved
            .as_ref()
            .filter(|grant| grant.id == id)
            .ok_or(NotaResult::InvalidArg)?;
        approved.open(rate, bytes, editor)
    }

    fn stage(
        &mut self,
        worker: &Path,
        artifact: &Path,
        id: PluginId,
    ) -> Result<RackInstrumentSelection, NotaResult> {
        if !artifact.is_absolute() || !matches!(id, PluginId::Vst3(_)) {
            return Err(NotaResult::InvalidArg);
        }
        let worker = TrustedWorker::new(worker)?;
        let binary = StagedBinary::stage(BinaryFormat::Vst3, artifact)
            .map_err(|_| NotaResult::InvalidArg)?;
        let token = NEXT_SELECTION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| NotaResult::Unknown)?;
        let receipt = RackInstrumentSelection {
            token,
            digest: binary.digest(),
        };
        self.pending = Some(Pending {
            receipt,
            id,
            binary,
            worker,
        });
        Ok(receipt)
    }

    fn approve(
        &mut self,
        selection: RackInstrumentSelection,
        id: PluginId,
        rate: u32,
    ) -> Result<(), NotaResult> {
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| pending.receipt != selection || pending.id != id)
        {
            return Err(NotaResult::InvalidArg);
        }
        let pending = self.pending.take().expect("matching pending selection");
        let approved = Approved {
            id,
            binary: pending.binary.approve(),
            worker: pending.worker,
        };
        let host = approved.open(rate, &[], false)?;
        if !host.info().instrument {
            return Err(NotaResult::InvalidArg);
        }
        #[cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]
        super::catalog::remember_verified_instrument(&host.info().descriptor)?;
        self.approved = Some(approved);
        Ok(())
    }
}

impl Approved {
    fn open(&self, rate: u32, bytes: &[u8], editor: bool) -> Result<PluginHost, NotaResult> {
        let mut host = self
            .worker
            .open_binary(self.id, &self.binary, rate, TIMEOUT, editor)
            .map_err(|_| NotaResult::InvalidArg)?;
        if !host.info().instrument {
            return Err(NotaResult::InvalidArg);
        }
        if !bytes.is_empty() {
            let state = PluginState::from_bytes(self.id, bytes.to_vec())
                .map_err(|_| NotaResult::InvalidArg)?;
            host.restore_state(&state)
                .map_err(|_| NotaResult::InvalidArg)?;
        }
        Ok(host)
    }
}

unsafe fn text<'a>(input: *const c_char) -> Result<&'a str, NotaResult> {
    if input.is_null() {
        return Err(NotaResult::InvalidArg);
    }
    unsafe { CStr::from_ptr(input) }
        .to_str()
        .map_err(|_| NotaResult::InvalidArg)
}

/// Stages one explicit VST3 instrument selection without loading the binary.
///
/// # Safety
/// The paths and ID are NUL-terminated UTF-8. The output points to a writable receipt.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_stage_rack_instrument(
    engine: *mut NotaEngine,
    worker: *const c_char,
    artifact: *const c_char,
    id: *const c_char,
    output: *mut RackInstrumentSelection,
) -> NotaResult {
    change(engine, |engine| {
        if output.is_null() || !output.is_aligned() || engine.runtime.running() {
            return Err(NotaResult::InvalidArg);
        }
        let worker = Path::new(unsafe { text(worker) }?);
        let artifact = Path::new(unsafe { text(artifact) }?);
        let id = unsafe { text(id) }?
            .parse()
            .map_err(|_| NotaResult::InvalidArg)?;
        let receipt = engine.hosted.rack_instrument.stage(worker, artifact, id)?;
        unsafe { output.write(receipt) };
        Ok(())
    })
}

/// Grants one exact staged instrument after verifying the owner-confirmed receipt.
///
/// # Safety
/// The ID is NUL-terminated UTF-8. The receipt points to a readable selection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_approve_rack_instrument(
    engine: *mut NotaEngine,
    id: *const c_char,
    receipt: *const RackInstrumentSelection,
) -> NotaResult {
    change(engine, |engine| {
        if receipt.is_null() || !receipt.is_aligned() || engine.runtime.running() {
            return Err(NotaResult::InvalidArg);
        }
        let id = unsafe { text(id) }?
            .parse()
            .map_err(|_| NotaResult::InvalidArg)?;
        let rate = engine.sample_rate();
        engine
            .hosted
            .rack_instrument
            .approve(unsafe { receipt.read() }, id, rate)?;
        engine.hosted.refresh_rack_instrument();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_cancel_rack_instrument_selection(
    engine: *mut NotaEngine,
) -> NotaResult {
    change(engine, |engine| {
        engine.hosted.rack_instrument.pending = None;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_revoke_rack_instrument(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |engine| {
        engine.hosted.revoke_rack_instrument();
        Ok(())
    })
}
