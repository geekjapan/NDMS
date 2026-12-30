// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
use std::fs::OpenOptions;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

pub(crate) use ndms_project::LockedFile;
use ndms_storage::private;
use tempfile::TempDir;

use crate::HistoryError;

pub(crate) fn io_at(path: &Path, source: io::Error) -> HistoryError {
    HistoryError::Io {
        path: path.to_owned(),
        source,
    }
}

pub(crate) fn real_dir(path: &Path) -> Result<PathBuf, HistoryError> {
    let metadata = fs::symlink_metadata(path).map_err(|e| io_at(path, e))?;
    if !metadata.is_dir() {
        return Err(HistoryError::UnsafePath(path.to_owned()));
    }
    path.canonicalize().map_err(|e| io_at(path, e))
}

pub(crate) fn checked_metadata(
    root: &Path,
    relative: &Path,
) -> Result<Option<Metadata>, HistoryError> {
    let mut path = root.to_owned();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(HistoryError::UnsafePath(root.join(relative)));
        };
        path.push(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_at(&path, error)),
        };
        if components.peek().is_none() && (metadata.is_file() || metadata.is_dir()) {
            return Ok(Some(metadata));
        }
        if !metadata.is_dir() {
            return Err(HistoryError::UnsafePath(path));
        }
    }
    Err(HistoryError::UnsafePath(path))
}

pub(crate) fn file_if_present(root: &Path, relative: &Path) -> Result<Option<File>, HistoryError> {
    let path = root.join(relative);
    match checked_metadata(root, relative)? {
        None => return Ok(None),
        Some(metadata) if metadata.is_file() => {}
        _ => return Err(HistoryError::UnsafePath(path)),
    }
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        use rustix::fs::{Mode, OFlags, openat};
        let mut directory = File::open(root).map_err(|e| io_at(root, e))?;
        let mut components = relative.components().peekable();
        while let Some(Component::Normal(component)) = components.next() {
            let mut flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            flags |= if components.peek().is_some() {
                OFlags::DIRECTORY
            } else {
                OFlags::NONBLOCK
            };
            directory = openat(&directory, component, flags, Mode::empty())
                .map(File::from)
                .map_err(|e| io_at(&path, e.into()))?;
        }
        if !directory.metadata().map_err(|e| io_at(&path, e))?.is_file() {
            return Err(HistoryError::UnsafePath(path));
        }
        Ok(Some(directory))
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    File::open(&path).map(Some).map_err(|e| io_at(&path, e))
}

pub(crate) fn read_bounded(
    reader: impl Read,
    path: &Path,
    max: u64,
) -> Result<Vec<u8>, HistoryError> {
    let mut bytes = Vec::new();
    reader
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_at(path, e))?;
    if bytes.len() as u64 > max {
        return Err(HistoryError::SizeLimit(path.to_owned()));
    }
    Ok(bytes)
}

pub(crate) fn required_file(root: &Path, relative: &Path) -> Result<File, HistoryError> {
    file_if_present(root, relative)?.ok_or_else(|| {
        io_at(
            &root.join(relative),
            io::Error::from(io::ErrorKind::NotFound),
        )
    })
}

pub(crate) fn ensure_private_tree(path: &Path) -> Result<(), HistoryError> {
    match private::create_dir(path) {
        Ok(()) => private::verify_directory(path).map_err(|error| io_at(path, error)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => real_dir(path).map(|_| ()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .ok_or_else(|| io_at(path, error))?;
            ensure_private_tree(parent)?;
            match private::create_dir(path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    real_dir(path).map(|_| ())
                }
                Ok(()) => private::verify_directory(path).map_err(|error| io_at(path, error)),
                Err(error) => Err(io_at(path, error)),
            }
        }
        Err(error) => Err(io_at(path, error)),
    }
}

pub(crate) fn create_dir(root: &Path, relative: &Path) -> Result<(), HistoryError> {
    let dir = root.join(relative);
    match checked_metadata(root, relative)? {
        Some(metadata) if metadata.is_dir() => return Ok(()),
        Some(_) => return Err(HistoryError::UnsafePath(dir)),
        None => {}
    }
    match private::create_dir(&dir) {
        Ok(()) => sync_dir(dir.parent().expect("directory has parent")),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => real_dir(&dir).map(|_| ()),
        Err(e) => Err(io_at(&dir, e)),
    }
}

