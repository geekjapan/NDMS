// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Error, Native, Token, Vault};
use std::{ffi::c_void, ptr, slice};
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME, GetLastError};

const GENERIC: u32 = 1;
const LOCAL_MACHINE: u32 = 2;

#[repr(C)]
struct Credential {
    flags: u32,
    kind: u32,
    target: *mut u16,
    comment: *mut u16,
    written: FILETIME,
    size: u32,
    blob: *mut u8,
    persist: u32,
    count: u32,
    attributes: *mut c_void,
    alias: *mut u16,
    user: *mut u16,
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn CredReadW(target: *const u16, kind: u32, flags: u32, out: *mut *mut Credential) -> i32;
    fn CredWriteW(credential: *const Credential, flags: u32) -> i32;
    fn CredDeleteW(target: *const u16, kind: u32, flags: u32) -> i32;
    fn CredFree(buffer: *mut c_void);
}

impl Native {
    fn target(&self) -> Vec<u16> {
        format!("NDMS:{}\0", self.account).encode_utf16().collect()
    }
}

impl Vault for Native {
    fn load(&self) -> Result<Option<Token>, Error> {
        let mut ptr = ptr::null_mut();
        let target = self.target();
        // CredReadW owns the whole allocation including the blob until CredFree.
        unsafe {
            if CredReadW(target.as_ptr(), GENERIC, 0, &mut ptr) == 0 {
                return if GetLastError() == ERROR_NOT_FOUND {
                    Ok(None)
                } else {
                    Err(Error::Failed)
                };
            }
            let credential = &*ptr;
            let value = if credential.blob.is_null() || credential.size > 1024 {
                Err(Error::Failed)
            } else {
                let bytes = slice::from_raw_parts(credential.blob, credential.size as usize);
                String::from_utf8(bytes.to_vec()).map_err(|_| Error::Failed)
            };
            CredFree(ptr.cast());
            Token::parse(value?).map(Some)
        }
    }

    fn save(&self, token: &Token) -> bool {
        let mut target = self.target();
        let mut user: Vec<_> = self.account.encode_utf16().chain([0]).collect();
        let credential = Credential {
            kind: GENERIC,
            target: target.as_mut_ptr(),
            size: token.0.len() as u32,
            blob: token.0.as_ptr().cast_mut(),
            persist: LOCAL_MACHINE,
            user: user.as_mut_ptr(),
            ..unsafe { std::mem::zeroed() }
        };
        // CredWriteW copies these buffers before returning.
        unsafe { CredWriteW(&credential, 0) != 0 }
    }

    fn forget(&self) -> bool {
        let target = self.target();
        unsafe {
            CredDeleteW(target.as_ptr(), GENERIC, 0) != 0 || GetLastError() == ERROR_NOT_FOUND
        }
    }
}
