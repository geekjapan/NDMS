// SPDX-License-Identifier: AGPL-3.0-only
// Local installation follows Nota ModelCatalog.cs and ModelStore.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use ndms_analysis::{
    AssetStatus, E5_MODEL, E5_TOKENIZER, Job, Model, Pin, Progress, RUNTIME_NOTICES, Stage,
    availability, lilt::DecoderPair, runtime_pin,
};
use ndms_project::LockedFile;
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempPath};

use super::download;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(in crate::analysis) enum Package {
    Pitch,
    Stems,
    Manual,
    Lilt,
    Runtime,
}

impl Package {
    pub(super) const ALL: [Self; 5] = [
        Self::Pitch,
        Self::Stems,
        Self::Manual,
        Self::Lilt,
        Self::Runtime,
    ];

    pub(super) fn files(self, pair: Option<&DecoderPair>) -> Option<Vec<Pin<'_>>> {
        Some(match self {
            Self::Pitch => vec![Model::BasicPitch.pin()],
            Self::Stems => vec![Model::HtDemucs.pin()],
            Self::Manual => vec![E5_MODEL, E5_TOKENIZER],
            Self::Lilt => pair?.pins().to_vec(),
            Self::Runtime => vec![
                runtime_pin()?.library,
                RUNTIME_NOTICES[0],
                RUNTIME_NOTICES[1],
            ],
        })
    }
}

type Receipt = BTreeMap<Package, Vec<(u64, String)>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::analysis) struct Inventory {
    receipt: Receipt,
    pub(super) status: BTreeMap<Package, AssetStatus>,
    pub(super) pair: Option<DecoderPair>,
}

impl Inventory {
    pub(super) fn last_model(&self) -> bool {
        self.receipt.len() == 2
    }

    pub(super) fn status(&self, package: Package) -> AssetStatus {
        self.status
            .get(&package)
            .copied()
            .unwrap_or(AssetStatus::Missing)
    }
}

#[derive(Clone)]
pub(super) struct Store {
    pub(super) folder: PathBuf,
    receipt: PathBuf,
    #[cfg(test)]
    pub(super) fixtures: BTreeMap<Package, Vec<Pin<'static>>>,
    #[cfg(test)]
    free: Option<u64>,
}

const INVALID: &str = "The managed model record is invalid. No files were changed.";
const CHANGED: &str = "Installed models changed. Recheck before continuing.";

type Fetch<'a> = dyn FnMut(&str) -> Result<Box<dyn Read>, String> + 'a;

enum Source<'a> {
    Folder(&'a Path),
    Download(&'a mut Fetch<'a>),
}

impl Source<'_> {
    fn stage(
        &mut self,
        folder: &Path,
        pin: Pin<'_>,
        job: &mut Job<'_>,
    ) -> Result<TempPath, String> {
        job.cancellation.check().map_err(|e| e.to_string())?;
        let mut input: Box<dyn Read> = match self {
            Self::Folder(source) => {
                let path = source.join(pin.name);
                if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    return Err(format!("{} · select a regular file.", pin.name));
                }
                Box::new(File::open(path).map_err(io_error)?)
            }
            Self::Download(fetch) => {
                let url = download::location(pin).ok_or("No download for this file.")?;
                (job.progress)(Progress {
                    stage: Stage::Download,
                    completed: 0,
                    total: pin.bytes,
                });
                job.cancellation.check().map_err(|e| e.to_string())?;
                fetch(&url).map_err(|e| format!("{} · {e}", pin.name))?
            }
        };
        let path = folder.join(pin.name);
        let mut output = File::create_new(&path).map_err(io_error)?;
        let mut buffer = [0u8; 64 * 1024];
        let mut copied = 0;
        loop {
            job.cancellation.check().map_err(|e| e.to_string())?;
            let limit = (pin.bytes - copied + 1).min(buffer.len() as u64) as usize;
            let n = input
                .read(&mut buffer[..limit])
                .map_err(|_| format!("{} · could not read the complete file.", pin.name))?;
            if n == 0 {
                break;
            }
            copied += n as u64;
            if copied > pin.bytes {
                return Err(format!("{} · file exceeds the expected size.", pin.name));
            }
            output.write_all(&buffer[..n]).map_err(io_error)?;
            if matches!(self, Self::Download(_)) {
                (job.progress)(Progress {
                    stage: Stage::Download,
                    completed: copied,
                    total: pin.bytes,
                });
            }
        }
        output.sync_all().map_err(io_error)?;
        drop(output);
        require_verified(folder, pin, job)?;
        TempPath::try_from_path(path).map_err(io_error)
    }
}

impl Store {
    pub(super) fn new(state: &Path) -> Self {
        Self {
            folder: state.join("analysis-models"),
            receipt: state.join("analysis-models-v1.json"),
            #[cfg(test)]
            fixtures: BTreeMap::new(),
            #[cfg(test)]
            free: None,
        }
    }

    pub(super) fn exists(&self) -> bool {
        self.receipt.symlink_metadata().is_ok()
    }

