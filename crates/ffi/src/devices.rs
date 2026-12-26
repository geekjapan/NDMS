// SPDX-License-Identifier: AGPL-3.0-only
// ABI behavior adapted from Nota's nota_engine_device.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod lfo_preview;
pub(crate) mod midi;
mod mono_clip;
mod sidechain;
mod spectrum;
mod state_io;
mod telemetry;

use std::cell::RefCell;
use std::ffi::{CString, c_char};

use serde_json::{Value, json};

use crate::state::{Engine, MASTER_TRACK_ID};
use crate::track_instrument::external_midi::{EXTERNAL_KIND, unrouted_instrument};
use crate::tracks::identity::{Edit, List, structural_manifest, with_edit};
use crate::{NotaEngine, NotaResult, access, change};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Node {
    Track(usize),
    Master,
}

pub(crate) fn node_index(engine: &Engine, track: i32) -> Option<Node> {
    if track == MASTER_TRACK_ID {
        Some(Node::Master)
    } else {
        engine.track_index(track).map(Node::Track)
    }
}

impl Node {
    pub(crate) fn read(self, manifest: &Value) -> &Value {
        match self {
            Self::Track(index) => &manifest["tracks"][index],
            Self::Master => &manifest["master"],
        }
    }

    pub(crate) fn get_mut(self, manifest: &mut Value) -> &mut Value {
        match self {
            Self::Track(index) => &mut manifest["tracks"][index],
            Self::Master => &mut manifest["master"],
        }
    }
}

fn device(node: &Value, index: i32) -> Option<&Value> {
    if index == -1 {
        node.get("instrument")
            .filter(|item| item["kind"].as_i64().is_some_and(|kind| kind != -2))
    } else {
        node["devices"].get(usize::try_from(index).ok()?)
    }
}

fn device_mut(node: &mut Value, index: i32) -> Option<&mut Value> {
    if index == -1 {
        node.get_mut("instrument")
            .filter(|item| item["kind"].as_i64().is_some_and(|kind| kind != -2))
    } else {
        node["devices"].get_mut(usize::try_from(index).ok()?)
    }
}

fn audio_code(device: &Value) -> Option<u32> {
    u32::try_from(device["builtinKind"].as_i64()?).ok()
}

fn metadata(device: &Value, index: i32) -> Option<&'static ndms_effects::ParameterInfo> {
    ndms_effects::builtin_parameters(audio_code(device)?)?.get(usize::try_from(index).ok()?)
}

fn with_device<T: Copy>(
    handle: *const NotaEngine,
    t: i32,
    index: i32,
    fallback: T,
    read: impl FnOnce(&Value) -> T,
) -> T {
    access(handle, fallback, fallback, |engine| {
        let Some(node) = node_index(engine, t) else {
            return fallback;
        };
        device(node.read(engine.document().manifest()), index).map_or(fallback, read)
    })
}

thread_local! {
    static STRING: RefCell<CString> = RefCell::new(CString::default());
}

fn text(value: &str) -> *const c_char {
    STRING.with(|slot| {
        let mut slot = slot.borrow_mut();
        *slot = CString::new(value).unwrap_or_default();
        slot.as_ptr()
    })
}

fn empty_text() -> *const c_char {
    c"".as_ptr()
}

fn row_list<'a>(node: &'a mut Value, key: &str) -> Result<&'a mut Vec<Value>, NotaResult> {
    if node[key].is_null() {
        node[key] = json!([]);
    }
    node[key].as_array_mut().ok_or(NotaResult::InvalidArg)
}

