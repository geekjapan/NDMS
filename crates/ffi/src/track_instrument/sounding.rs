// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::{NotaEngine, access};

use super::{EMPTY, GRAIN, SAMPLER, instrument_at, kind_of, matching_track};

/// # Safety
/// Non-null output points to two writable, aligned 64-bit words.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_sounding_notes(
    handle: *const NotaEngine,
    track: i32,
    output: *mut u64,
) -> i32 {
    if output.is_null() || !output.is_aligned() {
        return 0;
    }
    let bits = access(handle, [0; 2], [0; 2], |engine| {
        let Some((instrument, index)) = instrument_at(engine, track) else {
            return [0; 2];
        };
        if instrument.is_null() || instrument["bypassed"].as_bool() == Some(true) {
            return [0; 2];
        }
        engine
            .instrument_readback()
            .and_then(|readback| readback.sounding_notes(index))
            .unwrap_or_default()
    });
    // SAFETY: Output has room for both words, which are read from a local copy.
    unsafe { output.cast::<[u64; 2]>().write(bits) };
    (bits[0].count_ones() + bits[1].count_ones()) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_sampler_play_position(handle: *const NotaEngine, track: i32) -> f32 {
    access(handle, -1.0, -1.0, |engine| {
        let Ok(index) = matching_track(engine, track, SAMPLER) else {
            return -1.0;
        };
        engine
            .instrument_readback()
            .and_then(|readback| readback.sample_playheads(index))
            .map_or(-1.0, |positions| positions[0])
    })
}

/// # Safety
/// Non-null output points to storage for at least `capacity` floats when positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_grain_play_positions(
    handle: *const NotaEngine,
    track: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Ok(index) = matching_track(engine, track, GRAIN) else {
            return 0;
        };
        let Some(positions) = engine
            .instrument_readback()
            .and_then(|readback| readback.sample_playheads(index))
        else {
            return 0;
        };
        let mut count = 0;
        for position in positions.into_iter().filter(|position| *position >= 0.0) {
            // SAFETY: The caller provided the output capacity and the loop respects it.
            unsafe { output.add(count as usize).write(position) };
            count += 1;
            if count == capacity {
                break;
            }
        }
        count
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_active_voices(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some((_, index)) = instrument_at(engine, track) else {
            return -1;
        };
        engine.active_instrument_voices(index).unwrap_or(-1)
    })
}

/// # Safety
/// Non-null output points to storage for at least `capacity` pitches when positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_held_notes(
    handle: *const NotaEngine,
    track: i32,
    output: *mut i32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some((_, index)) = instrument_at(engine, track) else {
            return 0;
        };
        let Some(readback) = engine.instrument_readback() else {
            return 0;
        };
        let mut pitches = [0; 128];
        let max = (capacity as usize).min(pitches.len());
        let count = readback.held_notes(index, &mut pitches[..max]);
        for (slot, pitch) in pitches[..count].iter().enumerate() {
            // SAFETY: count is at most the caller-provided capacity.
            unsafe { output.add(slot).write(i32::from(*pitch)) };
        }
        count as i32
    })
}

/// # Safety
/// Non-null output points to storage for at least `capacity` floats when positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_instrument_scope(
    handle: *const NotaEngine,
    track: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity < 2 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some((instrument, index)) = instrument_at(engine, track) else {
            return 0;
        };
        let kind = kind_of(instrument);
        let cursor = (kind == Some(18)).then(|| super::twin::record_cursor(engine, track));
        let revision = (kind == Some(18))
            .then(|| super::twin::pattern_revision(engine, track))
            .flatten();
        if engine.instrument_readback().is_none() {
            let _ = engine.session_renderer();
        }
        let Some(readback) = engine.instrument_readback() else {
            return 0;
        };
        let mut initialized = [0.0; ndms_instruments::GRAIN_SCOPE_VALUES];
        // NDMS shows the Bass wheels after the four values that Nota publishes here.
        let published = if kind == Some(7) {
            4
        } else {
            initialized.len()
        };
        let capacity = (capacity as usize).min(published);
        let count = readback.scope(index, &mut initialized[..capacity]);
        if kind == Some(super::RHYTHM) && count > 2 {
            initialized[2] = engine.rhythm_revision(index) as f32;
        }
        if count > 3
            && let Some(revision) = revision
        {
            initialized[3] = revision;
        }
        if count > 24
            && let Some(cursor) = cursor
        {
            initialized[24] = cursor;
        }
        // SAFETY: The caller guarantees storage for at least capacity floats.
        unsafe { std::ptr::copy_nonoverlapping(initialized.as_ptr(), output, count) };
        count as i32
    })
}

/// # Safety
/// Non-null output points to storage for at least `capacity` floats when positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_instrument_output(
    handle: *const NotaEngine,
    track: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some((instrument, index)) = instrument_at(engine, track) else {
            return 0;
        };
        if kind_of(instrument).is_none_or(|kind| kind == EMPTY) {
            return 0;
        }
        if engine.instrument_readback().is_none() {
            let _ = engine.session_renderer();
        }
        let Some(readback) = engine.instrument_readback() else {
            return 0;
        };
        // SAFETY: The caller guarantees this many writable floats.
        let output = unsafe { std::slice::from_raw_parts_mut(output, capacity as usize) };
        readback.output(index, output) as i32
    })
}
