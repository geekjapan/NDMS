// SPDX-License-Identifier: AGPL-3.0-only

use super::{ProjectRevision, ProjectTarget, bundle_file, open_directory};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use ndms_project::LockedFile;
use ndms_scripts::LibraryDirectory;
use serde::{Deserialize, Serialize};

const FOLDER: &str = ".ndms-project-trash";

pub(super) fn folder(root: &Path) -> PathBuf {
    root.join(FOLDER)
}

pub(super) fn stored_path(original: &Path) -> Option<PathBuf> {
    Some(folder(original.parent()?).join(original.file_name()?))
}

pub(super) fn original_path(stored: &Path) -> Option<PathBuf> {
    let parent = stored.parent()?;
    if parent.file_name()? != FOLDER {
        return None;
    }
    Some(parent.parent()?.join(stored.file_name()?))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub(super) enum Recovery {
    Ready,
    ReviewRequired,
}

const MAX_RECEIPT_BYTES: u64 = 4096;

pub(super) fn recovery(
    path: &Path,
    bundle: &File,
    revision: Option<ProjectRevision>,
) -> Option<Recovery> {
    let name = path.file_name()?;
    let trash = open_directory(path.parent()?).ok()?;
    verify_trash(&trash).ok()?;
    let receipt = ProjectRevision::receipt_name(bundle)?;
    match read_receipt(&trash, &receipt) {
        Ok(record)
            if record == name.as_encoded_bytes()
                && revision.is_some_and(ProjectRevision::owned) =>
        {
            Some(Recovery::Ready)
        }
        Ok(_) => Some(Recovery::ReviewRequired),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(Recovery::ReviewRequired),
    }
}

fn verify_trash(trash: &File) -> io::Result<()> {
    if !ProjectRevision::owns_directory(trash) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Could not verify ownership of the Project Trash directory.",
        ));
    }
    ndms_storage::private::verify(trash)
}

fn read_receipt(trash: &File, receipt: &str) -> io::Result<Vec<u8>> {
    let file = bundle_file(trash, Path::new(receipt))?;
    ndms_storage::private::verify(&file)?;
    if file.metadata()?.len() > MAX_RECEIPT_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut name = Vec::new();
    file.take(MAX_RECEIPT_BYTES + 1).read_to_end(&mut name)?;
    Ok(name)
}

fn require_receipt(
    trash: &File,
    trash_path: &Path,
    bundle: &File,
    target: &ProjectTarget,
    create_trash: bool,
) -> io::Result<()> {
    verify_trash(trash)?;
    let receipt = ProjectRevision::receipt_name(bundle).ok_or(io::ErrorKind::InvalidData)?;
    let basename = target
        .path
        .file_name()
        .ok_or(io::ErrorKind::InvalidInput)?
        .as_encoded_bytes();
    match read_receipt(trash, &receipt) {
        Ok(record) if record == basename => {
            #[cfg(unix)]
            if create_trash {
                trash.sync_all()?;
            }
            return Ok(());
        }
        Err(error) if create_trash && error.kind() == io::ErrorKind::NotFound => {}
        _ => {
            return Err(io::Error::other(
                "Could not verify the Project Trash record. Any moved bundle remains available for manual recovery.",
            ));
        }
    }

    let directory = LibraryDirectory::open(trash_path, false)?;
    directory.check_handle(trash)?;
    let staged = directory.stage_with(|file| {
        ndms_storage::private::verify(file)?;
        file.write_all(basename)
    })?;
    if let Err(error) = staged.publish_new(&receipt) {
        let existing = read_receipt(trash, &receipt);
        if !existing.is_ok_and(|record| record == basename) {
            return Err(error);
        }
    }
    directory.check_current()?;
    #[cfg(unix)]
    trash.sync_all()?;
    Ok(())
}

fn verify_restorable_manifest(manifest: &File) -> io::Result<()> {
    let limit = super::MAX_MANIFEST_BYTES;
    let mut bytes = Vec::new();
    manifest.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit
        || ndms_project::ProjectDocument::inspect_manifest(&bytes).is_err()
    {
        return Err(io::Error::other(
            "The project manifest needs review. Recover the bundle manually from Project Trash.",
        ));
    }
    Ok(())
}

