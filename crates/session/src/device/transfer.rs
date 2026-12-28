// SPDX-License-Identifier: AGPL-3.0-only
// Device transfer addresses follow Nota EngineDeviceTransfer.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::{Value, json};

use crate::edit::{Candidate, list, object};
use crate::identity::{DevicePosition, items};
use crate::rack_transactions::midi_learn;
use crate::{Command, DeviceId, DeviceKind, SessionError};

use super::{
    Address, automation_address, code, decode_index, defaults, field, get, remap,
    replace_instrument_row, validate_builtin_instrument_replacement,
};

/// Moving onto the key source would turn the sidechain into a self-connection.
pub fn effect_uses_sidechain(track: &Value, stage: DeviceKind, slot: usize, source: usize) -> bool {
    let expected = Some(source as u64);
    let row = if stage == DeviceKind::Instrument {
        (slot == 0).then_some(&track["instrument"])
    } else {
        items(&track[field(stage)]).get(slot)
    };
    row.is_some_and(|row| row["sidechainSource"].as_u64() == expected)
        || items(&track["nestedSidechains"]).iter().any(|row| {
            row["source"].as_u64() == expected
                && row["host"]
                    .as_i64()
                    .and_then(|host| decode_index(Address::Host, host))
                    == Some((stage, slot))
        })
}

pub(super) fn transfer(
    edit: &mut Candidate<'_>,
    source: DevicePosition,
    destination: usize,
    index: usize,
    copy: bool,
) -> Result<(), SessionError> {
    if source.track == destination {
        return Err(SessionError::InvalidEdit(
            "device transfer needs another track",
        ));
    }
    if source.kind == DeviceKind::Instrument {
        return transfer_instrument(edit, source, destination, copy);
    }
    let target = &edit.manifest["tracks"][destination];
    if source.kind == DeviceKind::Midi && target["type"].as_u64() != Some(1) {
        return Err(SessionError::InvalidEdit(
            "MIDI effects require an instrument track",
        ));
    }
    let target_count = edit.ids.0[destination].devices(source.kind).len();
    if index > target_count {
        return Err(SessionError::InvalidEdit(
            "device destination is out of bounds",
        ));
    }
    let effect = get(edit, source);
    if defaults(source.kind, code(effect, source.kind)?).is_none() {
        return Err(SessionError::InvalidEdit("effect kind is unavailable"));
    }
    if source.kind == DeviceKind::Midi && has_cc_destination(effect) {
        return Err(would_disconnect());
    }
    let mut effect = effect.clone();
    let linked = |raw: &Value, address: Address| {
        raw.as_i64().and_then(|value| decode_index(address, value))
            == Some((source.kind, source.index))
    };
    let old_track = &mut edit.manifest["tracks"][source.track];
    if items(&old_track["nestedCcRoutes"])
        .iter()
        .any(|row| linked(&row["host"], Address::Host))
    {
        return Err(would_disconnect());
    }
    let mut nested = select_rows(old_track, "nestedSidechains", copy, |row| {
        linked(&row["host"], Address::Host)
    })?;
    let mut automation = if copy {
        Vec::new()
    } else {
        select_rows(old_track, "automation", false, |row| {
            automation_address(row).is_some_and(|address| linked(&row["deviceIndex"], address))
        })?
    };

    let moved = if copy {
        Vec::new()
    } else {
        midi_learn::take_device_rows(edit, source)?
    };
    let id = if copy {
        DeviceId::new()
    } else {
        let count = edit.ids.0[source.track].devices(source.kind).len();
        let mapping = (0..count)
            .map(|old| (old != source.index).then(|| old - usize::from(old > source.index)))
            .collect::<Vec<_>>();
        let connections = modulation_count(&edit.manifest);
        remap(edit, source.track, source.kind, &mapping)?;
        if modulation_count(&edit.manifest) != connections {
            return Err(would_disconnect());
        }
        let node = &mut edit.manifest["tracks"][source.track];
        list(node, field(source.kind))?.remove(source.index);
        edit.ids.0[source.track]
            .device_chain_mut(source.kind)
            .remove(source.index)
    };

    let mapping = (0..target_count)
        .map(|old| Some(old + usize::from(old >= index)))
        .collect::<Vec<_>>();
    if index != target_count {
        remap(edit, destination, source.kind, &mapping)?;
    } else if !edit.document.midi_map_rows().is_empty() {
        edit.sync_track_sidecars()?;
        midi_learn::remap_devices(edit.document.to_mut(), destination, source.kind, &mapping)?;
    }
    midi_learn::append_device_rows(
        edit,
        DevicePosition {
            track: destination,
            index,
            kind: source.kind,
        },
        moved,
    )?;
    let target = &mut edit.manifest["tracks"][destination];
    clear_self_key(&mut effect, "sidechainSource", "sidechainPart", destination);
    list(target, field(source.kind))?.insert(index, effect);
    edit.ids.0[destination]
        .device_chain_mut(source.kind)
        .insert(index, id);
    for row in &mut automation {
        let address = automation_address(row).expect("automation was collected by address");
        row["deviceIndex"] = json!(super::encode_index(address, source.kind, index));
    }
    if !automation.is_empty() {
        list(target, "automation")?.extend(automation);
    }
    for row in &mut nested {
        row["host"] = json!(super::encode_index(Address::Host, source.kind, index));
        clear_self_key(row, "source", "part", destination);
    }
    if !nested.is_empty() {
        list(target, "nestedSidechains")?.extend(nested);
    }
    edit.validate_audio_routes = true;
    Ok(())
}

