// SPDX-License-Identifier: AGPL-3.0-only
// Bundle sidecar names follow Nota ProjectStore.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, Metadata};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::staged_state::contents_match;
use crate::{ProjectDocument, ProjectError, StagedState, is_missing};

const SCRIPT_LIMIT: usize = 256 * 1024;
/// Maximum PCM byte count in a custom sample, excluding its 44-byte WAV header.
pub const MAX_CUSTOM_SAMPLE_BYTES: usize = 128 * 1024 * 1024;
const SAMPLE_LIMIT: usize = MAX_CUSTOM_SAMPLE_BYTES + 44;

/// Shares sidecar reads across the retained snapshots of one save transaction.
#[derive(Default)]
pub struct ScriptSidecarRebase {
    comparisons: BTreeMap<(SidecarRevision, SidecarRevision), bool>,
    staged: BTreeMap<SidecarRevision, StagedState>,
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct SidecarRevision {
    path: PathBuf,
    size: u64,
    version: FileVersion,
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct FileVersion {
    identity: (u64, u64),
    changed: (i64, i64),
    modified: (i64, i64),
}

#[cfg(unix)]
fn file_version(_file: &File, metadata: &Metadata) -> Option<FileVersion> {
    use std::os::unix::fs::MetadataExt;

    Some(FileVersion {
        identity: (metadata.dev(), metadata.ino()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
    })
}

#[cfg(windows)]
fn file_version(file: &File, _metadata: &Metadata) -> Option<FileVersion> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
    };

    let identity = crate::windows_files::file_identity(file).ok()?;
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the live handle and writable FILE_BASIC_INFO match the information class.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return None;
    }
    Some(FileVersion {
        identity,
        changed: (info.ChangeTime, 0),
        modified: (info.LastWriteTime, 0),
    })
}

#[cfg(not(any(unix, windows)))]
fn file_version(_file: &File, _metadata: &Metadata) -> Option<FileVersion> {
    None
}

impl ScriptSidecarRebase {
    fn matches(
        rebase: Option<&mut Self>,
        current: &mut ScriptSidecar,
        expected: &mut ScriptSidecar,
    ) -> Result<bool, ProjectError> {
        let Some(rebase) = rebase else {
            return current.matches(&mut expected.file, expected.metadata.len());
        };
        let revisions = current.revision()?.zip(expected.revision()?);
        if let Some(matched) = revisions
            .as_ref()
            .and_then(|key| rebase.comparisons.get(key))
        {
            return Ok(*matched);
        }
        let matched = current.matches(&mut expected.file, expected.metadata.len())?;
        if let Some((current_revision, expected_revision)) = revisions
            && current.has_revision(&current_revision)
            && expected.has_revision(&expected_revision)
        {
            rebase
                .comparisons
                .insert((current_revision, expected_revision), matched);
        }
        Ok(matched)
    }

    fn stage(
        rebase: Option<&mut Self>,
        mut source: ScriptSidecar,
    ) -> Result<StagedState, ProjectError> {
        let Some(rebase) = rebase else {
            return source.stage();
        };
        let revision = source.revision()?;
        if let Some(staged) = revision.as_ref().and_then(|key| rebase.staged.get(key)) {
            return Ok(staged.clone());
        }
        let staged = source.stage()?;
        if let Some(revision) = revision
            && source.has_revision(&revision)
        {
            rebase.staged.insert(revision, staged.clone());
        }
        Ok(staged)
    }
}

struct ScriptSidecar {
    path: PathBuf,
    file: File,
    metadata: Metadata,
}

impl ScriptSidecar {
    fn revision(&self) -> Result<Option<SidecarRevision>, ProjectError> {
        let metadata = self
            .file
            .metadata()
            .map_err(|error| ProjectError::io(&self.path, error))?;
        if metadata.len() != self.metadata.len() {
            return Err(ProjectError::InvalidManifest(
                "script sidecar size changed during save".into(),
            ));
        }
        Ok(
            file_version(&self.file, &metadata).map(|version| SidecarRevision {
                path: self.path.clone(),
                size: metadata.len(),
                version,
            }),
        )
    }

    fn has_revision(&self, revision: &SidecarRevision) -> bool {
        self.file.metadata().is_ok_and(|metadata| {
            metadata.len() == revision.size
                && file_version(&self.file, &metadata).as_ref() == Some(&revision.version)
        })
    }

    fn matches(&mut self, expected: impl Read, size: u64) -> Result<bool, ProjectError> {
        if self.metadata.len() != size {
            return Ok(false);
        }
        contents_match(&mut self.file, expected, size)
            .map_err(|error| ProjectError::io(&self.path, error))
    }

