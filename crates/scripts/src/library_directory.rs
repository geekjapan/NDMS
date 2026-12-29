// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ndms_project::LockedFile;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LibraryDirectoryIdentity(u64, u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LibraryFileIdentity(u64, u64);

/// An existing local library located by a traversal that rejects linked directories.
pub struct LibraryDirectory {
    path: PathBuf,
    handle: File,
    identity: LibraryDirectoryIdentity,
    display_names: bool,
    #[cfg(windows)]
    _ancestors: Vec<File>,
}

impl LibraryDirectory {
    pub fn open(path: &Path, create: bool) -> io::Result<Self> {
        #[cfg(unix)]
        let handle = open_directory(path, create)?;
        #[cfg(windows)]
        let (handle, ancestors) = {
            let mut handles = ndms_project::windows_files::lock_directory(path, create)?;
            (handles.pop().expect("checked drive handle"), handles)
        };
        #[cfg(not(any(unix, windows)))]
        let handle = unsupported()?;
        let identity = identity(&handle)?;
        Ok(Self {
            path: path.into(),
            handle,
            identity,
            display_names: false,
            #[cfg(windows)]
            _ancestors: ancestors,
        })
    }

    /// Accept file names that come from a display name. They may hold spaces and other scripts.
    /// Each one still names a file directly in this directory.
    pub fn with_display_names(mut self) -> Self {
        self.display_names = true;
        self
    }

