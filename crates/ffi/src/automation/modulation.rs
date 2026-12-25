// SPDX-License-Identifier: AGPL-3.0-only
// Authoring settings adapted from Nota's EngineModulation.cpp and Modulation.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ptr;
mod scope;

use serde_json::{Value, json};

use super::{Owner, list, list_mut, signed};
use crate::{NotaEngine, NotaResult, access, change, state::Engine};

const FIELDS: [&str; 19] = [
    "waveform",
    "tempoSync",
    "rateHz",
    "rateSyncBeats",
    "depth",
    "phase",
    "attack",
    "release",
    "decay",
    "sustain",
    "inputA",
    "inputB",
    "mathOffset",
    "scopeWindowMs",
    "scopeSync",
    "scopeWindowBeats",
    "scopeZoom",
    "scopeTrigger",
    "scopeHeight",
];
const DEFAULT: [f32; 19] = [
    0.0, 1.0, 1.0, 0.5, 1.0, 0.0, 10.0, 120.0, 200.0, 0.7, -1.0, -1.0, 0.0, 1000.0, 0.0, 4.0, 1.0,
    0.0, 76.0,
];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaModulatorSettings {
    waveform: i32,
    tempo_sync: i32,
    rate_hz: f32,
    rate_sync_beats: f32,
    depth: f32,
    phase: f32,
    attack: f32,
    release: f32,
    decay: f32,
    sustain: f32,
    math_offset: f32,
    scope_window_ms: f32,
    scope_sync: i32,
    scope_window_beats: f32,
    scope_zoom: i32,
    scope_trigger: i32,
    scope_height: f32,
}

#[repr(C)]
pub struct NotaModulatorState {
    id: i32,
    kind: i32,
    settings: NotaModulatorSettings,
    input_a: i32,
    input_b: i32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaModulatorSettings>() == 68 && align_of::<NotaModulatorSettings>() == 4);
    assert!(offset_of!(NotaModulatorSettings, waveform) == 0);
    assert!(offset_of!(NotaModulatorSettings, tempo_sync) == 4);
    assert!(offset_of!(NotaModulatorSettings, rate_hz) == 8);
    assert!(offset_of!(NotaModulatorSettings, rate_sync_beats) == 12);
    assert!(offset_of!(NotaModulatorSettings, depth) == 16);
    assert!(offset_of!(NotaModulatorSettings, phase) == 20);
    assert!(offset_of!(NotaModulatorSettings, attack) == 24);
    assert!(offset_of!(NotaModulatorSettings, release) == 28);
    assert!(offset_of!(NotaModulatorSettings, decay) == 32);
    assert!(offset_of!(NotaModulatorSettings, sustain) == 36);
    assert!(offset_of!(NotaModulatorSettings, math_offset) == 40);
    assert!(offset_of!(NotaModulatorSettings, scope_window_ms) == 44);
    assert!(offset_of!(NotaModulatorSettings, scope_sync) == 48);
    assert!(offset_of!(NotaModulatorSettings, scope_window_beats) == 52);
    assert!(offset_of!(NotaModulatorSettings, scope_zoom) == 56);
    assert!(offset_of!(NotaModulatorSettings, scope_trigger) == 60);
    assert!(offset_of!(NotaModulatorSettings, scope_height) == 64);
    assert!(size_of::<NotaModulatorState>() == 84 && align_of::<NotaModulatorState>() == 4);
    assert!(offset_of!(NotaModulatorState, id) == 0);
    assert!(offset_of!(NotaModulatorState, kind) == 4);
    assert!(offset_of!(NotaModulatorState, settings) == 8);
    assert!(offset_of!(NotaModulatorState, input_a) == 76);
    assert!(offset_of!(NotaModulatorState, input_b) == 80);
};

fn field_value(row: &Value, index: usize) -> f32 {
    let value = &row[FIELDS[index]];
    if let Some(value) = value.as_bool() {
        return u8::from(value) as f32;
    }
    value.as_f64().map_or(DEFAULT[index], |v| v as f32)
}

