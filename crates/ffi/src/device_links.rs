// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod clipboard;
mod grouping;
mod nested;
pub(crate) use nested::part_exists;
mod paths;

pub(crate) use clipboard::{Clipboard, RackClip, place_rack_midi_route};

use std::collections::BTreeSet;

use ndms_project::ProjectDocument;
use ndms_racks::links::LinkOwner;
use serde_json::{Value, json};

use crate::{
    NotaResult,
    state::{Engine, MASTER_TRACK_ID},
};

pub(crate) const SIDECHAIN_CAPACITY: usize = 16;
const INVALID: NotaResult = NotaResult::InvalidArg;
const MIDI_BASE: i32 = -1000;
const DRUM_BASE: i32 = -100_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    Effect,
    Midi,
    Instrument,
}

impl Family {
    fn from_code(code: i32) -> Option<Self> {
        match code {
            0 => Some(Self::Effect),
            1 => Some(Self::Midi),
            2 => Some(Self::Instrument),
            _ => None,
        }
    }

    fn field(self) -> &'static str {
        match self {
            Self::Effect => "devices",
            Self::Midi => "midiEffects",
            Self::Instrument => "instrument",
        }
    }

    fn host(self, index: usize) -> i32 {
        match self {
            Self::Effect => index as i32,
            Self::Midi => MIDI_BASE - index as i32,
            Self::Instrument => -1,
        }
    }

    fn pick(self, bus: &Value, index: i32) -> Option<&Value> {
        if self == Self::Instrument {
            bus.get("instrument")
                .filter(|inst| inst.is_object() && read_i32(inst, "kind", 0) != -2)
        } else {
            bus.get(self.field())?
                .as_array()?
                .get(usize::try_from(index).ok()?)
                .filter(|value| value.is_object())
        }
    }
}

fn owner(engine: &Engine, track: i32) -> Option<LinkOwner> {
    if track == MASTER_TRACK_ID {
        Some(LinkOwner::Master)
    } else {
        engine.track_index(track).map(LinkOwner::Track)
    }
}

fn bus(manifest: &Value, owner: LinkOwner) -> &Value {
    match owner {
        LinkOwner::Master => &manifest["master"],
        LinkOwner::Track(index) => &manifest["tracks"][index],
    }
}

fn bus_mut(manifest: &mut Value, owner: LinkOwner) -> Result<&mut Value, NotaResult> {
    let value = match owner {
        LinkOwner::Master => &mut manifest["master"],
        LinkOwner::Track(index) => manifest
            .get_mut("tracks")
            .and_then(Value::as_array_mut)
            .and_then(|tracks| tracks.get_mut(index))
            .ok_or(INVALID)?,
    };
    if *value == Value::Null {
        *value = json!({});
    }
    value.is_object().then_some(value).ok_or(INVALID)
}

fn list<'a>(value: &'a Value, field: &str) -> &'a [Value] {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn list_mut<'a>(value: &'a mut Value, field: &str) -> Result<&'a mut Vec<Value>, NotaResult> {
    if value[field].is_null() {
        value[field] = json!([]);
    }
    value[field].as_array_mut().ok_or(INVALID)
}

fn read_i32(value: &Value, field: &str, default: i32) -> i32 {
    value[field]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .unwrap_or(default)
}

fn read_f32(value: &Value, field: &str, default: f32) -> f32 {
    value[field].as_f64().map_or(default, |value| value as f32)
}

fn instrument_track(manifest: &Value, owner: LinkOwner) -> bool {
    matches!(owner, LinkOwner::Track(_)) && read_i32(bus(manifest, owner), "type", 0) == 1
}

pub(crate) fn sidechain_routes(manifest: &Value) -> BTreeSet<(usize, i32)> {
    let tracks = list(manifest, "tracks");
    let mut keys = BTreeSet::new();
    let mut add = |source: i32, part: i32| {
        if let Ok(source) = usize::try_from(source)
            && source < tracks.len()
            && part >= -1
        {
            keys.insert((source, part));
        }
    };
    for track in tracks.iter().chain([&manifest["master"]]) {
        for device in list(track, "devices").iter().chain([&track["instrument"]]) {
            add(
                read_i32(device, "sidechainSource", -1),
                read_i32(device, "sidechainPart", -1),
            );
        }
        for route in list(track, "nestedSidechains") {
            add(read_i32(route, "source", -1), read_i32(route, "part", -1));
        }
        if read_i32(track, "type", 0) == 0 && track["monitor"].as_bool() == Some(true) {
            let input = read_i32(track, "recordInput", 0);
            if input >= 2 {
                add(input - 2, -1);
            }
        }
    }
    keys
}

fn raw_state(document: &ProjectDocument, row: &Value) -> Result<Vec<u8>, NotaResult> {
    let Some(reference) = row["state"].as_str().filter(|value| !value.is_empty()) else {
        return Ok(Vec::new());
    };
    let file = document
        .resolve_bundle_file(reference)
        .map_err(|_| INVALID)?;
    if file.metadata().map_err(|_| INVALID)?.len() > 128 * 1024 * 1024 {
        return Err(INVALID);
    }
    std::fs::read(file).map_err(|_| INVALID)
}

fn optional_out<T>(out: *mut T) -> bool {
    out.is_null() || out.is_aligned()
}

unsafe fn write_out<T>(out: *mut T, value: T) {
    if !out.is_null() {
        unsafe { out.write(value) };
    }
}
