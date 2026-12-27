// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod articulation;
mod midi;
pub(crate) use midi::midi_source_indices;
mod output;

use crate::{
    NotaEngine, NotaResult, access, change,
    state::{Engine, MASTER_TRACK_ID},
};
use serde_json::{Value, json};
use std::{
    ffi::{CStr, c_char},
    ptr, slice,
};

const CHANNELS: usize = 64;
const MAX_TEXT: usize = 64 * 1024;

#[derive(Default)]
pub(crate) struct Runtime {
    pub(crate) test_input_channels: usize,
    pub(crate) disabled_inputs: u64,
    output: output::Device,
}

fn row(engine: &Engine, id: i32) -> Option<&Value> {
    if id == MASTER_TRACK_ID {
        return engine.document().manifest().get("master");
    }
    engine.document().manifest()["tracks"].get(engine.track_index(id)?)
}

fn kind(engine: &Engine, id: i32, expected: i64) -> bool {
    id != MASTER_TRACK_ID
        && row(engine, id).is_some_and(|row| row["type"].as_i64().unwrap_or(0) == expected)
}

fn edit_track(
    engine: &mut Engine,
    id: i32,
    update: impl FnOnce(&mut Value),
) -> Result<(), NotaResult> {
    let index = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
    engine.edit_manifest(|document| {
        update(&mut document["tracks"][index]);
        Ok(())
    })
}

unsafe fn read_array<'a, T>(data: *const T, count: i32, limit: usize) -> Option<&'a [T]> {
    let count = usize::try_from(count).ok()?;
    if count == 0 {
        return Some(&[]);
    }
    if count > limit.min(isize::MAX as usize / size_of::<T>())
        || data.is_null()
        || !data.is_aligned()
    {
        return None;
    }
    Some(unsafe { slice::from_raw_parts(data, count) })
}

unsafe fn read_text(data: *const c_char) -> Option<String> {
    if data.is_null() {
        return Some(String::new());
    }
    let text = unsafe { CStr::from_ptr(data) }.to_str().ok()?;
    (text.len() <= MAX_TEXT).then(|| text.to_owned())
}

unsafe fn copy_text(text: &str, out: *mut c_char, capacity: i32) -> i32 {
    if !out.is_null() && capacity > 0 {
        let mut len = text.len().min(capacity as usize - 1);
        while !text.is_char_boundary(len) {
            len -= 1;
        }
        unsafe {
            ptr::copy_nonoverlapping(text.as_ptr(), out.cast(), len);
            out.add(len).write(0);
        }
    }
    text.len() as i32
}

fn valid_pick(first: usize, width: usize) -> bool {
    first < CHANNELS && (width == 1 || width == 2 && first.is_multiple_of(2))
}

fn legacy_input(channels: i32) -> (usize, usize) {
    match channels {
        1 => (0, 1),
        2 => (1, 1),
        _ => (0, 2),
    }
}

pub(crate) fn input_pick(engine: &Engine, id: i32) -> Option<(usize, usize)> {
    if !kind(engine, id, 0) {
        return None;
    }
    let track = row(engine, id)?;
    let pick = track["inputFirst"].as_u64().and_then(|first| {
        let first = usize::try_from(first.checked_sub(1)?).ok()?;
        let width = usize::try_from(track["inputWidth"].as_u64()?).ok()?;
        valid_pick(first, width).then_some((first, width))
    });
    Some(pick.unwrap_or_else(|| legacy_input(track["inputChannels"].as_i64().unwrap_or(0) as i32)))
}

fn set_pick(engine: &mut Engine, id: i32, pick: (usize, usize)) -> Result<(), NotaResult> {
    if !kind(engine, id, 0) || !valid_pick(pick.0, pick.1) {
        return Err(NotaResult::InvalidArg);
    }
    edit_track(engine, id, |track| {
        track["inputFirst"] = json!(pick.0 + 1);
        track["inputWidth"] = json!(pick.1);
        track
            .as_object_mut()
            .expect("track object")
            .remove("inputChannels");
    })
}