fn set_field(row: &mut Value, kind: i32, index: usize, value: f32) -> Result<(), NotaResult> {
    if !value.is_finite() {
        return Err(NotaResult::InvalidArg);
    }
    row[FIELDS[index]] = match index {
        0 | 10 | 11 => json!(value.round() as i32),
        1 | 14 => json!(value > 0.5),
        17 => json!(i32::from(value > 0.5)),
        4 => json!(value.clamp(0.0, if kind == 5 { 2.0 } else { 1.0 })),
        6 => json!(value.max(0.1)),
        7 | 8 => json!(value.max(1.0)),
        9 => json!(value.clamp(0.0, 1.0)),
        13 => json!(value.clamp(50.0, 8000.0)),
        15 => json!(value.clamp(0.25, 32.0)),
        16 => json!(if value >= 6.0 {
            8
        } else if value >= 3.0 {
            4
        } else if value >= 1.5 {
            2
        } else {
            1
        }),
        18 => json!(value.clamp(76.0, 320.0)),
        _ => json!(value),
    };
    Ok(())
}

impl NotaModulatorSettings {
    fn fields(self) -> [f32; 19] {
        [
            self.waveform as f32,
            u8::from(self.tempo_sync != 0) as f32,
            self.rate_hz,
            self.rate_sync_beats,
            self.depth,
            self.phase,
            self.attack,
            self.release,
            self.decay,
            self.sustain,
            -1.0,
            -1.0,
            self.math_offset,
            self.scope_window_ms,
            u8::from(self.scope_sync != 0) as f32,
            self.scope_window_beats,
            self.scope_zoom as f32,
            self.scope_trigger as f32,
            self.scope_height,
        ]
    }

    fn from_row(row: &Value) -> Self {
        let p = |index| field_value(row, index);
        Self {
            waveform: p(0) as i32,
            tempo_sync: p(1) as i32,
            rate_hz: p(2),
            rate_sync_beats: p(3),
            depth: p(4),
            phase: p(5),
            attack: p(6),
            release: p(7),
            decay: p(8),
            sustain: p(9),
            math_offset: p(12),
            scope_window_ms: p(13),
            scope_sync: p(14) as i32,
            scope_window_beats: p(15),
            scope_zoom: p(16) as i32,
            scope_trigger: p(17) as i32,
            scope_height: p(18),
        }
    }
}

pub(super) fn modulator_rows(engine: &Engine, track: i32) -> &[Value] {
    Owner::resolve(engine, track).map_or(&[], |owner| {
        list(&owner.view(engine.document().manifest())["modulators"])
    })
}

pub(super) fn index_of(rows: &[Value], id: i32) -> Option<usize> {
    rows.iter().position(|row| signed(&row["id"], -1) == id)
}

