// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{ffi::c_char, path::Path};

use ndms_import::aurora::read_wavetable;

use super::{NotaAuroraTable, Table, register_table};
use crate::{guarded, instruments::text};

/// # Safety
/// The path is a readable NUL-terminated UTF-8 string. The output must be writable for one handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_aurora_table_build(
    path: *const c_char,
    out: *mut *mut NotaAuroraTable,
) -> i32 {
    guarded(-5, || {
        if path.is_null() || out.is_null() || !out.is_aligned() {
            return -5;
        }
        let Ok(path) = (unsafe { text(path) }) else {
            return -5;
        };
        let path = Path::new(path);
        let decoded = match read_wavetable(path) {
            Ok(decoded) => decoded,
            Err(error) => return error as i32,
        };
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let Ok(mut table) = Table::new(decoded.samples, name, i32::from(decoded.origin)) else {
            return -5;
        };
        table.truncated_length = decoded.truncated_length;
        table.truncated_frames = decoded.truncated_frames;
        unsafe { register_table(table, out) }
    })
}
