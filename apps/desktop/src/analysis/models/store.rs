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
    AssetStatus, E5_MODEL, E5_TOKENIZER, Job, Model, Pin, RUNTIME_NOTICES, availability,
    lilt::DecoderPair, runtime_pin, verified_asset,
};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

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
}

const INVALID: &str = "The managed model record is invalid. No files were changed.";
const CHANGED: &str = "Installed models changed. Recheck before continuing.";

impl Store {
    pub(super) fn new(state: &Path) -> Self {
        Self {
            folder: state.join("analysis-models"),
            receipt: state.join("analysis-models-v1.json"),
            #[cfg(test)]
            fixtures: BTreeMap::new(),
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

    fn lock(&self) -> Result<File, String> {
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
        file.try_lock()
            .map_err(|_| "Another model operation is in progress.")?;
        Ok(file)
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
        let _lock = self.lock()?;
        if self.record()?.receipt != expected.receipt {
            return Err(CHANGED.into());
        }
        if package == Package::Runtime || expected.receipt.contains_key(&package) {
            return Err("Select a model that is not installed.".into());
        }
        if !source.symlink_metadata().is_ok_and(|m| m.is_dir())
            || source.canonicalize().map_err(io_error)?
                == self.folder.canonicalize().map_err(io_error)?
        {
            return Err("Select a separate folder containing the provider files.".into());
        }
        let mut next = expected.clone();
        if package == Package::Lilt {
            next.pair = pair;
        }
        let mut staged = Vec::new();
        for id in [package, Package::Runtime] {
            let files = self.files(id, next.pair.as_ref())?;
            for &pin in &files {
                if next.receipt.contains_key(&id) {
                    require_verified(&self.folder, pin, job)?;
                    continue;
                }
                let bytes = verified_asset(&source.join(pin.name), pin, job)
                    .map_err(|e| format!("{} · {e}", pin.name))?;
                let mut file = NamedTempFile::new_in(&self.folder).map_err(io_error)?;
                file.write_all(&bytes).map_err(io_error)?;
                file.as_file().sync_all().map_err(io_error)?;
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