fn transfer_instrument(
    edit: &mut Candidate<'_>,
    source: DevicePosition,
    destination: usize,
    copy: bool,
) -> Result<(), SessionError> {
    validate_builtin_instrument_replacement(edit, source.track)?;
    validate_builtin_instrument_replacement(edit, destination)?;
    let links = modulation_count(&edit.manifest);
    let mut instrument = get(edit, source).clone();
    if instrument["kind"] == -2 {
        return Err(SessionError::InvalidEdit("source instrument is empty"));
    }
    if instrument.is_null() {
        instrument = json!({});
    }
    if instrument["kind"].is_null() {
        object(&mut instrument, "instrument")?.insert("kind".into(), json!(0));
    }
    clear_self_key(
        &mut instrument,
        "sidechainSource",
        "sidechainPart",
        destination,
    );
    let is_host = |raw: &Value| {
        raw.as_i64()
            .and_then(|raw| decode_index(Address::Host, raw))
            == Some((DeviceKind::Instrument, 0))
    };
    let nested_lane = |lane: &Value| {
        lane["chain"].as_u64().is_some()
            && (lane["deviceIndex"].is_null() || is_host(&lane["deviceIndex"]))
    };
    if items(&edit.manifest["tracks"][destination]["automation"])
        .iter()
        .any(nested_lane)
    {
        return Err(SessionError::InvalidEdit(
            "target rack has automated children",
        ));
    }
    let source_track = &mut edit.manifest["tracks"][source.track];
    if items(&source_track["nestedCcRoutes"])
        .iter()
        .any(|row| is_host(&row["host"]))
    {
        return Err(would_disconnect());
    }
    let nested = select_rows(source_track, "nestedSidechains", true, |row| {
        is_host(&row["host"])
    })?;
    let lanes = if copy {
        Vec::new()
    } else {
        select_rows(source_track, "automation", true, |lane| {
            direct_instrument_lane(lane) || nested_lane(lane)
        })?
    };
    let dest = DevicePosition {
        track: destination,
        index: 0,
        kind: DeviceKind::Instrument,
    };
    midi_learn::take_device_rows(edit, dest)?;
    if !copy {
        let moved = midi_learn::take_device_rows(edit, source)?;
        midi_learn::append_device_rows(edit, dest, moved)?;
    }
    replace_instrument_row(&mut edit.manifest, destination, instrument)?;
    let target = &mut edit.manifest["tracks"][destination];
    if !lanes.is_empty() {
        let target_lanes = list(target, "automation")?;
        for lane in lanes {
            merge_instrument_lane(target_lanes, lane)?;
        }
    }
    if !nested.is_empty() {
        for mut row in nested {
            clear_self_key(&mut row, "source", "part", destination);
            list(target, "nestedSidechains")?.push(row);
        }
    }
    let source_identity = &edit.ids.0[source.track];
    let source_track = source_identity.id;
    let instrument_id = if copy {
        DeviceId::new()
    } else {
        source_identity
            .instrument
            .expect("identity came from an instrument")
    };
    edit.ids.0[destination].instrument = Some(instrument_id);
    if !copy {
        edit.apply_all(&[Command::DeleteTrack {
            track: source_track,
        }])?;
    }
    if modulation_count(&edit.manifest) != links {
        return Err(would_disconnect());
    }
    edit.validate_audio_routes = true;
    Ok(())
}