    fn files<'a>(
        &self,
        package: Package,
        pair: Option<&'a DecoderPair>,
    ) -> Result<Vec<Pin<'a>>, String> {
        #[cfg(test)]
        if let Some(pins) = self.fixtures.get(&package) {
            return Ok(pins.clone());
        }
        package.files(pair).ok_or_else(|| INVALID.to_owned())
    }

    fn lock(&self) -> Result<LockedFile, String> {
        fs::create_dir_all(&self.folder).map_err(io_error)?;
        if !self.folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err("Managed models require a regular directory.".into());
        }
        let path = self.folder.join(".ndms-lock");
        if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            return Err(INVALID.into());
        }
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(io_error)?;
        LockedFile::try_exclusive(file)
            .map_err(|_| "Another model operation is in progress.".to_owned())
    }

    fn record(&self) -> Result<Inventory, String> {
        let metadata = match self.receipt.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Inventory::default()),
            Ok(m) if m.is_file() && m.len() <= 4096 => m,
            _ => return Err(INVALID.into()),
        };
        let file = File::open(&self.receipt).map_err(io_error)?;
        let receipt: Receipt =
            serde_json::from_reader(file.take(metadata.len() + 1)).map_err(|_| INVALID)?;
        if !receipt.is_empty() && (!receipt.contains_key(&Package::Runtime) || receipt.len() == 1) {
            return Err(INVALID.into());
        }
        let pair = match receipt.get(&Package::Lilt).map(Vec::as_slice) {
            None => None,
            Some([(v, a), (e, b)]) => Some(
                DecoderPair::from_provider([(&v.to_string(), a), (&e.to_string(), b)])
                    .ok_or(INVALID)?,
            ),
            _ => return Err(INVALID.into()),
        };
        for (&package, expected) in &receipt {
            let files = self.files(package, pair.as_ref())?;
            if identities(&files) != *expected {
                return Err(INVALID.into());
            }
        }
        Ok(Inventory {
            receipt,
            pair,
            ..Inventory::default()
        })
    }

    fn save(&self, previous: &Receipt, receipt: &Receipt) -> Result<(), String> {
        let mut temp =
            NamedTempFile::new_in(self.receipt.parent().ok_or(INVALID)?).map_err(io_error)?;
        serde_json::to_writer(&mut temp, receipt).map_err(|e| e.to_string())?;
        temp.as_file().sync_all().map_err(io_error)?;
        if self.record()?.receipt != *previous {
            return Err(CHANGED.into());
        }
        if self.exists() {
            temp.persist(&self.receipt)
        } else {
            temp.persist_noclobber(&self.receipt)
        }
        .map_err(|e| io_error(e.error))?;
        Ok(())
    }

    pub(super) fn inspect(&self, job: &mut Job<'_>) -> Result<Inventory, String> {
        let _lock = self.lock()?;
        let mut inventory = self.record()?;
        for &package in inventory.receipt.keys() {
            let mut status = AssetStatus::Verified;
            for pin in self.files(package, inventory.pair.as_ref())? {
                status = availability(Some(&self.folder.join(pin.name)), pin, job)
                    .map_err(|e| e.to_string())?;
                if status != AssetStatus::Verified {
                    break;
                }
            }
            inventory.status.insert(package, status);
        }
        Ok(inventory)
    }

    pub(super) fn install(
        &self,
        expected: &Inventory,
        package: Package,
        pair: Option<DecoderPair>,
        source: &Path,
        job: &mut Job<'_>,
    ) -> Result<Inventory, String> {
        self.install_from(expected, package, pair, Source::Folder(source), job)
    }

    pub(super) fn download(
        &self,
        expected: &Inventory,
        package: Package,
        mut fetch: impl FnMut(&str) -> Result<Box<dyn Read>, String>,
        job: &mut Job<'_>,
    ) -> Result<Inventory, String> {
        if !matches!(package, Package::Pitch | Package::Stems | Package::Manual) {
            return Err("Select a downloadable model.".into());
        }
        self.install_from(expected, package, None, Source::Download(&mut fetch), job)
    }

    fn install_from(
        &self,
        expected: &Inventory,
        package: Package,
        pair: Option<DecoderPair>,
        mut source: Source<'_>,
        job: &mut Job<'_>,
    ) -> Result<Inventory, String> {
        job.cancellation.check().map_err(|e| e.to_string())?;
        let _lock = self.lock()?;
        if self.record()?.receipt != expected.receipt {
            return Err(CHANGED.into());
        }
        if package == Package::Runtime || expected.receipt.contains_key(&package) {
            return Err("Select a model that is not installed.".into());
        }
        if let Source::Folder(path) = &source
            && (!path.symlink_metadata().is_ok_and(|m| m.is_dir())
                || path.canonicalize().map_err(io_error)?
                    == self.folder.canonicalize().map_err(io_error)?)
        {
            return Err("Select a separate folder containing the provider files.".into());
        }
        let mut next = expected.clone();
        if package == Package::Lilt {
            next.pair = pair;
        }
        self.require_room(&next, package)?;
        let staging = tempfile::tempdir_in(&self.folder).map_err(io_error)?;
        let mut staged = Vec::new();
        for id in [package, Package::Runtime] {
            let files = self.files(id, next.pair.as_ref())?;
            for &pin in &files {
                if next.receipt.contains_key(&id) {
                    require_verified(&self.folder, pin, job)?;
                    continue;
                }
                let file = source.stage(staging.path(), pin, job)?;
                staged.push((file, self.folder.join(pin.name)));
            }
            next.receipt.insert(id, identities(&files));
            next.status.insert(id, AssetStatus::Verified);
        }
        job.cancellation.check().map_err(|e| e.to_string())?;
        let mut created = Vec::new();
        let commit = (|| {
            for (file, path) in staged {
                file.persist_noclobber(&path)
                    .map_err(|e| io_error(e.error))?;
                created.push(path);
            }
            self.save(&expected.receipt, &next.receipt)
        })();
        if let Err(error) = commit {
            for file in created {
                let _ = fs::remove_file(file);
            }
            return Err(error);
        }
        Ok(next)
    }

    /// Nota checks everything an install needs up front, with 5% to spare.
    fn require_room(&self, installed: &Inventory, package: Package) -> Result<(), String> {
        let mut need = 0;
        for id in [package, Package::Runtime] {
            if !installed.receipt.contains_key(&id) {
                let files = self.files(id, installed.pair.as_ref())?;
                need += files.iter().map(|pin| pin.bytes).sum::<u64>();
            }
        }
        need += need / 20;
        let free = free_bytes(&self.folder);
        #[cfg(test)]
        let free = self.free.or(free);
        match free {
            Some(free) if free < need => Err(format!(
                "Installing this model needs {} of free disk space, and there is {}.",
                size_label(need),
                size_label(free)
            )),
            _ => Ok(()),
        }
    }

    pub(super) fn remove(
        &self,
        expected: &Inventory,
        package: Package,
        job: &mut Job<'_>,
    ) -> Result<Inventory, String> {
        let _lock = self.lock()?;
        if package == Package::Runtime
            || !expected.receipt.contains_key(&package)
            || self.record()?.receipt != expected.receipt
        {
            return Err(CHANGED.into());
        }
        let mut next = expected.clone();
        let mut files = Vec::new();
        for id in std::iter::once(package).chain(expected.last_model().then_some(Package::Runtime))
        {
            files.extend(self.files(id, expected.pair.as_ref())?);
            next.receipt.remove(&id);
            next.status.remove(&id);
        }
        if package == Package::Lilt {
            next.pair = None;
        }
        for &pin in &files {
            require_verified(&self.folder, pin, job)?;
        }
        job.cancellation.check().map_err(|e| e.to_string())?;
        let stage = tempfile::tempdir_in(&self.folder).map_err(io_error)?.keep();
        let mut moved = Vec::new();
        let commit = (|| {
            for pin in files {
                let from = self.folder.join(pin.name);
                let to = stage.join(pin.name);
                fs::rename(&from, &to).map_err(io_error)?;
                moved.push((from, to));
                require_verified(&stage, pin, job)?;
            }
            self.save(&expected.receipt, &next.receipt)
        })();
        for (from, to) in moved {
            if commit.is_ok() || fs::hard_link(&to, from).is_ok() {
                let _ = fs::remove_file(to);
            }
        }
        let _ = fs::remove_dir(stage);
        commit?;
        Ok(next)
    }
}

