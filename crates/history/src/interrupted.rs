// SPDX-License-Identifier: AGPL-3.0-only

//! A save on a disk that cannot swap two folders in one step, such as every disk on Windows.
//!
//! The project moves into the save's own folder, and then the new one moves into its place. A
//! record beside the project says what both folders hold. Wherever such a save stops, the next
//! start or the next opening reads the record and leaves one complete project in place.

use std::cell::Cell;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::previous::{self, BUNDLE, Contents};
use crate::working_copy::uid_of;
use crate::{HistoryError, fs as io};

const PREFIX: &str = ".ndms-save-";
const RECORD_LIMIT: u64 = 64 * 1024;
/// The new project until it stands in its place.
pub(super) const NEXT: &str = "next.nota";
/// The record until it is complete.
const DRAFT: &str = "ndms-save.json";
const INDEX_LOCK: &str = ".history/.ndms-lock";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    format: u32,
    /// A name and not a path, because a disk can come back under another letter.
    project: String,
    folder: String,
    created_at: String,
    previous: Tree,
    next: Tree,
}

/// What tells one complete project from every other one.
#[derive(Serialize, Deserialize)]
struct Tree {
    uid: Option<String>,
    contents: String,
}

impl Tree {
    fn read(bundle: &Path) -> Result<Self, HistoryError> {
        let document = ProjectDocument::open(bundle)?;
        Ok(Self {
            uid: uid_of(&document).map(str::to_owned),
            contents: Contents::read(bundle)?.digest(),
        })
    }

    /// The folder holds this project, byte for byte.
    fn is_whole(&self, bundle: &Path) -> bool {
        io::real_dir(bundle).is_ok_and(|real| real == bundle)
            && Self::read(bundle)
                .is_ok_and(|found| found.uid == self.uid && found.contents == self.contents)
    }

    /// The folder holds this project, perhaps with later changes.
    fn stands_at(&self, bundle: &Path) -> bool {
        io::real_dir(bundle).is_ok_and(|real| real == bundle)
            && ProjectDocument::open(bundle)
                .is_ok_and(|document| uid_of(&document) == self.uid.as_deref())
    }
}

/// The record of a running save. Its lock tells other processes that the save still runs.
pub(super) struct Journal {
    path: PathBuf,
    file: io::LockedFile,
}

impl Journal {
    fn begin(project: &Path, folder: &Path, record: &Record) -> Result<Self, HistoryError> {
        let bytes = serde_json::to_vec_pretty(record)
            .map_err(|error| HistoryError::InvalidIndex(error.to_string()))?;
        let draft = folder.join(DRAFT);
        let mut file =
            ndms_storage::private::create_file(&draft).map_err(|e| io::io_at(&draft, e))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| io::io_at(&draft, e))?;
        let file = io::try_lock(file, &draft)?;
        let path = record_path(project)?;
        io::move_new(&draft, &path).map_err(|error| match error {
            HistoryError::Io { source, .. } if source.kind() == ErrorKind::AlreadyExists => {
                HistoryError::Busy(project.to_owned())
            }
            error => error,
        })?;
        let journal = Self { path, file };
        io::sync_dir(project.parent().expect("bundle has a parent"))?;
        Ok(journal)
    }

    /// Both folders stand where they belong.
    pub(super) fn finish(self) -> Result<(), HistoryError> {
        fs::remove_file(&self.path).map_err(|e| io::io_at(&self.path, e))?;
        drop(self.file);
        io::sync_dir(self.path.parent().expect("record has a parent"))?;
        reached("finished", &self.path);
        Ok(())
    }
}

fn record_path(project: &Path) -> Result<PathBuf, HistoryError> {
    let unsafe_path = || HistoryError::UnsafePath(project.to_owned());
    let name = project.file_name().ok_or_else(unsafe_path)?;
    #[cfg(windows)]
    let name = name.to_ascii_lowercase();
    let hash = Sha256::digest(name.as_encoded_bytes());
    let id: String = hash[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(project
        .parent()
        .ok_or_else(unsafe_path)?
        .join(format!("{PREFIX}{id}.json")))
}

fn occupied(path: &Path) -> Result<bool, HistoryError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io::io_at(path, error)),
    }
}

