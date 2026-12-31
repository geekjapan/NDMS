// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(not(unix))]
use std::fs::OpenOptions;
use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use tempfile::{Builder, NamedTempFile, TempDir};

use crate::{SaveError, private};

const MANIFEST: &str = "project.json";

pub(crate) struct Destination {
    path: PathBuf,
    parent: PathBuf,
    directory: File,
}

impl Destination {
    pub(crate) fn open(path: &Path, source: &Path) -> Result<Self, SaveError> {
        validate_bundle_path(path)?;
        let absolute = absolute_without_traversal(path)?;
        let parent = absolute.parent().expect("bundle has a parent");
        let (parent, directory) = open_directory_path(parent)?;
        let path = parent.join(absolute.file_name().expect("bundle has a name"));
        match fs::symlink_metadata(&path) {
            Ok(_) => return Err(SaveError::DestinationExists(path)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(SaveError::io(&path, error)),
        }
        if !source.as_os_str().is_empty() {
            validate_bundle_path(source)?;
            let (source, source_directory) = open_directory_path(source)?;
            if path.starts_with(&source) || source.starts_with(&path) {
                return Err(SaveError::Overlap(path));
            }
            #[cfg(unix)]
            {
                let info = source_directory
                    .metadata()
                    .map_err(|error| SaveError::io(&source, error))?;
                for ancestor in parent.ancestors() {
                    if same_file(
                        &info,
                        &fs::metadata(ancestor).map_err(|error| SaveError::io(ancestor, error))?,
                    ) {
                        return Err(SaveError::Overlap(path));
                    }
                }
            }
            #[cfg(not(unix))]
            drop(source_directory);
        }
        Ok(Self {
            path,
            parent,
            directory,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn sync(&self) -> Result<(), SaveError> {
        sync_directory(&self.directory).map_err(|error| SaveError::io(&self.parent, error))
    }
}

pub(crate) struct Stage<'a> {
    temporary: TempDir,
    #[cfg(unix)]
    directory: File,
    sync_file: &'a dyn Fn(&File) -> io::Result<()>,
}

impl<'a> Stage<'a> {
    pub(crate) fn new(
        destination: &Destination,
        sync_file: &'a dyn Fn(&File) -> io::Result<()>,
    ) -> Result<Self, SaveError> {
        let temporary = private::tempdir_in(
            Builder::new().prefix(".ndms-save-").suffix(".nota"),
            &destination.parent,
        )
        .map_err(|error| SaveError::io(&destination.parent, error))?;
        #[cfg(unix)]
        let directory = open_staged_directory(destination, temporary.path())?;
        Ok(Self {
            temporary,
            #[cfg(unix)]
            directory,
            sync_file,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        self.temporary.path()
    }

    pub(crate) fn copy_bundle(&self, root: &Path) -> Result<(), SaveError> {
        let (root, directory) = open_directory_path(root)?;
        self.copy_directory(&directory, &root, self.path())
    }

    #[cfg(unix)]
    fn copy_directory(
        &self,
        directory: &File,
        source: &Path,
        target: &Path,
    ) -> Result<(), SaveError> {
        use rustix::fs::Dir;
        use std::os::unix::ffi::OsStrExt;

        let modified = directory
            .metadata()
            .and_then(|metadata| metadata.modified())
            .map_err(|error| SaveError::io(source, error))?;
        let mut entries = Dir::read_from(directory).map_err(|error| rustix_error(source, error))?;
        for entry in &mut entries {
            let entry = entry.map_err(|error| rustix_error(source, error))?;
            let name = std::ffi::OsStr::from_bytes(entry.file_name().to_bytes());
            if matches!(name.as_bytes(), b"." | b"..") {
                continue;
            }
            let from = source.join(name);
            let to = target.join(name);
            let input = open_entry(directory, name, &from)?;
            self.copy_entry(input, &from, &to)?;
        }
        if directory
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            != Some(modified)
        {
            return Err(SaveError::InputChanged(source.to_owned()));
        }
        if target != self.path() {
            crate::sync_staged_entry(
                &File::open(target).map_err(|error| SaveError::io(target, error))?,
            )
            .map_err(|error| SaveError::io(target, error))?;
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn copy_directory(&self, _: &File, source: &Path, target: &Path) -> Result<(), SaveError> {
        for entry in fs::read_dir(source).map_err(|error| SaveError::io(source, error))? {
            let entry = entry.map_err(|error| SaveError::io(source, error))?;
            let from = entry.path();
            let to = target.join(entry.file_name());
            let input = open_entry(&from)?;
            self.copy_entry(input, &from, &to)?;
        }
        Ok(())
    }

    fn copy_entry(&self, input: File, from: &Path, to: &Path) -> Result<(), SaveError> {
        let metadata = input
            .metadata()
            .map_err(|error| SaveError::io(from, error))?;
        if metadata.is_dir() {
            if has_bundle_extension(from) {
                return Err(SaveError::UnsafePath(from.to_owned()));
            }
            private::create_dir(to).map_err(|error| SaveError::io(to, error))?;
            self.copy_directory(&input, from, to)
        } else {
            self.copy_file(input, from, to)
        }
    }

    fn copy_file(&self, mut input: File, from: &Path, to: &Path) -> Result<(), SaveError> {
        let mut output = private::create_file(to).map_err(|error| SaveError::io(to, error))?;
        #[cfg(test)]
        if to.ends_with("custom/crash-sidecar") {
            crate::tests::pause_save("sidecar-open", self.path());
        }
        copy_contents(&mut input, from, &mut output, to)?;
        // The source manifest is read for preservation checks, then replaced before publication.
        if to.parent() != Some(self.path())
            || to.file_name() != Some(std::ffi::OsStr::new(MANIFEST))
        {
            (self.sync_file)(&output).map_err(|error| SaveError::io(to, error))?;
        }
        Ok(())
    }

    pub(crate) fn copy_external(&self, from: &Path) -> Result<tempfile::NamedTempFile, SaveError> {
        let mut temporary = Builder::new()
            .prefix(".import-")
            .tempfile_in(self.path())
            .map_err(|error| SaveError::io(self.path(), error))?;
        let (source, mut input) = open_external(from)?;
        let target = temporary.path().to_owned();
        copy_contents(&mut input, &source, temporary.as_file_mut(), &target)?;
        Ok(temporary)
    }

    pub(crate) fn read_external<T>(
        &self,
        from: &Path,
        read: impl FnOnce(&File) -> Result<T, SaveError>,
    ) -> Result<T, SaveError> {
        let (source, input) = open_external(from)?;
        let before = input
            .metadata()
            .map_err(|error| SaveError::io(&source, error))?;
        validate_regular(&input, &before, &source)?;
        let value = read(&input)?;
        let after = input
            .metadata()
            .map_err(|error| SaveError::io(&source, error))?;
        if before.len() != after.len() || before.modified().ok() != after.modified().ok() {
            return Err(SaveError::InputChanged(source));
        }
        Ok(value)
    }

    pub(crate) fn write_sample(
        &self,
        path: &Path,
        audio: &ndms_media::Audio,
        channels: u16,
    ) -> Result<(), SaveError> {
        create_asset_parent(path)?;
        let file = private::create_file(path).map_err(|error| SaveError::io(path, error))?;
        audio
            .write_wav_to(&file, channels)
            .map_err(|source| SaveError::Media {
                path: path.to_owned(),
                source,
            })?;
        (self.sync_file)(&file).map_err(|error| SaveError::io(path, error))
    }

    pub(crate) fn copy_asset(&self, from: &Path, to: &Path) -> Result<(), SaveError> {
        create_asset_parent(to)?;
        self.copy_file(
            File::open(from).map_err(|error| SaveError::io(from, error))?,
            from,
            to,
        )
    }

    pub(crate) fn place_staged_sample(
        &self,
        file: NamedTempFile,
        to: &Path,
    ) -> Result<(), SaveError> {
        #[cfg(not(unix))]
        return self.copy_asset(file.path(), to);

        #[cfg(unix)]
        {
            create_asset_parent(to)?;
            let temporary = file.path().to_owned();
            let before = file
                .as_file()
                .metadata()
                .map_err(|error| SaveError::io(&temporary, error))?;
            validate_regular(file.as_file(), &before, &temporary)?;
            private::verify(file.as_file()).map_err(|error| SaveError::io(&temporary, error))?;
            (self.sync_file)(file.as_file()).map_err(|error| SaveError::io(&temporary, error))?;
            #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
            let renamed = rustix::fs::renameat_with(
                rustix::fs::CWD,
                &temporary,
                rustix::fs::CWD,
                to,
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .is_ok();
            #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
            let renamed = false;
            if renamed {
                let after = fs::symlink_metadata(to).map_err(|error| SaveError::io(to, error))?;
                validate_regular(file.as_file(), &after, to)?;
                if !same_file(&before, &after)
                    || before.len() != after.len()
                    || before.modified().ok() != after.modified().ok()
                {
                    return Err(SaveError::InputChanged(temporary));
                }
                Ok(())
            } else {
                self.copy_asset(file.path(), to)
            }
        }
    }

    pub(crate) fn replace_script_asset(&self, from: &Path, to: &Path) -> Result<(), SaveError> {
        self.remove_bundle_entry(to)?;
        self.copy_asset(from, to)
    }

    pub(crate) fn remove_bundle_entry(&self, to: &Path) -> Result<(), SaveError> {
        match fs::symlink_metadata(to) {
            Ok(info) if info.is_file() => {
                fs::remove_file(to).map_err(|error| SaveError::io(to, error))
            }
            Ok(_) => Err(SaveError::UnsafePath(to.to_owned())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(SaveError::io(to, error)),
        }
    }

    pub(crate) fn write_bundle_json(
        &self,
        name: &str,
        value: &serde_json::Value,
    ) -> Result<(), SaveError> {
        self.write_bundle_entry(name, |file| {
            serde_json::to_writer_pretty(&mut *file, value)?;
            file.write_all(b"\n")
                .map_err(|error| SaveError::io(self.path(), error))
        })
    }

    fn write_bundle_entry(
        &self,
        name: &str,
        write: impl FnOnce(&mut File) -> Result<(), SaveError>,
    ) -> Result<(), SaveError> {
        let mut temporary = Builder::new()
            .prefix(".manifest-")
            .tempfile_in(self.path())
            .map_err(|error| SaveError::io(self.path(), error))?;
        write(temporary.as_file_mut())?;
        (self.sync_file)(temporary.as_file())
            .map_err(|error| SaveError::io(temporary.path(), error))?;
        let target = self.path().join(name);
        temporary
            .persist(&target)
            .map_err(|error| SaveError::io(&target, error.error))?;
        Ok(())
    }

    pub(crate) fn write_manifest(
        &self,
        write: impl FnOnce(&mut File) -> Result<(), SaveError>,
    ) -> Result<(), SaveError> {
        self.write_bundle_entry(MANIFEST, write)?;

        #[cfg(unix)]
        for path in [
            self.path().join("samples"),
            self.path().join("plugin-states"),
            self.path().join("scripting"),
            self.path().join("custom/samples"),
            self.path().join("custom"),
            self.path().to_owned(),
        ] {
            if path.is_dir() {
                let directory = File::open(&path).map_err(|error| SaveError::io(&path, error))?;
                if path == self.path() {
                    sync_directory(&directory)
                } else {
                    crate::sync_staged_entry(&directory)
                }
                .map_err(|error| SaveError::io(&path, error))?;
            }
        }
        Ok(())
    }

    pub(crate) fn publish(self, destination: &Destination) -> Result<(), SaveError> {
        let from = self.path();
        let to = destination.path();
        #[cfg(unix)]
        {
            let actual = open_staged_directory(destination, from)?;
            let expected = self
                .directory
                .metadata()
                .map_err(|error| SaveError::io(from, error))?;
            if !same_file(
                &actual
                    .metadata()
                    .map_err(|error| SaveError::io(from, error))?,
                &expected,
            ) {
                return Err(SaveError::InputChanged(from.to_owned()));
            }
        }

        #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
        let result = rename_new(
            &destination.directory,
            Path::new(from.file_name().expect("staging directory has a name")),
            &destination.directory,
            Path::new(to.file_name().expect("destination has a name")),
        );

        #[cfg(windows)]
        let result = publish_new_bundle_on_windows(from, to);

        #[cfg(not(any(
            target_vendor = "apple",
            target_os = "linux",
            target_os = "android",
            windows
        )))]
        let result: io::Result<()> = Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "atomic directory rename without replacement is unavailable",
        ));

        match result {
            Ok(()) => {
                let _ = self.temporary.keep();
                Ok(())
            }
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    || (!cfg!(windows) && fs::symlink_metadata(to).is_ok()) =>
            {
                Err(SaveError::DestinationExists(to.to_owned()))
            }
            Err(error) => Err(SaveError::io(to, error)),
        }
    }
}

fn open_external(from: &Path) -> Result<(PathBuf, File), SaveError> {
    let (parent, directory) = open_directory_path(
        from.parent()
            .ok_or_else(|| SaveError::UnsafePath(from.to_owned()))?,
    )?;
    let name = from
        .file_name()
        .ok_or_else(|| SaveError::UnsafePath(from.to_owned()))?;
    let source = parent.join(name);
    #[cfg(unix)]
    let input = open_entry(&directory, name, &source)?;
    #[cfg(not(unix))]
    let input = {
        drop(directory);
        open_entry(&source)?
    };
    Ok((source, input))
}

fn create_asset_parent(path: &Path) -> Result<(), SaveError> {
    let parent = path.parent().expect("asset has a parent");
    match private::create_dir(parent) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && parent.is_dir() => Ok(()),
        Err(error) => Err(SaveError::io(parent, error)),
    }
}

fn copy_contents(
    input: &mut File,
    from: &Path,
    output: &mut File,
    to: &Path,
) -> Result<(), SaveError> {
    let before = input
        .metadata()
        .map_err(|error| SaveError::io(from, error))?;
    validate_regular(input, &before, from)?;
    let size = io::copy(input, output).map_err(|error| SaveError::io(to, error))?;
    let after = input
        .metadata()
        .map_err(|error| SaveError::io(from, error))?;
    if size != before.len()
        || size != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(SaveError::InputChanged(from.to_owned()));
    }
    Ok(())
}

#[cfg(unix)]
fn open_staged_directory(destination: &Destination, path: &Path) -> Result<File, SaveError> {
    use rustix::fs::{Mode, OFlags, openat};

    let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let name = path.file_name().expect("staging directory has a name");
    openat(&destination.directory, name, flags, Mode::empty())
        .map(Into::into)
        .map_err(|error| rustix_error(path, error))
}

/// Whether the disk refused the flags of a rename and not the rename. Linux answers EINVAL and
/// macOS ENOTSUP.
#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
pub fn lacks_rename_flags(error: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    [Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS].contains(&error)
}

/// Rename an entry to a name that nothing uses. On a disk without such a rename the name is looked
/// up first, and a folder still never lands on a file or on a folder that holds something.
#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
pub fn rename_new(from: &File, name: &Path, to: &File, new_name: &Path) -> io::Result<()> {
    use rustix::fs::{AtFlags, RenameFlags, renameat, renameat_with, statat};
    use rustix::io::Errno;

    match renameat_with(from, name, to, new_name, RenameFlags::NOREPLACE) {
        Err(error) if lacks_rename_flags(error) => {
            match statat(to, new_name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
                Err(Errno::NOENT) => {}
                Err(error) => return Err(error.into()),
            }
            renameat(from, name, to, new_name).map_err(Into::into)
        }
        result => result.map_err(Into::into),
    }
}

/// Publish a staged bundle to an unused path on the same volume, requesting write-through.
#[cfg(windows)]
pub fn publish_new_bundle_on_windows(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let mut from_wide: Vec<_> = from.as_os_str().encode_wide().collect();
    let mut to_wide: Vec<_> = to.as_os_str().encode_wide().collect();
    if from_wide.contains(&0) || to_wide.contains(&0) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    from_wide.push(0);
    to_wide.push(0);
    // Both wide strings are NUL-terminated and live for the call.
    if unsafe { MoveFileExW(from_wide.as_ptr(), to_wide.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.kind() != io::ErrorKind::AlreadyExists && fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, error));
    }
    Err(error)
}

