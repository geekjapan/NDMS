// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Sf2Reader.cpp and Sf2Inspect.cpp, Copyright (c) 2026 Nota DAW Team and contributors.

use std::ffi::{CStr, c_char};
use std::fs::{self, File};
use std::ptr;

use ndms_instruments::soundfont::{import_sf2_tsv, inspect_sf2};

use crate::guarded;

enum PathError {
    Missing,
    Invalid,
}

fn open_path(path: *const c_char) -> Result<File, PathError> {
    if path.is_null() {
        return Err(PathError::Missing);
    }
    // SAFETY: Only called from FFI functions whose caller supplies a valid C string.
    let path = unsafe { CStr::from_ptr(path) }
        .to_str()
        .map_err(|_| PathError::Invalid)?;
    if !fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(PathError::Missing);
    }
    File::open(path).map_err(|_| PathError::Missing)
}

fn output(text: &str, out: *mut c_char, cap: i32) -> i32 {
    let Ok(len) = i32::try_from(text.len()) else {
        return 0;
    };
    if !out.is_null() && cap > 0 {
        let count = text.floor_char_boundary(text.len().min(cap as usize - 1));
        // SAFETY: The FFI caller supplies the declared writable output capacity.
        unsafe {
            ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), count);
            out.add(count).write(0);
        }
    }
    len
}

/// # Safety
/// `path` must be null or a readable C string. `out` must be null or writable for a positive `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sf2_inspect(path: *const c_char, out: *mut c_char, cap: i32) -> i32 {
    guarded(0, || {
        let text = match open_path(path) {
            Ok(file) => inspect_sf2(file),
            Err(PathError::Missing) => "status 3\t\n".into(),
            Err(PathError::Invalid) => "status 2\t\n".into(),
        };
        output(&text, out, cap)
    })
}

/// # Safety
/// Non-null `data` and `out` must provide their declared readable and writable capacities.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sf2_inspect_bytes(
    data: *const u8,
    len: i32,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    guarded(0, || {
        if data.is_null() || len <= 0 {
            return output("status 2\t\n", out, cap);
        }
        // SAFETY: The FFI caller supplies the declared readable input capacity.
        let data = unsafe { std::slice::from_raw_parts(data, len as usize) };
        output(&inspect_sf2(std::io::Cursor::new(data)), out, cap)
    })
}

/// # Safety
/// `path` must be null or a readable C string. `out` must be null or writable for a positive `cap`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_sf2_import_preset(
    path: *const c_char,
    bank: i32,
    program: i32,
    index: i32,
    out: *mut c_char,
    cap: i32,
) -> i32 {
    guarded(0, || {
        let text = match open_path(path) {
            Ok(file) => import_sf2_tsv(file, bank, program, index),
            Err(PathError::Missing) if path.is_null() => {
                "error missing\tmissing file path\n".into()
            }
            Err(PathError::Missing) => "error missing\tfile not found\n".into(),
            Err(PathError::Invalid) => "error invalid\tnot an SF2 file\n".into(),
        };
        output(&text, out, cap)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sf2_ffi_error_text_and_buffer_length_are_preserved() {
        let bytes = b"RIFF\x2c\x00\x00\x00sfbk";
        let mut output = [0; 64];
        let capacity = output.len() as i32;
        // SAFETY: The input and output arrays provide their full declared capacities.
        unsafe {
            let len = nota_sf2_inspect_bytes(bytes.as_ptr(), 12, ptr::null_mut(), 0);
            assert_eq!(len, 10);
            assert_eq!(
                nota_sf2_inspect_bytes(bytes.as_ptr(), 12, output.as_mut_ptr(), 5),
                len
            );
            assert_eq!(CStr::from_ptr(output.as_ptr()).to_bytes(), b"stat");
            assert_eq!(
                nota_sf2_inspect_bytes(bytes.as_ptr(), 12, output.as_mut_ptr(), capacity),
                len
            );
            assert_eq!(CStr::from_ptr(output.as_ptr()).to_bytes(), b"status 2\t\n");
            nota_sf2_import_preset(ptr::null(), -1, -1, -1, output.as_mut_ptr(), capacity);
            assert_eq!(
                CStr::from_ptr(output.as_ptr()).to_bytes(),
                b"error missing\tmissing file path\n"
            );
        }
    }
}
