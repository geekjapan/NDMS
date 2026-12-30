// SPDX-License-Identifier: AGPL-3.0-only
// Flat sidechain behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ptr;

use serde_json::{Value, json};

use super::{audio_code, device, device_mut, node_index, with_device};
use crate::device_links::{SIDECHAIN_CAPACITY, part_exists, sidechain_routes};
use crate::{NotaEngine, NotaResult, access, change};

fn source(engine: &crate::state::Engine, row: &Value) -> Option<i32> {
    let index = usize::try_from(row["sidechainSource"].as_i64()?).ok()?;
    engine.track_id(index)
}

/// The track that keys an audio device.
pub(super) fn key_source(engine: &crate::state::Engine, track: i32, index: i32) -> Option<i32> {
    let manifest = engine.document().manifest();
    source(
        engine,
        device(node_index(engine, track)?.read(manifest), index)?,
    )
}

fn key(handle: *mut NotaEngine, track: i32, index: i32, source: i32, part: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(node) = node_index(engine, track) else {
            return -1;
        };
        let (source_index, part) = if source < 0 {
            (-1, -1)
        } else {
            let Some(row) = device(node.read(engine.document().manifest()), index) else {
                return -1;
            };
            if index < 0
                || !part_exists(engine, source, part)
                || (part >= 0 && matches!(audio_code(row), Some(10 | 27 | 30)))
            {
                return -1;
            }
            let Some(source) = engine.track_index(source) else {
                return -1;
            };
            (source as i64, part)
        };
        let result = engine.edit_live_manifest(|manifest| {
            let row = device_mut(node.get_mut(manifest), index).ok_or(NotaResult::InvalidArg)?;
            row["sidechainSource"] = json!(source_index);
            row["sidechainPart"] = json!(part);
            if sidechain_routes(manifest).len() > SIDECHAIN_CAPACITY {
                return Err(NotaResult::AudioDevice);
            }
            Ok(())
        });
        match result {
            Ok(()) => 0,
            Err(NotaResult::AudioDevice) => -2,
            Err(_) => -1,
        }
    })
}

fn get_key(handle: *const NotaEngine, track: i32, index: i32) -> Option<(i32, i32)> {
    access(handle, None, None, |engine| {
        let row = device(
            node_index(engine, track)?.read(engine.document().manifest()),
            index,
        )?;
        let source = source(engine, row).unwrap_or(-1);
        let part = if source >= 0 {
            let part = row["sidechainPart"].as_i64().unwrap_or(-1) as i32;
            if part_exists(engine, source, part) {
                part
            } else {
                -2
            }
        } else {
            -1
        };
        Some((source, part))
    })
}

