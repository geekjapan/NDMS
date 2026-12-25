// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    ffi::OsStr,
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::{NonNull, null_mut},
};

use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

pub(crate) fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

pub(crate) fn random_name(prefix: &str) -> io::Result<String> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    let suffix: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{prefix}{suffix}"))
}

pub(crate) unsafe fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: caller gives ownership of a valid unowned Win32 handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

pub(crate) fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct Local<T>(NonNull<T>);

impl<T> Drop for Local<T> {
    fn drop(&mut self) {
        // SAFETY: these pointers are owned LocalAlloc results from Windows conversion APIs.
        unsafe { LocalFree(self.0.as_ptr().cast()) };
    }
}

pub(crate) struct PrivateAttributes {
    _descriptor: Local<std::ffi::c_void>,
    pub(crate) attributes: SECURITY_ATTRIBUTES,
}

impl PrivateAttributes {
    pub(crate) fn new(inherit_into_children: bool) -> io::Result<Self> {
        let sid = user_sid()?;
        let inheritance = if inherit_into_children { "OICI" } else { "" };
        let rule = format!("D:P(A;{inheritance};FA;;;SY)(A;{inheritance};FA;;;{sid})");
        let rule = wide(OsStr::new(&rule));
        let mut descriptor = null_mut();
        // SAFETY: rule is NUL-terminated and output receives an owned allocated descriptor.
        checked(unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rule.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        })?;
        let descriptor = Local(
            NonNull::new(descriptor)
                .ok_or_else(|| io::Error::other("empty private security descriptor"))?,
        );
        Ok(Self {
            attributes: SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0.as_ptr(),
                bInheritHandle: 0,
            },
            _descriptor: descriptor,
        })
    }
}

fn user_sid() -> io::Result<String> {
    let mut token = null_mut();
    // SAFETY: only the current process token, and only read access, is requested.
    checked(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    // SAFETY: successful OpenProcessToken returned an owned handle.
    let token = unsafe { owned(token) }?;
    let mut required = 0;
    // SAFETY: documented sizing query with no buffer.
    let result = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            null_mut(),
            0,
            &mut required,
        )
    };
    let insufficient = io::Error::last_os_error();
    if result != 0
        || insufficient.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        || required > 8192
        || (required as usize) < size_of::<TOKEN_USER>()
    {
        return Err(io::Error::other("cannot size worker user SID"));
    }
    // Allocate pointer-aligned space for TOKEN_USER and its variable-length SID.
    let mut bytes = vec![0usize; (required as usize).div_ceil(size_of::<usize>())];
    // SAFETY: the aligned output allocation is sized to the documented requirement.
    checked(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            bytes.as_mut_ptr().cast(),
            size_of_val(bytes.as_slice()) as u32,
            &mut required,
        )
    })?;
    // SAFETY: GetTokenInformation initialized a TOKEN_USER and its embedded SID.
    let user = unsafe { &*bytes.as_ptr().cast::<TOKEN_USER>() };
    let mut sid = null_mut();
    // SAFETY: the SID remains live for the call, which returns a NUL-terminated string.
    checked(unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) })?;
    let sid = Local(NonNull::new(sid).ok_or_else(|| io::Error::other("empty user SID"))?);
    // SAFETY: documented ConvertSidToStringSidW successful output is NUL-terminated.
    let size = unsafe {
        (0..)
            .take_while(|&index| *sid.0.as_ptr().add(index) != 0)
            .count()
    };
    // SAFETY: length was obtained from the same still-live string.
    String::from_utf16(unsafe { std::slice::from_raw_parts(sid.0.as_ptr(), size) })
        .map_err(io::Error::other)
}
