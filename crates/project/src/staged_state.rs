// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Blob naming follows Nota's BundleContent.cs (ea4778c2).

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use sha2::{Digest, Sha256};

use crate::ProjectError;

pub const MAX_STATE_BYTES: usize = 128 * 1024 * 1024;
/// Eight 16 second stereo layers at 384 kHz with their header, the largest loop Strata can hold.
pub const MAX_STRATA_STATE_BYTES: usize = 20 + 8 * (12 + 384_000 * 16 * 8);
/// A rack may hold one full Strata loop on top of the usual state limit.
pub const MAX_RACK_STATE_BYTES: usize = MAX_STATE_BYTES + MAX_STRATA_STATE_BYTES;

#[derive(Debug, Clone)]
pub(crate) struct StagedState {
    _file: Arc<tempfile::TempPath>,
    _directory: Arc<tempfile::TempDir>,
    path: PathBuf,
    size: u64,
}

impl StagedState {
    pub(crate) fn reference(bytes: &[u8], maximum: usize) -> Result<String, ProjectError> {
        if !(1..=maximum).contains(&bytes.len()) {
            return Err(ProjectError::PluginStateSize {
                size: bytes.len(),
                maximum,
            });
        }
        Ok(crate::plugin_state_reference(&Sha256::digest(bytes).into()))
    }

    pub(crate) fn directory() -> Result<Arc<tempfile::TempDir>, ProjectError> {
        tempfile::Builder::new()
            .prefix("ndms-plugin-state-")
            .tempdir()
            .map(Arc::new)
            .map_err(|source| ProjectError::io(&std::env::temp_dir(), source))
    }

    pub(crate) fn new(bytes: &[u8]) -> Result<Self, ProjectError> {
        Self::new_in(bytes, Self::directory()?)
    }

    pub(crate) fn new_in(
        bytes: &[u8],
        directory: Arc<tempfile::TempDir>,
    ) -> Result<Self, ProjectError> {
        Self::write_in(directory, |file| {
            file.write_all(bytes)?;
            Ok(bytes.len() as u64)
        })
    }

