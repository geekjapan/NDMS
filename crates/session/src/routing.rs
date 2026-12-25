// SPDX-License-Identifier: AGPL-3.0-only
// Nota routing indices follow ProjectModel.cs and ProjectService.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::{Map, Value, json};

use crate::SessionError;
use crate::edit::object;

const RETURNS: usize = 4;
const SEND_AUTOMATION: u64 = 5;

pub(crate) fn remap(manifest: &mut Value, positions: &[Option<usize>]) -> Result<(), SessionError> {
    let root = object(manifest, "project")?;
    for track in array(root, "tracks")? {
        let track = object(track, "track")?;
        remap_key(track, "groupId", 0, -1, positions)?;
        remap_key(track, "mainOutput", 0, -1, positions)?;
        remap_key(track, "midiFrom", 0, -1, positions)?;
        let old_sources = array(track, "midiFromTracks")?;
        let mut sources = Vec::with_capacity(old_sources.len());
        for source in old_sources.iter() {
            let index = source
                .as_i64()
                .ok_or(SessionError::MalformedField("midiFromTracks"))?;
            if index < 0 {
                return Err(SessionError::MalformedField("midiFromTracks"));
            }
            if let Some(new) = remap_index(index, "midiFromTracks", positions)? {
                sources.push(json!(new));
            }
        }
        if old_sources.len() != sources.len() && track.contains_key("midiFrom") {
            track.insert(
                "midiFrom".into(),
                sources.first().cloned().unwrap_or(json!(-1)),
            );
        }
        if let Some(Value::Array(values)) = track.get_mut("midiFromTracks") {
            *values = sources;
        }
        if remap_key(track, "recordInput", 2, 0, positions)?
            && track.get("monitor").and_then(Value::as_bool) == Some(true)
        {
            track.insert("monitor".into(), json!(false));
        }
        if let Some(instrument) = track.get_mut("instrument").filter(|value| !value.is_null()) {
            remap_sidechain(instrument, "sidechainSource", "sidechainPart", positions)?;
        }
        remap_bus(track, positions)?;
    }
    if let Some(master) = root.get_mut("master").filter(|value| !value.is_null()) {
        remap_bus(object(master, "master")?, positions)?;
    }
    Ok(())
}

fn remap_bus(
    bus: &mut Map<String, Value>,
    positions: &[Option<usize>],
) -> Result<(), SessionError> {
    for device in array(bus, "devices")? {
        remap_sidechain(device, "sidechainSource", "sidechainPart", positions)?;
    }
    for route in array(bus, "nestedSidechains")? {
        remap_sidechain(route, "source", "part", positions)?;
    }
    if let Some(links) = bus.get_mut("cvLinks").filter(|value| !value.is_null()) {
        let links = links
            .as_array_mut()
            .ok_or(SessionError::MalformedField("cvLinks"))?;
        let mut kept = Vec::with_capacity(links.len());
        for mut link in std::mem::take(links) {
            if !remap_key(
                object(&mut link, "cvLinks")?,
                "targetTrack",
                0,
                -1,
                positions,
            )? {
                kept.push(link);
            }
        }
        *links = kept;
    }
    Ok(())
}

fn remap_sidechain(
    node: &mut Value,
    source: &'static str,
    part: &'static str,
    positions: &[Option<usize>],
) -> Result<(), SessionError> {
    let node = object(node, source)?;
    if remap_key(node, source, 0, -1, positions)? && node.contains_key(part) {
        node.insert(part.into(), json!(-1));
    }
    Ok(())
}

fn remap_key(
    object: &mut Map<String, Value>,
    key: &'static str,
    offset: i64,
    removed: i64,
    positions: &[Option<usize>],
) -> Result<bool, SessionError> {
    let Some(value) = object.get_mut(key).filter(|value| !value.is_null()) else {
        return Ok(false);
    };
    let stored = value.as_i64().ok_or(SessionError::MalformedField(key))?;
    if stored < offset {
        return Ok(false);
    }
    let mapped = remap_index(stored - offset, key, positions)?;
    let next = mapped.map_or(removed, |index| index as i64 + offset);
    if next != stored {
        *value = json!(next);
    }
    Ok(mapped.is_none())
}

