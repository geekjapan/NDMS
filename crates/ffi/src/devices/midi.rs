// SPDX-License-Identifier: AGPL-3.0-only
// MIDI device ABI adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::borrow::Cow;
use std::ffi::c_char;

use ndms_midi_effects::{MidiEffectKind, Parameter};
use serde_json::{Value, json};

use super::{Node, empty_text, node_index, row_list, text};
use crate::state::Engine;
use crate::tracks::identity::{Edit, List};
use crate::{NotaEngine, NotaResult, access, change};
use ndms_racks::{grouping::Family, links::CvTarget};

fn kind(row: &Value) -> Option<i32> {
    i32::try_from(row["kind"].as_i64()?).ok()
}

fn builtin(code: i32) -> Option<MidiEffectKind> {
    MidiEffectKind::ALL
        .get(usize::try_from(code).ok()?)
        .copied()
}

fn parameter_count(code: i32) -> usize {
    if code == 6 {
        8
    } else {
        builtin(code).map_or(0, MidiEffectKind::param_count)
    }
}

fn param(code: i32, parameter: i32) -> Option<Parameter> {
    let index = usize::try_from(parameter).ok()?;
    if code == 6 && index < 8 {
        return Some(Parameter {
            name: Cow::Owned(format!("Macro {}", index + 1)),
            unit: "ratio",
            min: 0.0,
            max: 1.0,
            default: 0.0,
        });
    }
    builtin(code)?.param(index)
}

fn node(engine: &Engine, track: i32) -> Option<Node> {
    let node = node_index(engine, track)?;
    (node.read(engine.document().manifest())["type"].as_i64() == Some(1)).then_some(node)
}

pub(super) fn row(engine: &Engine, track: i32, index: i32) -> Option<&Value> {
    node(engine, track)?.read(engine.document().manifest())["midiEffects"]
        .get(usize::try_from(index).ok()?)
}

fn read<T: Copy>(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    fallback: T,
    f: impl FnOnce(&Value, i32) -> T,
) -> T {
    access(handle, fallback, fallback, |engine| {
        let Some(row) = row(engine, track, index) else {
            return fallback;
        };
        kind(row).map_or(fallback, |kind| f(row, kind))
    })
}

