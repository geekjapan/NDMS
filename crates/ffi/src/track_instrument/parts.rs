// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{borrow::Cow, ffi::c_char};

use ndms_engine::NodeId;

use crate::{
    NotaEngine, access, rack,
    state::{Engine, MASTER_TRACK_ID},
};

use super::{RHYTHM, instrument_at, kind_of, midi_roles::copy_text};

const RHYTHM_PARTS: [&str; 8] = [
    "1 Kick",
    "2 Snare",
    "3 Clap",
    "4 Rim",
    "5 Closed Hat",
    "6 Open Hat",
    "7 Tom",
    "8 Perc",
];

fn part_name(engine: &Engine, track: i32, index: usize) -> Option<Cow<'static, str>> {
    let kind = kind_of(instrument_at(engine, track)?.0)?;
    match kind {
        RHYTHM => RHYTHM_PARTS.get(index).copied().map(Cow::Borrowed),
        3 | 4 => {
            let rack = rack::read_rack(engine, track, -1).ok()?;
            let chain = rack.chains.get(index)?;
            Some(Cow::Owned(if chain.name.is_empty() {
                rack::instrument_name(&chain.instrument).to_owned()
            } else {
                chain.name.clone()
            }))
        }
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_part_count(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        match instrument_at(engine, track).and_then(|(instrument, _)| kind_of(instrument)) {
            Some(RHYTHM) => RHYTHM_PARTS.len() as i32,
            Some(3 | 4) => {
                rack::read_rack(engine, track, -1).map_or(0, |rack| rack.chains.len() as i32)
            }
            _ => 0,
        }
    })
}

/// # Safety
/// If output is non-null and capacity is positive, it points to that many writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_part_name(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    output: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let name = usize::try_from(index)
            .ok()
            .and_then(|index| part_name(engine, track, index))
            .unwrap_or_default();
        // SAFETY: Non-null output has the capacity guaranteed by the caller.
        unsafe { copy_text(&name, output, capacity) }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_latency_samples(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        let node = if track == MASTER_TRACK_ID {
            NodeId::Master
        } else if let Some(index) = engine.track_index(track) {
            NodeId::Track(index)
        } else {
            return 0;
        };
        engine
            .strip_latency(node)
            .map_or(0, |latency| i32::try_from(latency).unwrap_or(i32::MAX))
    })
}