pub(crate) fn add_audio_effect(
    engine: &mut Engine,
    track: i32,
    kind: i32,
) -> Result<i32, NotaResult> {
    let node = node_index(engine, track).ok_or(NotaResult::InvalidArg)?;
    if kind == 28 {
        return engine.edit_manifest(|manifest| {
            let rows = row_list(node.get_mut(manifest), "devices")?;
            let index = i32::try_from(rows.len()).map_err(|_| NotaResult::InvalidArg)?;
            rows.push(crate::custom::empty_row(ndms_custom::Kind::Audio));
            Ok(index)
        });
    }
    if kind == 5 {
        let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Audio);
        rack.chains.push(ndms_racks::Chain::default());
        return engine.edit_document(true, |doc| {
            let (doc, reference) = stage_rack(doc, &rack)?;
            let mut manifest = doc.manifest().clone();
            let rows = row_list(node.get_mut(&mut manifest), "devices")?;
            let index = i32::try_from(rows.len()).map_err(|_| NotaResult::InvalidArg)?;
            rows.push(json!({"builtinKind":kind,"params":rack.macro_values,"bypassed":false,"state":reference}));
            Ok((doc.with_manifest(manifest).map_err(|_| NotaResult::InvalidArg)?, index))
        });
    }
    let code = u32::try_from(kind).map_err(|_| NotaResult::InvalidArg)?;
    let parameters = ndms_effects::builtin_parameters(code).ok_or(NotaResult::InvalidArg)?;
    if !ndms_effects::builtin_is_supported(code) {
        return Err(NotaResult::InvalidArg);
    }
    engine.edit_manifest(|manifest| {
        let rows = row_list(node.get_mut(manifest), "devices")?;
        let index = i32::try_from(rows.len()).map_err(|_| NotaResult::InvalidArg)?;
        let defaults: Vec<_> = parameters
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        let mut row = json!({"builtinKind":kind,"params":defaults,"bypassed":false});
        if ndms_effects::builtin_default_sidechain_tap_pre(kind) {
            row["sidechainTapPre"] = json!(true);
        }
        rows.push(row);
        Ok(index)
    })
}

fn stage_rack(
    doc: &ndms_project::ProjectDocument,
    rack: &ndms_racks::RackState,
) -> Result<(ndms_project::ProjectDocument, String), NotaResult> {
    let bytes = rack.encode().map_err(|_| NotaResult::InvalidArg)?;
    doc.with_plugin_state(&bytes)
        .map_err(|_| NotaResult::InvalidArg)
}