    fn validate_name(&self, name: &OsStr) -> io::Result<()> {
        if self.display_names && is_display_name(name) {
            return Ok(());
        }
        validate_name(name)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> LibraryDirectoryIdentity {
        self.identity
    }

    pub fn check_handle(&self, directory: &File) -> io::Result<()> {
        if identity(directory)? != self.identity {
            return Err(io::Error::other(
                "The directory no longer matches the opened handle",
            ));
        }
        Ok(())
    }

    pub fn check_current(&self) -> io::Result<()> {
        if Self::open(&self.path, false)?.identity != self.identity {
            return Err(io::Error::other("The script library directory changed"));
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn names(&self) -> io::Result<impl Iterator<Item = io::Result<OsString>> + use<>> {
        use std::os::unix::ffi::OsStrExt;

        Ok(rustix::fs::Dir::read_from(&self.handle)?.map(|entry| {
            let entry = entry?;
            Ok(OsStr::from_bytes(entry.file_name().to_bytes()).to_owned())
        }))
    }

    #[cfg(windows)]
    pub fn names(&self) -> io::Result<impl Iterator<Item = io::Result<OsString>> + use<>> {
        Ok(std::fs::read_dir(&self.path)?.map(|entry| entry.map(|entry| entry.file_name())))
    }

    #[cfg(not(any(unix, windows)))]
    pub fn names(&self) -> io::Result<std::iter::Empty<io::Result<OsString>>> {
        unsupported()
    }

    pub fn exists(&self, name: impl AsRef<OsStr>) -> io::Result<bool> {
        let name = name.as_ref();
        self.validate_name(name)?;
        #[cfg(unix)]
        let info = rustix::fs::statat(&self.handle, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
            .map_err(io::Error::from);
        #[cfg(windows)]
        let info = std::fs::symlink_metadata(self.path.join(name));
        #[cfg(not(any(unix, windows)))]
        let info = unsupported::<()>();
        match info {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub fn read(&self, name: &OsStr, limit: usize) -> Result<String, crate::ScriptError> {
        self.read_with_identity(name, limit).map(|(text, _)| text)
    }

    pub fn read_with_identity(
        &self,
        name: &OsStr,
        limit: usize,
    ) -> Result<(String, LibraryFileIdentity), crate::ScriptError> {
        let (file, identity) = self.open_file_with_identity(name)?;
        let raw = crate::process::read_bounded(file, limit)?;
        let text = String::from_utf8(raw)
            .map_err(|_| crate::ScriptError::Input("library file is not UTF-8"))?;
        Ok((text, identity))
    }

    pub fn file_identity(&self, name: &OsStr) -> io::Result<LibraryFileIdentity> {
        library_file_identity(&self.open_regular_file(name)?)
    }

    pub fn open_file_with_identity(&self, name: &OsStr) -> io::Result<(File, LibraryFileIdentity)> {
        let file = self.open_regular_file(name)?;
        let identity = library_file_identity(&file)?;
        Ok((file, identity))
    }

    fn open_regular_file(&self, name: &OsStr) -> io::Result<File> {
        self.validate_name(name)?;
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, openat};
            File::from(
                openat(
                    &self.handle,
                    name,
                    OFlags::RDONLY | read_flags(),
                    Mode::empty(),
                )
                .map_err(io::Error::from)?,
            )
        };
        #[cfg(windows)]
        let file = ndms_project::windows_files::open_dependency(&self.handle, Path::new(name))?;
        #[cfg(not(any(unix, windows)))]
        let file: File = unsupported()?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("expected a regular library file"));
        }
        Ok(file)
    }

    pub fn update_lock(&self) -> io::Result<LockedFile> {
        self.check_current()?;
        let name = ".ndms-script-library.lock";
        #[cfg(unix)]
        let file = {
            use rustix::fs::{Mode, OFlags, openat};
            use std::os::unix::fs::MetadataExt;

            let file = File::from(openat(
                &self.handle,
                name,
                read_flags() | OFlags::RDWR | OFlags::CREATE,
                Mode::RUSR | Mode::WUSR,
            )?);
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.nlink() != 1 {
                return Err(io::Error::other("Expected a regular library lock file"));
            }
            file
        };
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
                FILE_SHARE_WRITE,
            };

            let file = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.path.join(name))?;
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            {
                return Err(io::Error::other("Expected a regular library lock file"));
            }
            file
        };
        #[cfg(not(any(unix, windows)))]
        let file: File = unsupported()?;
        let lock = LockedFile::try_exclusive(file)?;
        self.check_current()?;
        Ok(lock)
    }

    pub fn stage(&self, text: &str) -> io::Result<StagedLibraryFile<'_>> {
        self.stage_with(|file| file.write_all(text.as_bytes()))
    }

    pub fn stage_with(
        &self,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<StagedLibraryFile<'_>> {
        self.check_current()?;
        let name = format!(".ndms-stage-{}", crate::new_script_id());
        #[cfg(unix)]
        let mut file = {
            use rustix::fs::{Mode, OFlags, openat};

            File::from(openat(
                &self.handle,
                name.as_str(),
                OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?)
        };
        #[cfg(windows)]
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(self.path.join(&name))?;
        #[cfg(not(any(unix, windows)))]
        let mut file: File = unsupported()?;
        let stage = StagedLibraryFile {
            directory: self,
            name: Some(name),
        };
        let result = write(&mut file).and_then(|()| file.sync_all());
        drop(file);
        result?;
        Ok(stage)
    }

    pub fn move_checked_to(
        &self,
        name: &OsStr,
        expected: LibraryFileIdentity,
        destination: &Self,
    ) -> io::Result<()> {
        self.move_checked_as(name, expected, destination, name)
    }

    /// Move a checked file under another name. An existing file is never replaced.
    pub fn move_checked_as(
        &self,
        name: &OsStr,
        expected: LibraryFileIdentity,
        destination: &Self,
        new_name: &OsStr,
    ) -> io::Result<()> {
        destination.validate_name(new_name)?;
        self.check_current()?;
        destination.check_current()?;
        if self.file_identity(name)? != expected {
            return Err(io::Error::other("The library file was replaced"));
        }
        #[cfg(any(unix, windows))]
        self.move_file(name, destination, new_name, false)?;
        #[cfg(not(any(unix, windows)))]
        return unsupported();
        self.check_current()?;
        destination.check_current()
    }

    #[cfg(unix)]
    fn move_file(
        &self,
        source: &OsStr,
        destination_directory: &Self,
        destination: &OsStr,
        replace: bool,
    ) -> io::Result<()> {
        if replace {
            rustix::fs::renameat(
                &self.handle,
                source,
                &destination_directory.handle,
                destination,
            )?;
        } else {
            move_new(
                &self.handle,
                source,
                &destination_directory.handle,
                destination,
            )?;
        }
        Ok(())
    }

    #[cfg(windows)]
    fn move_file(
        &self,
        source: &OsStr,
        destination_directory: &Self,
        destination: &OsStr,
        replace: bool,
    ) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};

        let source: Vec<_> = self
            .path
            .join(source)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let destination: Vec<_> = destination_directory
            .path
            .join(destination)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let flags = if replace {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
        // SAFETY: both strings are NUL-terminated and live through the call.
        if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub struct StagedLibraryFile<'a> {
    directory: &'a LibraryDirectory,
    name: Option<String>,
}

