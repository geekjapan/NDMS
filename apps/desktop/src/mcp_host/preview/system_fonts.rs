// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{CStr, c_char, c_void};
use std::io;
use std::ptr::NonNull;

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    fn CTFontManagerCopyAvailableFontFamilyNames() -> *mut c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: *const c_void);
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CFStringCompare(left: *const c_void, right: *const c_void, options: usize) -> isize;
    fn CFStringGetCString(
        value: *const c_void,
        buffer: *mut c_char,
        size: isize,
        encoding: u32,
    ) -> u8;
}

struct FamilyNames(NonNull<c_void>);

impl Drop for FamilyNames {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.as_ptr()) }
    }
}

pub(super) fn read() -> io::Result<Vec<String>> {
    const UTF8: u32 = 0x0800_0100;
    const CASE_INSENSITIVE: usize = 1;
    const LOCALIZED: usize = 32;
    let families = NonNull::new(unsafe { CTFontManagerCopyAvailableFontFamilyNames() })
        .map(FamilyNames)
        .ok_or_else(|| io::Error::other("Core Text did not return available font families"))?;
    let array = families.0.as_ptr();
    let count = unsafe { CFArrayGetCount(array) };
    if !(0..=16384).contains(&count) {
        return Err(io::Error::other("Too many installed font families"));
    }
    // Core Text holds the CFString values until the array is released.
    let mut ordered: Vec<_> = (0..count)
        .map(|index| unsafe { CFArrayGetValueAtIndex(array, index) })
        .collect();
    ordered.sort_by(|&left, &right| {
        unsafe { CFStringCompare(left, right, LOCALIZED | CASE_INSENSITIVE) }.cmp(&0)
    });
    ordered.dedup_by(|&mut left, &mut right| unsafe {
        CFStringCompare(left, right, CASE_INSENSITIVE) == 0
    });
    let mut names = Vec::with_capacity(ordered.len());
    let mut buffer = [0; 513];
    for value in ordered {
        if unsafe { CFStringGetCString(value, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) }
            == 0
        {
            return Err(io::Error::other(
                "Could not read an installed font family name",
            ));
        }
        let family = unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_str()
            .map_err(io::Error::other)?;
        names.push(family.to_owned());
    }
    Ok(names)
}