pub(crate) fn sync_dir(path: &Path) -> Result<(), HistoryError> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(|e| io_at(path, e))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        // NTFS writes its own log in order. Other disks may refuse to flush a folder.
        let _ = OpenOptions::new()
            .write(true)
            .custom_flags(BACKUP_SEMANTICS)
            .open(path)
            .and_then(|dir| dir.sync_all());
    }
    #[cfg(not(any(unix, windows)))]
    let _ = path;
    Ok(())
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), HistoryError> {
    let parent = path.parent().expect("destination has parent");
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| io_at(parent, e))?;
    private::verify(temp.as_file()).map_err(|e| io_at(temp.path(), e))?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|e| io_at(path, e))?;
    temp.persist(path).map_err(|e| io_at(path, e.error))?;
    sync_dir(parent)
}

pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), HistoryError> {
    let mut file = private::create_file(path).map_err(|e| io_at(path, e))?;
    file.write_all(bytes)
        .and_then(|()| ndms_storage::sync_staged_entry(&file))
        .map_err(|e| io_at(path, e))
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
pub(crate) fn open_directory(path: &Path) -> Result<File, HistoryError> {
    use rustix::fs::{Mode, OFlags, open};
    open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(|e| io_at(path, e.into()))
}

#[cfg(windows)]
pub(crate) fn open_directory(path: &Path) -> Result<File, HistoryError> {
    let directory =
        ndms_project::windows_files::open_attributes(path).map_err(|e| io_at(path, e))?;
    if !directory.metadata().map_err(|e| io_at(path, e))?.is_dir() {
        return Err(HistoryError::UnsafePath(path.to_owned()));
    }
    Ok(directory)
}

/// What tells an opened entry from every other one on its disk.
#[cfg(any(target_os = "linux", target_vendor = "apple", windows))]
pub(crate) fn identity(file: &File, path: &Path) -> Result<(u64, u64), HistoryError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().map_err(|e| io_at(path, e))?;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(windows)]
    ndms_project::windows_files::file_identity(file).map_err(|e| io_at(path, e))
}

/// The identity of the folder at `path` now.
#[cfg(any(target_os = "linux", target_vendor = "apple", windows))]
pub(crate) fn directory_identity(path: &Path) -> Result<(u64, u64), HistoryError> {
    identity(&open_directory(path)?, path)
}

#[cfg(any(target_os = "linux", target_vendor = "apple", windows))]
pub(crate) fn verify_opened(file: &File, path: &Path) -> Result<(), HistoryError> {
    #[cfg(unix)]
    let current = {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(path).map(|metadata| (metadata.dev(), metadata.ino()))
    };
    #[cfg(windows)]
    let current = ndms_project::windows_files::open_attributes(path)
        .and_then(|file| ndms_project::windows_files::file_identity(&file));
    match current {
        Ok(current) if current == identity(file, path)? => Ok(()),
        Ok(_) => Err(HistoryError::Changed(path.to_owned())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Err(HistoryError::Changed(path.to_owned()))
        }
        Err(e) => Err(io_at(path, e)),
    }
}

/// A folder that one operation works in. Windows cannot lock a folder, so there the record of a
/// save and the lock of the version index keep two writers apart.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) type HeldDirectory = LockedFile;
#[cfg(windows)]
pub(crate) type HeldDirectory = File;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn lock_directory(path: &Path) -> Result<HeldDirectory, HistoryError> {
    let directory = try_lock(open_directory(path)?, path)?;
    verify_opened(&directory, path)?;
    Ok(directory)
}

#[cfg(windows)]
pub(crate) fn lock_directory(path: &Path) -> Result<HeldDirectory, HistoryError> {
    open_directory(path)
}

