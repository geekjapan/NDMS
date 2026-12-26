// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's EnginePresets.cpp and nota_engine_presets.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::c_char;
use std::{ptr, slice};

use ndms_effects::ParameterInfo;
use ndms_midi_effects::MidiEffectKind;
use serde_json::{Value, json};

use super::{read_text, valid_pointer, write_text};
use crate::state::{Engine, MASTER_TRACK_ID};
use crate::{NotaEngine, NotaResult, access, guarded};

const MAX_TAGS: usize = 65_536;
const MAX_BASE: usize = 4096;
const TAG_FIELD: &str = "ndmsAbiPresetTag";
const IGNORE_FLAGS: u32 =
    ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE | ParameterInfo::NO_PRESET;

#[derive(Default)]
pub(crate) struct PresetTags(Vec<Tag>);

struct Tag {
    id: String,
    name: String,
    base: Vec<f32>,
}

impl PresetTags {
    fn get(&self, tag: i32) -> Option<&Tag> {
        usize::try_from(tag)
            .ok()?
            .checked_sub(1)
            .and_then(|i| self.0.get(i))
    }
}

#[derive(Clone, Copy)]
enum Owner {
    Track(usize),
    Master,
}

#[derive(Clone, Copy)]
enum Device {
    Audio(usize),
    Instrument,
    Midi(usize),
}

#[derive(Clone, Copy)]
struct Address {
    owner: Owner,
    device: Device,
}

impl Address {
    fn resolve(engine: &Engine, track: i32, surface: i32, index: i32) -> Option<Self> {
        let owner = if track == MASTER_TRACK_ID {
            if surface != 0 {
                return None;
            }
            Owner::Master
        } else {
            Owner::Track(engine.track_index(track)?)
        };
        let device = match surface {
            0 => Device::Audio(index.try_into().ok()?),
            1 => Device::Instrument,
            2 => Device::Midi(index.try_into().ok()?),
            _ => return None,
        };
        let address = Self { owner, device };
        let value = address.read(engine.document().manifest());
        if value.is_object() {
            Some(address)
        } else {
            None
        }
    }

    fn owner(self, manifest: &Value) -> &Value {
        match self.owner {
            Owner::Track(i) => &manifest["tracks"][i],
            Owner::Master => &manifest["master"],
        }
    }

    fn read(self, manifest: &Value) -> &Value {
        let row = self.owner(manifest);
        match self.device {
            Device::Audio(i) => &row["devices"][i],
            Device::Instrument => &row["instrument"],
            Device::Midi(i) => &row["midiEffects"][i],
        }
    }

    fn write(self, manifest: &mut Value) -> &mut Value {
        let row = match self.owner {
            Owner::Track(i) => &mut manifest["tracks"][i],
            Owner::Master => &mut manifest["master"],
        };
        match self.device {
            Device::Audio(i) => &mut row["devices"][i],
            Device::Instrument => &mut row["instrument"],
            Device::Midi(i) => &mut row["midiEffects"][i],
        }
    }

    fn current_tag(self, engine: &Engine) -> i32 {
        self.read(engine.document().manifest())[TAG_FIELD]
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .filter(|tag| engine.preset_tags.get(*tag).is_some())
            .unwrap_or(0)
    }