fn add(
    engine: &mut Engine,
    track: i32,
    kind: i32,
    settings: Option<NotaModulatorSettings>,
) -> Result<i32, NotaResult> {
    let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
    if !(0..=6).contains(&kind) {
        return Err(NotaResult::InvalidArg);
    }
    let mut row = json!({"kind":kind});
    for (index, default) in DEFAULT.into_iter().enumerate() {
        set_field(&mut row, kind, index, default)?;
    }
    if let Some(settings) = settings {
        for (index, value) in settings.fields().into_iter().enumerate() {
            if index < 10 || (index == 12 && kind == 5) || (index >= 13 && kind == 6) {
                set_field(&mut row, kind, index, value)?;
            }
        }
    }
    let id = engine.allocate_modulator_id(track)?;
    row["id"] = json!(id);
    engine.edit_manifest(|manifest| {
        list_mut(&mut owner.edit(manifest)["modulators"])?.push(row);
        Ok(id)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_modulator(handle: *mut NotaEngine, track: i32, kind: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        add(engine, track, kind, None).unwrap_or(-1)
    })
}

/// # Safety
/// A non-null settings pointer must point to a readable aligned C settings record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_restore_modulator(
    handle: *mut NotaEngine,
    track: i32,
    kind: i32,
    settings: *const NotaModulatorSettings,
) -> i32 {
    if settings.is_null() || !settings.is_aligned() {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        add(engine, track, kind, Some(unsafe { settings.read() })).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_modulator_count(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        modulator_rows(engine, track).len() as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_modulator_id_at(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    if handle.is_null() {
        return 0;
    }
    access(handle, -1, -1, |engine| {
        modulator_rows(engine, track)
            .get(index as usize)
            .map_or(-1, |row| signed(&row["id"], -1))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_modulator_kind(handle: *const NotaEngine, track: i32, id: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        let rows = modulator_rows(engine, track);
        index_of(rows, id).map_or(-1, |index| signed(&rows[index]["kind"], -1))
    })
}

/// # Safety
/// A non-null output points to storage for one writable aligned C state record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_modulator_state(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    output: *mut NotaModulatorState,
) -> i32 {
    if output.is_null() || !output.is_aligned() {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(row) = modulator_rows(engine, track).get(index as usize) else {
            return 0;
        };
        unsafe {
            ptr::write(
                output,
                NotaModulatorState {
                    id: signed(&row["id"], -1),
                    kind: signed(&row["kind"], -1),
                    settings: NotaModulatorSettings::from_row(row),
                    input_a: signed(&row["inputA"], -1),
                    input_b: signed(&row["inputB"], -1),
                },
            );
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_modulator_get(
    handle: *const NotaEngine,
    track: i32,
    id: i32,
    field: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        if !(0..FIELDS.len() as i32).contains(&field) {
            return 0.0;
        }
        let rows = modulator_rows(engine, track);
        index_of(rows, id).map_or(0.0, |index| field_value(&rows[index], field as usize))
    })
}

pub(super) fn set_input(
    engine: &mut Engine,
    owner: Owner,
    track: i32,
    id: i32,
    field: usize,
    source: i32,
) -> Result<(), NotaResult> {
    let rows = modulator_rows(engine, track);
    let target = index_of(rows, id).ok_or(NotaResult::InvalidArg)?;
    let kind = signed(&rows[target]["kind"], -1);
    if !matches!((kind, field), (5, 10 | 11) | (6, 10))
        || source < -1
        || source == id
        || (source >= 0 && index_of(rows, source).is_none())
    {
        return Err(NotaResult::InvalidArg);
    }
    if signed(&rows[target][FIELDS[field]], -1) == source {
        return Ok(());
    }
    engine.edit_manifest(|manifest| {
        owner.edit(manifest)["modulators"][target][FIELDS[field]] = json!(source);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_routing_set_mod_input(
    handle: *mut NotaEngine,
    track: i32,
    id: i32,
    field: i32,
    source: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(owner) = Owner::resolve(engine, track) else {
            return 0;
        };
        i32::from(set_input(engine, owner, track, id, field as usize, source).is_ok())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_modulator_set(
    handle: *mut NotaEngine,
    track: i32,
    id: i32,
    field: i32,
    value: f32,
) -> NotaResult {
    change(handle, |engine| {
        let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
        if !value.is_finite() || !(0..FIELDS.len() as i32).contains(&field) {
            return Err(NotaResult::InvalidArg);
        }
        if matches!(field, 10 | 11) {
            if value < -1.0 || f64::from(value) > f64::from(i32::MAX) {
                return Err(NotaResult::InvalidArg);
            }
            return set_input(
                engine,
                owner,
                track,
                id,
                field as usize,
                value.round() as i32,
            );
        }
        let rows = modulator_rows(engine, track);
        let index = index_of(rows, id).ok_or(NotaResult::InvalidArg)?;
        let kind = signed(&rows[index]["kind"], -1);
        engine.edit_live_manifest(|manifest| {
            set_field(
                &mut owner.edit(manifest)["modulators"][index],
                kind,
                field as usize,
                value,
            )
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_remove_modulator(
    handle: *mut NotaEngine,
    track: i32,
    id: i32,
) -> NotaResult {
    change(handle, |engine| {
        let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
        let index = index_of(modulator_rows(engine, track), id).ok_or(NotaResult::InvalidArg)?;
        engine.edit_manifest(|manifest| {
            let row = owner.edit(manifest);
            list_mut(&mut row["modulators"])?.remove(index);
            if let Some(links) = row["cvLinks"].as_array_mut() {
                links.retain(|link| {
                    signed(&link["sourceKind"], 0) != 0 || signed(&link["source"], -1) != id
                });
            }
            Ok(())
        })
    })
}