/// Put the new project from the bundle in `stage` in the place of `project`, which moves to where
/// the new one was. `unchanged` checks both once more with the path of the new one, after the
/// last moment at which another writer could begin.
pub(super) fn replace(
    project: &Path,
    stage: TempDir,
    unchanged: impl FnOnce(&Path) -> Result<(), HistoryError>,
) -> Result<(PathBuf, Journal), HistoryError> {
    let parent = project.parent().expect("bundle has a parent");
    let previous = stage.path().join(BUNDLE);
    let next = stage.path().join(NEXT);
    io::move_new(&previous, &next)?;
    io::sync_dir(stage.path())?;
    let name = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .ok_or_else(|| HistoryError::UnsafePath(path.to_owned()))
    };
    let record = Record {
        format: 1,
        project: name(project)?,
        folder: name(stage.path())?,
        created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        previous: Tree::read(project)?,
        next: Tree::read(&next)?,
    };
    let journal = Journal::begin(project, stage.path(), &record)?;
    reached("journaled", project);
    if let Err(error) = no_index_writer(project).and_then(|()| unchanged(&next)) {
        let _ = journal.finish();
        return Err(error);
    }
    // From here on this folder can hold the only copy of the project.
    let folder = stage.keep();
    let sync = || io::sync_dir(&folder).and_then(|()| io::sync_dir(parent));
    let moved = io::move_new(project, &previous)
        .and_then(|()| sync())
        .and_then(|()| {
            reached("moved", project);
            io::move_new(&next, project)
        });
    if let Err(error) = moved {
        let back = match occupied(&previous) {
            Ok(false) => Ok(()),
            Ok(true) => io::move_new(&previous, project).and_then(|()| sync()),
            Err(error) => Err(error),
        };
        if back.is_err() {
            return Err(stopped(
                project,
                "something else took its place meanwhile",
                [project, &previous, &next, &journal.path],
            ));
        }
        journal.finish()?;
        let _ = fs::remove_dir_all(&folder);
        return Err(error);
    }
    sync()?;
    reached("replaced", project);
    Ok((previous, journal))
}

/// An edit of the version index holds this lock, and looks for a record after taking it.
fn no_index_writer(project: &Path) -> Result<(), HistoryError> {
    if let Some(file) = io::file_if_present(project, Path::new(INDEX_LOCK))? {
        io::try_lock(file, &project.join(INDEX_LOCK))?;
    }
    Ok(())
}

fn stopped<const N: usize>(
    project: &Path,
    reason: &'static str,
    places: [&Path; N],
) -> HistoryError {
    HistoryError::Interrupted {
        path: project.to_owned(),
        reason,
        places: places
            .into_iter()
            .filter(|path| occupied(path).unwrap_or(true))
            .map(Path::to_owned)
            .collect(),
    }
}

/// Which state of a project stands in its place after an unfinished save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoredState {
    /// The one before that save.
    Previous,
    /// The one that the save made.
    New,
}

/// What became of a save that did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoredSave {
    pub project: PathBuf,
    pub state: RestoredState,
    /// The complete folder with the other state, if it is still there.
    pub other: Option<PathBuf>,
}