/// Move an entry to a name that nothing uses, on the same disk.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn move_new(from: &Path, to: &Path) -> Result<(), HistoryError> {
    let split = |path: &'_ Path| -> Result<(File, PathBuf), HistoryError> {
        let unsafe_path = || HistoryError::UnsafePath(path.to_owned());
        let parent = path.parent().ok_or_else(unsafe_path)?;
        let name = path.file_name().ok_or_else(unsafe_path)?;
        Ok((open_directory(parent)?, name.into()))
    };
    let (from_dir, name) = split(from)?;
    let (to_dir, new_name) = split(to)?;
    ndms_storage::rename_new(&from_dir, &name, &to_dir, &new_name).map_err(|e| io_at(to, e))
}

/// Windows refuses to move a folder while any file in it is open. Virus scanners and the search
/// index open files for a moment, so a refusal counts only after a while.
#[cfg(windows)]
pub(crate) fn move_new(from: &Path, to: &Path) -> Result<(), HistoryError> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    let started = std::time::Instant::now();
    loop {
        match ndms_storage::publish_new_bundle_on_windows(from, to) {
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(ACCESS_DENIED | SHARING_VIOLATION)
                ) =>
            {
                if started.elapsed() > std::time::Duration::from_secs(3) {
                    return Err(HistoryError::InUse(from.to_owned()));
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            result => return result.map_err(|e| io_at(to, e)),
        }
    }
}

pub(crate) fn try_lock_shared(file: File) -> Result<LockedFile, std::fs::TryLockError> {
    LockedFile::try_shared(file)
}

pub(crate) fn try_lock(file: File, path: &Path) -> Result<LockedFile, HistoryError> {
    LockedFile::try_exclusive(file).map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => HistoryError::Busy(path.to_owned()),
        std::fs::TryLockError::Error(error) => io_at(path, error),
    })
}

pub(crate) fn lock_file(root: &Path, name: &str) -> Result<LockedFile, HistoryError> {
    let relative = Path::new(name);
    let path = root.join(relative);
    if let Some(metadata) = checked_metadata(root, relative)?
        && !metadata.is_file()
    {
        return Err(HistoryError::UnsafePath(path));
    }
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    let file = {
        use rustix::fs::{CWD, Mode, OFlags, openat};
        let flags =
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        openat(CWD, &path, flags, Mode::RUSR | Mode::WUSR)
            .map(File::from)
            .map_err(|e| io_at(&path, e.into()))?
    };
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| io_at(&path, e))?;
    if !file.metadata().map_err(|e| io_at(&path, e))?.is_file() {
        return Err(HistoryError::UnsafePath(path));
    }
    try_lock(file, &path)
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum DestinationMode {
    New,
    VersionCopy,
}

pub(crate) struct Destination {
    pub path: PathBuf,
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    empty: Option<File>,
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    parent: File,
}