pub(crate) fn relative_asset_path(value: &str) -> Result<PathBuf, SaveError> {
    if value.is_empty()
        || value.contains(['\0', ':'])
        || value
            .split(['/', '\\'])
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(SaveError::UnsafePath(value.into()));
    }
    Ok(PathBuf::from(value.replace('\\', "/")))
}

fn validate_bundle_path(path: &Path) -> Result<(), SaveError> {
    if !has_bundle_extension(path) {
        return Err(SaveError::BundlePath(path.to_owned()));
    }
    Ok(())
}

fn has_bundle_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("nota"))
}

fn absolute_without_traversal(path: &Path) -> Result<PathBuf, SaveError> {
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(SaveError::UnsafePath(path.to_owned()));
    }
    std::path::absolute(path).map_err(|error| SaveError::io(path, error))
}

#[cfg(unix)]
fn open_directory_path(path: &Path) -> Result<(PathBuf, File), SaveError> {
    use rustix::fs::{Mode, OFlags, open, openat};

    let absolute = absolute_without_traversal(path)?;
    let mut resolved = PathBuf::from("/");
    let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory =
        open(&resolved, flags, Mode::empty()).map_err(|error| rustix_error(&resolved, error))?;
    for part in absolute.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name),
        _ => None,
    }) {
        #[cfg(target_os = "macos")]
        if resolved == Path::new("/")
            && ["/var", "/tmp"]
                .iter()
                .any(|alias| resolved.join(part) == Path::new(alias))
        {
            let alias = resolved.join(part);
            let target = Path::new("/private").join(part);
            if fs::read_link(&alias).is_ok_and(|link| Path::new("/").join(link) == target) {
                return open_directory_path(
                    &target.join(absolute.strip_prefix(&alias).expect("seen prefix")),
                );
            }
        }
        resolved.push(part);
        directory = openat(&directory, part, flags, Mode::empty())
            .map_err(|error| rustix_error(&resolved, error))?;
    }
    Ok((resolved, directory.into()))
}

