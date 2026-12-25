// SPDX-License-Identifier: AGPL-3.0-only

//! Creation of new project and recovery files with owner-only Unix modes.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::Path;

use tempfile::{Builder, TempDir};

/// Open a fresh file within a verified private directory.
pub fn create_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub fn create_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    DirBuilder::new().create(path)
}

pub fn tempdir_in(builder: &mut Builder<'_, '_>, parent: &Path) -> io::Result<TempDir> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let directory = builder.tempdir_in(parent)?;
    verify_directory(directory.path())?;
    Ok(directory)
}

pub fn verify_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};

        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        verify(&File::from(open(path, flags, Mode::empty())?))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Reject an inherited access rule before putting user data in a new file.
pub fn verify(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "new project or recovery entry is accessible to other users",
            ));
        }
    }
    #[cfg(target_os = "macos")]
    if has_extended_acl(file)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "new project or recovery entry inherited a macOS access control list",
        ));
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn has_extended_acl(file: &File) -> io::Result<bool> {
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;

    const ACL_TYPE_EXTENDED: c_int = 0x100;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: c_int, acl_type: c_int) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> c_int;
    }

    // The descriptor stays open for the call. A non-null ACL is owned by us.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(false)
        } else {
            Err(error)
        };
    }
    // Reject ACLs conservatively and free the allocation without changing the file.
    unsafe { acl_free(acl) };
    Ok(true)
}
