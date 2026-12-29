// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use ndms_project::ProjectDocument;
use rustix::fs::{RenameFlags, renameat_with};

use crate::recovery::{FileStamp, stamp_directory};
use crate::versions::{self, checkout_version_pinned};
use crate::{HistoryError, HistoryIndex, VersionAnnotation, fs as io, read_history, save_version};

#[derive(PartialEq, Eq)]
struct Generation {
    directory: (u64, u64, u32),
    contents: BTreeMap<PathBuf, FileStamp>,
}

impl Generation {
    fn read(root: &Path) -> Result<Self, HistoryError> {
        let dir = std::fs::symlink_metadata(root).map_err(|e| io::io_at(root, e))?;
        if !dir.is_dir() {
            return Err(HistoryError::UnsafePath(root.to_owned()));
        }
        let mut files = BTreeMap::new();
        stamp_directory(root, &mut files, 0)?;
        Ok(Self {
            directory: (dir.dev(), dir.ino(), dir.mode()),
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

/// A freshly saved copy the editor may update while its disk generation is unchanged.
pub struct WorkingCopy {
    root: PathBuf,
    uid: String,
    generation: Generation,
}

impl WorkingCopy {
    pub fn from_saved(document: &ProjectDocument) -> Result<Self, HistoryError> {
        let root = io::real_dir(document.root())?;
        let Some(uid) = document.manifest()["uid"]
            .as_str()
            .filter(|s| !s.is_empty())
        else {
            return Err(HistoryError::UnsafePath(root));
        };
        if root != document.root()
            || !root
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("nota"))
        {
            return Err(HistoryError::UnsafePath(root));
        }
        let generation = Generation::read(&root)?;
        read_history(&root)?;
        let opened = ProjectDocument::open(&root)?;
        if opened.manifest() != document.manifest()
            || !opened.same_track_sidecars(document)
            || generation != Generation::read(&root)?
        {
            return Err(HistoryError::ChangedProject(root));
        }
        Ok(Self {
            root,
            uid: uid.to_owned(),
            generation,
        })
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
                            && path != Path::new(".history/versions.json"))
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
        if document.root() != self.root || document.manifest()["uid"].as_str() != Some(&self.uid) {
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
        if metadata.permissions().readonly() {
            return Err(io::io_at(root, Error::from(ErrorKind::PermissionDenied)));
        }
        Ok((metadata.dev(), metadata.ino()))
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
            if restored.manifest()["uid"].as_str() != Some(self.uid.as_str()) {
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
        let base = io::open_directory(parent)?;
        let original = io::lock_directory(root)?;
        self.verify()?;
        let stage = ndms_storage::private::tempdir_in(
            tempfile::Builder::new().prefix(".ndms-previous-"),
            parent,
        )
        .map_err(|e| io::io_at(parent, e))?;
        let previous = stage.path().join("project.nota");
        let prepared = prepare(&previous, &original)?;
        let folder = io::open_directory(stage.path())?;
        let replacement_lock = io::lock_directory(&previous)?;
        let replacement = Generation::read(&previous)?;
        io::sync_dir(parent)?;
        #[cfg(test)]
        tests::pause("before", root);
        self.verify()?;
        if replacement != Generation::read(&previous)? {
            return Err(HistoryError::ChangedProject(root.clone()));
        }
        io::verify_opened(&base, parent)?;
        io::verify_opened(&original, root)?;
        io::verify_opened(&folder, stage.path())?;
        io::verify_opened(&replacement_lock, &previous)?;
        renameat_with(
            &base,
            root.file_name().unwrap(),
            &folder,
            "project.nota",
            RenameFlags::EXCHANGE,
        )
        .map_err(|e| io::io_at(root, e.into()))?;
        // After the exchange the staging directory owns the user's old data.
        let retained = stage.keep();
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

#[cfg(test)]
pub(super) mod tests;
