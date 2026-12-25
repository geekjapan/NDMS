// SPDX-License-Identifier: AGPL-3.0-only
// Device transfer addresses follow Nota EngineDeviceTransfer.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::{Value, json};

use crate::edit::{Candidate, list};
use crate::identity::{DevicePosition, items};
use crate::{DeviceId, DeviceKind, SessionError};

use super::{Address, automation_address, code, decode_index, defaults, field, get, remap};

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
        return Err(SessionError::InvalidEdit(
            "instrument transfers are unavailable",
        ));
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

    if index != target_count {
        let mapping = (0..target_count)
            .map(|old| Some(old + usize::from(old >= index)))
            .collect::<Vec<_>>();
        remap(edit, destination, source.kind, &mapping)?;
    }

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