pub(crate) fn destination_stage(
    destination: &Path,
    source: &Path,
    mode: DestinationMode,
) -> Result<(Destination, TempDir), HistoryError> {
    if !destination
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("nota"))
        || destination
            .components()
            .any(|part| part == Component::ParentDir)
    {
        return Err(HistoryError::UnsafePath(destination.to_owned()));
    }
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let resolved = real_dir(parent)?;
    if mode == DestinationMode::VersionCopy {
        for ancestor in parent.ancestors().filter(|p| !p.as_os_str().is_empty()) {
            #[cfg(target_os = "macos")]
            if matches!(ancestor.to_str(), Some("/var" | "/tmp"))
                && ancestor.canonicalize().ok()
                    == ancestor
                        .file_name()
                        .map(|name| Path::new("/private").join(name))
            {
                continue;
            }
            if !fs::symlink_metadata(ancestor)
                .map_err(|e| io_at(ancestor, e))?
                .is_dir()
            {
                return Err(HistoryError::UnsafePath(ancestor.into()));
            }
        }
    }
    let parent = resolved;
    let name = destination
        .file_name()
        .ok_or_else(|| HistoryError::UnsafePath(destination.to_owned()))?;
    let publish_path = parent.join(name);
    if !source.as_os_str().is_empty() && publish_path.starts_with(source) {
        return Err(HistoryError::UnsafePath(publish_path));
    }
    let existing = checked_metadata(&parent, Path::new(name))?;
    if let Some(metadata) = &existing
        && (mode != DestinationMode::VersionCopy
            || !cfg!(any(target_os = "linux", target_vendor = "apple"))
            || !metadata.is_dir())
    {
        return Err(io_at(destination, io::ErrorKind::AlreadyExists.into()));
    }
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    let directory = open_directory(&parent)?;
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    let empty = if existing.is_some() {
        let folder = open_directory(&publish_path)?;
        if fs::read_dir(&publish_path)
            .and_then(|mut entries| entries.next().transpose())
            .map_err(|error| io_at(destination, error))?
            .is_some()
        {
            return Err(io_at(destination, io::ErrorKind::AlreadyExists.into()));
        }
        check_writable(&folder, &publish_path)?;
        Some(folder)
    } else {
        None
    };
    let stage = private::tempdir_in(tempfile::Builder::new().prefix(".ndms-history-"), &parent)
        .map_err(|e| io_at(&parent, e))?;
    let target = Destination {
        path: publish_path,
        #[cfg(any(target_os = "linux", target_vendor = "apple"))]
        empty,
        #[cfg(any(target_os = "linux", target_vendor = "apple"))]
        parent: directory,
    };
    Ok((target, stage))
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn check_writable(folder: &File, path: &Path) -> Result<(), HistoryError> {
    use rustix::fs::{Access, AtFlags, accessat};
    if folder
        .metadata()
        .map_err(|e| io_at(path, e))?
        .permissions()
        .readonly()
    {
        return Err(io_at(path, io::ErrorKind::PermissionDenied.into()));
    }
    accessat(
        folder,
        ".",
        Access::WRITE_OK | Access::EXEC_OK,
        AtFlags::empty(),
    )
    .map_err(|error| io_at(path, error.into()))
}

pub(crate) fn publish_bundle(stage: &Path, target: &Destination) -> Result<(), HistoryError> {
    let destination = &target.path;
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        use rustix::fs::renameat;

        let parent = destination.parent().expect("destination has parent");
        verify_opened(&target.parent, parent)?;
        let name = destination.file_name().expect("destination has name");
        let stage = stage
            .strip_prefix(parent)
            .expect("stage in destination parent");
        if let Some(empty) = &target.empty {
            check_writable(empty, destination)?;
            verify_opened(empty, destination)?;
            // A directory rename atomically rejects files, links and newly occupied folders.
            renameat(&target.parent, stage, &target.parent, name).map_err(io::Error::from)
        } else {
            ndms_storage::rename_new(&target.parent, stage, &target.parent, Path::new(name))
        }
        .map_err(|e| io_at(destination, e))?;
    }
    #[cfg(windows)]
    ndms_storage::publish_new_bundle_on_windows(stage, destination)
        .map_err(|e| io_at(destination, e))?;
    #[cfg(not(any(target_os = "linux", target_vendor = "apple", windows)))]
    return Err(io_at(
        destination,
        io::Error::from(io::ErrorKind::Unsupported),
    ));
    sync_dir(destination.parent().expect("destination has parent"))
}

