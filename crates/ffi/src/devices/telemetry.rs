// SPDX-License-Identifier: AGPL-3.0-only
// Signatures and device capabilities follow Nota's pinned C ABI.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    ffi::{CStr, c_char},
    path::Path,
    ptr,
};

use ndms_effects::{EFFECT_SCOPE_CAPACITY, Effect, builtin_id, builtin_parameters};
use ndms_engine::{EffectId, NodeId};
use serde_json::{Value, json};

use super::{Node, audio_code, device, device_mut, node_index, state_io::load_bytes};
use crate::{NotaEngine, NotaResult, access, state::Engine};

const CHAMBER: u32 = 20;
const CHAMBER_MODE: usize = 6;
const LAYER_CAPACITY: usize = 1_048_576;

pub(super) fn effect_id(engine: &Engine, track: i32, index: i32) -> Option<EffectId> {
    let slot = usize::try_from(index).ok()?;
    let node = node_index(engine, track)?;
    device(node.read(engine.document().manifest()), index)?;
    let node = match node {
        Node::Master => NodeId::Master,
        Node::Track(index) => NodeId::Track(index),
    };
    Some(EffectId {
        node,
        slot: Some(slot),
    })
}

fn authored_effect(
    engine: &Engine,
    track: i32,
    index: i32,
    supports: impl FnOnce(u32) -> bool,
) -> Option<Effect> {
    let doc = engine.document();
    let mut row = device(node_index(engine, track)?.read(doc.manifest()), index)?.clone();
    let code = audio_code(&row)?;
    if !supports(code) {
        return None;
    }
    let state = load_bytes(doc, &row).ok()?;
    let state = (!state.is_empty()).then_some(state.as_slice());
    row["bypassed"] = Value::Bool(false);
    Effect::prepare_with_state(&row, state, engine.sample_rate(), 128).ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_gain_reduction(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        effect_id(engine, track, index)
            .and_then(|id| engine.effect_observer(id))
            .map_or(0.0, |observer| observer.gain_reduction_db())
    })
}

/// # Safety
/// A positive capacity requires an aligned output writable for that many floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_scope(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(observer) =
            effect_id(engine, track, index).and_then(|id| engine.effect_observer(id))
        else {
            return 0;
        };
        let mut samples = [0.0; EFFECT_SCOPE_CAPACITY];
        let capacity = (capacity as usize).min(samples.len());
        let count = observer.read_scope(&mut samples[..capacity]);
        unsafe { ptr::copy_nonoverlapping(samples.as_ptr(), output, count) };
        count as i32
    })
}

/// # Safety
/// A positive capacity requires an aligned output writable for that many floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_layer_wave(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    layer: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || capacity <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(id) = effect_id(engine, track, index) else {
            return 0;
        };
        let capacity = (capacity as usize).min(LAYER_CAPACITY);
        let mut samples = Vec::new();
        if samples.try_reserve_exact(capacity).is_err() {
            return 0;
        }
        samples.resize(capacity, 0.0);
        let count = engine
            .effect_observer(id)
            .map_or(0, |observer| observer.read_layer_wave(layer, &mut samples));
        let count = if count == 0 {
            authored_effect(engine, track, index, |kind| {
                matches!(builtin_id(kind), Some("chamber" | "strata"))
            })
            .map_or(0, |effect| effect.read_layer_wave(layer, &mut samples))
        } else {
            count
        };
        unsafe { ptr::copy_nonoverlapping(samples.as_ptr(), output, count) };
        count as i32
    })
}

/// # Safety
/// A non-null output with positive capacity is writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_text(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    id: i32,
    output: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let text = authored_effect(engine, track, index, |kind| builtin_id(kind).is_some())
            .and_then(|effect| {
                let observer = effect_id(engine, track, index).and_then(|effect_id| {
                    if engine.runtime.running() {
                        engine.runtime.effect_observer(effect_id)
                    } else {
                        engine.cached_renderer()?.effect_observer(effect_id)
                    }
                });
                effect.device_text_observed(id, observer)
            })
            .unwrap_or_default();
        if !output.is_null() && capacity > 0 {
            let count = text.len().min(capacity as usize - 1);
            unsafe {
                ptr::copy_nonoverlapping(text.as_ptr(), output.cast(), count);
                output.add(count).write(0);
            }
        }
        i32::try_from(text.len()).unwrap_or(0)
    })
}

/// # Safety
/// The input path is a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_load_file(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    path: *const c_char,
) -> NotaResult {
    if handle.is_null() || path.is_null() {
        return NotaResult::InvalidArg;
    }
    let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
        return NotaResult::Unknown;
    };
    access(
        handle,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            let Some(node) = node_index(engine, track) else {
                return NotaResult::Unknown;
            };
            let rate = engine.sample_rate();
            engine
                .edit_document(false, |doc| {
                    let mut manifest = doc.manifest().clone();
                    let Some(row) = device_mut(node.get_mut(&mut manifest), index) else {
                        return Err(NotaResult::Unknown);
                    };
                    if audio_code(row) != Some(CHAMBER) {
                        return Err(NotaResult::Unknown);
                    }
                    let bytes = crate::instruments::rhythm::source_chamber_ir(Path::new(path))?;
                    let params = builtin_parameters(CHAMBER).ok_or(NotaResult::Unknown)?;
                    let authored = row["params"].as_array().map_or(&[][..], Vec::as_slice);
                    let mut resolved: Vec<_> = params
                        .iter()
                        .enumerate()
                        .map(|(index, parameter)| {
                            authored
                                .get(index)
                                .cloned()
                                .unwrap_or_else(|| json!(parameter.default))
                        })
                        .collect();
                    resolved[CHAMBER_MODE] = json!(1.0);
                    row["params"] = Value::Array(resolved);
                    let mut spec = row.clone();
                    spec["bypassed"] = Value::Bool(false);
                    Effect::prepare_with_state(&spec, Some(&bytes), rate, 128)
                        .map_err(|_| NotaResult::Unknown)?;
                    let (doc, reference) = doc
                        .with_plugin_state(&bytes)
                        .map_err(|_| NotaResult::Unknown)?;
                    row["state"] = json!(reference);
                    Ok((
                        doc.with_manifest(manifest)
                            .map_err(|_| NotaResult::Unknown)?,
                        (),
                    ))
                })
                .map_or(NotaResult::Unknown, |()| NotaResult::Ok)
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_action(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    action: i32,
    argument: i32,
    value: f32,
) {
    if action >= 0 && value.is_finite() {
        access(handle, (), (), |engine| {
            if let Some(id) = effect_id(engine, track, index) {
                engine.effect_action(id, action, argument, value);
            }
        });
    }
}