    pub(super) fn from_reader(mut reader: impl Read, size: u64) -> Result<Self, ProjectError> {
        Self::write_in(Self::directory()?, |file| {
            let written = io::copy(&mut reader.by_ref().take(size + 1), file)?;
            if written != size {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "sidecar size changed during staging",
                ));
            }
            Ok(written)
        })
    }

    fn write_in(
        directory: Arc<tempfile::TempDir>,
        write: impl FnOnce(&mut File) -> io::Result<u64>,
    ) -> Result<Self, ProjectError> {
        let mut file = tempfile::NamedTempFile::new_in(directory.path())
            .map_err(|source| ProjectError::io(directory.path(), source))?;
        let path = file
            .path()
            .canonicalize()
            .map_err(|source| ProjectError::io(file.path(), source))?;
        let size = write(file.as_file_mut()).map_err(|source| ProjectError::io(&path, source))?;
        #[cfg(unix)]
        {
            let mut permissions = file
                .as_file()
                .metadata()
                .map_err(|source| ProjectError::io(&path, source))?
                .permissions();
            permissions.set_readonly(true);
            file.as_file()
                .set_permissions(permissions)
                .map_err(|source| ProjectError::io(&path, source))?;
        }
        Ok(Self {
            _file: Arc::new(file.into_temp_path()),
            _directory: directory,
            path,
            size,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn resolve(&self) -> Result<PathBuf, ProjectError> {
        let metadata = fs::symlink_metadata(self.path())
            .map_err(|source| ProjectError::io(self.path(), source))?;
        if !metadata.is_file() {
            return Err(ProjectError::UnsafeReference(self.path.clone()));
        }
        let canonical = self
            .path
            .canonicalize()
            .map_err(|source| ProjectError::io(self.path(), source))?;
        if canonical != self.path || metadata.len() != self.size {
            return Err(ProjectError::UnsafeReference(self.path.clone()));
        }
        Ok(canonical)
    }

    pub(crate) fn verify_against(&self, other: &Path, reference: &str) -> Result<(), ProjectError> {
        let path = self.resolve()?;
        let file = File::open(&path).map_err(|source| ProjectError::io(&path, source))?;
        verify_contents(other, file, self.size, reference)
    }
}

#[derive(Debug, Clone)]
pub(crate) enum StagedPluginState {
    File(StagedState),
    Retained(Arc<RetainedState>),
}

#[derive(Debug)]
pub(crate) struct RetainedState {
    bytes: Box<[u8]>,
    directory: Arc<tempfile::TempDir>,
    file: OnceLock<StagedState>,
}

impl StagedPluginState {
    pub(crate) fn new(
        bytes: &[u8],
        directory: Arc<tempfile::TempDir>,
        retain_bytes: bool,
    ) -> Result<Self, ProjectError> {
        if retain_bytes && bytes.len() <= 64 * 1024 {
            // Consecutive Twin edits supersede most revisions before anything needs a file.
            Ok(Self::Retained(Arc::new(RetainedState {
                bytes: bytes.into(),
                directory,
                file: OnceLock::new(),
            })))
        } else {
            StagedState::new_in(bytes, directory).map(Self::File)
        }
    }

    pub(crate) fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::File(_) => None,
            Self::Retained(state) => Some(&state.bytes),
        }
    }

    pub(crate) fn staged_file(&self) -> Result<&StagedState, ProjectError> {
        match self {
            Self::File(file) => Ok(file),
            Self::Retained(state) => {
                if let Some(file) = state.file.get() {
                    return Ok(file);
                }
                let file = StagedState::new_in(&state.bytes, Arc::clone(&state.directory))?;
                Ok(state.file.get_or_init(|| file))
            }
        }
    }

    pub(crate) fn verify_input(&self, bytes: &[u8], reference: &str) -> Result<(), ProjectError> {
        match self {
            Self::Retained(state) if state.file.get().is_none() => {
                if state.bytes.as_ref() != bytes {
                    return Err(ProjectError::PluginStateCollision(reference.to_owned()));
                }
                Ok(())
            }
            _ => verify_contents(
                &self.staged_file()?.resolve()?,
                bytes,
                bytes.len() as u64,
                reference,
            ),
        }
    }

    pub(crate) fn verify_against(&self, path: &Path, reference: &str) -> Result<(), ProjectError> {
        match self {
            Self::Retained(state) if state.file.get().is_none() => verify_contents(
                path,
                state.bytes.as_ref(),
                state.bytes.len() as u64,
                reference,
            ),
            _ => self.staged_file()?.verify_against(path, reference),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), ProjectError> {
        match self {
            Self::File(file) => file.resolve().map(drop),
            Self::Retained(state) => state
                .file
                .get()
                .map_or(Ok(()), |file| file.resolve().map(drop)),
        }
    }
}

pub(crate) fn verify_contents(
    path: &Path,
    expected: impl Read,
    size: u64,
    reference: &str,
) -> Result<(), ProjectError> {
    let io_error = |source| ProjectError::io(path, source);
    let file = File::open(path).map_err(io_error)?;
    let matched = file.metadata().map_err(io_error)?.len() == size
        && contents_match(file, expected, size).map_err(io_error)?;
    if !matched {
        return Err(ProjectError::PluginStateCollision(reference.to_owned()));
    }
    Ok(())
}

pub(super) fn contents_match(
    mut file: impl Read,
    mut expected: impl Read,
    mut size: u64,
) -> io::Result<bool> {
    let mut actual = [0; 8192];
    let mut compare = [0; 8192];
    while size > 0 {
        let length = size.min(actual.len() as u64) as usize;
        file.read_exact(&mut actual[..length])?;
        expected.read_exact(&mut compare[..length])?;
        if actual[..length] != compare[..length] {
            return Ok(false);
        }
        size -= length as u64;
    }
    Ok(file.read(&mut actual[..1])? == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_plugin_state_retries_materialization_after_io_failure() {
        let (document, reference) = crate::ProjectDocument::new()
            .stage_plugin_state(b"synthetic state", true, MAX_STATE_BYTES)
            .unwrap();
        let directory = document.state_directory.as_ref().unwrap();
        fs::remove_dir(directory.path()).unwrap();
        assert!(document.staged_plugin_state("missing").unwrap().is_none());
        assert!(document.staged_plugin_state(&reference).is_err());
        let mut entries = document.staged_plugin_states();
        assert!(entries.next().unwrap().is_err());
        assert!(entries.next().is_none());
        drop(entries);
        assert_eq!(
            document.staged_plugin_bytes(&reference),
            Some(b"synthetic state".as_slice())
        );

        fs::create_dir(directory.path()).unwrap();
        let snapshot = document.clone();
        let path = document
            .staged_plugin_state(&reference)
            .unwrap()
            .unwrap()
            .to_owned();
        assert_eq!(
            snapshot.staged_plugin_states().next().unwrap().unwrap(),
            (reference.as_str(), path.as_path())
        );
        assert_eq!(fs::read(&path).unwrap(), b"synthetic state");
        drop(document);
        assert_eq!(fs::read(path).unwrap(), b"synthetic state");
    }
}
