// SPDX-License-Identifier: AGPL-3.0-only
// Nota routing indices follow ProjectModel.cs and ProjectService.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::{Map, Value, json};

use crate::edit::{Candidate, list, object, set_bool, set_number, validate_number};
use crate::identity::items;
use crate::{Command, RecordInput, SessionError, TrackOutput};

pub(crate) const RETURNS: usize = 4;
const SEND_AUTOMATION: u64 = 5;

pub(crate) fn remap(manifest: &mut Value, positions: &[Option<usize>]) -> Result<(), SessionError> {
    let root = object(manifest, "project")?;
    for track in array(root, "tracks")? {
        remap_track(track, positions, positions)?;
    }
    if let Some(master) = root.get_mut("master").filter(|value| !value.is_null()) {
        remap_bus(object(master, "master")?, positions)?;
    }
    Ok(())
}

pub(crate) fn remap_track(
    track: &mut Value,
    positions: &[Option<usize>],
    copied: &[Option<usize>],
) -> Result<(), SessionError> {
    let track = object(track, "track")?;
    remap_key(track, "groupId", 0, -1, positions)?;
    remap_key(track, "mainOutput", 0, -1, copied)?;
    remap_key(track, "midiFrom", 0, -1, copied)?;
    let old_sources = array(track, "midiFromTracks")?;
    let mut sources = Vec::with_capacity(old_sources.len());
    for source in old_sources.iter() {
        let index = source
            .as_i64()
            .ok_or(SessionError::MalformedField("midiFromTracks"))?;
        if index < 0 {
            return Err(SessionError::MalformedField("midiFromTracks"));
        }
        if let Some(new) = remap_index(index, "midiFromTracks", copied)? {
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
    remap_bus(track, positions)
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

pub(crate) fn return_slot(track: &Value, expected: usize) -> Result<usize, SessionError> {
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
        remap_sends(track, &remap, count)?;
    }
    Ok(())
}

pub(crate) fn remap_sends(
    track: &mut Value,
    remap: &[Option<usize>; RETURNS],
    count: usize,
) -> Result<(), SessionError> {
    let track = object(track, "track")?;
    for (key, default) in [("sends", json!(0)), ("sendPre", json!(false))] {
        if let Some(slots) = track.get_mut(key).filter(|value| !value.is_null()) {
            let slots = slots
                .as_array_mut()
                .ok_or(SessionError::MalformedField(key))?;
            let mut moved = vec![default.clone(); slots.len().max(count).min(RETURNS)];
            for (old, new) in remap.iter().enumerate() {
                if let (Some(new), Some(value)) = (*new, slots.get(old)) {
                    moved[new] = value.clone();
                }
            }
            slots.splice(..slots.len().min(RETURNS), moved);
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
    Ok(())
}

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    use Command::*;
    match command {
        SetTrackOutput { track, output } => {
            let index = match output {
                TrackOutput::Default => None,
                TrackOutput::Disconnected => Some(-1),
                TrackOutput::Master => Some(-2),
                TrackOutput::Track { track: destination } => {
                    Some(edit.track_index(*destination)? as i64)
                }
            };
            let node = object(edit.track_mut(*track)?, "track")?;
            if let Some(index) = index {
                node.insert("mainOutput".into(), json!(index));
            } else if !node.get("mainOutput").is_none_or(Value::is_null) {
                node.remove("mainOutput");
            }
            edit.validate_audio_routes = true;
        }
        SetTrackGroup { track, group } => {
            let group = group
                .map(|group| {
                    let index = edit.track_index(group)?;
                    if edit.manifest["tracks"][index]["type"].as_u64() != Some(3) {
                        return Err(SessionError::InvalidEdit("parent must be a group"));
                    }
                    Ok(index as i64)
                })
                .transpose()?
                .unwrap_or(-1);
            let node = edit.track_mut(*track)?;
            if group >= 0 && node["type"].as_u64() == Some(2) {
                return Err(SessionError::InvalidEdit(
                    "return track cannot belong to a group",
                ));
            }
            if node["groupId"].as_i64().unwrap_or(-1) != group {
                object(node, "track")?.insert("groupId".into(), json!(group));
            }
            edit.validate_audio_routes = true;
        }
        SetTrackMidiSources { track, sources } => {
            let mut indexes = Vec::with_capacity(sources.len());
            for source in sources {
                let index = edit.track_index(*source)?;
                if indexes.contains(&index) {
                    return Err(SessionError::InvalidEdit(
                        "internal MIDI sources must be distinct",
                    ));
                }
                indexes.push(index);
            }
            let node = edit.track_mut(*track)?;
            if node["type"].as_u64() != Some(1) {
                return Err(SessionError::InvalidEdit(
                    "internal MIDI input requires an instrument track",
                ));
            }
            if midi_sources(node)?.ne(indexes.iter().copied()) {
                let node = object(node, "track")?;
                node.insert("midiFromTracks".into(), json!(indexes));
                node.insert(
                    "midiFrom".into(),
                    indexes.first().map_or(json!(-1), |index| json!(index)),
                );
            }
            edit.validate_midi_routes = true;
        }
        SetTrackMidiInput { track, input } => input.apply(edit.track_mut(*track)?)?,
        SetTrackRecordInput { track, input } => {
            let source = match input {
                RecordInput::Hardware { first, width }
                | RecordInput::SavedChannels { first, width } => {
                    if *first == 0
                        || !matches!(*width, 1 | 2)
                        || first.checked_add(u16::from(*width) - 1).is_none()
                    {
                        return Err(SessionError::InvalidEdit(
                            "invalid hardware input channel or width",
                        ));
                    }
                    if matches!(input, RecordInput::Hardware { .. }) {
                        Some(0)
                    } else {
                        None
                    }
                }
                RecordInput::SavedHardware => Some(0),
                RecordInput::Master => Some(-1),
                RecordInput::Track { track: source } => {
                    if source == track {
                        return Err(SessionError::InvalidEdit(
                            "recording input cannot route to itself",
                        ));
                    }
                    Some(edit.track_index(*source)? as i64 + 2)
                }
            };
            let node = edit.track_mut(*track)?;
            if node["type"].as_u64().unwrap_or(0) != 0 {
                return Err(SessionError::InvalidEdit(
                    "audio input requires audio track",
                ));
            }
            let saved = &node["recordInput"];
            if let Some(source) = source
                && saved.as_i64() != Some(source)
                && !(source == 0 && saved.is_null())
            {
                object(node, "track")?.insert("recordInput".into(), json!(source));
            }
            if let RecordInput::Hardware { first, width }
            | RecordInput::SavedChannels { first, width } = input
            {
                let node = object(node, "track")?;
                node.insert("inputFirst".into(), json!(first));
                node.insert("inputWidth".into(), json!(width));
                let legacy = match (*first, *width) {
                    (1, 2) => Some(0),
                    (1, 1) => Some(1),
                    (2, 1) => Some(2),
                    _ => None,
                };
                if let Some(legacy) = legacy {
                    node.insert("inputChannels".into(), json!(legacy));
                } else {
                    node.remove("inputChannels");
                }
            }
        }
        SetSend { track, bus, value } | SetSendConnection { track, bus, value } => {
            validate_number(*value, 0., 2., "send level must be between 0 and 2")?;
            check_bus(edit, *bus)?;
            set_slot(
                edit.track_mut(*track)?,
                "sends",
                *bus,
                json!(value),
                json!(0),
            )?;
            edit.validate_audio_routes = true;
        }
        SetSendPre { track, bus, value } => {
            check_bus(edit, *bus)?;
            set_slot(
                edit.track_mut(*track)?,
                "sendPre",
                *bus,
                json!(value),
                json!(false),
            )?;
        }
        SetCue { track, value } => set_bool(edit.track_mut(*track)?, "cue", *value)?,
        SetCueVolume { value } => {
            validate_number(*value, 0., 2., "cue volume must be between 0 and 2")?;
            let node = object(&mut edit.manifest, "project")?
                .entry("mixer")
                .or_insert_with(|| json!({}));
            if node.is_null() {
                *node = json!({});
            }
            set_number(node, "cueVolume", *value, 1.)?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

pub(crate) fn check_bus(edit: &Candidate<'_>, bus: u8) -> Result<(), SessionError> {
    let count = items(&edit.manifest["tracks"])
        .iter()
        .filter(|track| track["type"].as_u64() == Some(2))
        .count();
    if usize::from(bus) >= RETURNS.min(count) {
        return Err(SessionError::InvalidEdit(
            "no return track for this send bus",
        ));
    }
    Ok(())
}

pub(crate) fn set_slot(
    node: &mut Value,
    key: &'static str,
    index: u8,
    value: Value,
    default: Value,
) -> Result<(), SessionError> {
    let index = usize::from(index);
    let current = items(&node[key]).get(index).unwrap_or(&default);
    let equal = current == &value
        || current
            .as_f64()
            .zip(value.as_f64())
            .is_some_and(|(current, new)| current == new);
    if !equal {
        let array = list(node, key)?;
        if array.len() <= index {
            array.resize(index + 1, default);
        }
        array[index] = value;
    }
    Ok(())
}

fn midi_sources(node: &Value) -> Result<impl Iterator<Item = usize> + '_, SessionError> {
    let sources = if node["midiFromTracks"].is_null() {
        node["midiFrom"]
            .as_u64()
            .into_iter()
            .map(|source| source as usize)
            .collect::<Vec<_>>()
    } else {
        let values = node["midiFromTracks"]
            .as_array()
            .ok_or(SessionError::MalformedField("midiFromTracks"))?;
        values
            .iter()
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|source| usize::try_from(source).ok())
                    .ok_or(SessionError::MalformedField("midiFromTracks"))
            })
            .collect::<Result<Vec<_>, _>>()?
    };
    Ok(sources.into_iter())
}

pub(crate) fn validate_midi(manifest: &Value) -> Result<(), SessionError> {
    let tracks = items(&manifest["tracks"]);
    let edges = tracks
        .iter()
        .map(|node| Ok::<_, SessionError>(midi_sources(node)?.collect::<Vec<_>>()))
        .collect::<Result<Vec<_>, _>>()?;
    validate_dag(&edges, "internal MIDI routing has a cycle or missing track")
}

/// Check the saved audio routing graph without constructing a runtime.
pub fn validate_audio(manifest: &Value) -> Result<(), SessionError> {
    let tracks = items(&manifest["tracks"]);
    let returns = tracks
        .iter()
        .enumerate()
        .filter(|(_, node)| node["type"].as_u64() == Some(2))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let mut main = Vec::with_capacity(tracks.len());
    let mut groups = Vec::with_capacity(tracks.len());
    for node in tracks {
        let group = node["groupId"].as_u64().map(|index| index as usize);
        groups.push(group.into_iter().collect());
        let destination = if node["mainOutput"].is_null() {
            group
        } else {
            node["mainOutput"].as_u64().map(|index| index as usize)
        };
        let mut edges: Vec<_> = destination.into_iter().collect();
        for (bus, &index) in returns.iter().take(RETURNS).enumerate() {
            let custom_gain = items(&node["sends"])
                .get(bus)
                .and_then(Value::as_f64)
                .is_some_and(|level| level != 0.);
            let automated = items(&node["automation"]).iter().any(|lane| {
                lane["target"].as_u64() == Some(SEND_AUTOMATION)
                    && lane["deviceIndex"].as_u64() == Some(bus as u64)
                    && items(&lane["points"])
                        .iter()
                        .any(|point| point["value"].as_f64().is_some_and(|gain| gain != 0.))
            });
            if custom_gain || automated {
                edges.push(index);
            }
        }
        main.push(edges);
    }
    let mut hosted_keys = Vec::new();
    let mut immediate_keys = Vec::new();
    for (target, node) in tracks.iter().enumerate() {
        let instrument = &node["instrument"];
        let flux = (node["type"].as_u64() == Some(1)
            && instrument["kind"].as_i64() == Some(11)
            && instrument["bypassed"].as_bool() != Some(true))
        .then_some(instrument);
        for device in items(&node["devices"]).iter().chain(flux) {
            if let Some(source) = device["sidechainSource"]
                .as_u64()
                .map(|index| index as usize)
            {
                let destinations = main
                    .get_mut(source)
                    .ok_or(SessionError::InvalidEdit("missing sidechain track"))?;
                if source != target
                    && crate::device::hosted_sidechain(device)
                    && device["sidechainPart"].as_i64().unwrap_or(-1) == -1
                {
                    hosted_keys.push((source, target));
                } else {
                    immediate_keys.push((source, target));
                    destinations.push(target);
                }
            }
        }
        for key in items(&node["nestedSidechains"]) {
            if let Some(source) = key["source"].as_u64().map(|index| index as usize) {
                main.get_mut(source)
                    .ok_or(SessionError::InvalidEdit("missing nested sidechain track"))?
                    .push(target);
                immediate_keys.push((source, target));
            }
        }
    }
    validate_dag(&groups, "group membership has a cycle or missing track")?;
    let error = "audio routing has a cycle or missing track";
    validate_dag(&main, error)?;
    if hosted_keys.is_empty() || immediate_keys.is_empty() {
        return Ok(());
    }
    // Only whole-track hosted keys can close a loop using the previous block.
    for (source, target) in hosted_keys {
        main[source].push(target);
    }
    let mut seen = vec![false; tracks.len()];
    let mut pending = Vec::new();
    immediate_keys.sort_unstable();
    for listeners in immediate_keys.chunk_by(|a, b| a.0 == b.0) {
        let source = listeners[0].0;
        seen.fill(false);
        pending.extend(listeners.iter().map(|&(_, target)| target));
        while let Some(node) = pending.pop() {
            if node == source {
                return Err(SessionError::InvalidEdit(error));
            }
            if !std::mem::replace(&mut seen[node], true) {
                pending.extend(main[node].iter().copied());
            }
        }
    }
    Ok(())
}

fn validate_dag(edges: &[Vec<usize>], message: &'static str) -> Result<(), SessionError> {
    let mut inbound = vec![0_usize; edges.len()];
    for &destination in edges.iter().flatten() {
        *inbound
            .get_mut(destination)
            .ok_or(SessionError::InvalidEdit(message))? += 1;
    }
    let mut ready: Vec<_> = inbound
        .iter()
        .enumerate()
        .filter(|(_, n)| **n == 0)
        .map(|(i, _)| i)
        .collect();
    let mut processed = 0;
    while let Some(source) = ready.pop() {
        processed += 1;
        for &destination in &edges[source] {
            inbound[destination] -= 1;
            if inbound[destination] == 0 {
                ready.push(destination);
            }
        }
    }
    if processed == edges.len() {
        Ok(())
    } else {
        Err(SessionError::InvalidEdit(message))
    }
}
