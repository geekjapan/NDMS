// SPDX-License-Identifier: AGPL-3.0-only
// Map format derived from Nota's ArticulationMapFile.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::{SessionError, TrackKind};

pub const FORMAT: &str = "nota-articulation-map";
pub const MAX_ACTIONS: usize = 1024;
pub const MAX_ARTICULATIONS: usize = 4096;
pub const MAX_MIDI_OFFSET: f64 = 2000.0;
pub const ACTION_KINDS: [&str; 5] = [
    "keyswitch",
    "controlChange",
    "programChange",
    "bankSelectMsb",
    "bankSelectLsb",
];

type EditResult = Result<(), SessionError>;

/// Validate authored map fields while leaving unknown fields untouched.
pub fn validate_map(map: &Value) -> EditResult {
    if map["format"] != FORMAT {
        return Err(SessionError::InvalidEdit(
            "expected a Nota articulation map",
        ));
    }
    if map["version"] != 1 {
        return Err(SessionError::InvalidEdit(
            "unsupported Nota articulation map version; expected version 1",
        ));
    }
    if !has_name(&map["name"]) {
        return Err(SessionError::InvalidEdit("enter an articulation map name"));
    }
    if !map["id"].is_null() && !has_name(&map["id"]) || !object_or_null(&map["metadata"]) {
        return Err(SessionError::InvalidEdit(
            "invalid articulation map ID or metadata",
        ));
    }
    if !map["groups"].is_null() && !map["groups"].is_array() {
        return Err(SessionError::InvalidEdit("invalid articulation groups"));
    }
    let mut groups = BTreeSet::new();
    for group in map["groups"].as_array().into_iter().flatten() {
        if !group["id"]
            .as_u64()
            .is_some_and(|id| id > 0 && groups.insert(id))
            || !text_or_null(&group["name"])
        {
            return Err(SessionError::InvalidEdit("invalid articulation group"));
        }
    }
    let entries = map["articulations"]
        .as_array()
        .filter(|entries| entries.len() <= MAX_ARTICULATIONS)
        .ok_or(SessionError::InvalidEdit("invalid articulation list"))?;
    let mut ids = BTreeSet::new();
    for entry in entries {
        if !entry["id"]
            .as_u64()
            .is_some_and(|id| (1..=u64::from(u16::MAX)).contains(&id) && ids.insert(id))
            || !has_name(&entry["name"])
            || !text_or_null(&entry["shortName"])
            || !object_or_null(&entry["metadata"])
            || !entry["colorArgb"].is_null()
                && entry["colorArgb"]
                    .as_u64()
                    .is_none_or(|color| color > u64::from(u32::MAX))
            || !entry["groupId"].is_null()
                && !entry["groupId"]
                    .as_u64()
                    .is_some_and(|id| id == 0 || groups.contains(&id))
            || !entry["enabled"].is_null() && !entry["enabled"].is_boolean()
            || !entry["trigger"].is_null()
                && !matches!(entry["trigger"].as_str(), Some("latching" | "momentary"))
        {
            return Err(SessionError::InvalidEdit("invalid articulation"));
        }
        for (key, low) in [("noteOffsetMs", -MAX_MIDI_OFFSET), ("triggerLeadMs", 0.0)] {
            if !entry[key].is_null()
                && !entry[key]
                    .as_f64()
                    .is_some_and(|ms| (low..=MAX_MIDI_OFFSET).contains(&ms))
            {
                return Err(SessionError::InvalidEdit(
                    "articulation note offset must be ±2000 ms and trigger lead must be 0–2000 ms",
                ));
            }
        }
        if !entry["actions"].is_null()
            && !entry["actions"].as_array().is_some_and(|actions| {
                actions.len() <= MAX_ACTIONS && actions.iter().all(valid_action)
            })
        {
            return Err(SessionError::InvalidEdit(
                "invalid MIDI action: choose a supported action, channel 0–16 and data values 0–127",
            ));
        }
    }
    if !map["defaultArticulationId"].is_null()
        && !map["defaultArticulationId"]
            .as_u64()
            .is_some_and(|id| id == 0 || ids.contains(&id))
    {
        return Err(SessionError::InvalidEdit("articulation default is missing"));
    }
    Ok(())
}

fn has_name(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| !text.trim().is_empty() && !text.contains('\0'))
}

fn text_or_null(value: &Value) -> bool {
    value.is_null() || value.is_string()
}

fn object_or_null(value: &Value) -> bool {
    value.is_null() || value.is_object()
}

fn valid_action(action: &Value) -> bool {
    action["kind"]
        .as_str()
        .is_some_and(|kind| ACTION_KINDS.contains(&kind))
        && [("channel", 16), ("data1", 127), ("data2", 127)]
            .into_iter()
            .all(|(key, max)| {
                action[key].is_null() || action[key].as_u64().is_some_and(|value| value <= max)
            })
}

fn instrument_row(track: &mut Value) -> Result<&mut serde_json::Map<String, Value>, SessionError> {
    if track["type"].as_u64() != Some(u64::from(TrackKind::Instrument.code())) {
        return Err(SessionError::InvalidEdit(
            "articulations require an instrument track",
        ));
    }
    track
        .as_object_mut()
        .ok_or(SessionError::InvalidEdit("invalid instrument track"))
}

pub(crate) fn set_map(track: &mut Value, map: Option<&Value>) -> EditResult {
    let row = instrument_row(track)?;
    if let Some(map) = map {
        validate_map(map)?;
        if let Some(original) = row.get_mut("abiArticulationMapJson") {
            *original = json!(map.to_string());
        }
        row.insert("articulationMap".into(), map.clone());
    } else {
        row.remove("articulationMap");
        row.remove("abiArticulationMapJson");
    }
    Ok(())
}

pub(crate) fn set_offset(track: &mut Value, milliseconds: f64) -> EditResult {
    crate::edit::validate_number(
        milliseconds,
        -MAX_MIDI_OFFSET,
        MAX_MIDI_OFFSET,
        "track MIDI offset must be between -2000 and 2000 ms",
    )?;
    instrument_row(track)?.insert("midiOffsetMs".into(), json!(milliseconds));
    Ok(())
}
