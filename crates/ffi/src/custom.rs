// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod presets;

pub(crate) use presets::PresetTags;

use std::ffi::{CStr, c_char};
use std::ptr;

const MAX_TEXT: usize = 4096;

fn valid_pointer<T>(pointer: *const T) -> bool {
    !pointer.is_null() && pointer.is_aligned()
}

unsafe fn read_text<'a>(pointer: *const c_char) -> Result<&'a str, ()> {
    if pointer.is_null() {
        return Ok("");
    }
    let text = unsafe { CStr::from_ptr(pointer) }
        .to_str()
        .map_err(|_| ())?;
    if text.len() > MAX_TEXT {
        Err(())
    } else {
        Ok(text)
    }
}

unsafe fn write_text(output: *mut c_char, capacity: i32, text: &str) {
    if output.is_null() || capacity <= 0 {
        return;
    }
    let mut size = text.len().min(capacity as usize - 1);
    while !text.is_char_boundary(size) {
        size -= 1;
    }
    unsafe {
        ptr::copy_nonoverlapping(text.as_ptr().cast(), output, size);
        ptr::write(output.add(size), 0);
    }
}

mod program;

pub(crate) use program::CustomState;
pub use program::NotaCustomError;

pub(crate) use program::{cv_slots, empty_row, empty_state, restore_legacy};

#[cfg(test)]
pub(crate) use program::{
    nota_engine_custom_param_display, nota_engine_custom_program_load, nota_engine_custom_set,
    nota_engine_custom_set_trusted,
};
