// SPDX-License-Identifier: AGPL-3.0-only

//! The complete copy of a project that an in-place save leaves beside it.
//!
//! Nota keeps no such copy. NDMS drops its own once the new project and its history hold every
//! file of it, and otherwise keeps it with a small record of where it came from.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{SecondsFormat, Utc};
use ndms_project::{
    CONTROLLER_OVERRIDES_SIDECAR, FREEZE_LINKS_SIDECAR, MIDI_MAP_SIDECAR, PATTERN_ROWS_SIDECAR,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::versions::{self, INDEX, MANIFEST};
use crate::working_copy::Generation;
use crate::{HistoryError, HistoryIndex, fs as io, interrupted, read_history};

pub(super) const PREFIX: &str = ".ndms-previous-";
pub(super) const BUNDLE: &str = "project.nota";
const RECORD: &str = "ndms-previous.json";
const RECORD_LIMIT: u64 = 64 * 1024;
const MANIFEST_LIMIT: u64 = 64 * 1024 * 1024;

/// Files at the top of a project that hold its saved state. Everything else in a project is
/// an asset or something that its owner put there.
const STATE_FILES: [&str; 9] = [
    MANIFEST,
    MIDI_MAP_SIDECAR,
    CONTROLLER_OVERRIDES_SIDECAR,
    PATTERN_ROWS_SIDECAR,
    FREEZE_LINKS_SIDECAR,
    "sections.json",
    "modular-layout.json",
    "modular-global-layout.json",
    "ndms-arrangement-layout.json",
];

fn is_state(path: &Path) -> bool {
    STATE_FILES.iter().any(|name| path == Path::new(name))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RetainedKind {
    /// The state of this project before a save.
    Saved,
    /// Another project that a save replaced at this location.
    Replaced,
    /// A copy without a record: from an earlier NDMS, or from a save that did not finish.
    Unrecorded,
}

/// One complete copy beside a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetainedCopy {
    pub path: PathBuf,
    pub kind: RetainedKind,
    pub created_at: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    format: u32,
    kind: RetainedKind,
    /// Where the copy stood before the save.
    project: PathBuf,
    uid: Option<String>,
    created_at: String,
    /// Tells a later save that nobody changed the copy since.
    contents: Option<String>,
    /// The manifest of the project that a save was about to replace. A save that stopped before
    /// it did so leaves its own new project beside this record.
    #[serde(default)]
    manifest: Option<String>,
}

/// SHA-256 and size of every file, by its path in the project.
pub(super) struct Contents(BTreeMap<PathBuf, (u64, [u8; 32])>);

impl Contents {
    pub(super) fn read(root: &Path) -> Result<Self, HistoryError> {
        let mut files = Vec::new();
        list_files(root, Path::new(""), &mut files, 0)?;
        let hashed = Mutex::new(Ok(BTreeMap::new()));
        let next = Mutex::new(files.into_iter());
        std::thread::scope(|scope| {
            let work = || {
                while let Some(name) = next.lock().expect("file queue").next() {
                    let entry = hash_file(root, &name);
                    let mut hashed = hashed.lock().expect("file hashes");
                    match (hashed.as_mut(), entry) {
                        (Ok(files), Ok(entry)) => {
                            files.insert(name, entry);
                        }
                        (Ok(_), Err(error)) => *hashed = Err(error),
                        (Err(_), _) => return,
                    }
                }
            };
            for _ in 0..3 {
                // The caller's thread does the work that no helper takes.
                let _ = std::thread::Builder::new().spawn_scoped(scope, work);
            }
            work();
        });
        hashed.into_inner().expect("file hashes").map(Self)
    }

    pub(super) fn digest(&self) -> String {
        let mut digest = Sha256::new();
        for (path, (length, hash)) in &self.0 {
            let name = path.as_os_str().as_encoded_bytes();
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name);
            digest.update(length.to_le_bytes());
            digest.update(hash);
        }
        format!("{:x}", digest.finalize())
    }

    /// Lists the files whose content neither `project` nor its history holds. Only saved state
    /// counts from the history. A file that the owner put there has to stand in the project.
    fn missing_from(
        &self,
        bundle: &Path,
        project: &Path,
        current: &Self,
    ) -> Result<Vec<PathBuf>, HistoryError> {
        let index = read_history(project)?;
        let mut missing = Vec::new();
        for (path, entry) in &self.0 {
            let kept = current.0.get(path) == Some(entry)
                || if path == Path::new(INDEX) {
                    holds_versions(&index, &read_history(bundle)?)
                } else {
                    is_state(path) && versions::holds_file(project, &index, bundle, path)?
                };
            if !kept {
                missing.push(path.clone());
            }
        }
        Ok(missing)
    }
}

