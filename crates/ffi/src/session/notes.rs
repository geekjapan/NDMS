// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::track_clip::{NotaNoteData, decode_notes, encode_notes};

/// # Safety
/// For a positive count, the caller provides `count` initialized `NotaNoteData` records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_set_notes(
    engine: *mut NotaEngine,
    track: i32,
    scene: i32,
    input: *const NotaNoteData,
    count: i32,
) -> NotaResult {
    change(engine, |engine| {
        let count = usize::try_from(count).map_err(|_| INVALID)?;
        if count > isize::MAX as usize / size_of::<NotaNoteData>()
            || (count != 0 && (input.is_null() || !input.is_aligned()))
        {
            return Err(INVALID);
        }
        let index = locate(engine, track, scene)?;
        if integer(&engine.document().manifest()["tracks"][index], "type", 0) != 1
            || slot(engine, track, scene).is_none()
        {
            return Err(INVALID);
        }
        let notes = if count == 0 {
            &[]
        } else {
            // SAFETY: Positive count and checked alignment. Caller supplies initialized records.
            unsafe { std::slice::from_raw_parts(input, count) }
        };
        let notes = decode_notes(engine, notes)?;
        edit_slot(engine, track, scene, |slot| {
            slot["notes"] = json!(notes);
            Ok(())
        })
    })
}

/// # Safety
/// A non-null output is writable for a positive capacity of `NotaNoteData` records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_session_get_notes(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
    output: *mut NotaNoteData,
    capacity: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        if capacity <= 0
            || output.is_null()
            || !output.is_aligned()
            || capacity as usize > isize::MAX as usize / size_of::<NotaNoteData>()
        {
            return 0;
        }
        let authored = slot(engine, track, scene).map_or(&Value::Null, |slot| &slot["notes"]);
        let recorded = Value::Array(crate::recording::session::live_notes(engine, track, scene));
        let mut count = 0;
        for note in encode_notes(authored)
            .chain(encode_notes(&recorded))
            .take(capacity as usize)
        {
            // SAFETY: Iterator bounded by output capacity; uninitialized output is supported.
            unsafe { output.add(count).write(note) };
            count += 1;
        }
        count as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_session_note_count(
    engine: *const NotaEngine,
    track: i32,
    scene: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        let authored = slot(engine, track, scene).map_or(0, |slot| rows(slot, "notes").len());
        let recorded = crate::recording::session::live_notes(engine, track, scene).len();
        i32::try_from(authored.saturating_add(recorded)).unwrap_or(i32::MAX)
    })
}
