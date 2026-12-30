// SPDX-License-Identifier: AGPL-3.0-only

//! Edit the version index by its path alone. Windows cannot lock the project folder, so the index
//! has to read the same before and after the edit.

use std::path::Path;

use super::{HistoryIndex, INDEX, io, parse_index, read_index_bytes, write_index};
use crate::{HistoryError, interrupted};

/// Runs `after` with whether the index changed, before another writer can begin.
pub(super) fn edit<T>(
    root: &Path,
    expected: &HistoryIndex,
    edit: impl FnOnce(&mut HistoryIndex) -> Result<(), HistoryError>,
    after: impl FnOnce(bool) -> Result<T, HistoryError>,
) -> Result<(HistoryIndex, T), HistoryError> {
    let changed = || HistoryError::Changed(root.join(INDEX));
    // Without an index there is nothing to edit, and no folder to put a lock in.
    if read_index_bytes(root)?.is_none() {
        let mut index = HistoryIndex::default();
        return if &index == expected {
            edit(&mut index)?;
            Ok((index, after(false)?))
        } else {
            Err(changed())
        };
    }
    let _lock = lock(root)?;
    let previous = read_index_bytes(root)?;
    if &parse_index(previous.as_deref())? != expected {
        return Err(changed());
    }
    let mut index = expected.clone();
    edit(&mut index)?;
    if &index == expected {
        return Ok((index, after(false)?));
    }
    let mut published = Vec::new();
    write_index(root, &index, |path, bytes| {
        if read_index_bytes(root)? != previous {
            return Err(changed());
        }
        io::atomic_write(path, bytes)?;
        published = bytes.to_vec();
        Ok(())
    })?;
    let result = after(true)?;
    if read_index_bytes(root)?.as_deref() != Some(&published) {
        return Err(changed());
    }
    Ok((index, result))
}

/// Keeps other writers of the index away. A save first publishes its record and then tries this
/// lock, so either it finds the lock taken or this finds the record.
pub(super) fn lock(root: &Path) -> Result<io::LockedFile, HistoryError> {
    let lock = io::lock_file(&root.join(".history"), ".ndms-lock")?;
    interrupted::restore_interrupted_save(root)?;
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use ndms_project::ProjectDocument;

    use super::{HistoryIndex, INDEX, io};
    use crate::HistoryError;
    use crate::versions::{VersionAnnotation, annotate, remove};
    use crate::{read_history, save_version};

    fn edit(
        root: &Path,
        expected: &HistoryIndex,
        edit: impl FnOnce(&mut HistoryIndex) -> Result<(), HistoryError>,
    ) -> Result<HistoryIndex, HistoryError> {
        super::edit(root, expected, edit, |_| Ok(())).map(|(index, ())| index)
    }

    fn song(root: &Path) -> (ProjectDocument, HistoryIndex) {
        let mut song = ProjectDocument::new();
        for bpm in [100, 110, 120] {
            let mut manifest = song.manifest().clone();
            manifest["transport"]["bpm"] = bpm.into();
            song = save_version(
                &song.with_manifest(manifest).unwrap(),
                &root.join(format!("{bpm}.nota")),
                None,
            )
            .unwrap();
        }
        let index = read_history(song.root()).unwrap();
        (song, index)
    }

    #[test]
    fn names_and_removes_versions_and_touches_only_the_index() {
        let temp = tempfile::tempdir().unwrap();
        let (song, index) = song(temp.path());
        let root = song.root();
        let manifest = fs::read(root.join("project.json")).unwrap();
        let ids: Vec<_> = index.versions.iter().map(|v| v.id.clone()).collect();
        let named = edit(root, &index, |index| {
            annotate(
                index,
                &ids[0],
                &VersionAnnotation {
                    label: Some("Demo".into()),
                    starred: Some(true),
                    ..Default::default()
                },
            )
        })
        .unwrap();
        assert_eq!(read_history(root).unwrap(), named);
        assert_eq!(named.versions[0].label.as_deref(), Some("Demo"));
        assert!(named.versions[0].starred);

        let left = edit(root, &named, |index| remove(index, &ids[1..2])).unwrap();
        assert_eq!(read_history(root).unwrap(), left);
        assert_eq!(left.versions.len(), 2);
        assert_eq!(left.versions[1].parent.as_ref(), Some(&ids[0]));
        assert_eq!(left.head, index.head);
        assert_eq!(fs::read(root.join("project.json")).unwrap(), manifest);
        // The stored content of a removed version stays, as in Nota.
        for hash in index.versions[1].files.values() {
            assert!(root.join(crate::versions::object_path(hash)).is_file());
        }
        assert!(edit(root, &left, |index| remove(index, &ids[2..])).is_err());
        assert_eq!(read_history(root).unwrap(), left);
    }

    #[test]
    fn refuses_an_index_that_changed_and_a_second_writer() {
        let temp = tempfile::tempdir().unwrap();
        let (song, index) = song(temp.path());
        let root = song.root();
        let id = index.versions[0].id.clone();
        let star = |index: &mut HistoryIndex, starred| {
            annotate(
                index,
                &id,
                &VersionAnnotation {
                    starred: Some(starred),
                    ..Default::default()
                },
            )
        };
        let current = edit(root, &index, |index| star(index, true)).unwrap();
        assert!(matches!(
            edit(root, &index, |index| star(index, false)),
            Err(HistoryError::Changed(_))
        ));
        assert!(matches!(
            edit(root, &current, |index| {
                star(index, false)?;
                // Another writer reaches the index while this edit prepares its own.
                let outside = fs::read(root.join(INDEX)).unwrap();
                fs::write(root.join(INDEX), [outside, b"\n".to_vec()].concat()).unwrap();
                Ok(())
            }),
            Err(HistoryError::Changed(_))
        ));
        assert_eq!(read_history(root).unwrap(), current);
        let _held = io::lock_file(&root.join(".history"), ".ndms-lock").unwrap();
        assert!(matches!(
            edit(root, &current, |index| star(index, false)),
            Err(HistoryError::Busy(_))
        ));
    }

    #[test]
    fn a_project_without_versions_has_nothing_to_edit() {
        let temp = tempfile::tempdir().unwrap();
        let missing = edit(temp.path(), &HistoryIndex::default(), |index| {
            remove(index, &["v".into()])
        });
        assert!(matches!(missing, Err(HistoryError::UnknownVersion(_))));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }
}