fn list_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<PathBuf>,
    depth: usize,
) -> Result<(), HistoryError> {
    let path = root.join(directory);
    if depth == 64 {
        return Err(HistoryError::SizeLimit(path));
    }
    for entry in fs::read_dir(&path).map_err(|error| io::io_at(&path, error))? {
        let entry = entry.map_err(|error| io::io_at(&path, error))?;
        let name = directory.join(entry.file_name());
        let kind = entry
            .file_type()
            .map_err(|error| io::io_at(&entry.path(), error))?;
        if kind.is_dir() {
            list_files(root, &name, files, depth + 1)?;
        } else if kind.is_file() {
            files.push(name);
        } else {
            return Err(HistoryError::UnsafePath(entry.path()));
        }
    }
    Ok(())
}

fn hash_file(root: &Path, name: &Path) -> Result<(u64, [u8; 32]), HistoryError> {
    let mut file = io::required_file(root, name)?;
    let mut hash = Sha256::new();
    let length =
        std::io::copy(&mut file, &mut hash).map_err(|error| io::io_at(&root.join(name), error))?;
    Ok((length, hash.finalize().into()))
}

/// Every old version is still listed. A save may only add a note to one.
fn holds_versions(current: &HistoryIndex, previous: &HistoryIndex) -> bool {
    previous.versions.iter().all(|old| {
        current.versions.iter().any(|new| {
            let mut same = new.clone();
            if let (Some(before), Some(after)) = (&old.note, &new.note)
                && after.starts_with(before.as_str())
            {
                same.note.clone_from(&old.note);
            } else if old.note.is_none() {
                same.note = None;
            }
            same == *old
        })
    })
}

/// The folder that holds a retained copy and nothing that NDMS did not put there.
fn retained_folder(bundle: &Path, project: &Path) -> Result<PathBuf, HistoryError> {
    let unsafe_path = || HistoryError::UnsafePath(bundle.to_owned());
    let folder = bundle.parent().ok_or_else(unsafe_path)?;
    let named = folder
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(PREFIX));
    if !named
        || folder.parent() != project.parent()
        || bundle.file_name() != Some(BUNDLE.as_ref())
        || io::real_dir(folder)? != folder
        || io::real_dir(bundle)? != bundle
    {
        return Err(unsafe_path());
    }
    for entry in fs::read_dir(folder).map_err(|error| io::io_at(folder, error))? {
        let name = entry.map_err(|error| io::io_at(folder, error))?.file_name();
        if name != BUNDLE && name != RECORD {
            return Err(HistoryError::UnsafePath(folder.join(name)));
        }
    }
    Ok(folder.to_owned())
}

/// Say which project will stand in this folder once a save replaced it.
pub(super) fn write_replaced_record(
    folder: &Path,
    project: &Path,
    uid: Option<&str>,
) -> Result<(), HistoryError> {
    let mut record = Record::new(RetainedKind::Replaced, project, uid);
    record.manifest = Some(manifest_hash(project)?);
    write_record(folder, &record)
}

fn manifest_hash(bundle: &Path) -> Result<String, HistoryError> {
    let (_, hash) = hash_file(bundle, Path::new(MANIFEST))?;
    Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl Record {
    fn new(kind: RetainedKind, project: &Path, uid: Option<&str>) -> Self {
        Self {
            format: 1,
            kind,
            project: project.to_owned(),
            uid: uid.map(str::to_owned),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            contents: None,
            manifest: None,
        }
    }

    /// The copy at `bundle` is the project that this record was written for.
    fn describes(&self, bundle: &Path) -> bool {
        self.manifest
            .as_ref()
            .is_none_or(|expected| manifest_hash(bundle).is_ok_and(|hash| hash == *expected))
    }
}

fn write_record(folder: &Path, record: &Record) -> Result<(), HistoryError> {
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|error| HistoryError::InvalidIndex(error.to_string()))?;
    io::atomic_write(&folder.join(RECORD), &bytes)
}

fn read_record(folder: &Path) -> Result<Option<Record>, HistoryError> {
    let Some(file) = io::file_if_present(folder, Path::new(RECORD))? else {
        return Ok(None);
    };
    let bytes = io::read_bounded(file, &folder.join(RECORD), RECORD_LIMIT)?;
    Ok(serde_json::from_slice(&bytes)
        .ok()
        .filter(|record: &Record| record.format == 1))
}

fn remove(folder: &Path) -> Result<(), HistoryError> {
    fs::remove_dir_all(folder).map_err(|error| io::io_at(folder, error))?;
    io::sync_dir(folder.parent().expect("retained folder has a parent"))
}