    fn parameters(self, engine: &Engine) -> Option<Vec<Control>> {
        let value = self.read(engine.document().manifest());
        match self.device {
            Device::Audio(_) => {
                let kind = u32::try_from(value["builtinKind"].as_i64().unwrap_or(-1)).ok()?;
                let metadata = ndms_effects::builtin_parameters(kind)?;
                let params = value["params"].as_array();
                Some(
                    metadata
                        .iter()
                        .enumerate()
                        .map(|(i, p)| Control {
                            value: params
                                .and_then(|values| values.get(i))
                                .and_then(Value::as_f64)
                                .map_or(p.default, |v| v as f32),
                            span: (p.maximum - p.minimum).abs().max(1e-6),
                            compare: p.flags & IGNORE_FLAGS == 0,
                        })
                        .collect(),
                )
            }
            Device::Instrument => {
                let kind = value["kind"]
                    .as_i64()
                    .and_then(|kind| i32::try_from(kind).ok())?;
                let values = if kind == 12 {
                    let Owner::Track(index) = self.owner else {
                        return None;
                    };
                    crate::instruments::rhythm::read_params(
                        engine.document(),
                        index,
                        engine.track_id(index)?,
                    )?
                } else {
                    ndms_instruments::read_parameter_values(engine.document(), value).ok()?
                };
                let names = ndms_instruments::REGISTRATIONS
                    .iter()
                    .find(|r| r.kind == kind)?
                    .parameters;
                Some(
                    values
                        .into_iter()
                        .enumerate()
                        .map(|(i, value)| Control {
                            value,
                            span: 1.0,
                            compare: names
                                .get(i)
                                .is_none_or(|p| !p.id.eq_ignore_ascii_case("view")),
                        })
                        .collect(),
                )
            }
            Device::Midi(_) => {
                let kind = value["kind"].as_u64().unwrap_or(0);
                let kind = MidiEffectKind::ALL
                    .into_iter()
                    .find(|item| *item as u64 == kind)?;
                let values = ndms_midi_effects::parameter_values(value).ok()?;
                Some(
                    values
                        .into_iter()
                        .enumerate()
                        .filter_map(|(i, value)| {
                            let metadata = kind.param(i)?;
                            Some(Control {
                                value,
                                span: (metadata.max - metadata.min).abs().max(1e-6),
                                compare: !metadata.name.eq_ignore_ascii_case("view"),
                            })
                        })
                        .collect(),
                )
            }
        }
    }
}

struct Control {
    value: f32,
    span: f32,
    compare: bool,
}

fn set(
    engine: &mut Engine,
    address: Address,
    id: &str,
    name: &str,
    base: Option<&[f32]>,
) -> Result<i32, NotaResult> {
    if id.is_empty() {
        engine.edit_manifest(|manifest| {
            let value = address
                .write(manifest)
                .as_object_mut()
                .ok_or(NotaResult::InvalidArg)?;
            value.remove("preset");
            value.remove(TAG_FIELD);
            Ok(())
        })?;
        return Ok(0);
    }
    if engine.preset_tags.0.len() >= MAX_TAGS {
        return Err(NotaResult::InvalidArg);
    }
    let base = match base {
        Some(values) => values.to_vec(),
        None => address
            .parameters(engine)
            .ok_or(NotaResult::InvalidArg)?
            .into_iter()
            .map(|control| control.value)
            .collect(),
    };
    if base.len() > MAX_BASE || base.iter().any(|value| !value.is_finite()) {
        return Err(NotaResult::InvalidArg);
    }
    let tag = i32::try_from(engine.preset_tags.0.len() + 1).map_err(|_| NotaResult::Unknown)?;
    let data = Tag {
        id: id.to_owned(),
        name: name.to_owned(),
        base,
    };
    engine
        .preset_tags
        .0
        .try_reserve(1)
        .map_err(|_| NotaResult::Unknown)?;
    engine.edit_manifest(|manifest| {
        let value = address.write(manifest);
        value["preset"] = json!({"id": data.id, "name": data.name, "loaded": data.base});
        value[TAG_FIELD] = json!(tag);
        Ok(())
    })?;
    engine.preset_tags.0.push(data);
    Ok(tag)
}

