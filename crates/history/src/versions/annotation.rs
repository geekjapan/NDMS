// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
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

pub(super) struct Index<'a> {
    root: &'a Path,
    bundle: &'a File,
    dir: File,
    path: PathBuf,
    lock: Option<File>,
}

impl<'a> Index<'a> {
    pub(super) fn open(
        root: &'a Path,
        bundle: &'a File,
        create_lock: bool,
    ) -> Result<Self, HistoryError> {
        let path = root.join(".history").join(NAME);
        let dir = fs::openat(bundle, ".history", DIRECTORY, Mode::empty())
            .map(File::from)
            .map_err(|error| io::io_at(&path, error.into()))?;
        io::verify_opened(bundle, root)?;
        io::verify_opened(&dir, &root.join(".history"))?;
        let lock_path = path.with_file_name(".ndms-lock");
        let mut flags = FILE | OFlags::RDWR;
        if create_lock {
            flags |= OFlags::CREATE;
        }
        let lock = match fs::openat(&dir, ".ndms-lock", flags, Mode::RUSR | Mode::WUSR) {
            Ok(lock) => {
                let lock = File::from(lock);
                regular_single_link(&lock, &lock_path)?;
                io::try_lock(&lock, &lock_path)?;
                Some(lock)
            }
            Err(rustix::io::Errno::NOENT) if !create_lock => None,
            Err(error) => return Err(io::io_at(&lock_path, error.into())),
        };
        let index = Self {
            root,
            bundle,
            dir,
            path,
            lock,
        };
        index.verify()?;
        Ok(index)
    }

    pub(super) fn verify(&self) -> Result<(), HistoryError> {
        io::verify_opened(self.bundle, self.root)?;
        io::verify_opened(&self.dir, &self.root.join(".history"))?;
        let path = self.path.with_file_name(".ndms-lock");
        if let Some(lock) = &self.lock {
            regular_single_link(lock, &path)?;
            io::verify_opened(lock, &path)?;
        } else if io::checked_metadata(self.root, Path::new(".history/.ndms-lock"))?.is_some() {
            return Err(HistoryError::Changed(path));
        }
        Ok(())
    }

    pub(super) fn read(&self) -> Result<Option<Vec<u8>>, HistoryError> {
        let file = match fs::openat(&self.dir, NAME, FILE | OFlags::RDONLY, Mode::empty()) {
            Ok(file) => File::from(file),
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(error) => return Err(io::io_at(&self.path, error.into())),
        };
        regular_single_link(&file, &self.path)?;
        let bytes = io::read_bounded(&file, &self.path, MAX_INDEX)?;
        io::verify_opened(&file, &self.path)?;
        Ok(Some(bytes))
    }

    pub(super) fn publish(
        &self,
        previous: Option<&[u8]>,
        bytes: &[u8],
    ) -> Result<(), HistoryError> {
        self.verify()?;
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
            if self.read()?.as_deref() != previous {
                return Err(HistoryError::Changed(self.path.clone()));
            }
            self.verify()?;
            io::verify_opened(&file, &path)?;
            fs::renameat(&self.dir, temporary.as_str(), &self.dir, NAME)
                .map_err(|error| io::io_at(&self.path, error.into()))?;
            self.dir
                .sync_all()
                .map_err(|error| io::io_at(&self.path, error))?;
            io::verify_opened(&file, &self.path)?;
            self.verify()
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