fn direct_instrument_lane(lane: &Value) -> bool {
    matches!(lane["target"].as_i64(), Some(2 | 3))
        && (lane["deviceIndex"] == -1 || lane["deviceIndex"].is_null())
        && lane["chain"].as_u64().is_none()
}

fn merge_instrument_lane(target: &mut Vec<Value>, mut lane: Value) -> Result<(), SessionError> {
    fn parameter_id(lane: &Value) -> Option<&str> {
        lane["pluginParamId"].as_str().filter(|id| !id.is_empty())
    }

    if direct_instrument_lane(&lane)
        && let Some(existing) = target.iter_mut().find(|existing| {
            direct_instrument_lane(existing)
                && existing["target"] == lane["target"]
                && parameter_id(existing) == parameter_id(&lane)
                && (parameter_id(&lane).is_some() || existing["paramIndex"] == lane["paramIndex"])
        })
    {
        let new = object(&mut lane, "automation lane")?;
        let existing = object(existing, "automation lane")?;
        for (field, value) in std::mem::take(new) {
            match field.as_str() {
                "paramIndex" | "points" => {
                    existing.insert(field, value);
                }
                "target" | "deviceIndex" | "pluginParamId" | "chain" => {}
                _ if existing
                    .get(&field)
                    .is_some_and(|previous| previous != &value) =>
                {
                    return Err(SessionError::InvalidEdit(
                        "instrument automation lane metadata conflicts",
                    ));
                }
                _ => {
                    existing.insert(field, value);
                }
            }
        }
    } else {
        target.push(lane);
    }
    Ok(())
}

fn select_rows(
    owner: &mut Value,
    key: &'static str,
    copy: bool,
    matching: impl Fn(&Value) -> bool,
) -> Result<Vec<Value>, SessionError> {
    if owner[key].is_null() {
        return Ok(Vec::new());
    }
    let rows = list(owner, key)?;
    if copy {
        return Ok(rows.iter().filter(|row| matching(row)).cloned().collect());
    }
    let mut selected = Vec::new();
    let mut kept = Vec::with_capacity(rows.len());
    for row in std::mem::take(rows) {
        if matching(&row) {
            selected.push(row);
        } else {
            kept.push(row);
        }
    }
    *rows = kept;
    Ok(selected)
}

fn clear_self_key(row: &mut Value, source: &str, part: &str, destination: usize) {
    if row[source].as_u64() == Some(destination as u64) {
        row[source] = json!(-1);
        row[part] = json!(-1);
    }
}

fn has_cc_destination(row: &Value) -> bool {
    row["ccDestParam"].as_u64().is_some()
        && row["ccDestDevice"]
            .as_i64()
            .is_some_and(|host| host >= -1 || host <= super::MIDI_RACK_BASE)
}

fn modulation_count(manifest: &Value) -> usize {
    items(&manifest["tracks"])
        .iter()
        .chain(std::iter::once(&manifest["master"]))
        .map(|track| {
            items(&track["cvLinks"]).len()
                + items(&track["nestedCcRoutes"]).len()
                + items(&track["midiEffects"])
                    .iter()
                    .filter(|row| has_cc_destination(row))
                    .count()
        })
        .sum()
}

fn would_disconnect() -> SessionError {
    SessionError::InvalidEdit("device transfer would disconnect a CC or modulation route")
}