fn modified(engine: &Engine, address: Address) -> i32 {
    let Some(tag) = engine.preset_tags.get(address.current_tag(engine)) else {
        return -1;
    };
    let Some(current) = address.parameters(engine) else {
        return -1;
    };
    i32::from(current.into_iter().zip(&tag.base).any(|(value, original)| {
        value.compare && (value.value - original).abs() > 1e-4 * value.span
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_preset_tag(
    engine: *const NotaEngine,
    track: i32,
    surface: i32,
    index: i32,
) -> i32 {
    access(engine, -1, -1, |engine| {
        Address::resolve(engine, track, surface, index)
            .map_or(-1, |address| address.current_tag(engine))
    })
}

/// # Safety
/// Text pointers, when non-null, name valid UTF-8 C strings. A non-null base points to
/// `base_count` initialized floats when the count is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_device_set_preset_tag(
    engine: *mut NotaEngine,
    track: i32,
    surface: i32,
    index: i32,
    id: *const c_char,
    name: *const c_char,
    base: *const f32,
    base_count: i32,
) -> i32 {
    guarded(-1, || {
        let (Ok(id), Ok(name)) = (unsafe { read_text(id) }, unsafe { read_text(name) }) else {
            return -1;
        };
        let Ok(count) = usize::try_from(base_count) else {
            return -1;
        };
        if count > MAX_BASE || (!base.is_null() && !base.is_aligned()) {
            return -1;
        }
        let base = if base.is_null() || count == 0 {
            None
        } else {
            Some(unsafe { slice::from_raw_parts(base, count) })
        };
        access(engine, -1, -1, |engine| {
            Address::resolve(engine, track, surface, index)
                .and_then(|address| set(engine, address, id, name, base).ok())
                .unwrap_or(-1)
        })
    })
}

/// # Safety
/// Non-null output pointers with positive capacities identify writable, mutually
/// non-overlapping buffers of the indicated lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_preset_tag_info(
    engine: *const NotaEngine,
    tag: i32,
    id: *mut c_char,
    id_cap: i32,
    name: *mut c_char,
    name_cap: i32,
    base: *mut f32,
    base_cap: i32,
) -> i32 {
    access(engine, -1, -1, |engine| {
        let Some(tag) = engine.preset_tags.get(tag) else {
            return -1;
        };
        if base_cap > 0 && !base.is_null() && !valid_pointer(base) {
            return -1;
        }
        unsafe {
            write_text(id, id_cap, &tag.id);
            write_text(name, name_cap, &tag.name);
            if base_cap > 0 && !base.is_null() {
                ptr::copy_nonoverlapping(
                    tag.base.as_ptr(),
                    base,
                    tag.base.len().min(base_cap as usize),
                );
            }
        }
        tag.base.len() as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_preset_modified(
    engine: *const NotaEngine,
    track: i32,
    surface: i32,
    index: i32,
) -> i32 {
    access(engine, -1, -1, |engine| {
        Address::resolve(engine, track, surface, index)
            .map_or(-1, |address| modified(engine, address))
    })
}

fn self_test() -> Result<bool, NotaResult> {
    let mut engine = Engine::new();
    let track = engine.add_track_row(json!({"type": 1, "devices": [{"builtinKind": 3}]}))?;
    let address = Address::resolve(&engine, track, 0, 0).ok_or(NotaResult::Unknown)?;
    engine.history.begin_group();
    let tag = set(&mut engine, address, "factory:delay:test", "Test", None)?;
    engine.history.end_group();
    let initial = address.current_tag(&engine) == tag && modified(&engine, address) == 0;
    engine.edit_live_manifest(|manifest| {
        let p = ndms_effects::builtin_parameters(3).ok_or(NotaResult::Unknown)?;
        let mut params: Vec<_> = p.iter().map(|parameter| parameter.default).collect();
        params[6] = if params[6] > 0.5 * (p[6].maximum + p[6].minimum) {
            p[6].minimum
        } else {
            p[6].maximum
        };
        address.write(manifest)["params"] = json!(params);
        Ok(())
    })?;
    let changed = modified(&engine, address) == 1;
    engine.undo()?;
    let undone = address.current_tag(&engine) == 0;
    engine.redo()?;
    Ok(initial && changed && undone && address.current_tag(&engine) == tag)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_preset_tag_selftest(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, 0, |_| i32::from(self_test().unwrap_or(false)))
}
