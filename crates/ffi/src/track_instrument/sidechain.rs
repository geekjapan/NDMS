// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

use crate::{
    NotaEngine, NotaResult, access,
    device_links::{SIDECHAIN_CAPACITY, sidechain_routes},
    rack,
    state::Engine,
};

use super::{BAD, EMPTY, RHYTHM, instrument_at, kind_of};

const FLUX: i32 = 11;

fn instrument(engine: &Engine, track: i32) -> Option<(&Value, usize)> {
    let (instrument, index) = instrument_at(engine, track)?;
    (kind_of(instrument)? != EMPTY).then_some((instrument, index))
}

fn part_available(engine: &Engine, source: i32, part: i32) -> bool {
    if part == -1 {
        return true;
    }
    let Ok(part) = usize::try_from(part) else {
        return false;
    };
    match instrument(engine, source).and_then(|(row, _)| kind_of(row)) {
        Some(3 | 4) => {
            rack::read_rack(engine, source, -1).is_ok_and(|rack| part < rack.chains.len())
        }
        Some(RHYTHM) => part < 8,
        _ => false,
    }
}

fn key(engine: &Engine, track: i32) -> Option<(i32, i32)> {
    let (row, _) = instrument(engine, track)?;
    let source = row["sidechainSource"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| engine.track_info(index))
        .map_or(-1, |track| track.id);
    let part = row["sidechainPart"].as_i64().map_or(-1, |part| part as i32);
    Some((
        source,
        if source < 0 {
            -1
        } else if part_available(engine, source, part) {
            part
        } else {
            -2
        },
    ))
}

fn set_key(engine: &mut Engine, track: i32, source: i32, part: i32) -> Result<(), NotaResult> {
    let (instrument, index) = instrument(engine, track).ok_or(BAD)?;
    let (source_index, part) = if source < 0 {
        (-1, -1)
    } else {
        let source_index = engine.track_index(source).ok_or(BAD)?;
        if !part_available(engine, source, part) {
            return Err(BAD);
        }
        (source_index as i64, part)
    };
    if instrument["sidechainSource"].as_i64().unwrap_or(-1) == source_index
        && instrument["sidechainPart"].as_i64().unwrap_or(-1) == i64::from(part)
    {
        return Ok(());
    }
    engine.edit_live_manifest(|manifest| {
        let instrument = &mut manifest["tracks"][index]["instrument"];
        instrument["sidechainSource"] = json!(source_index);
        instrument["sidechainPart"] = json!(part);
        if sidechain_routes(manifest).len() > SIDECHAIN_CAPACITY {
            return Err(NotaResult::AudioDevice);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_instrument_sidechain_source(
    handle: *mut NotaEngine,
    track: i32,
    source: i32,
) {
    let _ = nota_track_set_instrument_sidechain_key(handle, track, source, -1);
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_instrument_accepts_sidechain(
    handle: *const NotaEngine,
    track: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(instrument(engine, track).and_then(|(row, _)| kind_of(row)) == Some(FLUX))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_instrument_sidechain_source(
    handle: *const NotaEngine,
    track: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        key(engine, track).map_or(-1, |(source, _)| source)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_instrument_sidechain_key(
    handle: *mut NotaEngine,
    track: i32,
    source: i32,
    part: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        match set_key(engine, track, source, part) {
            Ok(()) => 0,
            Err(NotaResult::AudioDevice) => -2,
            Err(_) => -1,
        }
    })
}

/// # Safety
/// Each non-null output points to writable aligned storage for an i32.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_instrument_sidechain_key(
    handle: *const NotaEngine,
    track: i32,
    out_source: *mut i32,
    out_part: *mut i32,
) -> i32 {
    if !out_source.is_aligned() || !out_part.is_aligned() {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Some((source, part)) = key(engine, track) else {
            return -1;
        };
        // SAFETY: The caller guarantees writable storage at either non-null pointer.
        unsafe {
            if !out_source.is_null() {
                out_source.write(source);
            }
            if !out_part.is_null() {
                out_part.write(part);
            }
        }
        0
    })
}
