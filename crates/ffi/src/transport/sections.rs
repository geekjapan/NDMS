// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Section list semantics follow Nota ea4778c2.

use std::ffi::{CStr, CString, c_char};

use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, change};

use super::read_rows;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaSection {
    start_beat: f64,
    length_beats: f64,
    name_utf8: *const c_char,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(align_of::<NotaSection>() == align_of::<f64>());
    assert!(offset_of!(NotaSection, start_beat) == 0);
    assert!(offset_of!(NotaSection, length_beats) == 8);
    assert!(offset_of!(NotaSection, name_utf8) == 16);
    if align_of::<f64>() == 8 {
        assert!(size_of::<NotaSection>() == 24);
    }
};

fn sections(manifest: &Value) -> &[Value] {
    manifest["sections"].as_array().map_or(&[], Vec::as_slice)
}

#[unsafe(no_mangle)]
/// # Safety
/// For a positive count, rows must point to count readable initialized entries.
/// Each non-null name must be a readable NUL-terminated UTF-8 string.
pub unsafe extern "C" fn nota_engine_set_sections(
    handle: *mut NotaEngine,
    rows: *const NotaSection,
    count: i32,
    checkpoint: i32,
) -> NotaResult {
    change(handle, |engine| {
        let rows = unsafe { read_rows(rows, count)? };
        let mut accepted = Vec::new();
        accepted
            .try_reserve_exact(rows.len())
            .map_err(|_| NotaResult::Unknown)?;
        for row in rows {
            if row.length_beats <= 0.0 || row.length_beats.is_nan() {
                continue;
            }
            let start = row.start_beat.max(0.0);
            if !start.is_finite()
                || !row.length_beats.is_finite()
                || !(start + row.length_beats).is_finite()
            {
                return Err(NotaResult::InvalidArg);
            }
            let name = if row.name_utf8.is_null() {
                ""
            } else {
                unsafe { CStr::from_ptr(row.name_utf8) }
                    .to_str()
                    .map_err(|_| NotaResult::InvalidArg)?
            };
            accepted.push((start, row.length_beats, name));
        }
        accepted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let edit =
            move |manifest: &mut Value| {
                manifest["sections"] = Value::Array(accepted.into_iter()
                .map(|(start, length, name)| json!({"start":start,"length":length,"name":name}))
                .collect());
                Ok(())
            };
        if checkpoint != 0 {
            engine.edit_manifest(edit)
        } else {
            engine.edit_live_manifest(edit)
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_section_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::try_from(sections(engine.document().manifest()).len()).unwrap_or(0)
    })
}

fn section_number(handle: *const NotaEngine, index: i32, field: &str) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        sections(engine.document().manifest())
            .get(index as usize)
            .and_then(|section| section[field].as_f64())
            .unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_section_start(handle: *const NotaEngine, index: i32) -> f64 {
    section_number(handle, index, "start")
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_section_length(handle: *const NotaEngine, index: i32) -> f64 {
    section_number(handle, index, "length")
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_section_name(handle: *const NotaEngine, index: i32) -> *const c_char {
    let empty = c"".as_ptr();
    access(handle, empty, empty, |engine| {
        let Ok(index) = usize::try_from(index) else {
            return empty;
        };
        if let Some(Some(name)) = engine.section_name_cache().get(index) {
            return name.as_ptr();
        }
        let Some(section) = sections(engine.document().manifest()).get(index) else {
            return empty;
        };
        let name = section["name"].as_str().unwrap_or_default();
        let Ok(name) = CString::new(name) else {
            return empty;
        };
        let cache = engine.section_name_cache();
        if cache.len() <= index {
            if cache.try_reserve_exact(index + 1 - cache.len()).is_err() {
                return empty;
            }
            cache.resize_with(index + 1, || None);
        }
        cache[index].insert(name).as_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_section_overlaps(handle: *const NotaEngine, index: i32) -> i32 {
    const EPSILON: f64 = 1e-6;
    access(handle, 0, 0, |engine| {
        let rows = sections(engine.document().manifest());
        let range = |row: &Value| {
            let start = row["start"].as_f64().unwrap_or(0.0);
            (start, start + row["length"].as_f64().unwrap_or(0.0))
        };
        let Some(row) = rows.get(index as usize) else {
            return 0;
        };
        let (start, end) = range(row);
        i32::from(
            rows.iter()
                .enumerate()
                .filter(|(other, _)| *other != index as usize)
                .map(|(_, row)| range(row))
                .any(|(a, b)| end.min(b) - start.max(a) > EPSILON),
        )
    })
}
