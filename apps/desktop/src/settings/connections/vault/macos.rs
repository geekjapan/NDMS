// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Error, Native, Token, Vault};
use std::{ffi::c_void, ptr, slice};

type Ref = *mut c_void;
const SERVICE: &[u8] = b"NDMS";
const NOT_FOUND: i32 = -25300;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecKeychainFindGenericPassword(
        keychain: Ref,
        service_len: u32,
        service: *const u8,
        account_len: u32,
        account: *const u8,
        length: *mut u32,
        data: *mut Ref,
        item: *mut Ref,
    ) -> i32;
    fn SecKeychainAddGenericPassword(
        keychain: Ref,
        service_len: u32,
        service: *const u8,
        account_len: u32,
        account: *const u8,
        length: u32,
        data: *const u8,
        item: *mut Ref,
    ) -> i32;
    fn SecKeychainItemModifyAttributesAndData(
        item: Ref,
        attrs: Ref,
        length: u32,
        data: *const u8,
    ) -> i32;
    fn SecKeychainItemFreeContent(attrs: Ref, data: Ref) -> i32;
    fn SecKeychainItemDelete(item: Ref) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(item: *const c_void);
}

#[derive(Default)]
struct Item {
    handle: Ref,
    data: Ref,
    length: u32,
}

impl Drop for Item {
    fn drop(&mut self) {
        // Security.framework returns the item and password with separate release functions.
        unsafe {
            if !self.data.is_null() {
                SecKeychainItemFreeContent(ptr::null_mut(), self.data);
            }
            if !self.handle.is_null() {
                CFRelease(self.handle);
            }
        }
    }
}

impl Native {
    fn find(&self, read: bool) -> Result<Option<Item>, Error> {
        let mut item = Item::default();
        let status = unsafe {
            SecKeychainFindGenericPassword(
                ptr::null_mut(),
                SERVICE.len() as u32,
                SERVICE.as_ptr(),
                self.account.len() as u32,
                self.account.as_ptr(),
                if read {
                    &mut item.length
                } else {
                    ptr::null_mut()
                },
                if read {
                    &mut item.data
                } else {
                    ptr::null_mut()
                },
                &mut item.handle,
            )
        };
        match status {
            0 if !item.handle.is_null() => Ok(Some(item)),
            NOT_FOUND => Ok(None),
            _ => Err(Error::Failed),
        }
    }
}

impl Vault for Native {
    fn load(&self) -> Result<Option<Token>, Error> {
        let Some(item) = self.find(true)? else {
            return Ok(None);
        };
        if item.data.is_null() || item.length > 1024 {
            return Err(Error::Failed);
        }
        let bytes = unsafe { slice::from_raw_parts(item.data.cast(), item.length as usize) };
        Token::parse(String::from_utf8(bytes.to_vec()).map_err(|_| Error::Failed)?).map(Some)
    }

    fn save(&self, token: &Token) -> bool {
        let len = token.0.len() as u32;
        let data = token.0.as_ptr();
        match self.find(false) {
            Ok(Some(item)) => unsafe {
                SecKeychainItemModifyAttributesAndData(item.handle, ptr::null_mut(), len, data) == 0
            },
            Ok(None) => unsafe {
                SecKeychainAddGenericPassword(
                    ptr::null_mut(),
                    SERVICE.len() as u32,
                    SERVICE.as_ptr(),
                    self.account.len() as u32,
                    self.account.as_ptr(),
                    len,
                    data,
                    ptr::null_mut(),
                ) == 0
            },
            Err(_) => false,
        }
    }

    fn forget(&self) -> bool {
        match self.find(false) {
            Ok(Some(item)) => unsafe { SecKeychainItemDelete(item.handle) == 0 },
            Ok(None) => true,
            Err(_) => false,
        }
    }
}