pub(crate) fn record_input(engine: &Engine, id: i32) -> i32 {
    match row(engine, id)
        .and_then(|track| track["recordInput"].as_i64())
        .unwrap_or(0)
    {
        -1 => -1,
        source if source >= 2 => usize::try_from(source - 2)
            .ok()
            .and_then(|index| engine.track_id(index))
            .unwrap_or(0),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_record_input(
    handle: *mut NotaEngine,
    id: i32,
    source: i32,
) -> NotaResult {
    change(handle, |engine| {
        if engine.track_index(id).is_none() {
            return Ok(());
        }
        let encoded = if source <= 0 {
            i64::from(source)
        } else {
            engine
                .track_index(source)
                .map_or(0, |index| index as i64 + 2)
        };
        edit_track(engine, id, |track| track["recordInput"] = json!(encoded))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_record_input(handle: *mut NotaEngine, id: i32) -> i32 {
    access(handle, 0, 0, |engine| record_input(engine, id))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_input_channels(
    handle: *mut NotaEngine,
    id: i32,
    channels: i32,
) -> NotaResult {
    change(handle, |engine| {
        if kind(engine, id, 0) {
            set_pick(engine, id, legacy_input(channels))?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_input_channels(handle: *mut NotaEngine, id: i32) -> i32 {
    access(handle, 0, 0, |engine| match input_pick(engine, id) {
        None | Some((0, 2)) => 0,
        Some((0, 1)) => 1,
        Some((1, 1)) => 2,
        _ => -1,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_input(
    handle: *mut NotaEngine,
    id: i32,
    first: i32,
    width: i32,
) -> NotaResult {
    let (Ok(first), Ok(width)) = (usize::try_from(first), usize::try_from(width)) else {
        return NotaResult::InvalidArg;
    };
    change(handle, |engine| set_pick(engine, id, (first, width)))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_input(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        input_pick(engine, id).map_or(-1, |(first, width)| (first | (width << 8)) as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_input_available(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(input_pick(engine, id).is_some_and(|(first, width)| {
            if engine.track_io.test_input_channels != 0 {
                first + width <= engine.track_io.test_input_channels
            } else {
                first + width <= engine.audio.input_count()
                    && (first..first + width).all(|i| engine.audio.record_channel_available(i))
            }
        }))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_input_channel_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        if engine.track_io.test_input_channels != 0 {
            engine.track_io.test_input_channels as i32
        } else {
            engine.audio.input_count() as i32
        }
    })
}

/// # Safety
/// A non-null output buffer with positive capacity must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_input_channel_name(
    handle: *const NotaEngine,
    index: i32,
    out: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let count = engine.track_io.test_input_channels as i32;
        let text = if count == 0 {
            engine.audio.input_name(index as usize).unwrap_or_default()
        } else if (0..count).contains(&index) {
            format!("Test {}", index + 1)
        } else {
            String::new()
        };
        unsafe { copy_text(&text, out, capacity) }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_input_probe(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        if engine.track_io.test_input_channels != 0 {
            engine.track_io.test_input_channels as i32
        } else {
            engine.audio.probe_inputs() as i32
        }
    })
}

/// # Safety
/// Non-null channels must address count readable, aligned integers when count is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_input_set_disabled(
    handle: *mut NotaEngine,
    channels: *const i32,
    count: i32,
) {
    access(handle, (), (), |engine| {
        let Some(channels) = (unsafe { read_array(channels, count.max(0), 4096) }) else {
            return;
        };
        engine.track_io.disabled_inputs = channels
            .iter()
            .copied()
            .filter(|channel| (0..CHANNELS as i32).contains(channel))
            .fold(0, |mask, channel| mask | 1u64 << channel);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_test_input_device(handle: *mut NotaEngine, channels: i32) {
    access(handle, (), (), |engine| {
        engine.track_io.test_input_channels = channels.clamp(0, CHANNELS as i32) as usize;
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_monitor(handle: *mut NotaEngine, id: i32, on: i32) -> NotaResult {
    change(handle, |engine| {
        if kind(engine, id, 0) {
            edit_track(engine, id, |track| track["monitor"] = json!(on != 0))?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_monitor(handle: *mut NotaEngine, id: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(row(engine, id).is_some_and(|track| track["monitor"].as_bool() == Some(true)))
    })
}

pub(crate) fn test_input_channels(engine: &Engine) -> usize {
    engine.track_io.test_input_channels
}

pub(crate) fn input_disabled(engine: &Engine, channel: usize) -> bool {
    channel < CHANNELS && engine.track_io.disabled_inputs & (1u64 << channel) != 0
}

unsafe fn test_input<'a>(
    interleaved: *const f32,
    channels: i32,
    frames: i32,
) -> Option<(&'a [f32], usize)> {
    let channels = usize::try_from(channels).ok()?;
    let frames = usize::try_from(frames).ok()?;
    if !(1..=CHANNELS).contains(&channels) || !(1..=1_048_576).contains(&frames) {
        return None;
    }
    let count = i32::try_from(channels.checked_mul(frames)?).ok()?;
    let input = unsafe { read_array(interleaved, count, 1_048_576 * CHANNELS) }?;
    Some((input, channels))
}

/// # Safety
/// The input must contain frames × channels readable, aligned floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_take_record_test_n(
    handle: *mut NotaEngine,
    id: i32,
    interleaved: *const f32,
    channels: i32,
    frames: i32,
    start_beat: f64,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some((input, channels)) = (unsafe { test_input(interleaved, channels, frames) }) else {
            return 0;
        };
        i32::from(
            crate::recording::record_test_track(engine, id, input, channels, start_beat)
                .unwrap_or(false),
        )
    })
}

/// # Safety
/// The input must contain frames × channels readable, aligned floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_feed_input_test(
    handle: *mut NotaEngine,
    interleaved: *const f32,
    frames: i32,
    channels: i32,
) {
    access(handle, (), (), |engine| {
        let Some((input, channels)) = (unsafe { test_input(interleaved, channels, frames) }) else {
            return;
        };
        for block in input.chunks(1024 * channels) {
            if crate::recording::queue_input(engine, block, channels)
                .and_then(|()| crate::recording::drain_input(engine))
                .is_err()
            {
                break;
            }
        }
    });
}