pub(crate) fn sync_staged_dir(path: &Path) -> Result<(), HistoryError> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|directory| ndms_storage::sync_staged_entry(&directory))
        .map_err(|e| io_at(path, e))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn copy_file(
    mut source: File,
    mut target: File,
    metadata: &Metadata,
    from: &Path,
    to: &Path,
) -> Result<(), HistoryError> {
    if !metadata.is_file() {
        return Err(HistoryError::UnsafePath(from.to_owned()));
    }
    let written = io::copy(&mut source, &mut target).map_err(|e| io_at(to, e))?;
    let current = source.metadata().map_err(|e| io_at(from, e))?;
    if written != metadata.len()
        || written != current.len()
        || current.modified().ok() != metadata.modified().ok()
    {
        return Err(HistoryError::Changed(from.to_owned()));
    }
    ndms_storage::sync_staged_entry(&target).map_err(|e| io_at(to, e))
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
pub(crate) fn copy_tree(root: &Path, name: &Path, to: &Path) -> Result<(), HistoryError> {
    use rustix::fs::{CWD, Mode, OFlags, openat};

    let directory = openat(
        CWD,
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(|e| io_at(root, e.into()))?;
    let target_parent = to.parent().expect("copy destination has a parent");
    let target = openat(
        CWD,
        target_parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(|e| io_at(target_parent, e.into()))?;
    copy_entry(&directory, &target, root, name, to, 0)
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn copy_entry(
    parent: &File,
    target_parent: &File,
    directory: &Path,
    name: &Path,
    to: &Path,
    depth: usize,
) -> Result<(), HistoryError> {
    use rustix::fs::{Dir, Mode, OFlags, mkdirat, openat};
    use std::os::unix::ffi::OsStrExt;

    let from = directory.join(name);
    if depth == 64 {
        return Err(HistoryError::SizeLimit(from));
    }
    if depth == 1 && directory.ends_with(".history") && name == Path::new("versions.json") {
        return Ok(());
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let source = openat(parent, name, flags, Mode::empty())
        .map(File::from)
        .map_err(|err| {
            if err == rustix::io::Errno::LOOP {
                HistoryError::UnsafePath(from.clone())
            } else {
                io_at(&from, err.into())
            }
        })?;
    let metadata = source.metadata().map_err(|e| io_at(&from, e))?;
    let destination_name = to.file_name().expect("copy destination has a name");
    if metadata.is_file() {
        let target = openat(
            target_parent,
            destination_name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map(File::from)
        .map_err(|e| io_at(to, e.into()))?;
        return copy_file(source, target, &metadata, &from, to);
    }
    if !metadata.is_dir() {
        return Err(HistoryError::UnsafePath(from));
    }
    mkdirat(target_parent, destination_name, Mode::from_raw_mode(0o700))
        .map_err(|e| io_at(to, e.into()))?;
    let target = openat(
        target_parent,
        destination_name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(|e| io_at(to, e.into()))?;
    let mut entries = Dir::read_from(&source).map_err(|e| io_at(&from, e.into()))?;
    if depth == 1 && directory.ends_with(".history") && name == Path::new("objects") {
        let names: Vec<_> = entries
            .filter_map(|entry| match entry {
                Ok(entry) if matches!(entry.file_name().to_bytes(), b"." | b"..") => None,
                Ok(entry) => Some(Ok(std::ffi::OsStr::from_bytes(
                    entry.file_name().to_bytes(),
                )
                .to_owned())),
                Err(error) => Some(Err(io_at(&from, error.into()))),
            })
            .collect::<Result<_, _>>()?;
        let copy = |names: &[std::ffi::OsString]| {
            for name in names {
                let name = Path::new(name);
                copy_entry(&source, &target, &from, name, &to.join(name), depth + 1)?;
            }
            Ok::<_, HistoryError>(())
        };
        if names.len() >= 16 {
            let batch_size = names.len().div_ceil(4).max(8);
            let (current, remaining) = names.split_at(batch_size);
            std::thread::scope(|scope| {
                let mut workers = Vec::new();
                let mut result = Ok(());
                for batch in remaining.chunks(batch_size) {
                    match std::thread::Builder::new().spawn_scoped(scope, || copy(batch)) {
                        Ok(worker) => workers.push(worker),
                        Err(_) => result = result.and(copy(batch)),
                    }
                }
                result = result.and(copy(current));
                for worker in workers {
                    let copied = worker.join().unwrap_or_else(|_| {
                        Err(io_at(
                            &from,
                            io::Error::other("history object copy panicked"),
                        ))
                    });
                    result = result.and(copied);
                }
                result
            })?;
        } else {
            copy(&names)?;
        }
    } else {
        for entry in &mut entries {
            let entry = entry.map_err(|e| io_at(&from, e.into()))?;
            let name = entry.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            let name = Path::new(std::ffi::OsStr::from_bytes(name));
            copy_entry(&source, &target, &from, name, &to.join(name), depth + 1)?;
        }
    }
    let after = source.metadata().map_err(|e| io_at(&from, e))?;
    if after.modified().ok() != metadata.modified().ok() {
        return Err(HistoryError::Changed(from));
    }
    if !(depth == 0 && name == Path::new(".history")) {
        ndms_storage::sync_staged_entry(&target).map_err(|e| io_at(to, e))?;
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
pub(crate) fn copy_tree(root: &Path, relative: &Path, to: &Path) -> Result<(), HistoryError> {
    copy_tree_at(root, relative, to, 0)
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
fn copy_tree_at(root: &Path, relative: &Path, to: &Path, depth: usize) -> Result<(), HistoryError> {
    let source = root.join(relative);
    if depth == 64 {
        return Err(HistoryError::SizeLimit(source));
    }
    if relative == Path::new(".history").join("versions.json") {
        return Ok(());
    }
    let metadata = checked_metadata(root, relative)?
        .ok_or_else(|| io_at(&source, io::Error::from(io::ErrorKind::NotFound)))?;
    if metadata.is_file() {
        let input = required_file(root, relative)?;
        let metadata = input.metadata().map_err(|e| io_at(&source, e))?;
        let target = private::create_file(to).map_err(|e| io_at(to, e))?;
        return copy_file(input, target, &metadata, &source, to);
    }
    private::create_dir(to).map_err(|e| io_at(to, e))?;
    for entry in fs::read_dir(&source).map_err(|e| io_at(&source, e))? {
        let name = entry.map_err(|e| io_at(&source, e))?.file_name();
        copy_tree_at(root, &relative.join(&name), &to.join(name), depth + 1)?;
    }
    if relative != Path::new(".history") {
        sync_staged_dir(to)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn releasing_a_history_lock_does_not_wait_for_an_inherited_descriptor() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let writer = lock_file(root, "busy").unwrap();
        let inherited = writer.try_clone().unwrap();
        assert!(matches!(
            lock_file(root, "busy"),
            Err(HistoryError::Busy(_))
        ));
        drop(writer);
        let _next = lock_file(root, "busy").unwrap();
        drop(inherited);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn publication_refuses_an_occupied_or_replaced_empty_directory() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("empty.nota");
        fs::create_dir(&path).unwrap();
        let (target, stage) =
            destination_stage(&path, Path::new(""), DestinationMode::VersionCopy).unwrap();
        let bundle = stage.path().join("project.nota");
        fs::create_dir(&bundle).unwrap();
        fs::write(bundle.join("project.json"), b"prepared").unwrap();
        fs::write(path.join(".keep"), b"occupied").unwrap();
        assert!(publish_bundle(&bundle, &target).is_err());
        assert_eq!(fs::read(path.join(".keep")).unwrap(), b"occupied");
        let moved = temp.path().join("moved");
        fs::rename(&path, &moved).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(matches!(
            publish_bundle(&bundle, &target),
            Err(HistoryError::Changed(_))
        ));
        assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
        fs::remove_dir(&path).unwrap();
        std::os::unix::fs::symlink(&moved, &path).unwrap();
        assert!(publish_bundle(&bundle, &target).is_err());
        assert!(path.is_symlink());
        assert_eq!(fs::read(moved.join(".keep")).unwrap(), b"occupied");
        assert_eq!(fs::read(bundle.join("project.json")).unwrap(), b"prepared");
    }

    #[test]
    fn publication_never_replaces_a_destination_created_during_staging() {
        let temp = tempfile::tempdir().unwrap();
        for original in [None, Some(b"existing file")] {
            let destination = temp
                .path()
                .join(format!("existing-{}.nota", original.is_some()));
            let (target, stage) =
                destination_stage(&destination, Path::new(""), DestinationMode::VersionCopy)
                    .unwrap();
            let destination = target.path.clone();
            let bundle = stage.path().join("project.nota");
            fs::create_dir(&bundle).unwrap();
            fs::write(bundle.join("project.json"), b"staged manifest").unwrap();
            match original {
                Some(contents) => fs::write(&destination, contents).unwrap(),
                None => fs::create_dir(&destination).unwrap(),
            }
            assert!(matches!(
                publish_bundle(&bundle, &target),
                Err(HistoryError::Io { path, source })
                    if path == destination && source.kind() == io::ErrorKind::AlreadyExists
            ));
            match original {
                Some(contents) => assert_eq!(fs::read(&destination).unwrap(), contents),
                None => assert_eq!(fs::read_dir(&destination).unwrap().count(), 0),
            }
            assert_eq!(
                fs::read(bundle.join("project.json")).unwrap(),
                b"staged manifest"
            );
        }
    }
}
