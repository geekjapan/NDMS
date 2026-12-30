// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::fs::{File, Metadata};
use std::path::{Path, PathBuf};

use ndms_project::ProjectDocument;

use crate::recovery::{FileStamp, stamp_directory};
use crate::versions::{self, checkout_version_pinned};
use crate::{
    HistoryError, HistoryIndex, VersionAnnotation, fs as io, interrupted, previous, read_history,
    save_version,
};

#[cfg(unix)]
type DirectoryStamp = (u64, u64, u32);
#[cfg(windows)]
type DirectoryStamp = (u64, u32);

#[cfg(unix)]
fn stamp(directory: &Metadata) -> DirectoryStamp {
    use std::os::unix::fs::MetadataExt;
    (directory.dev(), directory.ino(), directory.mode())
}

/// A FAT disk gives a folder another file index when it moves, so the time at which the folder was
/// made stands for its identity. Every entry in it keeps an identity of its own.
#[cfg(windows)]
fn stamp(directory: &Metadata) -> DirectoryStamp {
    use std::os::windows::fs::MetadataExt;
    const ARCHIVE: u32 = 0x20;
    (
        directory.creation_time(),
        directory.file_attributes() & !ARCHIVE,
    )
}

#[derive(PartialEq, Eq)]
pub(super) struct Generation {
    directory: DirectoryStamp,
    contents: BTreeMap<PathBuf, FileStamp>,
}

impl Generation {
    pub(super) fn read(root: &Path) -> Result<Self, HistoryError> {
        let dir = std::fs::symlink_metadata(root).map_err(|e| io::io_at(root, e))?;
        if !dir.is_dir() {
            return Err(HistoryError::UnsafePath(root.to_owned()));
        }
        let mut files = BTreeMap::new();
        stamp_directory(root, &mut files, 0)?;
        Ok(Self {
            directory: stamp(&dir),
            contents: files
                .into_iter()
                .map(|(path, stamp)| {
                    (
                        path.strip_prefix(root).expect("descendant").to_owned(),
                        stamp,
                    )
                })
                .collect(),
        })
    }
}

/// A project that the editor may update in place while its disk generation is unchanged.
pub struct WorkingCopy {
    root: PathBuf,
    uid: Option<String>,
    generation: Generation,
}

/// Another project that the owner agreed to replace, as it stood when they were asked.
pub struct Replacement(WorkingCopy);

pub(super) fn uid_of(document: &ProjectDocument) -> Option<&str> {
    document.manifest()["uid"]
        .as_str()
        .filter(|uid| !uid.is_empty())
}

impl Replacement {
    /// Read the project at `path` for a later replacement. Nothing changes on disk.
    pub fn review(path: &Path) -> Result<Self, HistoryError> {
        WorkingCopy::open(path).map(|(_, copy)| Self(copy))
    }

    pub fn root(&self) -> &Path {
        &self.0.root
    }

    /// Put a copy of `document` in the reviewed place. The replaced project stays complete at
    /// the returned path, and no later save removes it.
    pub fn save(
        &self,
        document: &ProjectDocument,
        record: bool,
        note: Option<&str>,
    ) -> Result<(ProjectDocument, PathBuf), HistoryError> {
        let copy = &self.0;
        // Neither project may hold the other, or the exchange would carry it away.
        if document.root() == copy.root
            || document.root().starts_with(&copy.root)
            || copy.root.starts_with(document.root()) && !document.root().as_os_str().is_empty()
        {
            return Err(HistoryError::UnsafePath(copy.root.clone()));
        }
        copy.replace_with(|destination, _| {
            previous::write_replaced_record(
                destination.parent().expect("stage holds the bundle"),
                &copy.root,
                copy.uid.as_deref(),
            )?;
            if record {
                save_version(document, destination, note)
            } else {
                Ok(ndms_storage::save_as(document, destination)?)
            }
        })
    }
}

