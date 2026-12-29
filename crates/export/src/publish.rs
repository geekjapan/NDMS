// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, io, path::Path, sync::atomic::AtomicBool};

use crate::{ExportError, check_cancel};

pub(super) fn destination_parent<'a>(
    destination: &'a Path,
    cancel: &AtomicBool,
) -> Result<&'a Path, ExportError> {
    let parent = output_parent(destination, cancel)?;
    require_vacant(destination)?;
    Ok(parent)
}

pub(super) fn output_parent<'a>(
    destination: &'a Path,
    cancel: &AtomicBool,
) -> Result<&'a Path, ExportError> {
    check_cancel(cancel)?;
    if destination.file_name().is_none() {
        return Err(ExportError::Invalid("destination must have a file name"));
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    check_output_folder(parent, false)?;
    Ok(parent)
}

pub(super) fn require_vacant(destination: &Path) -> Result<(), ExportError> {
    match fs::symlink_metadata(destination) {
        Ok(_) => Err(ExportError::DestinationExists(destination.into())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn existing_folder(folder: &Path) -> Result<(), ExportError> {
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Err(ExportError::Invalid(
            "select an existing folder, not a file or link",
        ));
    }
    check_output_folder(folder, true)
}

fn check_output_folder(folder: &Path, selected: bool) -> Result<(), ExportError> {
    for ancestor in folder.canonicalize()?.ancestors() {
        if ancestor
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("nota"))
            || (selected && ancestor.join("project.json").try_exists()?)
        {
            return Err(ExportError::Invalid(
                "choose a destination outside the project bundle",
            ));
        }
    }
    Ok(())
}

pub(super) fn destination_error(destination: &Path, error: io::Error) -> ExportError {
    if error.kind() == io::ErrorKind::AlreadyExists || fs::symlink_metadata(destination).is_ok() {
        ExportError::DestinationExists(destination.to_owned())
    } else {
        ExportError::Io(error)
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
pub(super) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(windows)]
pub(super) fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

    let from: Vec<_> = from.as_os_str().encode_wide().chain([0]).collect();
    let to: Vec<_> = to.as_os_str().encode_wide().chain([0]).collect();
    // Both paths are NUL-terminated and remain live for the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(
    target_vendor = "apple",
    target_os = "linux",
    target_os = "android",
    windows
)))]
pub(super) fn rename_noreplace(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic rename without replacement is unavailable",
    ))
}