pub(crate) fn remap_audio(node: &mut Value, edit: impl Fn(usize) -> Option<usize>) {
    if let Some(lanes) = node.get_mut("automation").and_then(Value::as_array_mut) {
        lanes.retain_mut(|lane| {
            if !matches!(lane["target"].as_i64(), Some(2 | 3)) {
                return true;
            }
            let Some(old) = lane["deviceIndex"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
            else {
                return true;
            };
            let Some(new) = edit(old) else { return false };
            lane["deviceIndex"] = json!(new);
            true
        });
    }
    if let Some(links) = node
        .get_mut("nestedSidechains")
        .and_then(Value::as_array_mut)
    {
        links.retain_mut(|link| {
            let Some(old) = link["host"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
            else {
                return true;
            };
            let Some(new) = edit(old) else { return false };
            link["host"] = json!(new);
            true
        });
    }
    if let Some(effects) = node.get_mut("midiEffects").and_then(Value::as_array_mut) {
        for effect in effects {
            let Some(old) = effect["ccDestDevice"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
            else {
                continue;
            };
            if let Some(new) = edit(old) {
                effect["ccDestDevice"] = json!(new);
            } else {
                effect["ccDestDevice"] = json!(-2);
                effect["ccDestParam"] = json!(-1);
                effect["ccDestChain"] = Value::Null;
                effect["ccDestSlot"] = Value::Null;
            }
        }
    }
}

pub(crate) fn remove_audio_effect(
    engine: &mut Engine,
    track: i32,
    index: i32,
) -> Result<(), NotaResult> {
    let index = usize::try_from(index).map_err(|_| NotaResult::InvalidArg)?;
    let node = node_index(engine, track).ok_or(NotaResult::InvalidArg)?;
    with_edit(
        engine,
        |engine| {
            engine.edit_manifest(|manifest| {
                let track = node.get_mut(manifest);
                let rows = row_list(track, "devices")?;
                if index >= rows.len() {
                    return Err(NotaResult::InvalidArg);
                }
                rows.remove(index);
                remap_audio(track, |old| {
                    (old != index).then(|| old - usize::from(old > index))
                });
                Ok(())
            })
        },
        |ids, _| ids.edit(List::Top { track, midi: false }, Edit::Remove(index)),
    )
}

pub(crate) fn audio_parameter(
    engine: &Engine,
    track: i32,
    index: i32,
    parameter: i32,
) -> Option<f32> {
    audio_parameter_from(
        node_index(engine, track)?.read(engine.document().manifest()),
        index,
        parameter,
    )
}

pub(crate) fn audio_control_value(kind: u32, param: usize, value: f32) -> f32 {
    match (ndms_effects::builtin_id(kind), param) {
        (Some("color"), 24) => 0.0,
        (Some("color"), 28) => (value * 2.0).round() * 0.5,
        _ => value,
    }
}

pub(crate) fn audio_parameter_from(node: &Value, index: i32, parameter: i32) -> Option<f32> {
    let row = device(node, index)?;
    let info = metadata(row, parameter)?;
    let raw = row["params"][parameter as usize].as_f64();
    Some(audio_control_value(
        audio_code(row)?,
        parameter as usize,
        raw.map_or(info.default, |value| value as f32),
    ))
}

pub(crate) fn put_audio_parameter(
    node: &mut Value,
    index: i32,
    parameter: i32,
    value: f32,
) -> Result<(), NotaResult> {
    let Some(row) = device_mut(node, index) else {
        return Ok(());
    };
    let Some(info) = metadata(row, parameter) else {
        return Ok(());
    };
    let Some(kind) = audio_code(row) else {
        return Ok(());
    };
    let Some(defaults) = ndms_effects::builtin_parameters(kind) else {
        return Ok(());
    };
    let params = row_list(row, "params")?;
    params.extend(defaults.iter().skip(params.len()).map(|p| json!(p.default)));
    params[parameter as usize] = json!(audio_control_value(
        kind,
        parameter as usize,
        value.clamp(info.minimum, info.maximum)
    ));
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_builtin_device(
    handle: *mut NotaEngine,
    track: i32,
    kind: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        add_audio_effect(engine, track, kind).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_remove_device(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> NotaResult {
    change(handle, |engine| remove_audio_effect(engine, track, index))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_move_device(
    handle: *mut NotaEngine,
    track: i32,
    from: i32,
    to: i32,
) -> NotaResult {
    change(handle, |engine| {
        let node = node_index(engine, track).ok_or(NotaResult::InvalidArg)?;

        let count = node.read(engine.document().manifest())["devices"]
            .as_array()
            .map_or(0, Vec::len);
        let from = usize::try_from(from).map_err(|_| NotaResult::InvalidArg)?;
        if from >= count {
            return Err(NotaResult::InvalidArg);
        }
        let to = (to.max(0) as usize).min(count - 1);
        if from == to {
            return Ok(());
        }
        with_edit(
            engine,
            |engine| {
                engine.edit_cv_paths_in_order(|manifest| {
                    let rows = row_list(node.get_mut(manifest), "devices")?;
                    let value = rows.remove(from);
                    rows.insert(to, value);
                    let map = |old| match old {
                        value if value == from => to,
                        value if from < value && value <= to => value - 1,
                        value if to <= value && value < from => value + 1,
                        value => value,
                    };
                    remap_audio(node.get_mut(manifest), |old| Some(map(old)));
                    crate::automation::cv::remap_audio_ports(manifest, node, map);
                    Ok(())
                })
            },
            |ids, _| ids.edit(List::Top { track, midi: false }, Edit::Move(from, to)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_count(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        node_index(engine, track)
            .and_then(|node| node.read(engine.document().manifest())["devices"].as_array())
            .and_then(|rows| i32::try_from(rows.len()).ok())
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_builtin_kind(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    with_device(handle, track, index, -1, |row| {
        row["builtinKind"]
            .as_i64()
            .and_then(|i| i32::try_from(i).ok())
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_name(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> *const c_char {
    with_device(handle, track, index, empty_text(), |row| {
        let name = if index == -1 {
            row["kind"]
                .as_u64()
                .and_then(|kind| INSTRUMENT_NAMES.get(kind as usize))
                .copied()
        } else {
            audio_code(row)
                .and_then(|kind| AUDIO_NAMES.get(kind as usize))
                .copied()
        };
        name.map_or_else(empty_text, text)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_param_count(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    with_device(handle, track, index, 0, |row| {
        audio_code(row)
            .and_then(ndms_effects::builtin_parameters)
            .map_or(0, |params| params.len() as i32)
    })
}

macro_rules! audio_info {
    ($symbol:ident, $type:ty, $default:expr, $read:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $symbol(
            handle: *const NotaEngine,
            track: i32,
            index: i32,
            parameter: i32,
        ) -> $type {
            with_device(handle, track, index, $default, |row| {
                metadata(row, parameter).map_or($default, $read)
            })
        }
    };
}

audio_info!(
    nota_device_param_name,
    *const c_char,
    empty_text(),
    |info| text(info.name)
);
audio_info!(nota_device_param_min, f32, 0.0, |info| info.minimum);
audio_info!(nota_device_param_max, f32, 1.0, |info| info.maximum);
audio_info!(nota_device_param_default, f32, 0.0, |info| info.default);
audio_info!(nota_device_param_flags, u32, 0, |info| info.flags);

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_get_param(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    parameter: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        let automated = || {
            let node = node_index(engine, track)?;
            let kind = audio_code(device(node.read(engine.document().manifest()), index)?)?;
            let node = match node {
                Node::Track(index) => ndms_engine::NodeId::Track(index),
                Node::Master => ndms_engine::NodeId::Master,
            };
            let id = ndms_engine::EffectId {
                node,
                slot: Some(usize::try_from(index).ok()?),
            };
            let renderer = engine.cached_renderer()?;
            let parameter = u32::try_from(parameter).ok()?;
            renderer
                .applied_midi_cc_parameter(id, None, parameter)
                .or_else(|| renderer.cv_audio_parameter(id, None, parameter))
                .or_else(|| renderer.automated_effect_parameter(id, parameter as usize))
                .map(|value| audio_control_value(kind, parameter as usize, value))
        };
        automated()
            .or_else(|| audio_parameter(engine, track, index, parameter))
            .unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_set_param(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    parameter: i32,
    value: f32,
) -> NotaResult {
    change(handle, |engine| {
        let Some(node) = node_index(engine, track) else {
            return Ok(());
        };
        if !value.is_finite() {
            return Ok(());
        }
        let edit = |engine: &mut Engine| {
            engine.edit_live_manifest(|manifest| {
                put_audio_parameter(node.get_mut(manifest), index, parameter, value)?;
                if let Some(value) = audio_parameter_from(node.read(manifest), index, parameter) {
                    crate::automation::cv::update_audio_base(
                        manifest, node, index, parameter, value,
                    );
                }
                Ok(())
            })
        };
        let row = device(node.read(engine.document().manifest()), index);
        if let (Some(row), Ok(slot), Ok(param)) =
            (row, usize::try_from(index), u32::try_from(parameter))
            && let Some(info) = metadata(row, parameter)
            && info.flags & ndms_effects::ParameterInfo::CONFIG == 0
        {
            let node = match node {
                Node::Track(index) => ndms_engine::NodeId::Track(index),
                Node::Master => ndms_engine::NodeId::Master,
            };
            engine.edit_retaining_insert(
                ndms_engine::EffectId {
                    node,
                    slot: Some(slot),
                },
                ndms_engine::InsertContinuation::Parameter {
                    index: param,
                    value: value.clamp(info.minimum, info.maximum),
                },
                edit,
            )
        } else {
            edit(engine)
        }
    })
}

macro_rules! builtin_info {
    ($symbol:ident, $type:ty, $default:expr, $field:ident) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $symbol(handle: *const NotaEngine, kind: i32, parameter: i32) -> $type {
            access(handle, $default, $default, |_| {
                u32::try_from(kind)
                    .ok()
                    .and_then(ndms_effects::builtin_parameters)
                    .and_then(|params| params.get(usize::try_from(parameter).ok()?))
                    .map_or($default, |info| info.$field)
            })
        }
    };
}

builtin_info!(nota_builtin_device_param_default, f32, 0.0, default);
builtin_info!(nota_builtin_device_param_flags, u32, 0, flags);

fn edit_flag(
    engine: &mut Engine,
    track: i32,
    index: i32,
    key: &str,
    enabled: bool,
) -> Result<(), NotaResult> {
    let Some(node) = node_index(engine, track) else {
        return Ok(());
    };
    engine.edit_live_manifest(|manifest| {
        if let Some(row) = device_mut(node.get_mut(manifest), index) {
            row[key] = json!(enabled);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_device_bypassed(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    enabled: i32,
) -> NotaResult {
    change(handle, |engine| {
        edit_flag(engine, track, index, "bypassed", enabled != 0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_bypassed(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    with_device(handle, track, index, 0, |row| {
        i32::from(row["bypassed"].as_bool().unwrap_or(false))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_device_folded(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    enabled: i32,
) {
    let _ = change(handle, |engine| {
        edit_flag(engine, track, index, "folded", enabled != 0)
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_folded(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    with_device(handle, track, index, 0, |row| {
        i32::from(row["folded"].as_bool().unwrap_or(false))
    })
}

pub(crate) const AUDIO_NAMES: [&str; 31] = [
    "Nota EQ-8",
    "Nota Compressor",
    "Nota Reverb",
    "Nota Delay",
    "Nota Utility",
    "Nota Audio Effect Rack",
    "Nota Valve",
    "Nota Auto Filter",
    "Nota Vintage",
    "Nota Orbit",
    "Nota Auto Shift",
    "Nota Beat Repeat",
    "Nota Crush",
    "Nota Dynamic EQ-8",
    "Nota Ceiling",
    "Nota Strata",
    "Nota EQ-3",
    "Nota Forge",
    "Nota Level",
    "Nota Shutter",
    "Nota Chamber",
    "Nota Prism",
    "Nota Lens",
    "Nota Flanger",
    "Nota Phaser",
    "Nota Chorus",
    "Nota Vocoder",
    "Nota Color",
    "Custom",
    "Nota Fusion",
    "Nota Shifter",
];

const INSTRUMENT_NAMES: [&str; 21] = [
    "Nota Synth",
    "Nota Sampler",
    "Nota Physical",
    "Nota Instrument Rack",
    "Nota Drum Rack",
    "Nota Aurora",
    "Nota Volt",
    "Nota Bass",
    "Nota Pendulum",
    "Nota Operator",
    "Nota Grain",
    "Nota Flux",
    "Nota Rhythm",
    "Nota Monolith",
    "Nota Pentad",
    "Nota Consort",
    "Nota Keys",
    "Nota Mosaic",
    "Nota Twin",
    "External MIDI",
    "Custom",
];

fn instrument(engine: &mut Engine, track: i32, kind: i32) -> Result<(), NotaResult> {
    with_edit(
        engine,
        |engine| set_instrument(engine, track, kind),
        |ids, _| ids.replace_instrument(track, None),
    )
}

fn set_instrument(engine: &mut Engine, track: i32, kind: i32) -> Result<(), NotaResult> {
    let node = node_index(engine, track).ok_or(NotaResult::Unknown)?;
    if node.read(engine.document().manifest())["type"].as_i64() != Some(1) {
        return Err(NotaResult::Unknown);
    }
    if kind == -2 && device(node.read(engine.document().manifest()), -1).is_none() {
        return Err(NotaResult::Unknown);
    }
    if matches!(kind, 3 | 4) {
        let rack_kind = if kind == 3 {
            ndms_racks::RackKind::Instrument
        } else {
            ndms_racks::RackKind::Drum
        };
        let rack = ndms_racks::RackState::empty(rack_kind);
        return engine.edit_document(true, |doc| {
            let (doc, reference) = stage_rack(doc, &rack)?;
            let mut manifest = doc.manifest().clone();
            replace_instrument(&mut manifest, node, json!({"kind":kind,"state":reference}));
            Ok((
                doc.with_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)?,
                (),
            ))
        });
    }
    if !matches!(kind, -2 | EXTERNAL_KIND | 20)
        && !ndms_instruments::REGISTRATIONS
            .iter()
            .any(|registration| registration.kind == kind)
    {
        return Err(NotaResult::Unknown);
    }
    structural_manifest(engine, |manifest| {
        let instrument = match kind {
            1 => json!({"kind":1,"sampler":{"sample":"","rootNote":60,"loop":false,"params":[]}}),
            EXTERNAL_KIND => unrouted_instrument(),
            20 => crate::custom::empty_row(ndms_custom::Kind::Instrument),
            _ => json!({"kind":kind}),
        };
        replace_instrument(manifest, node, instrument);
        Ok(())
    })
}

fn replace_instrument(manifest: &mut Value, node: Node, instrument: Value) {
    if let Node::Track(source) = node {
        let retire = |bus: &mut Value| {
            let mark = |row: &mut Value, from, part| {
                if row[from].as_u64() == Some(source as u64) && row[part].as_u64().is_some() {
                    row[part] = json!(-2);
                }
            };
            if let Some(instrument) = bus.get_mut("instrument") {
                mark(instrument, "sidechainSource", "sidechainPart");
            }
            if let Some(effects) = bus.get_mut("devices").and_then(Value::as_array_mut) {
                for effect in effects {
                    mark(effect, "sidechainSource", "sidechainPart");
                }
            }
            if let Some(routes) = bus
                .get_mut("nestedSidechains")
                .and_then(Value::as_array_mut)
            {
                for route in routes {
                    mark(route, "source", "part");
                }
            }
        };
        if let Some(tracks) = manifest["tracks"].as_array_mut() {
            tracks.iter_mut().for_each(retire);
        }
        if let Some(master) = manifest.get_mut("master") {
            retire(master);
        }
    }
    let track = node.get_mut(manifest);
    track["instrument"] = instrument;
    if let Some(lanes) = track.get_mut("automation").and_then(Value::as_array_mut) {
        lanes.retain(|lane| {
            lane["deviceIndex"].as_i64() != Some(-1)
                || !matches!(lane["target"].as_i64(), Some(2 | 3))
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_builtin_instrument(
    handle: *mut NotaEngine,
    track: i32,
    kind: i32,
) -> NotaResult {
    change(handle, |engine| {
        if kind < 0 {
            return Err(NotaResult::Unknown);
        }
        instrument(engine, track, kind)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_clear_instrument(handle: *mut NotaEngine, track: i32) -> NotaResult {
    change(handle, |engine| instrument(engine, track, -2))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_instrument_kind(handle: *const NotaEngine, track: i32) -> i32 {
    with_device(handle, track, -1, -2, |row| {
        row["kind"]
            .as_i64()
            .and_then(|kind| i32::try_from(kind).ok())
            .unwrap_or(-2)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_instrument_supports_mpe(handle: *const NotaEngine, track: i32) -> i32 {
    with_device(handle, track, -1, 0, |row| {
        i32::from(matches!(
            row["kind"].as_i64(),
            Some(0 | 1 | 2 | 5 | 6 | 9 | 14 | 16 | 17 | 18 | 19 | 20)
        ))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_instrument_param_default(
    handle: *const NotaEngine,
    track: i32,
    parameter: i32,
) -> f32 {
    with_device(handle, track, -1, 0.0, |row| {
        let kind = row["kind"].as_i64();
        ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| Some(i64::from(entry.kind)) == kind)
            .and_then(|entry| entry.parameters.get(parameter as usize))
            .map_or(0.0, |parameter| parameter.default)
    })
}