/// Decide about the copy at `bundle` that a finished save of `project` made. Returns its path
/// while it has to stay.
pub(super) fn settle(
    project: &Path,
    uid: Option<&str>,
    bundle: &Path,
    generation: &Generation,
) -> Result<Option<PathBuf>, HistoryError> {
    let folder = retained_folder(bundle, project)?;
    let _project = io::lock_directory(project)?;
    let _bundle = io::lock_directory(bundle)?;
    let saved = Generation::read(project)?;
    let unchanged = || -> Result<(), HistoryError> {
        for (path, expected) in [(bundle, generation), (project, &saved)] {
            if Generation::read(path)? != *expected {
                return Err(HistoryError::ChangedProject(path.to_owned()));
            }
        }
        Ok(())
    };
    unchanged()?;
    let current = Contents::read(project)?;
    let previous = Contents::read(bundle)?;
    let missing = previous.missing_from(bundle, project, &current)?;
    unchanged()?;
    if missing.is_empty() {
        #[cfg(test)]
        crate::working_copy::tests::pause("settled", project);
        #[cfg(windows)]
        drop(_bundle);
        remove(&folder)?;
        return Ok(None);
    }
    let mut record = Record::new(RetainedKind::Saved, project, uid);
    record.contents = Some(previous.digest());
    write_record(&folder, &record)?;
    #[cfg(test)]
    crate::working_copy::tests::pause("recorded", project);
    release_older(project, uid, &folder, &current)?;
    Ok(Some(bundle.to_owned()))
}

/// Remove earlier copies of the same project whose saved state the history never held. A copy
/// that anyone changed, or that holds the last trace of another file, stays.
fn release_older(
    project: &Path,
    uid: Option<&str>,
    newest: &Path,
    current: &Contents,
) -> Result<(), HistoryError> {
    for folder in folders(project)? {
        let Ok(Some(record)) = read_record(&folder) else {
            continue;
        };
        if folder == newest
            || record.kind != RetainedKind::Saved
            || record.project != project
            || record.uid.as_deref() != uid
        {
            continue;
        }
        let bundle = folder.join(BUNDLE);
        let replaceable = || -> Result<bool, HistoryError> {
            retained_folder(&bundle, project)?;
            let _bundle = io::lock_directory(&bundle)?;
            let contents = Contents::read(&bundle)?;
            Ok(record.contents == Some(contents.digest())
                && contents
                    .missing_from(&bundle, project, current)?
                    .iter()
                    .all(|path| is_state(path)))
        };
        if replaceable().unwrap_or(false) {
            remove(&folder)?;
        }
    }
    Ok(())
}

fn folders(project: &Path) -> Result<Vec<PathBuf>, HistoryError> {
    let parent = project
        .parent()
        .ok_or_else(|| HistoryError::UnsafePath(project.to_owned()))?;
    let mut folders = Vec::new();
    for entry in fs::read_dir(parent).map_err(|error| io::io_at(parent, error))? {
        let entry = entry.map_err(|error| io::io_at(parent, error))?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(PREFIX))
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            folders.push(entry.path());
        }
    }
    folders.sort();
    Ok(folders)
}

/// The projects in the folder of a save: the earlier one, and the new one of a save that stopped.
fn trees(folder: &Path) -> impl Iterator<Item = PathBuf> {
    [BUNDLE, interrupted::NEXT]
        .map(|name| folder.join(name))
        .into_iter()
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()))
}

/// Every project in the folders that saves made beside `project`, whoever they belong to.
pub(super) fn kept_trees(project: &Path) -> Result<Vec<PathBuf>, HistoryError> {
    Ok(folders(project)?
        .iter()
        .flat_map(|folder| trees(folder))
        .collect())
}

/// The copies beside `project` that came from it or that it replaced, newest first. Copies
/// without a record belong to a project with the same identity.
pub fn retained_copies(project: &Path) -> Result<Vec<RetainedCopy>, HistoryError> {
    let project = io::real_dir(project)?;
    let uid = OnceCell::new();
    let uid = || uid.get_or_init(|| saved_uid(&project)).as_ref();
    let mut copies = Vec::new();
    for folder in folders(&project)? {
        let record = read_record(&folder);
        for path in trees(&folder) {
            let (kind, created_at) = match &record {
                Ok(Some(record)) if record.project != project => continue,
                Ok(Some(record)) if path.ends_with(BUNDLE) && record.describes(&path) => {
                    (record.kind, Some(record.created_at.clone()))
                }
                Ok(Some(_)) => (RetainedKind::Unrecorded, None),
                _ if uid().is_some() && saved_uid(&path).as_ref() == uid() => {
                    (RetainedKind::Unrecorded, None)
                }
                _ => continue,
            };
            copies.push(RetainedCopy {
                path,
                kind,
                created_at,
            });
        }
    }
    copies.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(copies)
}

fn saved_uid(bundle: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct Identity {
        uid: Option<String>,
    }
    let file = io::required_file(bundle, Path::new(MANIFEST)).ok()?;
    let reader = std::io::BufReader::new(file.take(MANIFEST_LIMIT));
    let identity: Identity = serde_json::from_reader(reader).ok()?;
    identity.uid.filter(|uid| !uid.is_empty())
}

#[cfg(test)]
pub(super) mod tests;
