// SPDX-License-Identifier: AGPL-3.0-only
// Nota recovery-directory compatibility is based on RecoveryService.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::fs::{self, Metadata, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{SecondsFormat, Utc};
use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{HistoryError, RestoredSave, fs as io, interrupted, restore_interrupted_save};

const LOCK: &str = ".ndms-recovery-lock";
const STATE: &str = "ndms-recovery.json";
const GENERATIONS: &str = "snapshots";
const BUNDLE: &str = "project.nota";
const STATE_LIMIT: u64 = 1024 * 1024;
const SAVING: &str = "saving-";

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
    _lock: io::LockedFile,
    last_capture: Option<CaptureKey>,
}

/// Names a project in the recovery folder while its own folder is replaced.
#[derive(Debug)]
pub struct RunningSave {
    note: PathBuf,
    project: PathBuf,
}

impl Drop for RunningSave {
    fn drop(&mut self) {
        // A save that could not be taken back keeps its note for the next start.
        if !interrupted::recorded(&self.project) {
            let _ = fs::remove_file(&self.note);
        }
    }
}

/// A project and what became of the save that did not finish there.
pub type UnfinishedSave = (PathBuf, Result<RestoredSave, HistoryError>);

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

#[derive(Debug)]
struct CaptureKey {
    document: ProjectDocument,
    origin: Option<PathBuf>,
    files: BTreeMap<PathBuf, FileStamp>,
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
        let _reader = match lock.map(io::try_lock_shared).transpose() {
            Ok(reader) => reader,
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(io::io_at(&root.join(LOCK), error)),
        };
        let candidate = match load_state(&root)? {
            Some(state) if state.active => state.candidate,
            Some(_) => None,
            None => nota_candidate(&root)?,
        };
        candidate.map(|record| record.into_info(&root)).transpose()
    }

    /// Serializes writers for one recovery directory and keeps any previously offered snapshot.
    pub fn begin_session(&self) -> Result<RecoverySession, HistoryError> {
        io::ensure_private_tree(&self.root)?;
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

    /// Names the project at `path` here until the returned value is dropped. The next start then
    /// finds a save that stopped even if the project is missing and no list names it.
    pub fn begin_save(&self, path: &Path) -> Result<RunningSave, HistoryError> {
        io::ensure_private_tree(&self.root)?;
        let root = io::real_dir(&self.root)?;
        let bytes =
            serde_json::to_vec(path).map_err(|e| HistoryError::InvalidRecovery(e.to_string()))?;
        let mut hash = Sha256::new();
        hash.update(std::process::id().to_le_bytes());
        hash.update(&bytes);
        let name: String = hash.finalize()[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let note = root.join(format!("{SAVING}{name}.json"));
        io::atomic_write(&note, &bytes)?;
        Ok(RunningSave {
            note,
            project: path.to_owned(),
        })
    }

    /// Finishes or takes back the saves that [`Self::begin_save`] named and that did not end.
    /// A save that another process still makes is left alone.
    pub fn unfinished_saves(&self) -> Vec<UnfinishedSave> {
        let Ok(entries) = io::real_dir(&self.root)
            .and_then(|root| fs::read_dir(&root).map_err(|e| io::io_at(&root, e)))
        else {
            return Vec::new();
        };
        let mut unfinished = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name
                .to_str()
                .is_some_and(|name| name.starts_with(SAVING) && name.ends_with(".json"))
            {
                continue;
            }
            let Some(project) = io::file_if_present(&self.root, Path::new(&name))
                .ok()
                .flatten()
                .and_then(|file| io::read_bounded(file, &entry.path(), STATE_LIMIT).ok())
                .and_then(|bytes| serde_json::from_slice::<PathBuf>(&bytes).ok())
            else {
                continue;
            };
            match restore_interrupted_save(&project) {
                Err(HistoryError::Busy(_)) => {}
                Err(error) => unfinished.push((project, Err(error))),
                Ok(restored) => {
                    let _ = fs::remove_file(entry.path());
                    unfinished.extend(restored.map(|save| (project, Ok(save))));
                }
            }
        }
        unfinished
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
        let files = stamp_files(document)?;
        let unchanged = self.last_capture.as_ref().is_some_and(|key| {
            key.document.manifest() == document.manifest()
                && key.document.root() == source
                && key.document.same_script_edits(document)
                && key.document.same_track_sidecars(document)
                && key.origin == origin
                && key.files == files
        });
        if unchanged {
            return Ok(false);
        }
        let generations = Path::new(GENERATIONS);
        io::create_dir(&self.root, generations)?;
        let location = self.root.join(generations);
        let staged = ndms_storage::private::tempdir_in(
            tempfile::Builder::new().prefix("snapshot-"),
            &location,
        )
        .map_err(|e| io::io_at(&location, e))?;
        let generation = staged
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| HistoryError::UnsafePath(staged.path().to_owned()))?
            .to_owned();

        ndms_storage::save_as(document, &staged.path().join(BUNDLE))?;
        if stamp_files(document)? != files {
            return Err(HistoryError::Changed(source.to_owned()));
        }
        io::sync_dir(staged.path())?;
        io::sync_dir(&location)?;
        // Once the pointer is renamed, an error syncing its directory cannot justify deleting its payload.
        let _ = staged.keep();
        #[cfg(test)]
        tests::pause_capture("bundle-ready", &self.root);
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
        #[cfg(test)]
        tests::pause_capture("published", &self.root);
        self.last_capture = Some(CaptureKey {
            document: document.clone(),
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

#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileStamp {
    length: u64,
    modified: SystemTime,
    #[cfg(any(unix, windows))]
    identity: (u64, u64, i64, i64),
}

impl FileStamp {
    fn read(path: &Path, metadata: &Metadata) -> Result<Self, HistoryError> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        Ok(Self {
            length: metadata.len(),
            modified: metadata.modified().map_err(|e| io::io_at(path, e))?,
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
            #[cfg(windows)]
            identity: {
                use ndms_project::windows_files::{change_times, file_identity, open_attributes};
                open_attributes(path)
                    .and_then(|file| {
                        let (volume, index) = file_identity(&file)?;
                        Ok((volume, index, change_times(&file)?.0, 0))
                    })
                    .map_err(|e| io::io_at(path, e))?
            },
        })
    }
}

fn stamp_files(document: &ProjectDocument) -> Result<BTreeMap<PathBuf, FileStamp>, HistoryError> {
    let root = document.root();
    let mut files = BTreeMap::new();
    if !root.as_os_str().is_empty() {
        stamp_directory(root, &mut files, 0)?;
    }
    for (_, path) in document.sample_files() {
        let Some(reference) = path.to_str() else {
            continue;
        };
        // Used missing or unsafe grants are rejected by Save As. An unused
        // grant can disappear after its clip is removed.
        if let Ok(resolved) = document.resolve_sample(reference) {
            let file = io::required_file(
                resolved.parent().expect("resolved sample has a parent"),
                Path::new(resolved.file_name().expect("resolved sample has a name")),
            )?;
            let metadata = file.metadata().map_err(|e| io::io_at(&resolved, e))?;
            let stamp = FileStamp::read(&resolved, &metadata)?;
            files.insert(resolved, stamp);
        }
    }
    Ok(files)
}

pub(super) fn stamp_directory(
    directory: &Path,
    files: &mut BTreeMap<PathBuf, FileStamp>,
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
            files.insert(path.clone(), FileStamp::read(&path, &metadata)?);
            stamp_directory(&path, files, depth + 1)?;
        } else if metadata.is_file() {
            let stamp = FileStamp::read(&path, &metadata)?;
            files.insert(path, stamp);
        } else {
            return Err(HistoryError::UnsafePath(path));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::*;

    const CASE: &str = "recovery::tests::interrupted_recovery_update_keeps_a_complete_generation";
    const ROOT: &str = "NDMS_TEST_RECOVERY_PUBLICATION_ROOT";
    const PHASE: &str = "NDMS_TEST_RECOVERY_PUBLICATION_PHASE";
    const SCRIPT: &str = "scripting/efcc7b01-8a1b-42d4-9c34-fa75a968ad96.js";

    pub(super) fn pause_capture(phase: &str, root: &Path) {
        if std::env::var(PHASE).as_deref() != Ok(phase) {
            return;
        }
        fs::write(root.join("ready"), phase).unwrap();
        std::thread::sleep(Duration::from_secs(30));
        panic!("recovery child was not killed");
    }

    fn draft(revision: &str) -> ProjectDocument {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["unsavedEdit"] = json!(revision);
        manifest["scripting"] = json!({"items": [{
            "id": "efcc7b01-8a1b-42d4-9c34-fa75a968ad96",
            "name": "Unapproved recovery probe",
            "kind": "script",
            "enabled": true,
            "file": SCRIPT,
        }]});
        document
            .with_manifest(manifest)
            .unwrap()
            .with_script_sidecar(SCRIPT, script(revision).as_bytes())
            .unwrap()
    }

    fn script(revision: &str) -> String {
        format!("throw new Error('synthetic {revision} script must stay inert');")
    }

    #[test]
    fn autosave_includes_a_changed_midi_binding_when_the_manifest_is_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let store = RecoveryStore::new(&temp.path().join("recovery"));
        let mut project = ProjectDocument::new();
        let mut session = store.begin_session().unwrap();
        let row = json!({"Kind":26,"ParamIndex":0,"SourceKind":1,"Number":59});
        project.edit_midi_map().unwrap().push(row);
        assert!(session.autosave(&project, None).unwrap());
        project.edit_midi_map().unwrap()[0]["Number"] = json!(60);
        assert!(session.autosave(&project, None).unwrap());
        assert!(!session.autosave(&project, None).unwrap());
        drop(session);
        let restored = store
            .discover()
            .unwrap()
            .unwrap()
            .restore(&temp.path().join("restored.nota"))
            .unwrap();
        assert_eq!(restored.midi_map_rows(), project.midi_map_rows());
    }

    #[test]
    fn interrupted_recovery_update_keeps_a_complete_generation() {
        if let Some(root) = std::env::var_os(ROOT) {
            let store = RecoveryStore::new(Path::new(&root));
            let mut session = store.begin_session().unwrap();
            session.autosave(&draft("new"), None).unwrap();
            panic!("recovery child never reached checkpoint");
        }

        for (phase, expected) in [("bundle-ready", "old"), ("published", "new")] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("recovery");
            let store = RecoveryStore::new(&root);
            {
                let mut session = store.begin_session().unwrap();
                session.autosave(&draft("old"), None).unwrap();
            }
            let previous = store.discover().unwrap().unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CASE])
                .env(ROOT, &root)
                .env(PHASE, phase)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let ready = root.join("ready");
            let deadline = Instant::now() + Duration::from_secs(10);
            while !ready.is_file() && Instant::now() < deadline {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "child exited at {phase}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
            assert!(ready.is_file(), "missing checkpoint at {phase}");

            let candidate = store.discover().unwrap().unwrap();
            assert!(candidate.original_path.is_none());
            let result = candidate
                .restore(&temp.path().join("restored.nota"))
                .unwrap();
            assert_eq!(result.manifest()["unsavedEdit"], expected, "{phase}");
            assert_eq!(
                fs::read_to_string(result.root().join(SCRIPT)).unwrap(),
                script(expected)
            );
            assert!(
                result
                    .warnings()
                    .iter()
                    .any(|warning| warning.contains("unapproved script"))
            );
            assert_eq!(
                fs::read_to_string(previous.bundle_path().join(SCRIPT)).unwrap(),
                script("old")
            );
            store.begin_session().unwrap().end_clean().unwrap();
            assert!(store.discover().unwrap().is_none());
        }
    }
}
