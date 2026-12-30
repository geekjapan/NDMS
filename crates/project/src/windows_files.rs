// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle},
};
use std::path::Prefix;
use std::path::{Component, Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
        FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
    },
};
use windows_sys::Win32::{
    Foundation::{OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, UNICODE_STRING},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TRAVERSE, FileBasicInfo, GetDriveTypeW, GetFileInformationByHandle,
        GetFileInformationByHandleEx, MOVEFILE_REPLACE_EXISTING, MoveFileExW, SYNCHRONIZE,
    },
    System::{
        IO::IO_STATUS_BLOCK,
        WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
    },
};

const DIRECTORY_ACCESS: u32 = SYNCHRONIZE | FILE_READ_ATTRIBUTES | FILE_TRAVERSE;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidInput.into()
}

fn handle_information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the live handle and writable BY_HANDLE_FILE_INFORMATION match the API.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Opens a file or folder for its attributes alone, without following a link. Others may still
/// read, write, rename and delete it.
pub fn open_attributes(path: &Path) -> io::Result<File> {
    File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// When the contents or attributes last changed, and when the contents did, in 100 ns ticks.
pub fn change_times(file: &File) -> io::Result<(i64, i64)> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: the live handle and writable FILE_BASIC_INFO match the information class.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((info.ChangeTime, info.LastWriteTime))
}

/// A local file's volume serial and file index, from the opened object.
pub fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    let info = handle_information(file)?;
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

fn check_handle(file: &File, directory: bool) -> io::Result<()> {
    let info = handle_information(file)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_name(name: &OsStr) -> io::Result<&str> {
    let name = name.to_str().ok_or_else(invalid)?;
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.chars().any(|ch| {
            ch.is_control() || matches!(ch, ':' | '/' | '\\' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err(invalid());
    }
    Ok(name)
}

fn child(parent: &File, name: &OsStr, directory: bool) -> io::Result<File> {
    child_sharing(parent, name, directory, FILE_SHARE_READ)
}

fn child_sharing(parent: &File, name: &OsStr, directory: bool, share: u32) -> io::Result<File> {
    let mut wide: Vec<_> = validate_name(name)?.encode_utf16().collect();
    let length = u16::try_from(wide.len() * size_of::<u16>()).map_err(|_| invalid())?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut status = IO_STATUS_BLOCK::default();
    let mut handle = null_mut();
    let (access, kind) = if directory {
        (DIRECTORY_ACCESS, FILE_DIRECTORY_FILE)
    } else {
        (FILE_GENERIC_READ, FILE_NON_DIRECTORY_FILE)
    };
    // SAFETY: all buffers and the parent handle live through this synchronous relative open.
    let result = unsafe {
        NtOpenFile(
            &mut handle,
            access,
            &attributes,
            &mut status,
            share,
            kind | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
        )
    };
    if result < 0 {
        // SAFETY: any NTSTATUS can be translated to a Win32 error.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    if handle.is_null() {
        return Err(invalid());
    }
    // SAFETY: a successful NtOpenFile returned a new handle owned by this caller.
    let file = unsafe { File::from_raw_handle(handle) };
    check_handle(&file, directory)?;
    Ok(file)
}

fn open_drive(path: &Path, share: u32) -> io::Result<(PathBuf, File, std::path::Components<'_>)> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(invalid());
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return Err(invalid());
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(invalid());
    }
    let drive = format!("{}:\\", char::from(drive));
    let wide: Vec<_> = OsStr::new(&drive).encode_wide().chain([0]).collect();
    // SAFETY: the drive-letter root is terminated and the buffer stays live.
    if !matches!(
        unsafe { GetDriveTypeW(wide.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE
    ) {
        return Err(invalid());
    }
    let root = File::options()
        .access_mode(DIRECTORY_ACCESS)
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&drive)?;
    check_handle(&root, true)?;
    Ok((drive.into(), root, parts))
}

/// Retain the local drive and every checked ancestor without delete or write sharing.
pub fn lock_directory(path: &Path, create: bool) -> io::Result<Vec<File>> {
    lock_directory_sharing(path, create, FILE_SHARE_READ)
}

/// Like `lock_directory`, for a folder that files are renamed into. Windows opens the folder of
/// the new name for writing, which a handle without write sharing refuses. Nobody can rename or
/// delete a held folder either way.
pub fn lock_publish_directory(path: &Path, create: bool) -> io::Result<Vec<File>> {
    lock_directory_sharing(path, create, FILE_SHARE_READ | FILE_SHARE_WRITE)
}

fn lock_directory_sharing(path: &Path, create: bool, share: u32) -> io::Result<Vec<File>> {
    let (mut absolute, drive, parts) = open_drive(path, share)?;
    for part in parts.clone() {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        validate_name(name)?;
    }
    let mut handles = vec![drive];
    for part in parts {
        let name = part.as_os_str();
        let parent = handles.last().expect("drive handle");
        absolute.push(name);
        let file = match child_sharing(parent, name, true, share) {
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                // Every path component above this one is held without delete sharing.
                match std::fs::create_dir(&absolute) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                child_sharing(parent, name, true, share)?
            }
            result => result?,
        };
        handles.push(file);
    }
    Ok(handles)
}

/// Rename a file or folder on its volume. Without `replace`, an existing destination is an error.
pub fn move_file(source: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    let [source, destination] = [source, destination].map(|path| {
        let wide = path.as_os_str().encode_wide().chain([0]);
        wide.collect::<Vec<_>>()
    });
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

/// Opens an absolute local file and retains the directory for relative dependencies.
pub fn open_source(path: &Path) -> io::Result<(File, File)> {
    let parent = path.parent().ok_or_else(invalid)?;
    let (_, mut root, parts) = open_drive(parent, FILE_SHARE_READ)?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        root = child(&root, name, true)?;
    }
    let source = child(&root, path.file_name().ok_or_else(invalid)?, false)?;
    Ok((source, root))
}

/// Opens a relative dependency under a source directory from `open_source`.
pub fn open_dependency(root: &File, path: &Path) -> io::Result<File> {
    let mut parts = path.components().peekable();
    let mut directory = None;
    while let Some(Component::Normal(name)) = parts.next() {
        let parent = directory.as_ref().unwrap_or(root);
        if parts.peek().is_none() {
            return child(parent, name, false);
        }
        directory = Some(child(parent, name, true)?);
    }
    Err(invalid())
}