impl StagedLibraryFile<'_> {
    pub fn file_identity(&self) -> io::Result<LibraryFileIdentity> {
        self.directory.file_identity(OsStr::new(
            self.name.as_deref().expect("unpublished staging file"),
        ))
    }

    pub fn replace(self, destination: impl AsRef<OsStr>) -> io::Result<()> {
        self.publish(destination.as_ref(), true, None)
    }

    pub fn replace_checked(
        self,
        destination: impl AsRef<OsStr>,
        expected: LibraryFileIdentity,
    ) -> io::Result<()> {
        self.publish(destination.as_ref(), true, Some(expected))
    }

    pub fn publish_new(self, destination: impl AsRef<OsStr>) -> io::Result<()> {
        self.publish(destination.as_ref(), false, None)
    }

    #[cfg(any(unix, windows))]
    fn publish(
        mut self,
        destination: &OsStr,
        replace: bool,
        expected: Option<LibraryFileIdentity>,
    ) -> io::Result<()> {
        self.directory.validate_name(destination)?;
        self.directory.check_current()?;
        if let Some(expected) = expected
            && self.directory.file_identity(destination)? != expected
        {
            return Err(io::Error::other("The destination file changed"));
        }
        let name = self.name.as_deref().expect("unpublished staging file");
        self.directory
            .move_file(OsStr::new(name), self.directory, destination, replace)?;
        self.name = None;
        self.directory.check_current()
    }

    #[cfg(not(any(unix, windows)))]
    fn publish(self, _: &OsStr, _: bool, _: Option<LibraryFileIdentity>) -> io::Result<()> {
        unsupported()
    }
}

impl Drop for StagedLibraryFile<'_> {
    fn drop(&mut self) {
        let Some(name) = self.name.as_deref() else {
            return;
        };
        #[cfg(unix)]
        let _ = rustix::fs::unlinkat(&self.directory.handle, name, rustix::fs::AtFlags::empty());
        #[cfg(windows)]
        let _ = std::fs::remove_file(self.directory.path.join(name));
    }
}

fn is_display_name(name: &OsStr) -> bool {
    let Some(text) = name.to_str() else {
        return false;
    };
    let reserved = |ch: char| ch.is_ascii_control() || "\"<>|:*?\\/".contains(ch);
    let device = |stem: &str| {
        let stem = stem.trim_end().to_ascii_uppercase();
        matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"))
                .is_some_and(|port| port.len() == 1 && port.as_bytes()[0].is_ascii_digit())
    };
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(std::path::Component::Normal(part)) if part == name)
        && parts.next().is_none()
        && !text.contains('\0')
        && !text.ends_with(['.', ' '])
        && !(cfg!(windows)
            && (text.contains(reserved) || device(text.split('.').next().unwrap_or_default())))
}

fn validate_name(name: &OsStr) -> io::Result<()> {
    // Valid IDs and the staging and lock names only use these characters.
    if name.to_str().is_some_and(|name| {
        !matches!(name, "" | "." | "..")
            && !name.ends_with('.')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
    }) {
        return Ok(());
    }
    Err(io::ErrorKind::InvalidInput.into())
}

#[cfg(unix)]
fn read_flags() -> rustix::fs::OFlags {
    use rustix::fs::OFlags;
    OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY
}