    fn stage(&mut self) -> Result<StagedState, ProjectError> {
        self.file
            .rewind()
            .map_err(|error| ProjectError::io(&self.path, error))?;
        StagedState::from_reader(&mut self.file, self.metadata.len())
    }
}

impl ProjectDocument {
    /// Stages inert bytes at an exact Nota sidecar name, without changing the source bundle.
    pub fn with_script_sidecar(&self, reference: &str, bytes: &[u8]) -> Result<Self, ProjectError> {
        self.stage_script_sidecar(reference, bytes, false)
    }

    /// Reads a bounded source from the project's content-addressed Custom device directory.
    pub fn read_custom_source(&self, fingerprint: &str) -> Result<Option<String>, ProjectError> {
        let reference = format!("custom/{fingerprint}.js");
        let (limit, _) = sidecar_limit(&reference)?;
        let Some(source) = self.open_script_sidecar(&reference, limit)? else {
            return Ok(None);
        };
        let mut text = String::new();
        source
            .file
            .take(limit as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|error| ProjectError::io(&source.path, error))?;
        if text.len() > limit || text.contains('\0') {
            return Err(ProjectError::InvalidManifest(
                "invalid Custom source".into(),
            ));
        }
        Ok(Some(text))
    }

    /// Stages portable, inert source without replacing an existing program's source.
    pub fn with_custom_source(
        &self,
        fingerprint: &str,
        source: &str,
    ) -> Result<Self, ProjectError> {
        let reference = format!("custom/{fingerprint}.js");
        self.stage_script_sidecar(&reference, source.as_bytes(), true)
    }

    fn stage_script_sidecar(
        &self,
        reference: &str,
        bytes: &[u8],
        immutable: bool,
    ) -> Result<Self, ProjectError> {
        let (limit, binary) = sidecar_limit(reference)?;
        if bytes.len() > limit
            || (!binary && (str::from_utf8(bytes).is_err() || bytes.contains(&0)))
        {
            return Err(ProjectError::InvalidManifest(format!(
                "invalid script sidecar {reference}"
            )));
        }
        let mut document = self.clone();
        if let Some(id) = script_id(reference) {
            document.removed_script_items.remove(id);
        }
        let unchanged = match self.open_script_sidecar(reference, limit)? {
            Some(mut existing) => {
                let matches = existing.matches(bytes, bytes.len() as u64)?;
                if immutable && !matches {
                    return Err(ProjectError::InvalidManifest(
                        "rack preset conflicts with an existing Custom source".into(),
                    ));
                }
                matches
            }
            None => false,
        };
        if !unchanged {
            document
                .staged_scripts
                .insert(reference.to_owned(), StagedState::new(bytes)?);
        }
        Ok(document)
    }

    /// Returns the private path for an exact staged sidecar, if this revision owns it.
    pub fn staged_script_sidecar(&self, reference: &str) -> Option<&Path> {
        self.staged_scripts.get(reference).map(StagedState::path)
    }

    /// Drops pending bytes when this revision no longer references the given sidecar.
    pub fn without_staged_script_sidecar(&self, reference: &str) -> Self {
        let mut document = self.clone();
        document.staged_scripts.remove(reference);
        document
    }

    /// Records an explicit removal of a script item by its Nota UUID.
    pub fn with_script_removal(&self, id: &str) -> Result<Self, ProjectError> {
        if !is_script_uuid(id) {
            return Err(ProjectError::InvalidManifest(
                "invalid script item ID".into(),
            ));
        }
        let mut document = self.clone();
        document.removed_script_items.insert(id.into());
        document
            .staged_scripts
            .retain(|reference, _| script_id(reference) != Some(id));
        Ok(document)
    }

    /// Lists explicit script removals for the save transaction.
    pub fn removed_script_items(&self) -> impl Iterator<Item = &str> {
        self.removed_script_items.iter().map(String::as_str)
    }

    /// Compares pending sidecar edits when the two revisions share the same bundle root.
    pub fn same_script_edits(&self, other: &Self) -> bool {
        self.removed_script_items == other.removed_script_items
            && self.staged_scripts.len() == other.staged_scripts.len()
            && self.staged_scripts.iter().all(|(reference, file)| {
                other.staged_script_sidecar(reference) == Some(file.path())
            })
    }

