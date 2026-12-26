// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{File, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};

use rustix::fs::{self, AtFlags, Mode, OFlags};

use super::{HistoryError, MAX_INDEX, io};

const NAME: &str = "versions.json";
const DIRECTORY: OFlags = OFlags::DIRECTORY
    .union(OFlags::RDONLY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE: OFlags = OFlags::NOFOLLOW
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

pub(super) struct Index {
    dir: File,
    path: PathBuf,
    _lock: File,
}

impl Index {
    pub(super) fn open(root: &Path) -> Result<Self, HistoryError> {
        let path = root.join(".history").join(NAME);
        let root = fs::open(root, DIRECTORY, Mode::empty())
            .map_err(|error| io::io_at(&path, error.into()))?;
        let dir = fs::openat(&root, ".history", DIRECTORY, Mode::empty())
            .map(File::from)
            .map_err(|error| io::io_at(&path, error.into()))?;
        let lock_path = path.with_file_name(".ndms-lock");
        let lock = fs::openat(
            &dir,
            ".ndms-lock",
            FILE | OFlags::RDWR | OFlags::CREATE,
            Mode::RUSR | Mode::WUSR,
        )
        .map(File::from)
        .map_err(|error| io::io_at(&lock_path, error.into()))?;
        regular_single_link(&lock, &lock_path)?;
        lock.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => HistoryError::Busy(lock_path.clone()),
            TryLockError::Error(error) => io::io_at(&lock_path, error),
        })?;
        Ok(Self {
            dir,
            path,
            _lock: lock,
        })
    }

    pub(super) fn read(&self) -> Result<Vec<u8>, HistoryError> {
        let file = fs::openat(&self.dir, NAME, FILE | OFlags::RDONLY, Mode::empty())
            .map(File::from)
            .map_err(|error| io::io_at(&self.path, error.into()))?;
        regular_single_link(&file, &self.path)?;
        io::read_bounded(file, &self.path, MAX_INDEX)
    }

    pub(super) fn publish(&self, previous: &[u8], bytes: &[u8]) -> Result<(), HistoryError> {
        let instant = chrono::Utc::now()
            .timestamp_nanos_opt()
            .ok_or_else(|| HistoryError::Changed(self.path.clone()))?;
        let temporary = format!("annotation-{}-{instant}.tmp", std::process::id());
        let path = self.path.with_file_name(&temporary);
        let mut file = fs::openat(
            &self.dir,
            temporary.as_str(),
            FILE | OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY,
            Mode::RUSR | Mode::WUSR,
        )
        .map(File::from)
        .map_err(|error| io::io_at(&path, error.into()))?;
        let result = (|| {
            ndms_storage::private::verify(&file).map_err(|error| io::io_at(&path, error))?;
            file.write_all(bytes)
                .and_then(|()| file.sync_all())
                .map_err(|error| io::io_at(&path, error))?;
            if self.read()? != previous {
                return Err(HistoryError::Changed(self.path.clone()));
            }
            fs::renameat(&self.dir, temporary.as_str(), &self.dir, NAME)
                .map_err(|error| io::io_at(&self.path, error.into()))?;
            self.dir
                .sync_all()
                .map_err(|error| io::io_at(&self.path, error))
        })();
        if result.is_err() {
            let _ = fs::unlinkat(&self.dir, temporary.as_str(), AtFlags::empty());
        }
        result
    }
}

fn regular_single_link(file: &File, path: &Path) -> Result<(), HistoryError> {
    use std::os::unix::fs::MetadataExt;
    let info = file.metadata().map_err(|error| io::io_at(path, error))?;
    if !info.is_file() || info.nlink() != 1 {
        return Err(HistoryError::UnsafePath(path.to_owned()));
    }
    Ok(())
}
