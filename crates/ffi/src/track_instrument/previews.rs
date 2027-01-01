// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::{LfoPlayback, instrument_lfo_preview, instrument_mod_fx_preview};
use serde_json::{Value, json};

use crate::{NotaEngine, access, rack, state::Engine};

use super::instrument_at;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaLfoPreviewPosition {
    phase: f32,
    value: f32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaLfoPreviewPosition>() == 8 && align_of::<NotaLfoPreviewPosition>() == 4);
    assert!(offset_of!(NotaLfoPreviewPosition, phase) == 0);
    assert!(offset_of!(NotaLfoPreviewPosition, value) == 4);
};

fn target<T>(
    engine: &Engine,
    track: i32,
    rack: i32,
    chain: i32,
    invoke: impl FnOnce(&Value, Option<&[u8]>, Option<usize>) -> T,
) -> Option<T> {
    if chain == -1 {
        let (row, index) = instrument_at(engine, track)?;
        return Some(invoke(row, None, Some(index)));
    }
    let rack = rack::read_rack(engine, track, rack).ok()?;
    let child = &rack.chains.get(usize::try_from(chain).ok()?)?.instrument;
    let payload = child.payload.bytes()?;
    let row = json!({"kind": child.kind});
    Some(invoke(&row, (!payload.is_empty()).then_some(payload), None))
}

/// # Safety
/// Output must have capacity floats. Position must hold one writable C record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_instrument_lfo_preview(
    handle: *const NotaEngine,
    track: i32,
    rack: i32,
    chain: i32,
    part: i32,
    side: i32,
    lfo: i32,
    output: *mut f32,
    capacity: i32,
    position: *mut NotaLfoPreviewPosition,
) -> i32 {
    if output.is_null()
        || !output.is_aligned()
        || position.is_null()
        || !position.is_aligned()
        || capacity <= 0
        || chain < -1
    {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        // SAFETY: The caller guarantees both output ranges.
        unsafe {
            position.write(NotaLfoPreviewPosition {
                phase: -1.0,
                value: 0.0,
            })
        };
        let (Ok(part), Ok(side), Ok(lfo)) = (
            usize::try_from(part),
            usize::try_from(side),
            usize::try_from(lfo),
        ) else {
            return 0;
        };
        let output = unsafe { std::slice::from_raw_parts_mut(output, capacity as usize) };
        target(engine, track, rack, chain, |row, state, index| {
            let playback = index
                .and_then(|index| engine.instrument_readback()?.lfo_playback(index, part, lfo));
            let Ok((count, LfoPlayback { phase, value, .. })) = instrument_lfo_preview(
                engine.document(),
                row,
                state,
                [part, side, lfo],
                playback,
                output,
            ) else {
                return 0;
            };
            if count > 0 {
                // SAFETY: The caller guarantees writable storage for one record.
                unsafe { position.write(NotaLfoPreviewPosition { phase, value }) };
            }
            count as i32
        })
        .unwrap_or(0)
    })
}

/// # Safety
/// Output must hold frames * 3 writable floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_instrument_mod_fx_preview(
    handle: *const NotaEngine,
    track: i32,
    rack: i32,
    chain: i32,
    part: i32,
    side: i32,
    output: *mut f32,
    frames: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || frames < 2 || chain < -1 {
        return 0;
    }
    let (Ok(part), Ok(side)) = (usize::try_from(part), usize::try_from(side)) else {
        return 0;
    };
    access(handle, 0, 0, |engine| {
        // SAFETY: Every requested frame owns three floats in order.
        let output =
            unsafe { std::slice::from_raw_parts_mut(output.cast::<[f32; 3]>(), frames as usize) };
        target(engine, track, rack, chain, |row, state, _| {
            instrument_mod_fx_preview(engine.document(), row, state, part, side, output)
                .unwrap_or(0) as i32
        })
        .unwrap_or(0)
    })
}