pub(super) fn store(target: &ProjectTarget) -> io::Result<()> {
    let destination = stored_path(&target.path).ok_or(io::ErrorKind::InvalidInput)?;
    relocate(target, &destination, true)
}

impl ProjectTarget {
    pub(in crate::browser) fn lock_for_system_trash(&self) -> io::Result<LockedFile> {
        let (manifest, bundle) = super::manifest_file(&self.path)?;
        let bundle = LockedFile::try_exclusive(bundle).map_err(io::Error::other)?;
        self.verify_revision(&bundle, &manifest)?;
        if self.original_path().is_none()
            || recovery(&self.path, &bundle, Some(self.revision)) != Some(Recovery::Ready)
        {
            return Err(io::Error::other(
                "The Project Trash recovery record needs review.",
            ));
        }
        verify_restorable_manifest(&manifest)?;
        Ok(bundle)
    }
}

pub(super) fn restore(target: &ProjectTarget) -> io::Result<()> {
    let destination = original_path(&target.path).ok_or(io::ErrorKind::InvalidInput)?;
    relocate(target, &destination, false)
}

#[cfg(unix)]
fn relocate(target: &ProjectTarget, destination: &Path, create_trash: bool) -> io::Result<()> {
    relocate_unix(target, destination, create_trash, rename_bundle)
}

#[cfg(unix)]
pub(super) fn rename_bundle(
    from: &std::fs::File,
    name: &std::ffi::OsStr,
    to: &std::fs::File,
) -> io::Result<()> {
    rustix::fs::renameat_with(from, name, to, name, rustix::fs::RenameFlags::NOREPLACE)?;
    Ok(())
}