impl WorkingCopy {
    /// Read the project at `path` with the disk generation that a later save expects. A change
    /// by anyone else after the first read makes that save stop.
    pub fn open(path: &Path) -> Result<(ProjectDocument, Self), HistoryError> {
        let root = io::real_dir(path)?;
        if !root
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("nota"))
        {
            return Err(HistoryError::UnsafePath(root));
        }
        let generation = Generation::read(&root)?;
        read_history(&root)?;
        let document = ProjectDocument::open(&root)?;
        if document.root() != root || generation != Generation::read(&root)? {
            return Err(HistoryError::ChangedProject(root));
        }
        let uid = uid_of(&document).map(str::to_owned);
        Ok((
            document,
            Self {
                root,
                uid,
                generation,
            },
        ))
    }

    pub fn from_saved(document: &ProjectDocument) -> Result<Self, HistoryError> {
        let (opened, copy) = Self::open(document.root())?;
        if copy.root != document.root() {
            return Err(HistoryError::UnsafePath(copy.root));
        }
        if opened.manifest() != document.manifest() || !opened.same_track_sidecars(document) {
            return Err(HistoryError::ChangedProject(copy.root));
        }
        Ok(copy)
    }

    fn verify(&self) -> Result<(), HistoryError> {
        if io::real_dir(&self.root)? != self.root
            || Generation::read(&self.root)? != self.generation
        {
            return Err(HistoryError::ChangedProject(self.root.clone()));
        }
        Ok(())
    }

    /// Update the reviewed version and keep this copy current if only its history index changed.
    pub fn annotate(
        &mut self,
        expected: &HistoryIndex,
        id: &str,
        annotation: &VersionAnnotation,
    ) -> Result<HistoryIndex, HistoryError> {
        self.edit_history(expected, |index| versions::annotate(index, id, annotation))
    }

    /// Removes the reviewed versions from the index, preserving the current version and all assets.
    pub fn remove_versions(
        &mut self,
        expected: &HistoryIndex,
        ids: &[String],
    ) -> Result<HistoryIndex, HistoryError> {
        self.edit_history(expected, |index| versions::remove(index, ids))
    }

    fn edit_history(
        &mut self,
        expected: &HistoryIndex,
        edit: impl FnOnce(&mut HistoryIndex) -> Result<(), HistoryError>,
    ) -> Result<HistoryIndex, HistoryError> {
        let bundle = io::lock_directory(&self.root)?;
        self.verify()?;
        let (index, generation) =
            versions::edit_index_locked(&self.root, &bundle, expected, edit, |changed| {
                let updated = Generation::read(&self.root)?;
                let other_entries = |path: &Path| {
                    !changed
                        || (path != Path::new(".history")
                            && path != Path::new(".history/versions.json")
                            && !(cfg!(windows) && path == Path::new(".history/.ndms-lock")))
                };
                if updated.directory != self.generation.directory
                    || !self
                        .generation
                        .contents
                        .iter()
                        .filter(|(path, _)| other_entries(path))
                        .eq(updated
                            .contents
                            .iter()
                            .filter(|(path, _)| other_entries(path)))
                {
                    return Err(HistoryError::ChangedProject(self.root.clone()));
                }
                Ok(updated)
            })?;
        self.generation = generation;
        Ok(index)
    }

    /// Take a project that others can read into a folder of its owner alone, as switching and
    /// clearing versions require. Returns the previous copy if it has to stay.
    pub fn make_private(&mut self) -> Result<Option<PathBuf>, HistoryError> {
        if ndms_storage::private::verify_directory(&self.root).is_ok() {
            return Ok(None);
        }
        let (document, _) = Self::open(&self.root)?;
        let (saved, previous) = self.save_project(&document, false, None)?;
        let kept = self.settle_previous(&previous).unwrap_or(Some(previous));
        *self = Self::from_saved(&saved)?;
        Ok(kept)
    }

    /// Decide about the previous tree that a save through this handle returned. It goes when
    /// the project and its history hold every file of it. Otherwise it stays with a record, and
    /// an earlier recorded copy that only held an unrecorded state goes. Call this once the
    /// editor stopped reading the previous tree. Returns the copy that stays.
    pub fn settle_previous(&self, previous: &Path) -> Result<Option<PathBuf>, HistoryError> {
        let uid = uid_of(&ProjectDocument::open(&self.root)?).map(str::to_owned);
        previous::settle(&self.root, uid.as_deref(), previous, &self.generation)
    }

    /// Save a new history version and retain the complete previous tree beside the project.
    pub fn save(
        &self,
        document: &ProjectDocument,
    ) -> Result<(ProjectDocument, PathBuf), HistoryError> {
        self.save_with_recording(document, true)
    }

    /// Save the working copy, optionally recording its new state in the version graph.
    pub fn save_with_recording(
        &self,
        document: &ProjectDocument,
        record: bool,
    ) -> Result<(ProjectDocument, PathBuf), HistoryError> {
        self.save_project(document, record, None)
    }

    /// Record a note with the new version, or append it to the unchanged head.
    pub fn save_with_note(
        &self,
        document: &ProjectDocument,
        note: &str,
    ) -> Result<(ProjectDocument, PathBuf), HistoryError> {
        self.save_project(document, true, Some(note))
    }

    fn save_project(
        &self,
        document: &ProjectDocument,
        record: bool,
        note: Option<&str>,
    ) -> Result<(ProjectDocument, PathBuf), HistoryError> {
        if document.root() != self.root || uid_of(document) != self.uid.as_deref() {
            return Err(HistoryError::ChangedProject(self.root.clone()));
        }
        self.replace_with(|destination, _| {
            if record {
                save_version(document, destination, note)
            } else {
                Ok(ndms_storage::save_as(document, destination)?)
            }
        })
    }

    fn writable_identity(&self, original: &File) -> Result<(u64, u64), HistoryError> {
        use std::io::{Error, ErrorKind};

        let root = &self.root;
        ndms_storage::private::verify(original).map_err(|error| io::io_at(root, error))?;
        let metadata = original
            .metadata()
            .map_err(|error| io::io_at(root, error))?;
        // On Windows this attribute of a folder only marks a customized icon.
        if cfg!(unix) && metadata.permissions().readonly() {
            return Err(io::io_at(root, Error::from(ErrorKind::PermissionDenied)));
        }
        io::identity(original, root)
    }

    /// Remove all reviewed versions from this working copy, retaining a complete backup.
    /// Renew the working-copy handle from the returned document before further writes.
    pub fn clear_history(
        &self,
        expected: &HistoryIndex,
    ) -> Result<(ProjectDocument, PathBuf), HistoryError> {
        self.replace_with(|destination, original| {
            self.writable_identity(original)?;
            let root = &self.root;
            if expected.versions.is_empty() || read_history(root)? != *expected {
                return Err(HistoryError::Changed(root.join(".history/versions.json")));
            }
            ndms_storage::private::create_dir(destination)
                .map_err(|error| io::io_at(destination, error))?;
            for name in self.generation.contents.keys() {
                if name.components().count() == 1 && name != Path::new(".history") {
                    io::copy_tree(root, name, &destination.join(name))?;
                }
            }
            io::sync_dir(destination)?;
            Ok(ProjectDocument::open(destination)?)
        })
    }

    /// Restore a reviewed version in this private working copy and retain the previous tree.
    /// Renew the working-copy handle from the returned document before further writes.
    pub fn switch_version(
        &self,
        expected: &HistoryIndex,
        version_id: &str,
    ) -> Result<(ProjectDocument, PathBuf), HistoryError> {
        self.replace_with(|destination, original| {
            let root = &self.root;
            let identity = self.writable_identity(original)?;
            let restored = checkout_version_pinned(
                root,
                version_id,
                destination,
                Some(versions::ReviewedHistory {
                    index: expected,
                    identity,
                }),
            )?;
            if uid_of(&restored) != self.uid.as_deref() {
                return Err(HistoryError::ChangedProject(root.clone()));
            }
            Ok(restored)
        })
    }

    fn replace_with(
        &self,
        prepare: impl FnOnce(&Path, &File) -> Result<ProjectDocument, HistoryError>,
    ) -> Result<(ProjectDocument, PathBuf), HistoryError> {
        let root = &self.root;
        let parent = root.parent().expect("bundle has a parent");
        // The record of an earlier save must not outlive this one.
        interrupted::restore_interrupted_save(root)?;
        let base = io::open_directory(parent)?;
        let original = io::lock_directory(root)?;
        self.verify()?;
        let stage = ndms_storage::private::tempdir_in(
            tempfile::Builder::new().prefix(previous::PREFIX),
            parent,
        )
        .map_err(|e| io::io_at(parent, e))?;
        let previous = stage.path().join(previous::BUNDLE);
        let prepared = prepare(&previous, &original)?;
        let folder = io::open_directory(stage.path())?;
        let replacement_lock = io::lock_directory(&previous)?;
        let replacement = Generation::read(&previous)?;
        io::sync_dir(parent)?;
        #[cfg(test)]
        tests::pause("before", root);
        let unchanged = |prepared: &Path| {
            self.verify()?;
            if replacement != Generation::read(prepared)? {
                return Err(HistoryError::ChangedProject(root.clone()));
            }
            io::verify_opened(&base, parent)?;
            io::verify_opened(&original, root)?;
            io::verify_opened(&folder, prepared.parent().expect("stage holds the bundle"))?;
            io::verify_opened(&replacement_lock, prepared)
        };
        unchanged(&previous)?;
        let (retained, journal) = if exchange(&base, root, &folder)? {
            // After the exchange the staging directory owns the user's old data.
            (stage.keep(), None)
        } else {
            let (_, journal) = interrupted::replace(root, stage, unchanged)?;
            let retained = previous.parent().expect("stage holds the bundle");
            (retained.to_owned(), Some(journal))
        };
        #[cfg(test)]
        tests::pause("after", root);
        let verify = || -> Result<ProjectDocument, HistoryError> {
            io::sync_dir(&retained)?;
            io::sync_dir(parent)?;
            let saved = ProjectDocument::open(root)?;
            if replacement != Generation::read(root)?
                || self.generation != Generation::read(&previous)?
                || saved.manifest() != prepared.manifest()
                || !saved.same_track_sidecars(&prepared)
            {
                return Err(HistoryError::ChangedProject(root.clone()));
            }
            io::verify_opened(&base, parent)?;
            io::verify_opened(&replacement_lock, root)?;
            io::verify_opened(&folder, &retained)?;
            io::verify_opened(&original, &previous)?;
            // A record that stays makes the next opening look at both folders again.
            journal.map_or(Ok(()), interrupted::Journal::finish)?;
            Ok(saved)
        };
        verify()
            .map(|saved| (saved, previous.clone()))
            .map_err(|source| HistoryError::SaveUnverified {
                path: root.clone(),
                previous,
                source: Box::new(source),
            })
    }
}

/// Swap the project and the prepared one in one step. Returns false where the disk cannot.
#[cfg(unix)]
fn exchange(base: &File, root: &Path, folder: &File) -> Result<bool, HistoryError> {
    use rustix::fs::{RenameFlags, renameat_with};

    if interrupted::forced() {
        return Ok(false);
    }
    match renameat_with(
        base,
        root.file_name().expect("bundle has a name"),
        folder,
        previous::BUNDLE,
        RenameFlags::EXCHANGE,
    ) {
        Ok(()) => Ok(true),
        Err(error) if ndms_storage::lacks_rename_flags(error) => Ok(false),
        Err(error) => Err(io::io_at(root, error.into())),
    }
}

#[cfg(windows)]
fn exchange(_: &File, _: &Path, _: &File) -> Result<bool, HistoryError> {
    Ok(false)
}

#[cfg(test)]
pub(super) mod tests;