fn settings(handle: *mut NotaEngine, track: i32, index: i32, field: &'static str, value: Value) {
    if index < 0 {
        return;
    }
    let _ = change(handle, |engine| {
        let node = node_index(engine, track).ok_or(NotaResult::InvalidArg)?;
        engine.edit_live_manifest(|manifest| {
            device_mut(node.get_mut(manifest), index).ok_or(NotaResult::InvalidArg)?[field] = value;
            Ok(())
        })
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_set_sidechain_source(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    source: i32,
) {
    let _ = key(handle, track, index, source, -1);
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_sidechain_source(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    get_key(handle, track, index).map_or(-1, |(source, _)| source)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_accepts_sidechain(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    with_device(handle, track, index, 0, |row| {
        i32::from(
            audio_code(row)
                .and_then(ndms_effects::builtin_accepts_sidechain)
                .unwrap_or(false),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_set_sidechain_gain(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    gain: f32,
) {
    if gain.is_finite() {
        settings(handle, track, index, "sidechainGain", json!(gain));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_sidechain_gain(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> f32 {
    with_device(handle, track, index, 0.0, |row| {
        row["sidechainGain"].as_f64().unwrap_or(0.0) as f32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_set_sidechain_mix(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    mix: f32,
) {
    if mix.is_finite() {
        settings(
            handle,
            track,
            index,
            "sidechainMix",
            json!(mix.clamp(0.0, 1.0)),
        );
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_sidechain_mix(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> f32 {
    with_device(handle, track, index, 1.0, |row| {
        row["sidechainMix"].as_f64().unwrap_or(1.0) as f32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_set_sidechain_tap_pre(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    pre: i32,
) {
    settings(handle, track, index, "sidechainTapPre", json!(pre != 0));
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_sidechain_tap_pre(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    with_device(handle, track, index, 0, |row| {
        i32::from(row["sidechainTapPre"].as_bool().unwrap_or(false))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_set_sidechain_key(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    source: i32,
    part: i32,
) -> i32 {
    key(handle, track, index, source, part)
}

/// # Safety
/// Each non-null output is valid and aligned for one writable integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_sidechain_key(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    source: *mut i32,
    part: *mut i32,
) -> i32 {
    if (!source.is_null() && !source.is_aligned()) || (!part.is_null() && !part.is_aligned()) {
        return -1;
    }
    let Some((track, input_part)) = get_key(handle, track, index) else {
        return -1;
    };
    if !source.is_null() {
        unsafe { ptr::write(source, track) };
    }
    if !part.is_null() {
        unsafe { ptr::write(part, input_part) };
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_sidechain_route_capacity(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |_| SIDECHAIN_CAPACITY as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_sidechain_routes_free(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        SIDECHAIN_CAPACITY.saturating_sub(sidechain_routes(engine.document().manifest()).len())
            as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_sidechain_route_in_use(
    handle: *const NotaEngine,
    track: i32,
    part: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(index) = engine.track_index(track) else {
            return 0;
        };
        i32::from(sidechain_routes(engine.document().manifest()).contains(&(index, part)))
    })
}

#[test]
fn a_fresh_instrument_never_inherits_its_predecessors_sidechain_part_ids() {
    use crate::{
        devices::{nota_track_add_builtin_device, nota_track_set_builtin_instrument},
        history::{nota_engine_redo, nota_engine_undo},
        nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy,
        track_instrument::nota_engine_add_empty_instrument_track,
    };

    let engine = nota_engine_create();
    let source = nota_engine_add_empty_instrument_track(engine);
    let listener = nota_engine_add_audio_track(engine);
    assert_eq!(
        nota_track_set_builtin_instrument(engine, source, 12),
        NotaResult::Ok
    );
    assert_eq!(nota_track_add_builtin_device(engine, listener, 1), 0);
    assert_eq!(
        nota_device_set_sidechain_key(engine, listener, 0, source, 7),
        0
    );
    let check = |expected_part| {
        let (mut actual_source, mut part) = (-1, -1);
        assert_eq!(
            unsafe {
                nota_device_sidechain_key(engine, listener, 0, &mut actual_source, &mut part)
            },
            0
        );
        assert_eq!((actual_source, part), (source, expected_part));
        assert_eq!(
            nota_sidechain_route_in_use(engine, source, 7),
            i32::from(expected_part == 7)
        );
        let mut block = [0.0; 256];
        assert_eq!(
            unsafe {
                crate::nota_engine_render_offline_at(engine, block.as_mut_ptr(), 128, 48_000.0)
            },
            NotaResult::Ok
        );
    };
    for kind in [12, 0] {
        check(7);
        assert_eq!(
            nota_track_set_builtin_instrument(engine, source, kind),
            NotaResult::Ok
        );
        check(-2);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        check(7);
        assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
        check(-2);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
    }
    nota_engine_destroy(engine);
}

#[test]
fn midi_key_change_chases_held_notes_through_the_arpeggiator() {
    use crate::{
        devices::{
            midi::nota_track_add_midi_effect, nota_track_add_builtin_device,
            telemetry::nota_device_scope,
        },
        live_midi::nota_track_note_on,
        nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy, nota_track_set_mute,
        nota_transport_play,
        track_instrument::nota_engine_add_instrument_track,
    };
    let engine = nota_engine_create();
    let audio = nota_engine_add_audio_track(engine);
    let source = nota_engine_add_instrument_track(engine);
    let color = nota_track_add_builtin_device(engine, audio, 27);
    assert_eq!(color, 0);
    assert_eq!(nota_track_add_midi_effect(engine, source, 0), 0);
    assert_eq!(nota_track_set_mute(engine, source, 1), NotaResult::Ok);
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    for pitch in [60, 64] {
        assert_eq!(
            nota_track_note_on(engine, source, pitch, 0.8),
            NotaResult::Ok
        );
    }
    let render = || {
        let mut block = [0.0; 512];
        assert_eq!(
            unsafe {
                crate::nota_engine_render_offline_at(engine, block.as_mut_ptr(), 256, 48_000.0)
            },
            NotaResult::Ok
        );
        let mut scope = [0.0; 1027];
        assert_eq!(
            unsafe { nota_device_scope(engine, audio, color, scope.as_mut_ptr(), 1027) },
            1027
        );
        scope[1026] as u32
    };
    assert_eq!(render(), 0);
    assert_eq!(
        nota_device_set_sidechain_key(engine, audio, color, source, -1),
        0
    );
    assert!((0..20).any(|_| matches!(render(), 1 | 16)));
    assert_eq!(
        nota_device_set_sidechain_key(engine, audio, color, -1, -1),
        0
    );
    assert_eq!(render(), 0);
    nota_engine_destroy(engine);
}