    pub(super) fn rebase_script_sidecars(
        &mut self,
        source: &Self,
        mut rebase: Option<&mut ScriptSidecarRebase>,
    ) -> Result<(), ProjectError> {
        self.staged_scripts.clone_from(&source.staged_scripts);
        self.removed_script_items
            .clone_from(&source.removed_script_items);
        if self.root() == source.root() || source.root().as_os_str().is_empty() {
            return Ok(());
        }
        for collection in ["items", "devices", "samples"] {
            for entry in source.manifest()["scripting"][collection]
                .as_array()
                .into_iter()
                .flatten()
            {
                let Some(reference) = entry["file"].as_str() else {
                    continue;
                };
                let Ok((limit, _)) = sidecar_limit(reference) else {
                    continue;
                };
                if self.staged_scripts.contains_key(reference) {
                    continue;
                }
                let Some(mut before) = source.open_script_sidecar(reference, limit)? else {
                    continue;
                };
                if let Some(mut after) = self.open_script_sidecar(reference, limit)?
                    && ScriptSidecarRebase::matches(rebase.as_deref_mut(), &mut after, &mut before)?
                {
                    continue;
                }
                self.staged_scripts.insert(
                    reference.to_owned(),
                    ScriptSidecarRebase::stage(rebase.as_deref_mut(), before)?,
                );
            }
        }
        Ok(())
    }

    pub(super) fn reconcile_script_edits(
        &mut self,
        saved: &Self,
        snapshot: &Self,
        mut rebase: Option<&mut ScriptSidecarRebase>,
    ) -> Result<(), ProjectError> {
        // A saved deletion has no pending removal until that item returns to disk.
        let snapshot_ids: BTreeSet<_> = script_item_ids(snapshot.manifest()).collect();
        self.removed_script_items = script_item_ids(saved.manifest())
            .filter(|id| !snapshot_ids.contains(id))
            .map(str::to_owned)
            .collect();

        let mut unchanged = Vec::new();
        for reference in self.staged_scripts.keys() {
            let (limit, _) = sidecar_limit(reference)?;
            let current = self.open_script_sidecar(reference, limit)?;
            let saved = saved.open_script_sidecar(reference, limit)?;
            if match (current, saved) {
                (Some(mut current), Some(mut saved)) => {
                    ScriptSidecarRebase::matches(rebase.as_deref_mut(), &mut current, &mut saved)?
                }
                (None, None) => true,
                _ => false,
            } {
                unchanged.push(reference.clone());
            }
        }
        for reference in unchanged {
            self.staged_scripts.remove(&reference);
        }
        Ok(())
    }

    fn open_script_sidecar(
        &self,
        reference: &str,
        limit: usize,
    ) -> Result<Option<ScriptSidecar>, ProjectError> {
        let path = match self.resolve_bundle_file(reference) {
            Ok(path) => path,
            Err(error) if is_missing(&error) || matches!(error, ProjectError::MissingSample(_)) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let mut options = File::options();
        options.read(true);
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK);
        }
        let file = options
            .open(&path)
            .map_err(|error| ProjectError::io(&path, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| ProjectError::io(&path, error))?;
        if !metadata.is_file() {
            return Err(ProjectError::NotFile(path));
        }
        let size = metadata.len();
        if size > limit as u64 {
            return Err(ProjectError::InvalidManifest(format!(
                "script sidecar is too large: {reference}"
            )));
        }
        Ok(Some(ScriptSidecar {
            path,
            file,
            metadata,
        }))
    }
}

fn script_item_ids(manifest: &Value) -> impl Iterator<Item = &str> {
    manifest["scripting"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["id"].as_str())
        .filter(|id| is_script_uuid(id))
}

fn sidecar_limit(reference: &str) -> Result<(usize, bool), ProjectError> {
    let js = script_id(reference).is_some();
    let custom = reference
        .strip_prefix("custom/")
        .and_then(|name| name.strip_suffix(".js"));
    let sample = reference
        .strip_prefix("custom/samples/")
        .and_then(|name| name.strip_suffix(".wav"));
    let valid_digest = |name: &str| name.len() == 64 && name.bytes().all(|c| c.is_ascii_hexdigit());
    if js || custom.is_some_and(valid_digest) {
        Ok((SCRIPT_LIMIT, false))
    } else if sample.is_some_and(valid_digest) {
        Ok((SAMPLE_LIMIT, true))
    } else {
        Err(ProjectError::UnsafeReference(reference.into()))
    }
}

fn script_id(reference: &str) -> Option<&str> {
    let name = reference.strip_prefix("scripting/")?;
    name.strip_suffix(".js")
        .or_else(|| name.strip_suffix(".patch.json"))
        .filter(|id| is_script_uuid(id))
}

