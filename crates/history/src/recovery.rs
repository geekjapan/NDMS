// SPDX-License-Identifier: AGPL-3.0-only
// Nota recovery-directory compatibility is based on RecoveryService.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{SecondsFormat, Utc};
use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{HistoryError, fs as io};

const LOCK: &str = ".ndms-recovery-lock";
const STATE: &str = "ndms-recovery.json";
const GENERATIONS: &str = "snapshots";
const BUNDLE: &str = "project.nota";
const STATE_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RecoveryStore {
    root: PathBuf,
}

#[derive(Debug, Clone)]
pub struct RecoveryInfo {
    pub original_path: Option<PathBuf>,
    pub saved_at: String,
    root: PathBuf,
    bundle: PathBuf,
}

#[derive(Debug)]
pub struct RecoverySession {
    root: PathBuf,
    _lock: File,
    last_capture: Option<CaptureKey>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryState {
    format: u32,
    active: bool,
    candidate: Option<StoredRecovery>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredRecovery {
    generation: Option<String>,
    original_path: Option<PathBuf>,
    saved_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct NotaMeta {
    #[serde(default)]
    original_path: Option<PathBuf>,
    #[serde(default)]
    saved_at: String,
}

#[derive(Debug, PartialEq)]
struct CaptureKey {
    manifest: Value,
    document_root: PathBuf,
    origin: Option<PathBuf>,
    files: BTreeMap<PathBuf, (u64, SystemTime)>,
}

impl RecoveryStore {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }

    /// Finds a complete candidate left by a crashed process. Call before starting a session.
    pub fn discover(&self) -> Result<Option<RecoveryInfo>, HistoryError> {
        match fs::symlink_metadata(&self.root) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io::io_at(&self.root, error)),
        }
        let root = io::real_dir(&self.root)?;
        let lock = io::file_if_present(&root, Path::new(LOCK))?;
        if let Some(lock) = &lock {
            match lock.try_lock_shared() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(error)) => return Err(io::io_at(&root.join(LOCK), error)),
            }
        }
        let candidate = match load_state(&root)? {
            Some(state) if state.active => state.candidate,
            Some(_) => None,
            None => nota_candidate(&root)?,
        };
        candidate.map(|record| record.into_info(&root)).transpose()
    }

    /// Serializes writers for one recovery directory and keeps any previously offered snapshot.
    pub fn begin_session(&self) -> Result<RecoverySession, HistoryError> {
        fs::create_dir_all(&self.root).map_err(|e| io::io_at(&self.root, e))?;
        let root = io::real_dir(&self.root)?;
        let lock = io::lock_file(&root, LOCK)?;
        let candidate = match load_state(&root)? {
            Some(state) if state.active => state.candidate,
            Some(_) => None,
            None => nota_candidate(&root)?,
        };
        let state = RecoveryState {
            format: 1,
            active: true,
            candidate,
        };
        store_state(&root, &state)?;
        Ok(RecoverySession {
            root,
            _lock: lock,
            last_capture: None,
        })
    }
}

impl RecoverySession {
    /// Captures an isolated working copy, including script and custom-device files.
    ///
    /// The caller controls the autosave timer and dirty state.
    pub fn autosave(
        &mut self,
        document: &ProjectDocument,
        original_path: Option<&Path>,
    ) -> Result<bool, HistoryError> {
        let origin = original_path
            .map(std::path::absolute)
            .transpose()
            .map_err(|e| io::io_at(original_path.expect("origin is present on path error"), e))?;
        let source = document.root();
        if !source.as_os_str().is_empty() && self.root.starts_with(source) {
            return Err(HistoryError::UnsafePath(self.root.clone()));
        }
        let files = stamp_files(source)?;
        let unchanged = self.last_capture.as_ref().is_some_and(|key| {
            &key.manifest == document.manifest()
                && key.document_root == source
                && key.origin == origin
                && key.files == files
        });
        if unchanged {
            return Ok(false);
        }
        let generations = Path::new(GENERATIONS);
        io::create_dir(&self.root, generations)?;
        let location = self.root.join(generations);
        let staged = tempfile::Builder::new()
            .prefix("snapshot-")
            .tempdir_in(&location)
            .map_err(|e| io::io_at(&location, e))?;
        let generation = staged
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| HistoryError::UnsafePath(staged.path().to_owned()))?
            .to_owned();

        ndms_storage::save_as(document, &staged.path().join(BUNDLE))?;
        if stamp_files(source)? != files {
            return Err(HistoryError::Changed(source.to_owned()));
        }
        io::sync_dir(staged.path())?;
        io::sync_dir(&location)?;
        // Once the pointer is renamed, an error syncing its directory cannot justify deleting its payload.
        let _ = staged.keep();
        let state = RecoveryState {
            format: 1,
            active: true,
            candidate: Some(StoredRecovery {
                generation: Some(generation),
                original_path: origin.clone(),
                saved_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            }),
        };
        store_state(&self.root, &state)?;
        self.last_capture = Some(CaptureKey {
            manifest: document.manifest().clone(),
            document_root: document.root().to_owned(),
            origin,
            files,
        });
        Ok(true)
    }

    /// Stops offering the candidate while keeping the snapshot on disk.
    pub fn dismiss_recovery(&mut self) -> Result<(), HistoryError> {
        let state = RecoveryState {
            format: 1,
            active: true,
            candidate: None,
        };
        store_state(&self.root, &state)?;
        self.last_capture = None;
        Ok(())
    }

    /// Prevents a clean exit from being offered as a crash on the next launch.
    pub fn end_clean(self) -> Result<(), HistoryError> {
        store_state(
            &self.root,
            &RecoveryState {
                format: 1,
                active: false,
                candidate: None,
            },
        )
    }
}