#[cfg(unix)]
fn open_entry(directory: &File, name: &std::ffi::OsStr, path: &Path) -> Result<File, SaveError> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};

    let info = statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|error| rustix_error(path, error))?;
    if !matches!(
        FileType::from_raw_mode(info.st_mode),
        FileType::RegularFile | FileType::Directory
    ) {
        return Err(SaveError::UnsafePath(path.to_owned()));
    }
    openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map(Into::into)
    .map_err(|error| rustix_error(path, error))
}

#[cfg(unix)]
fn rustix_error(path: &Path, error: rustix::io::Errno) -> SaveError {
    if matches!(error, rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) {
        return SaveError::UnsafePath(path.to_owned());
    }
    SaveError::io(path, error.into())
}

#[cfg(unix)]
fn same_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn open_directory_path(path: &Path) -> Result<(PathBuf, File), SaveError> {
    let absolute = absolute_without_traversal(path)?;
    for ancestor in absolute.ancestors() {
        let metadata =
            fs::symlink_metadata(ancestor).map_err(|error| SaveError::io(ancestor, error))?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(SaveError::UnsafePath(ancestor.to_owned()));
        }
    }
    let directory = open_entry(&absolute)?;
    let path = absolute
        .canonicalize()
        .map_err(|error| SaveError::io(&absolute, error))?;
    Ok((path, directory))
}