pub(super) fn is_script_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rebase_rechecks_an_open_file_before_reusing_a_copy_or_comparison() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("source.wav");
        let other = scratch.path().join("destination.wav");
        let open = |path: &Path| {
            let file = File::open(path).unwrap();
            ScriptSidecar {
                path: path.to_owned(),
                metadata: file.metadata().unwrap(),
                file,
            }
        };
        fs::write(&path, b"old").unwrap();
        fs::write(&other, b"old").unwrap();
        let mut cache = ScriptSidecarRebase::default();
        assert!(
            ScriptSidecarRebase::matches(Some(&mut cache), &mut open(&other), &mut open(&path))
                .unwrap()
        );
        let original = ScriptSidecarRebase::stage(Some(&mut cache), open(&path)).unwrap();
        let mut source = open(&path);
        fs::write(&path, b"new").unwrap();
        // Make two revisions distinct even on filesystems with a coarse timestamp.
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86400))
            .unwrap();
        assert!(
            !ScriptSidecarRebase::matches(Some(&mut cache), &mut open(&other), &mut source)
                .unwrap()
        );
        let updated = ScriptSidecarRebase::stage(Some(&mut cache), source).unwrap();
        assert_eq!(fs::read(original.path()).unwrap(), b"old");
        assert_eq!(fs::read(updated.path()).unwrap(), b"new");

        let source = open(&path);
        fs::write(&path, b"longer").unwrap();
        assert!(ScriptSidecarRebase::stage(Some(&mut cache), source).is_err());
    }

    #[test]
    fn rebase_reuses_checked_sidecars_and_reads_changed_files() {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("source.wav");
        let destination = scratch.path().join("destination.wav");
        let replacement = scratch.path().join("replacement.wav");
        let original_bytes = [1_u8; 8193];
        let mut replacement_bytes = original_bytes;
        *replacement_bytes.last_mut().unwrap() = 2;
        fs::write(&source, original_bytes).unwrap();
        fs::write(&destination, original_bytes).unwrap();

        let open = |path: &Path| {
            let file = File::open(path).unwrap();
            ScriptSidecar {
                path: path.to_owned(),
                metadata: file.metadata().unwrap(),
                file,
            }
        };
        let mut rebase = ScriptSidecarRebase::default();
        let mut current = open(&destination);
        let mut expected = open(&source);
        assert!(
            ScriptSidecarRebase::matches(Some(&mut rebase), &mut current, &mut expected).unwrap()
        );
        assert_eq!(
            current.file.stream_position().unwrap(),
            original_bytes.len() as u64
        );
        drop((current, expected));

        let mut current = open(&destination);
        let mut expected = open(&source);
        assert!(
            ScriptSidecarRebase::matches(Some(&mut rebase), &mut current, &mut expected).unwrap()
        );
        assert_eq!(current.file.stream_position().unwrap(), 0);
        assert_eq!(expected.file.stream_position().unwrap(), 0);
        drop((current, expected));

        fs::write(&replacement, replacement_bytes).unwrap();
        fs::rename(&replacement, &source).unwrap();
        let mut current = open(&destination);
        let mut expected = open(&source);
        assert!(
            !ScriptSidecarRebase::matches(Some(&mut rebase), &mut current, &mut expected).unwrap()
        );
        assert_eq!(
            expected.file.stream_position().unwrap(),
            replacement_bytes.len() as u64
        );
        let staged = ScriptSidecarRebase::stage(Some(&mut rebase), expected).unwrap();
        drop(current);
        let again = ScriptSidecarRebase::stage(Some(&mut rebase), open(&source)).unwrap();
        assert_eq!(again.path(), staged.path());
        assert_eq!(fs::read(staged.path()).unwrap(), replacement_bytes);

        fs::write(&replacement, replacement_bytes).unwrap();
        fs::rename(&replacement, &destination).unwrap();
        let mut current = open(&destination);
        let mut expected = open(&source);
        assert!(
            ScriptSidecarRebase::matches(Some(&mut rebase), &mut current, &mut expected).unwrap()
        );
        let mut current = open(&destination);
        let mut expected = open(&source);
        assert!(
            ScriptSidecarRebase::matches(
                Some(&mut ScriptSidecarRebase::default()),
                &mut current,
                &mut expected
            )
            .unwrap()
        );
        assert_eq!(
            current.file.stream_position().unwrap(),
            replacement_bytes.len() as u64
        );
    }
}