#[cfg(unix)]
pub(super) fn relocate_unix(
    target: &ProjectTarget,
    destination: &Path,
    create_trash: bool,
    rename: impl FnOnce(&std::fs::File, &std::ffi::OsStr, &std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags, fstat, mkdirat, openat};

    let root_path = if create_trash {
        &target.path
    } else {
        destination
    }
    .parent()
    .ok_or(io::ErrorKind::InvalidInput)?;
    let root = open_directory(root_path)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let open_trash = |root: &File| openat(root, FOLDER, flags, Mode::empty()).map(File::from);
    let name = target.path.file_name().ok_or(io::ErrorKind::InvalidInput)?;

    let source = if create_trash {
        None
    } else {
        Some(open_trash(&root)?)
    };
    let bundle = File::from(openat(
        source.as_ref().unwrap_or(&root),
        name,
        flags,
        Mode::empty(),
    )?);
    let bundle = LockedFile::try_exclusive(bundle).map_err(io::Error::other)?;
    let manifest = bundle_file(&bundle, Path::new("project.json"))?;
    target.verify_revision(&bundle, &manifest)?;

    let trash = if let Some(trash) = source {
        trash
    } else {
        match mkdirat(&root, FOLDER, Mode::RUSR | Mode::WUSR | Mode::XUSR) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        open_trash(&root)?
    };
    let (from, to) = if create_trash {
        (&root, &trash)
    } else {
        (&trash, &root)
    };
    let directory_id = |dir: &File| fstat(dir).map(|stat| (stat.st_dev, stat.st_ino));
    let verify_locations = || -> io::Result<()> {
        let current_root = open_directory(root_path)?;
        if directory_id(&current_root)? != directory_id(&root)?
            || directory_id(&open_trash(&current_root)?)? != directory_id(&trash)?
        {
            return Err(io::Error::other(
                "The Projects folder or its Trash was replaced.",
            ));
        }
        Ok(())
    };

    verify_locations()?;
    require_receipt(&trash, &folder(root_path), &bundle, target, create_trash)?;
    let current = File::from(openat(from, name, flags, Mode::empty())?);
    let current_manifest = bundle_file(&current, Path::new("project.json"))?;
    target.verify_revision(&current, &current_manifest)?;
    if !create_trash {
        verify_restorable_manifest(&current_manifest)?;
    }
    rename(from, name, to)?;

    // POSIX rename checks the destination, not the source inode. Keep any raced data recoverable.
    let moved = (|| {
        verify_locations()?;
        let current = File::from(openat(to, name, flags, Mode::empty())?);
        let manifest = bundle_file(&current, Path::new("project.json"))?;
        target.verify_moved_bundle(&current, &manifest)
    })();
    if let Err(error) = moved {
        if let Err(rollback) = rename_bundle(to, name, from) {
            return Err(io::Error::other(format!(
                "{error} Could not put the moved data back: {rollback}. Check both the Projects folder and its Project Trash."
            )));
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(windows)]
fn relocate(target: &ProjectTarget, destination: &Path, create_trash: bool) -> io::Result<()> {
    use std::{
        fs,
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle},
        },
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_TRAVERSE, ReOpenFile,
            SYNCHRONIZE,
        },
    };

    let source_parent = target.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let destination_parent = destination.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let source_ancestors = ndms_project::windows_files::lock_directory(source_parent, false)?;
    if create_trash {
        match fs::create_dir(destination_parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let destination_ancestors =
        ndms_project::windows_files::lock_directory(destination_parent, false)?;
    let bundle = File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | FILE_TRAVERSE | SYNCHRONIZE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&target.path)?;
    let attributes = {
        use std::os::windows::fs::MetadataExt;
        bundle.metadata()?.file_attributes()
    };
    if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
        != FILE_ATTRIBUTE_DIRECTORY
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let manifest = bundle_file(&bundle, Path::new("project.json"))?;
    target.verify_revision(&bundle, &manifest)?;
    // SAFETY: ReOpenFile uses the verified handle and returns a new owned handle on success.
    let pinned = unsafe {
        ReOpenFile(
            manifest.as_raw_handle(),
            FILE_GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            0,
        )
    };
    if pinned == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful ReOpenFile result has not been transferred or closed.
    let pinned = unsafe { File::from_raw_handle(pinned) };
    drop(manifest);
    target.verify_revision(&bundle, &pinned)?;
    if !create_trash {
        verify_restorable_manifest(&pinned)?;
    }
    let trash = if create_trash {
        &destination_ancestors
    } else {
        &source_ancestors
    };
    let trash_path = if create_trash {
        destination_parent
    } else {
        source_parent
    };
    require_receipt(
        trash.last().expect("the opened Trash directory"),
        trash_path,
        &bundle,
        target,
        create_trash,
    )?;

    rename_windows(&bundle, destination)?;
    let checked = (|| {
        let current = bundle_file(&bundle, Path::new("project.json"))?;
        // Query the moved entry. Wine can resolve a reopened child handle against the old path.
        target.verify_moved_bundle(&bundle, &current)
    })();
    if let Err(error) = checked {
        if let Err(rollback) = rename_windows(&bundle, &target.path) {
            return Err(io::Error::other(format!(
                "{error} Could not put the moved data back ({rollback}). Check both the Projects folder and its Project Trash."
            )));
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(windows)]
fn rename_windows(bundle: &File, destination: &Path) -> io::Result<()> {
    use std::{
        mem::{offset_of, size_of},
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_RENAME_INFO, FileRenameInfo, SetFileInformationByHandle,
    };

    let path: Vec<u16> = destination.as_os_str().encode_wide().collect();
    let offset = offset_of!(FILE_RENAME_INFO, FileName);
    let bytes = path.len() * size_of::<u16>();
    let length = offset + bytes + size_of::<u16>();
    let mut info =
        vec![FILE_RENAME_INFO::default(); length.div_ceil(size_of::<FILE_RENAME_INFO>())];
    info[0].FileNameLength = u32::try_from(bytes).map_err(io::Error::other)?;
    // SAFETY: FILE_RENAME_INFO is aligned and zeroed, including ReplaceIfExists and RootDirectory.
    // The buffer has room for the counted UTF-16 filename and a final zero.
    unsafe {
        let buffer = info.as_mut_ptr().cast::<u8>().add(offset).cast::<u16>();
        ptr::copy_nonoverlapping(path.as_ptr(), buffer, path.len());
        buffer.add(path.len()).write(0);
        if SetFileInformationByHandle(
            bundle.as_raw_handle(),
            FileRenameInfo,
            info.as_ptr().cast(),
            u32::try_from(length).map_err(io::Error::other)?,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