fn remap_index(
    old: i64,
    key: &'static str,
    positions: &[Option<usize>],
) -> Result<Option<usize>, SessionError> {
    usize::try_from(old)
        .ok()
        .and_then(|index| positions.get(index).copied())
        .ok_or(SessionError::MalformedField(key))
}

fn array<'a>(
    object: &'a mut Map<String, Value>,
    key: &'static str,
) -> Result<&'a mut [Value], SessionError> {
    match object.get_mut(key) {
        Some(Value::Array(values)) => Ok(values.as_mut_slice()),
        None | Some(Value::Null) => Ok(&mut []),
        _ => Err(SessionError::MalformedField(key)),
    }
}

fn return_slot(track: &Value, expected: usize) -> Result<usize, SessionError> {
    if track["returnIndex"].is_null() || track["returnIndex"].as_i64() == Some(-1) {
        return Ok(expected);
    }
    if track["returnIndex"].as_u64() == Some(expected as u64) {
        return Ok(expected);
    }
    Err(SessionError::MalformedField("returnIndex"))
}

pub(crate) fn next_return_slot(tracks: &[Value]) -> Result<i64, SessionError> {
    let mut count = 0;
    for track in tracks
        .iter()
        .filter(|track| track["type"].as_u64() == Some(2))
    {
        return_slot(track, count)?;
        count += 1;
    }
    if count >= RETURNS {
        return Err(SessionError::InvalidEdit(
            "all four return buses are in use",
        ));
    }
    Ok(count as i64)
}

pub(crate) fn remove_return(
    manifest: &mut Value,
    removed: &Value,
    slot: usize,
) -> Result<(), SessionError> {
    let slot = return_slot(removed, slot)?;
    let mut count = 0;
    let mut remap = [None; RETURNS];
    let tracks = array(object(manifest, "project")?, "tracks")?;
    for track in tracks
        .iter_mut()
        .filter(|track| track["type"].as_u64() == Some(2))
    {
        let old_slot = if count < slot { count } else { count + 1 };
        if old_slot >= RETURNS {
            return Err(SessionError::MalformedField("returnIndex"));
        }
        return_slot(track, old_slot)?;
        remap[old_slot] = Some(count);
        track["returnIndex"] = json!(count);
        count += 1;
    }
    if slot > count || slot >= RETURNS {
        return Err(SessionError::MalformedField("returnIndex"));
    }
    for track in tracks {
        let track = object(track, "track")?;
        if let Some(sends) = track.get_mut("sends").filter(|value| !value.is_null()) {
            let sends = sends
                .as_array_mut()
                .ok_or(SessionError::MalformedField("sends"))?;
            let mut moved = [const { Value::Null }; RETURNS];
            for (old, new) in remap.iter().enumerate() {
                if let Some(new) = *new {
                    moved[new] = sends.get(old).cloned().unwrap_or(json!(0));
                }
            }
            let new_len = sends.len().max(count);
            sends.resize(new_len, json!(0));
            for i in 0..sends.len().min(RETURNS) {
                sends[i] = std::mem::replace(&mut moved[i], json!(0));
                if sends[i].is_null() {
                    sends[i] = json!(0);
                }
            }
        }
        if let Some(automation) = track.get_mut("automation").filter(|value| !value.is_null()) {
            let lanes = automation
                .as_array_mut()
                .ok_or(SessionError::MalformedField("automation"))?;
            let mut kept = Vec::with_capacity(lanes.len());
            for mut lane in std::mem::take(lanes) {
                if lane["target"].as_u64() == Some(SEND_AUTOMATION) && lane["chain"].is_null() {
                    let old = lane["deviceIndex"]
                        .as_u64()
                        .and_then(|index| usize::try_from(index).ok())
                        .and_then(|index| remap.get(index))
                        .ok_or(SessionError::MalformedField("automation.deviceIndex"))?;
                    let Some(new) = *old else { continue };
                    lane["deviceIndex"] = json!(new);
                }
                kept.push(lane);
            }
            *lanes = kept;
        }
    }
    Ok(())
}
