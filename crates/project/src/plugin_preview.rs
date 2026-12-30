// SPDX-License-Identifier: AGPL-3.0-only
// Preview persistence follows Nota ProjectService.cs (ea4778c2).
// Copyright (c) 2026 Nota DAW Team and contributors.

#[cfg(not(windows))]
use std::fs;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::staged_state::{StagedState, contents_match};
use crate::{ProjectDocument, ProjectError, reference_path};

const CAPTURE_LIMIT: usize = 48 * 1024;
const LEGACY_LIMIT: usize = 4 * 1024 * 1024;

impl ProjectDocument {
    /// Retain a captured JPEG under the same bundle naming convention as plugin states.
    pub fn with_plugin_preview(&self, bytes: &[u8]) -> Result<(Self, String), ProjectError> {
        if bytes.len() > CAPTURE_LIMIT || !jpeg_envelope(bytes) {
            return Err(ProjectError::InvalidManifest(
                "plugin preview must be a JPEG of at most 48 KiB".into(),
            ));
        }
        let reference = StagedState::reference(bytes, crate::MAX_STATE_BYTES)?;
        if self.bundle.is_some() {
            let path = self.root().join(&reference);
            match open_regular(&path) {
                Ok(file) => {
                    let matches = file
                        .metadata()
                        .and_then(|metadata| {
                            Ok(metadata.len() == bytes.len() as u64
                                && contents_match(file, bytes, bytes.len() as u64)?)
                        })
                        .map_err(|error| ProjectError::io(&path, error))?;
                    if !matches {
                        return Err(ProjectError::PluginStateCollision(reference));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(ProjectError::io(&path, error)),
            }
        }
        self.stage_blob(bytes, true, reference)
    }

    /// Load an exact staged or bundle-relative JPEG within the legacy size limit.
    pub fn read_plugin_preview(&self, reference: &str) -> Option<Vec<u8>> {
        let relative = preview_path(reference)?;
        if let Some(bytes) = self.staged_plugin_bytes(reference) {
            return (bytes.len() <= LEGACY_LIMIT && jpeg_envelope(bytes)).then(|| bytes.to_vec());
        }
        let path = match self.staged_plugin_state(reference).ok()? {
            Some(path) => path.to_owned(),
            None => self.bundle.as_ref()?.path().join(relative),
        };
        let file = open_regular(&path).ok()?;
        let size = usize::try_from(file.metadata().ok()?.len()).ok()?;
        if size > LEGACY_LIMIT {
            return None;
        }
        let mut bytes = Vec::with_capacity(size);
        file.take(LEGACY_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() == size && jpeg_envelope(&bytes)).then_some(bytes)
    }
}

fn jpeg_envelope(bytes: &[u8]) -> bool {
    bytes.len() >= 5 && bytes.starts_with(&[0xff, 0xd8, 0xff]) && bytes.ends_with(&[0xff, 0xd9])
}

fn preview_path(reference: &str) -> Option<PathBuf> {
    if reference.len() > 4096
        || reference.contains(':')
        || reference
            .split(['/', '\\'])
            .any(|part| part.is_empty() || part == ".")
    {
        return None;
    }
    reference_path(reference).ok()
}

#[cfg(not(windows))]
fn open_regular(path: &Path) -> io::Result<File> {
    let unsafe_path = || io::Error::from(io::ErrorKind::InvalidInput);
    let ancestors: Vec<_> = path.ancestors().skip(1).collect();
    for parent in ancestors.into_iter().rev() {
        if !fs::symlink_metadata(parent)?.is_dir() {
            return Err(unsafe_path());
        }
    }
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(unsafe_path());
    }
    let file = open_checked(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(unsafe_path());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(unsafe_path());
        }
    }
    Ok(file)
}

#[cfg(target_os = "macos")]
use crate::paths::open_sidecar as open_checked;

#[cfg(target_os = "linux")]
fn open_checked(path: &Path) -> io::Result<File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    // O_PATH opens an inode without opening its data, even if it became a device or FIFO.
    let handle = File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)?;
    let bound = PathBuf::from("/proc/self/fd").join(handle.as_raw_fd().to_string());
    let metadata = handle.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || fs::read_link(&bound)? != path {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    File::open(bound)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn open_checked(_path: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
fn open_regular(path: &Path) -> io::Result<File> {
    let file = crate::paths::open_sidecar(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}
