// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MAX_SETTINGS_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn data_directory() -> Option<PathBuf> {
    let configured = crate::DATA_DIR.lock().ok()?.clone();
    let configured = configured
        .as_deref()
        .and_then(|path| path.to_str().ok())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("NOTA_DATA_DIR").map(PathBuf::from));
    configured
        .filter(|path| !path.as_os_str().is_empty())
        .and_then(|path| std::path::absolute(path).ok())
}

pub(crate) fn read_text(directory: &Path, name: &str) -> io::Result<Option<String>> {
    let path = directory.join(name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Err(io::Error::from(io::ErrorKind::InvalidData)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if metadata.len() > MAX_SETTINGS_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let file = File::open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata()?;
        if (opened.dev(), opened.ino()) != (metadata.dev(), metadata.ino()) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
    }
    let mut text = String::new();
    file.take(MAX_SETTINGS_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_SETTINGS_BYTES || text.contains('\0') {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(Some(text))
}

pub(crate) fn atomic_text(directory: &Path, name: &str, text: &str) -> io::Result<()> {
    if text.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    fs::create_dir_all(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(text.as_bytes())?;
    staged.as_file().sync_all()?;
    staged.persist(directory.join(name))?;
    Ok(())
}