/// Finish a save of the project at `path` that stopped between its steps, or take it back. The
/// project itself may be missing then. Nothing is deleted, and nothing moves onto anything else.
/// Returns nothing when no save stopped here.
pub fn restore_interrupted_save(path: &Path) -> Result<Option<RestoredSave>, HistoryError> {
    let Some(project) = place(path) else {
        return Ok(None);
    };
    let record_path = record_path(&project)?;
    let parent = project.parent().expect("a recorded project has a parent");
    let Some(file) = io::file_if_present(
        parent,
        Path::new(record_path.file_name().expect("record has a name")),
    )?
    else {
        return Ok(None);
    };
    let file = io::try_lock(file, &record_path).map_err(|error| match error {
        HistoryError::Busy(_) => HistoryError::Busy(project.clone()),
        error => error,
    })?;
    if !occupied(&record_path)? {
        // The save finished while this process waited for the lock.
        return Ok(None);
    }
    io::verify_opened(&file, &record_path)?;
    let journal = Journal {
        path: record_path,
        file,
    };
    let Some(record) = read_record(&journal, &project)? else {
        let mut places = vec![journal.path];
        if occupied(&project)? {
            places.insert(0, project.clone());
        }
        places.extend(previous::kept_trees(&project)?);
        return Err(HistoryError::Interrupted {
            path: project,
            reason: "its record cannot be read",
            places,
        });
    };
    let folder = parent.join(&record.folder);
    let previous = folder.join(BUNDLE);
    let next = folder.join(NEXT);
    let stop = |reason| {
        Err(stopped(
            &project,
            reason,
            [&project, &previous, &next, &journal.path],
        ))
    };
    let state = match (occupied(&project)?, occupied(&previous)?, occupied(&next)?) {
        // The project never left, or it already came back.
        (true, false, _) if record.previous.stands_at(&project) => RestoredState::Previous,
        (true, true, false) if record.next.stands_at(&project) => RestoredState::New,
        (true, _, _) => return stop("something else stands in its place"),
        (false, _, true) if record.next.is_whole(&next) => {
            put(&next, &project)?;
            RestoredState::New
        }
        (false, true, _) if record.previous.is_whole(&previous) => {
            put(&previous, &project)?;
            RestoredState::Previous
        }
        (false, _, _) => return stop("neither folder passed its check"),
    };
    journal.finish()?;
    let other = match state {
        RestoredState::Previous => next,
        RestoredState::New => previous,
    };
    let other = occupied(&other)?.then_some(other);
    Ok(Some(RestoredSave {
        project,
        state,
        other,
    }))
}

fn put(from: &Path, project: &Path) -> Result<(), HistoryError> {
    io::move_new(from, project)?;
    io::sync_dir(from.parent().expect("tree has a parent"))?;
    io::sync_dir(project.parent().expect("bundle has a parent"))
}

/// Whether a save of the project at `path` left its record.
pub(super) fn recorded(path: &Path) -> bool {
    place(path)
        .and_then(|project| record_path(&project).ok())
        .is_some_and(|record| occupied(&record).unwrap_or(true))
}

/// The full path of a project whose own folder may be missing.
fn place(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok().or_else(|| {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Some(parent.canonicalize().ok()?.join(path.file_name()?))
    })
}

fn read_record(journal: &Journal, project: &Path) -> Result<Option<Record>, HistoryError> {
    let bytes = match io::read_bounded(&*journal.file, &journal.path, RECORD_LIMIT) {
        Err(HistoryError::SizeLimit(_)) => return Ok(None),
        bytes => bytes?,
    };
    Ok(serde_json::from_slice(&bytes)
        .ok()
        .filter(|record: &Record| {
            let mut folder = Path::new(&record.folder).components();
            record.format == 1
                && project.file_name() == Some(record.project.as_ref())
                && record.folder.starts_with(previous::PREFIX)
                && matches!(folder.next(), Some(Component::Normal(_)))
                && folder.next().is_none()
        }))
}

thread_local! {
    static IN_STEPS: Cell<bool> = const { Cell::new(false) };
}

type Stop = (&'static str, fn());

thread_local! {
    static STOP: Cell<Option<Stop>> = const { Cell::new(None) };
}

fn reached(step: &'static str, _project: &Path) {
    #[cfg(test)]
    crate::working_copy::tests::pause(step, _project);
    if let Some((_, stop)) = STOP.get().filter(|(at, _)| *at == step) {
        stop();
    }
}

/// Run `work` like [`save_in_steps`] and call `stop` when a save reaches `step`. For tests that
/// end the process there.
#[doc(hidden)]
pub fn stop_in_steps<T>(step: &'static str, stop: fn(), work: impl FnOnce() -> T) -> T {
    STOP.set(Some((step, stop)));
    let result = save_in_steps(work);
    STOP.set(None);
    result
}

/// Run `work` as if every disk refused to swap two folders. For tests of the steps above.
#[doc(hidden)]
pub fn save_in_steps<T>(work: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            IN_STEPS.set(self.0);
        }
    }
    let _restore = Restore(IN_STEPS.replace(true));
    work()
}

#[cfg(all(test, unix))]
const IN_STEPS_VARIABLE: &str = "NDMS_SAVE_TEST_IN_STEPS";

#[cfg(unix)]
pub(super) fn forced() -> bool {
    #[cfg(test)]
    if std::env::var_os(IN_STEPS_VARIABLE).is_some() {
        return true;
    }
    IN_STEPS.get()
}

#[cfg(test)]
mod tests;
