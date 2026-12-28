// SPDX-License-Identifier: AGPL-3.0-only

use super::{BrowserState, Stamp, bundle_name, manifest_file};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(crate) struct ProjectTarget {
    pub(crate) path: PathBuf,
    pub(super) revision: ProjectRevision,
    pub(super) trashed: bool,
}

#[derive(Debug)]
pub(crate) enum ProjectAction {
    Open(ProjectTarget),
    Reveal(ProjectTarget),
    Trash(ProjectTarget),
    Restore(ProjectTarget),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Deserialize, Serialize)]
pub(super) struct ProjectRevision {
    bundle: Revision,
    manifest: Revision,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Deserialize, Serialize)]
struct Revision {
    identity: (u64, u64),
    stamp: Stamp,
    change: (i64, i64),
    owned: bool,
}

impl Revision {
    fn read(file: &File) -> Option<Self> {
        let metadata = file.metadata().ok()?;
        #[cfg(unix)]
        let (identity, change, owned) = {
            use std::os::unix::fs::MetadataExt;

            unsafe extern "C" {
                fn geteuid() -> u32;
            }
            // SAFETY: geteuid has no arguments or memory preconditions.
            let owned = metadata.uid() == unsafe { geteuid() };
            (
                (metadata.dev(), metadata.ino()),
                (metadata.ctime(), metadata.ctime_nsec()),
                owned,
            )
        };
        #[cfg(windows)]
        let (identity, change, owned) = {
            use std::{mem::size_of, os::windows::io::AsRawHandle, ptr};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandleEx,
            };

            let mut info = FILE_BASIC_INFO::default();
            // SAFETY: the handle is live and the output buffer matches FileBasicInfo.
            if unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileBasicInfo,
                    ptr::from_mut(&mut info).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                )
            } == 0
            {
                return None;
            }
            (
                ndms_project::windows_files::file_identity(file).ok()?,
                (info.ChangeTime, info.CreationTime),
                windows_owned(file),
            )
        };
        Some(Self {
            identity,
            stamp: Stamp::from_metadata(metadata)?,
            change,
            owned,
        })
    }
}

#[cfg(windows)]
fn windows_owned(file: &File) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{self, null_mut};
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Security::{
            EqualSid, GetKernelObjectSecurity, GetSecurityDescriptorOwner, GetTokenInformation,
            OWNER_SECURITY_INFORMATION, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            READ_CONTROL, ReOpenFile,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    // SAFETY: ReOpenFile accepts the live file handle. The two aligned buffers below are
    // valid for the supplied lengths. The SIDs are used only while those buffers are live.
    unsafe {
        let file = ReOpenFile(
            file.as_raw_handle(),
            READ_CONTROL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_FLAG_BACKUP_SEMANTICS,
        );
        if file == INVALID_HANDLE_VALUE {
            return false;
        }
        let file = OwnedHandle::from_raw_handle(file);
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut owner_buffer = [0usize; 32];
        let mut token_buffer = [0usize; 32];
        let descriptor = owner_buffer.as_mut_ptr().cast();
        let mut length = 0;
        if GetKernelObjectSecurity(
            file.as_raw_handle(),
            OWNER_SECURITY_INFORMATION,
            descriptor,
            std::mem::size_of_val(&owner_buffer) as u32,
            &mut length,
        ) == 0
            || GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                token_buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(&token_buffer) as u32,
                &mut length,
            ) == 0
        {
            return false;
        }
        let mut owner = null_mut();
        let mut defaulted = 0;
        if GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted) == 0
            || owner.is_null()
        {
            return false;
        }
        let user = ptr::read(token_buffer.as_ptr().cast::<TOKEN_USER>());
        EqualSid(owner, user.User.Sid) != 0
    }
}

impl ProjectRevision {
    pub(super) fn read(bundle: &File, manifest: &File) -> Option<Self> {
        Some(Self {
            bundle: Revision::read(bundle)?,
            manifest: Revision::read(manifest)?,
        })
    }

    pub(super) fn owns_directory(directory: &File) -> bool {
        Revision::read(directory).is_some_and(|revision| revision.owned)
    }

    pub(super) fn receipt_name(bundle: &File) -> Option<String> {
        let (device, index) = Revision::read(bundle)?.identity;
        Some(format!(".ndms-restore-v2-{device:016x}-{index:016x}"))
    }

    pub(super) fn owned(self) -> bool {
        self.bundle.owned && self.manifest.owned
    }
}

impl BrowserState {
    pub(crate) fn take_project_action(&mut self) -> Option<ProjectAction> {
        self.projects.action.take()
    }

    pub(crate) fn project_trash_root_contains(&self, path: &Path) -> bool {
        self.preferences
            .projects_folder
            .as_deref()
            .is_some_and(|folder| path.parent() == Some(folder))
    }

    pub(crate) fn validate_project_target(
        &self,
        target: &ProjectTarget,
        known: bool,
    ) -> Result<File, &'static str> {
        let path = &target.path;
        let original = target.original_path();
        let source = original.as_deref().unwrap_or(path);
        let approved = self.project_trash_root_contains(source) || (original.is_none() && known);
        if !bundle_name(path) || !approved {
            return Err(
                "The project is outside the known projects and the selected Projects folder.",
            );
        }
        let changed =
            "The project changed or is no longer available. Reopen its menu and try again.";
        let (manifest, bundle) = manifest_file(path).map_err(|_| changed)?;
        if ProjectRevision::read(&bundle, &manifest) != Some(target.revision) {
            return Err(changed);
        }
        Ok(bundle)
    }
}

impl ProjectTarget {
    pub(crate) fn original_path(&self) -> Option<PathBuf> {
        if self.trashed {
            super::trash::original_path(&self.path)
        } else {
            None
        }
    }

    pub(crate) fn move_to_trash(&self) -> io::Result<()> {
        super::trash::store(self)
    }

    pub(crate) fn restore(&self) -> io::Result<()> {
        super::trash::restore(self)
    }

    pub(super) fn verify_revision(&self, bundle: &File, manifest: &File) -> io::Result<()> {
        if self.user_owned() && ProjectRevision::read(bundle, manifest) == Some(self.revision) {
            Ok(())
        } else {
            Err(io::Error::other(
                "The project changed or is no longer available.",
            ))
        }
    }

    pub(super) fn verify_moved_bundle(&self, bundle: &File, manifest: &File) -> io::Result<()> {
        if ProjectRevision::read(bundle, manifest).is_some_and(|revision| {
            revision.bundle.identity == self.revision.bundle.identity
                && revision.manifest == self.revision.manifest
        }) {
            Ok(())
        } else {
            Err(io::Error::other("The source changed during the move."))
        }
    }

    pub(crate) fn is_at(&self, path: &Path) -> bool {
        self.path == path
            || manifest_file(path)
                .ok()
                .and_then(|(_, bundle)| Revision::read(&bundle))
                .is_some_and(|revision| revision.identity == self.revision.bundle.identity)
    }

    pub(crate) fn user_owned(&self) -> bool {
        self.revision.owned()
    }
}