fn size_label(bytes: u64) -> String {
    const MB: f64 = 1_048_576.0;
    let size = bytes as f64 / MB;
    if size >= 1024.0 {
        format!("{:.1} GB", size / 1024.0)
    } else {
        format!("{size:.0} MB")
    }
}

/// None where the system does not tell. The install then goes on, as in Nota.
#[cfg(unix)]
fn free_bytes(folder: &Path) -> Option<u64> {
    let disk = rustix::fs::statvfs(folder).ok()?;
    disk.f_bavail.checked_mul(disk.f_frsize)
}

#[cfg(windows)]
fn free_bytes(folder: &Path) -> Option<u64> {
    use std::{os::windows::ffi::OsStrExt as _, ptr::null_mut};
    let folder: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path ends with a zero and `free` outlives the call. The other values are optional.
    let known = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            folder.as_ptr(),
            &mut free,
            null_mut(),
            null_mut(),
        )
    };
    (known != 0).then_some(free)
}

fn identities(files: &[Pin<'_>]) -> Vec<(u64, String)> {
    files
        .iter()
        .map(|p| (p.bytes, p.sha256.to_owned()))
        .collect()
}

fn require_verified(folder: &Path, pin: Pin<'_>, job: &mut Job<'_>) -> Result<(), String> {
    let status = availability(Some(&folder.join(pin.name)), pin, job).map_err(|e| e.to_string())?;
    if status != AssetStatus::Verified {
        return Err(format!("{} · {status}", pin.name));
    }
    Ok(())
}

fn io_error(e: io::Error) -> String {
    format!("Could not update managed models. {e}")
}

#[cfg(test)]
mod tests;
