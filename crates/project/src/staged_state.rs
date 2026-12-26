// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Blob naming follows Nota's BundleContent.cs (ea4778c2).

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::ProjectError;

const MAX_STATE_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct StagedState {
    _file: Arc<tempfile::TempPath>,
    _directory: Arc<tempfile::TempDir>,
    path: PathBuf,
    size: u64,
    pub(crate) bytes: Option<Arc<[u8]>>,
}

impl StagedState {
    pub(crate) fn reference(bytes: &[u8]) -> Result<String, ProjectError> {
        if !(1..=MAX_STATE_BYTES).contains(&bytes.len()) {
            return Err(ProjectError::PluginStateSize {
                size: bytes.len(),
                maximum: MAX_STATE_BYTES,
            });
        }
        let hash = format!("{:x}", Sha256::digest(bytes));
        Ok(format!("plugin-states/{}.bin", &hash[..32]))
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
        let mut file = tempfile::NamedTempFile::new_in(directory.path())
            .map_err(|source| ProjectError::io(directory.path(), source))?;
        let path = file
            .path()
            .canonicalize()
            .map_err(|source| ProjectError::io(file.path(), source))?;
        file.write_all(bytes)
            .map_err(|source| ProjectError::io(&path, source))?;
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
            size: bytes.len() as u64,
            bytes: None,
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

pub(crate) fn verify_contents(
    path: &Path,
    expected: impl Read,
    size: u64,
    reference: &str,
) -> Result<(), ProjectError> {
    let matched =
        contents_match(path, expected, size).map_err(|source| ProjectError::io(path, source))?;
    if !matched {
        return Err(ProjectError::PluginStateCollision(reference.to_owned()));
    }
    Ok(())
}

fn contents_match(path: &Path, mut expected: impl Read, mut size: u64) -> io::Result<bool> {
    let mut file = File::open(path)?;
    if file.metadata()?.len() != size {
        return Ok(false);
    }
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