const LABELS: [&str; 8] = [
    "Nota Arp",
    "Nota Chord",
    "Nota Scale",
    "Nota Length",
    "Nota Velocity",
    "Nota Random",
    "Nota MIDI Effect Rack",
    "Custom",
];

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_midi_effect(
    handle: *mut NotaEngine,
    track: i32,
    code: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(node) = node(engine, track) else {
            return -1;
        };
        if code == 7 {
            return engine
                .edit_manifest(|manifest| {
                    let rows = row_list(node.get_mut(manifest), "midiEffects")?;
                    let index = i32::try_from(rows.len()).map_err(|_| NotaResult::InvalidArg)?;
                    rows.push(crate::custom::empty_row(ndms_custom::Kind::Midi));
                    Ok(index)
                })
                .unwrap_or(-1);
        }
        if code == 6 {
            return engine
                .edit_document(true, |doc| {
                    let (doc, row) = crate::midi_rack::midi_rack_row(doc)?;
                    let mut manifest = doc.manifest().clone();
                    let rows = row_list(node.get_mut(&mut manifest), "midiEffects")?;
                    let index = i32::try_from(rows.len()).map_err(|_| NotaResult::InvalidArg)?;
                    rows.push(row);
                    Ok((
                        doc.with_manifest(manifest)
                            .map_err(|_| NotaResult::InvalidArg)?,
                        index,
                    ))
                })
                .unwrap_or(-1);
        }
        let Some(builtin) = builtin(code) else {
            return -1;
        };
        let values: Vec<_> = (0..builtin.param_count())
            .filter_map(|index| builtin.param(index).map(|p| p.default))
            .collect();
        engine
            .edit_manifest(|manifest| {
                let rows = row_list(node.get_mut(manifest), "midiEffects")?;
                let index = i32::try_from(rows.len()).map_err(|_| NotaResult::InvalidArg)?;
                rows.push(json!({"kind":code,"params":values,"bypassed":false}));
                Ok(index)
            })
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_midi_effect_count(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        node(engine, track)
            .and_then(|node| node.read(engine.document().manifest())["midiEffects"].as_array())
            .map_or(0, |effects| effects.len() as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_move_midi_effect(
    handle: *mut NotaEngine,
    track: i32,
    from: i32,
    to: i32,
) -> NotaResult {
    change(handle, |engine| {
        let node = node(engine, track).ok_or(NotaResult::Unknown)?;

        let count = node.read(engine.document().manifest())["midiEffects"]
            .as_array()
            .map_or(0, Vec::len);
        let from = usize::try_from(from).map_err(|_| NotaResult::Unknown)?;
        if from >= count {
            return Err(NotaResult::Unknown);
        }
        let to = (to.max(0) as usize).min(count - 1);
        if from == to {
            return Ok(());
        }
        engine.edit_manifest_with_routing(
            |manifest| {
                let rows = row_list(node.get_mut(manifest), "midiEffects")?;
                let row = rows.remove(from);
                rows.insert(to, row);
                super::remap_devices(manifest, node, Family::Midi, Edit::Move(from, to))
            },
            |ids, _| ids.edit(List::Top { track, midi: true }, Edit::Move(from, to)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_remove_midi_effect(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> NotaResult {
    change(handle, |engine| {
        let node = node(engine, track).ok_or(NotaResult::Unknown)?;
        let index = usize::try_from(index).map_err(|_| NotaResult::Unknown)?;
        engine.edit_manifest_with_routing(
            |manifest| {
                let rows = row_list(node.get_mut(manifest), "midiEffects")?;
                if index >= rows.len() {
                    return Err(NotaResult::Unknown);
                }
                rows.remove(index);
                super::remap_devices(manifest, node, Family::Midi, Edit::Remove(index))
            },
            |ids, _| ids.edit(List::Top { track, midi: true }, Edit::Remove(index)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_kind(handle: *const NotaEngine, track: i32, index: i32) -> i32 {
    read(handle, track, index, -1, |_, code| code)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_name(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> *const c_char {
    read(handle, track, index, empty_text(), |_, code| {
        LABELS
            .get(code as usize)
            .map_or_else(empty_text, |&name| text(name))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_param_count(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    read(handle, track, index, 0, |_, code| {
        parameter_count(code) as i32
    })
}

macro_rules! midi_info {
    ($symbol:ident, $type:ty, $default:expr, $read:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $symbol(
            handle: *const NotaEngine,
            track: i32,
            index: i32,
            parameter: i32,
        ) -> $type {
            read(handle, track, index, $default, |_, kind| {
                param(kind, parameter).map_or($default, $read)
            })
        }
    };
}

midi_info!(
    nota_midi_effect_param_name,
    *const c_char,
    empty_text(),
    |p| text(&p.name)
);
midi_info!(nota_midi_effect_param_min, f32, 0.0, |p| p.min);
midi_info!(nota_midi_effect_param_max, f32, 1.0, |p| p.max);
midi_info!(nota_midi_effect_param_default, f32, 0.0, |p| p.default);

pub(crate) fn parameter_from(row: &Value, parameter: i32) -> Option<f32> {
    let code = kind(row)?;
    if code == 6 {
        return None;
    }
    let info = param(code, parameter)?;
    Some(
        row["params"][parameter as usize]
            .as_f64()
            .map_or(info.default, |v| v as f32),
    )
}

pub(crate) fn put_parameter(row: &mut Value, parameter: i32, value: f32) -> Result<(), NotaResult> {
    let code = kind(row).ok_or(NotaResult::InvalidArg)?;
    let params = row_list(row, "params")?;
    params.extend(
        (params.len()..parameter_count(code))
            .filter_map(|index| builtin(code)?.param(index).map(|p| json!(p.default))),
    );
    params[parameter as usize] = json!(value);
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_get_param(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    parameter: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        engine.keep_played_parameters();
        let Some(row) = row(engine, track, index) else {
            return 0.0;
        };
        let Some(code) = kind(row) else { return 0.0 };
        if code == 6 {
            return crate::midi_rack::rack_macro_get(engine, track, index, parameter)
                .unwrap_or(0.0);
        }
        parameter_from(row, parameter).unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_set_param(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    parameter: i32,
    value: f32,
) -> NotaResult {
    change(handle, |engine| {
        let Some(code) = row(engine, track, index).and_then(kind) else {
            return Ok(());
        };
        let Some(param) = param(code, parameter) else {
            return Ok(());
        };
        if !value.is_finite() {
            return Ok(());
        }
        if code == 6 {
            return crate::midi_rack::rack_macro_set(
                engine,
                track,
                index,
                parameter,
                value.clamp(param.min, param.max),
            );
        }
        let node = node(engine, track).ok_or(NotaResult::InvalidArg)?;
        engine.edit_live_manifest(|manifest| {
            let row = &mut node.get_mut(manifest)["midiEffects"][index as usize];
            put_parameter(row, parameter, value)?;
            CvTarget::Midi(index as usize).set_base(
                manifest,
                node.into(),
                parameter as usize,
                value.clamp(param.min, param.max),
            );
            Ok(())
        })
    })
}

fn edit_row(
    engine: &mut Engine,
    track: i32,
    index: i32,
    edit: impl FnOnce(&mut Value) -> Result<(), NotaResult>,
) -> Result<(), NotaResult> {
    let Some(node) = node(engine, track) else {
        return Ok(());
    };
    engine.edit_live_manifest(|manifest| {
        if let Some(row) = node.get_mut(manifest)["midiEffects"].get_mut(index as usize) {
            edit(row)?;
        }
        Ok(())
    })
}

macro_rules! midi_flag {
    ($get:ident, $set:ident, $key:literal) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $get(handle: *const NotaEngine, track: i32, index: i32) -> i32 {
            read(handle, track, index, 0, |row, _| {
                i32::from(row[$key].as_bool().unwrap_or(false))
            })
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn $set(handle: *mut NotaEngine, track: i32, index: i32, on: i32) {
            let _ = change(handle, |engine| {
                edit_row(engine, track, index, |row| {
                    row[$key] = json!(on != 0);
                    Ok(())
                })
            });
        }
    };
}

midi_flag!(
    nota_midi_effect_bypassed,
    nota_midi_effect_set_bypassed,
    "bypassed"
);
midi_flag!(
    nota_midi_effect_folded,
    nota_midi_effect_set_folded,
    "folded"
);

fn cc_index(row: &Value, key: &str, fallback: i32) -> i32 {
    row[key]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .unwrap_or(fallback)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_last_in(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        engine
            .midi_effect_observer(track, index)
            .map_or(-1, |effect| effect.last_in())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_last_out(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        engine
            .midi_effect_observer(track, index)
            .map_or(-1, |effect| effect.last_out())
    })
}

/// # Safety
/// For positive `max_samples`, `output` must be writable and aligned for that many floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_effect_scope(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    output: *mut f32,
    max_samples: i32,
) -> i32 {
    if output.is_null() || !output.is_aligned() || max_samples <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        engine
            .midi_effect_observer(track, index)
            .map_or(0, |effect| {
                let mut scratch = [0.0; ndms_engine::MIDI_SCOPE_CAPACITY];
                let capacity = (max_samples as usize).min(scratch.len());
                let count = effect.scope(&mut scratch[..capacity]);
                unsafe { std::ptr::copy_nonoverlapping(scratch.as_ptr(), output, count) };
                count as i32
            })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_command(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    command: i32,
) {
    if command == 1 {
        access(handle, (), (), |engine| {
            if let Some(effect) = engine.midi_effect_observer(track, index) {
                effect.command(command);
            }
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_cc_dest_device(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    read(handle, track, index, -2, |row, code| {
        if code == 0 {
            cc_index(row, "ccDestDevice", -2)
        } else {
            -2
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_cc_dest_param(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    read(handle, track, index, -1, |row, code| {
        if code == 0 {
            cc_index(row, "ccDestParam", -1)
        } else {
            -1
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_cc_depth(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> f32 {
    read(handle, track, index, 0.0, |row, code| {
        if code == 0 {
            row["ccDepth"].as_f64().unwrap_or(1.0) as f32
        } else {
            0.0
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_set_cc_dest(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    device: i32,
    parameter: i32,
) {
    access(handle, (), (), |engine| {
        if row(engine, track, index).and_then(kind) == Some(0) {
            let _ = edit_row(engine, track, index, |row| {
                row["ccDestDevice"] = json!(device);
                row["ccDestParam"] = json!(parameter);
                row["ccDestChain"] = Value::Null;
                row["ccDestSlot"] = Value::Null;
                Ok(())
            });
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_set_cc_depth(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    depth: f32,
) {
    if depth.is_finite() {
        access(handle, (), (), |engine| {
            if row(engine, track, index).and_then(kind) == Some(0) {
                let _ = edit_row(engine, track, index, |row| {
                    row["ccDepth"] = json!(depth.clamp(0.0, 1.0));
                    Ok(())
                });
            }
        });
    }
}

/// # Safety
/// Non-null outputs must point to one writable, aligned C integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_effect_cc_dest_path(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    chain: *mut i32,
    slot: *mut i32,
) -> i32 {
    if (!chain.is_null() && !chain.is_aligned()) || (!slot.is_null() && !slot.is_aligned()) {
        return -1;
    }
    read(handle, track, index, -1, |row, code| {
        for (out, key) in [(chain, "ccDestChain"), (slot, "ccDestSlot")] {
            if !out.is_null() {
                let value = if code == 0 {
                    cc_index(row, key, -1)
                } else {
                    -1
                };
                unsafe { out.write(value) };
            }
        }
        0
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_effect_set_cc_dest_path(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(row) = row(engine, track, index).filter(|row| kind(row) == Some(0)) else {
            return -1;
        };
        let host = cc_index(row, "ccDestDevice", -2);
        let Ok(chain_index) = usize::try_from(chain) else {
            return -1;
        };
        if !crate::rack::read_rack(engine, track, host)
            .is_ok_and(|rack| chain_index < rack.chains.len())
        {
            return -1;
        }
        edit_row(engine, track, index, |row| {
            row["ccDestChain"] = json!(chain);
            row["ccDestSlot"] = json!(slot);
            Ok(())
        })
        .map_or(-1, |()| 0)
    })
}