#[cfg(not(unix))]
fn open_entry(path: &Path) -> Result<File, SaveError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| SaveError::io(path, error))?;
    if is_link(&metadata) || (!metadata.is_file() && !metadata.is_dir()) {
        return Err(SaveError::UnsafePath(path.to_owned()));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        options.custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
    }
    let file = options
        .open(path)
        .map_err(|error| SaveError::io(path, error))?;
    if is_link(
        &file
            .metadata()
            .map_err(|error| SaveError::io(path, error))?,
    ) {
        return Err(SaveError::UnsafePath(path.to_owned()));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn is_link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x0400;
        return metadata.file_attributes() & REPARSE_POINT != 0;
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn validate_regular(_file: &File, metadata: &Metadata, path: &Path) -> Result<(), SaveError> {
    if !metadata.is_file() {
        return Err(SaveError::UnsafePath(path.to_owned()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(SaveError::UnsafePath(path.to_owned()));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // The open file and writable output buffer remain valid for the call.
        if unsafe { GetFileInformationByHandle(_file.as_raw_handle(), &mut info) } == 0 {
            return Err(SaveError::io(path, io::Error::last_os_error()));
        }
        if info.nNumberOfLinks != 1 {
            return Err(SaveError::UnsafePath(path.to_owned()));
        }
    }
    Ok(())
}

fn sync_directory(directory: &File) -> io::Result<()> {
    #[cfg(unix)]
    return directory.sync_all();
    #[cfg(not(unix))]
    {
        let _ = directory;
        Ok(())
    }
}
