// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::{self, File, Metadata},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    bytes: u64,
    modified: SystemTime,
    #[cfg(unix)]
    node: (u64, u64),
    #[cfg(not(unix))]
    created: SystemTime,
}

impl Identity {
    fn read(file: Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if !file.is_file() {
            return None;
        }
        Some(Self {
            bytes: file.len(),
            modified: file.modified().ok()?,
            #[cfg(unix)]
            node: (file.dev(), file.ino()),
            #[cfg(not(unix))]
            created: file.created().ok()?,
        })
    }
}

/// A host-imported SoundFont. Never serialized or used to resolve ordinary audio.
#[derive(Clone, Debug)]
pub struct ImportedSoundFont {
    spelling: PathBuf,
    path: PathBuf,
    identity: Identity,
}

impl ImportedSoundFont {
    pub fn capture(spelling: PathBuf, file: &File) -> Option<Self> {
        let path = spelling.canonicalize().ok()?;
        let identity = Identity::read(file.metadata().ok()?)?;
        (Identity::read(fs::metadata(&path).ok()?)? == identity).then_some(Self {
            spelling,
            path,
            identity,
        })
    }

    pub fn spelling(&self) -> &Path {
        &self.spelling
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn matches(&self, name: &Path) -> bool {
        name.is_absolute()
            && (self.spelling.as_os_str() == name.as_os_str()
                || self.path.as_os_str() == name.as_os_str())
    }

    pub fn reopen(&self, name: &Path) -> Option<File> {
        if !self.matches(name)
            || name.canonicalize().ok()? != self.path
            || !fs::symlink_metadata(&self.path).ok()?.is_file()
        {
            return None;
        }
        let file = File::open(&self.path).ok()?;
        (Identity::read(file.metadata().ok()?)? == self.identity).then_some(file)
    }
}