fn library_file_identity(file: &File) -> io::Result<LibraryFileIdentity> {
    let LibraryDirectoryIdentity(volume, index) = identity(file)?;
    Ok(LibraryFileIdentity(volume, index))
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<LibraryDirectoryIdentity> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok(LibraryDirectoryIdentity(metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<LibraryDirectoryIdentity> {
    let (volume, index) = ndms_project::windows_files::file_identity(file)?;
    Ok(LibraryDirectoryIdentity(volume, index))
}

#[cfg(not(any(unix, windows)))]
fn identity(_: &File) -> io::Result<LibraryDirectoryIdentity> {
    unsupported()
}

#[cfg(not(any(unix, windows)))]
fn unsupported<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(unix)]
fn open_directory(path: &Path, create: bool) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
    use rustix::io::Errno;
    use std::path::Component;

    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir)
        || parts
            .clone()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::DIRECTORY;
    let mut parent = open("/", flags, Mode::empty())?;
    for part in parts {
        let name = part.as_os_str();
        parent = match openat(&parent, name, flags, Mode::empty()) {
            Err(Errno::NOENT) if create => {
                match mkdirat(&parent, name, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
                openat(&parent, name, flags, Mode::empty())?
            }
            result => result?,
        };
    }
    Ok(parent.into())
}

#[cfg(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    target_os = "redox"
))]
fn move_new(
    source_directory: &File,
    source: &OsStr,
    destination_directory: &File,
    destination: &OsStr,
) -> io::Result<()> {
    use rustix::fs::{RenameFlags, renameat_with};
    renameat_with(
        source_directory,
        source,
        destination_directory,
        destination,
        RenameFlags::NOREPLACE,
    )?;
    Ok(())
}