impl RecoveryInfo {
    pub fn bundle_path(&self) -> &Path {
        &self.bundle
    }

    /// Opens recovered data from a new destination. The origin remains informational.
    pub fn restore(&self, destination: &Path) -> Result<ProjectDocument, HistoryError> {
        let root = io::real_dir(&self.root)?;
        let relative = self
            .bundle
            .strip_prefix(&self.root)
            .expect("candidate is under its root");
        io::required_file(&root, &relative.join("project.json"))?;
        let document = ProjectDocument::open(&root.join(relative))?;
        Ok(ndms_storage::save_as(&document, destination)?)
    }
}

impl StoredRecovery {
    fn into_info(self, root: &Path) -> Result<RecoveryInfo, HistoryError> {
        let relative = match self.generation {
            Some(generation) => {
                if !generation.strip_prefix("snapshot-").is_some_and(|suffix| {
                    !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
                }) {
                    return Err(HistoryError::InvalidRecovery(
                        "unsafe recovery generation".into(),
                    ));
                }
                Path::new(GENERATIONS).join(generation).join(BUNDLE)
            }
            None => PathBuf::from(BUNDLE),
        };
        io::required_file(root, &relative.join("project.json"))?;
        let bundle = root.join(relative);
        ProjectDocument::open(&bundle)?;
        Ok(RecoveryInfo {
            original_path: self.original_path,
            saved_at: self.saved_at,
            root: root.to_owned(),
            bundle,
        })
    }
}

fn load_state(root: &Path) -> Result<Option<RecoveryState>, HistoryError> {
    let path = Path::new(STATE);
    let Some(file) = io::file_if_present(root, path)? else {
        return Ok(None);
    };
    let bytes = io::read_bounded(file, &root.join(path), STATE_LIMIT)?;
    let state: RecoveryState =
        serde_json::from_slice(&bytes).map_err(|e| HistoryError::InvalidRecovery(e.to_string()))?;
    if state.format != 1 || (!state.active && state.candidate.is_some()) {
        return Err(HistoryError::InvalidRecovery(
            "unsupported or inconsistent recovery state".into(),
        ));
    }
    Ok(Some(state))
}

fn store_state(root: &Path, state: &RecoveryState) -> Result<(), HistoryError> {
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|e| HistoryError::InvalidRecovery(e.to_string()))?;
    let path = root.join(STATE);
    if bytes.len() as u64 > STATE_LIMIT {
        return Err(HistoryError::SizeLimit(path));
    }
    io::atomic_write(&path, &bytes)
}

fn nota_candidate(root: &Path) -> Result<Option<StoredRecovery>, HistoryError> {
    if io::file_if_present(root, Path::new("session.active"))?.is_none()
        || io::file_if_present(root, &Path::new(BUNDLE).join("project.json"))?.is_none()
    {
        return Ok(None);
    }
    let path = Path::new("meta.json");
    let meta = io::file_if_present(root, path)?
        .map(|file| io::read_bounded(file, &root.join(path), STATE_LIMIT))
        .transpose()?
        .and_then(|bytes| serde_json::from_slice::<NotaMeta>(&bytes).ok());
    let (original_path, saved_at) = meta
        .map(|meta| (meta.original_path, meta.saved_at))
        .unwrap_or_default();
    Ok(Some(StoredRecovery {
        generation: None,
        original_path,
        saved_at,
    }))
}

fn stamp_files(root: &Path) -> Result<BTreeMap<PathBuf, (u64, SystemTime)>, HistoryError> {
    let mut files = BTreeMap::new();
    if !root.as_os_str().is_empty() {
        stamp_directory(root, &mut files, 0)?;
    }
    Ok(files)
}

fn stamp_directory(
    directory: &Path,
    files: &mut BTreeMap<PathBuf, (u64, SystemTime)>,
    depth: usize,
) -> Result<(), HistoryError> {
    if depth == 64 {
        return Err(HistoryError::SizeLimit(directory.to_owned()));
    }
    for entry in fs::read_dir(directory).map_err(|e| io::io_at(directory, e))? {
        let entry = entry.map_err(|e| io::io_at(directory, e))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(|e| io::io_at(&path, e))?;
        if metadata.is_dir() {
            stamp_directory(&path, files, depth + 1)?;
        } else if metadata.is_file() {
            let modified = metadata.modified().map_err(|e| io::io_at(&path, e))?;
            files.insert(path, (metadata.len(), modified));
        } else {
            return Err(HistoryError::UnsafePath(path));
        }
    }
    Ok(())
}