#[cfg(all(
    unix,
    not(any(
        target_vendor = "apple",
        target_os = "linux",
        target_os = "android",
        target_os = "redox"
    ))
))]
fn move_new(
    source_directory: &File,
    source: &OsStr,
    destination_directory: &File,
    destination: &OsStr,
) -> io::Result<()> {
    use rustix::fs::{AtFlags, linkat, unlinkat};
    linkat(
        source_directory,
        source,
        destination_directory,
        destination,
        AtFlags::empty(),
    )?;
    unlinkat(source_directory, source, AtFlags::empty())?;
    Ok(())
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> io::Result<Self> {
            let path = std::env::temp_dir()
                .canonicalize()?
                .join(crate::new_script_id());
            fs::create_dir(&path)?;
            Ok(Self(path))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn library_directory_stages_and_locks_without_clobbering_existing_files() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let path = fixture.0.join("state/scripting/library");
        let directory = LibraryDirectory::open(&path, true)?;
        let lock = directory.update_lock()?;
        assert!(directory.update_lock().is_err());
        // A process launched during the update shares its open file until exec.
        #[cfg(unix)]
        let _inherited = lock.try_clone()?;
        drop(lock);
        assert!(directory.update_lock().is_ok());

        directory.stage("first")?.publish_new("tool.js")?;
        let error = directory
            .stage("second")?
            .publish_new("tool.js")
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(path.join("tool.js"))?, "first");

        directory.stage("second")?.replace("tool.js")?;
        assert_eq!(fs::read_to_string(path.join("tool.js"))?, "second");
        assert!(
            directory
                .names()?
                .all(|name| !name.unwrap().to_string_lossy().starts_with(".ndms-stage-"))
        );
        Ok(())
    }

    #[test]
    fn display_names_are_opt_in_and_stay_in_the_directory() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let plain = LibraryDirectory::open(&fixture.0.join("plain"), true)?;
        let named = LibraryDirectory::open(&fixture.0.join("named"), true)?.with_display_names();
        let trash = LibraryDirectory::open(&fixture.0.join("trash"), true)?.with_display_names();
        let name = OsStr::new("龍 & Bass (2).notapreset");
        assert!(plain.exists(name).is_err());
        assert!(plain.stage("text")?.publish_new(name).is_err());
        named.stage("text")?.publish_new(name)?;
        assert!(named.exists(name)?);
        let outside = ["", ".", "..", "../x", "/x", "a/b", "a/", "x.", "x ", "a\0b"];
        for name in outside {
            assert!(named.exists(name).is_err(), "{name:?}");
            assert!(named.stage("text")?.publish_new(name).is_err(), "{name:?}");
        }

        let identity = named.file_identity(name)?;
        let renamed = OsStr::new("龍 & Bass (3).notapreset");
        trash.stage("other")?.publish_new(renamed)?;
        let error = named.move_checked_as(name, identity, &trash, renamed);
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert!(
            named
                .move_checked_as(name, identity, &trash, OsStr::new("../x"))
                .is_err()
        );
        assert_eq!(fs::read_to_string(named.path().join(name))?, "text");
        named.move_checked_as(name, identity, &trash, OsStr::new("x y"))?;
        assert_eq!(trash.file_identity(OsStr::new("x y"))?, identity);
        assert!(!named.exists(name)?);
        assert_eq!(fs::read_to_string(trash.path().join(renamed))?, "other");
        Ok(())
    }

    #[test]
    fn library_directory_stages_streams_and_discards_failed_writes() -> io::Result<()> {
        use std::io::Read;

        let fixture = Fixture::new()?;
        let directory = LibraryDirectory::open(&fixture.0.join("library"), true)?;
        let name = OsStr::new("settings.json");
        directory.stage("original")?.publish_new(name)?;
        let failed = directory.stage_with(|file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("synthetic write failure"))
        });
        assert!(failed.is_err());
        assert_eq!(directory.read(name, 32).unwrap(), "original");
        assert!(directory.names()?.all(|entry| {
            let entry = entry.unwrap();
            entry == name || entry == "." || entry == ".."
        }));

        directory
            .stage_with(|file| {
                file.write_all(b"first")?;
                file.write_all(b" second")
            })?
            .replace(name)?;
        let (mut input, identity) = directory.open_file_with_identity(name)?;
        assert_eq!(directory.file_identity(name)?, identity);
        let mut text = String::new();
        input.read_to_string(&mut text)?;
        assert_eq!(text, "first second");
        Ok(())
    }

    #[test]
    fn library_directory_checked_replace_keeps_a_later_destination() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let directory = LibraryDirectory::open(&fixture.0.join("library"), true)?;
        let name = OsStr::new("settings.json");
        directory.stage("original")?.publish_new(name)?;
        let identity = directory.file_identity(name)?;
        let staged = directory.stage("proposed")?;
        directory.stage("external")?.replace(name)?;
        assert!(staged.replace_checked(name, identity).is_err());
        assert_eq!(directory.read(name, 32).unwrap(), "external");
        let identity = directory.file_identity(name)?;
        directory
            .stage("proposed")?
            .replace_checked(name, identity)?;
        assert_eq!(directory.read(name, 32).unwrap(), "proposed");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn library_directory_rejects_a_linked_ancestor_before_creating_any_directories()
    -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new()?;
        let outside = fixture.0.join("outside");
        fs::create_dir(&outside)?;
        let link = fixture.0.join("link");
        symlink(&outside, &link)?;
        let path = link.join("state/scripting/library");
        assert!(LibraryDirectory::open(&path, false).is_err());
        assert!(LibraryDirectory::open(&path, true).is_err());
        assert_eq!(fs::read_dir(outside)?.count(), 0);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn library_directory_never_publishes_or_cleans_up_through_a_replaced_path() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let state = fixture.0.join("state");
        let path = state.join("scripting/library");
        let original = LibraryDirectory::open(&path, true)?;
        let staged = original.stage("original")?;
        let staged_name = staged.name.clone().unwrap();

        let displaced = fixture.0.join("displaced");
        fs::rename(&state, &displaced)?;
        let replacement = LibraryDirectory::open(&path, true)?;
        assert_ne!(original.identity(), replacement.identity());
        fs::write(path.join(&staged_name), "unrelated")?;
        fs::write(path.join("tool.js"), "untouched")?;

        assert!(staged.replace("tool.js").is_err());
        assert!(original.update_lock().is_err());
        assert!(!path.join(".ndms-script-library.lock").exists());
        assert_eq!(fs::read_to_string(path.join("tool.js"))?, "untouched");
        assert_eq!(fs::read_to_string(path.join(&staged_name))?, "unrelated");
        assert!(
            !displaced
                .join("scripting/library")
                .join(staged_name)
                .exists()
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn library_directory_holds_every_windows_ancestor_in_place() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let state = fixture.0.join("state");
        let directory = LibraryDirectory::open(&state.join("scripting/library"), true)?;
        let displaced = fixture.0.join("displaced");
        assert!(fs::rename(&state, &displaced).is_err());
        drop(directory);
        fs::rename(state, displaced)?;
        Ok(())
    }
}
