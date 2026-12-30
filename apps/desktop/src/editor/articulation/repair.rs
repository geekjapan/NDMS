// SPDX-License-Identifier: AGPL-3.0-only
// Repairs derived from Nota's ArticulationMapFile.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Repairs a Nota map that is partly wrong and says what it changed. Fields that NDMS does not
//! know stay as they are. A field of the wrong type counts as absent.

use std::collections::BTreeSet;

use ndms_session::articulation::{ACTION_KINDS, MAX_ARTICULATIONS, MAX_MIDI_OFFSET};
use serde_json::{Map, Value, json};

use super::import::warn;
use super::{new_id, short_name};

pub(super) fn repair(
    map: &mut Map<String, Value>,
    fallback: &str,
    messages: &mut Vec<String>,
) -> Result<(), String> {
    let version = integer(map.get("version")).unwrap_or(1);
    if version > 1 {
        return Err(format!(
            "This articulation map has format {version}. This version reads format 1; expected version 1."
        ));
    }
    map.insert("version".into(), json!(1));
    if text(map.get("id")).is_none() {
        map.insert("id".into(), json!(new_id()));
    }
    let name = text(map.get("name")).unwrap_or_else(|| fallback.into());
    map.insert("name".into(), json!(name));
    drop_unless(map, "instrumentName", Value::is_string);
    drop_unless(map, "description", Value::is_string);
    drop_unless(map, "metadata", Value::is_object);

    // A group needs an id of its own. The articulations of a dropped one become ungrouped.
    let mut groups = BTreeSet::new();
    let mut dropped = false;
    let rows = objects(map.remove("groups"))
        .filter_map(|mut group| {
            let id = integer(group.get("id")).filter(|&id| id > 0 && groups.insert(id));
            let Some(id) = id else {
                dropped = true;
                return None;
            };
            group.insert("id".into(), json!(id));
            drop_unless(&mut group, "name", Value::is_string);
            Some(Value::Object(group))
        })
        .collect::<Vec<_>>();
    map.insert("groups".into(), Value::Array(rows));
    if dropped {
        warn(messages, || {
            "A group with a missing or repeated id was dropped; its articulations are ungrouped."
                .into()
        });
    }

    // Notes point at the ids, so a valid one stays. A missing or repeated one gets the next.
    let mut entries = objects(map.remove("articulations")).collect::<Vec<_>>();
    if entries.len() > MAX_ARTICULATIONS {
        return Err("The map has too many articulations.".into());
    }
    let mut taken = BTreeSet::new();
    let ids = entries
        .iter()
        .map(|entry| {
            integer(entry.get("id"))
                .and_then(|id| u16::try_from(id).ok())
                .filter(|&id| id > 0 && taken.insert(id))
        })
        .collect::<Vec<_>>();
    for (entry, id) in entries.iter_mut().zip(ids) {
        repair_entry(entry, id, &mut taken, &groups, messages)?;
    }
    map.insert(
        "articulations".into(),
        Value::Array(entries.into_iter().map(Value::Object).collect()),
    );

    let default = integer(map.get("defaultArticulationId"));
    let found = default.filter(|&id| u16::try_from(id).is_ok_and(|id| taken.contains(&id)));
    if default.is_some() && found.is_none() {
        warn(messages, || {
            "The default articulation isn't in the map any more; the map has no default now.".into()
        });
    }
    if map.contains_key("defaultArticulationId") {
        map.insert("defaultArticulationId".into(), json!(found));
    }
    Ok(())
}

fn repair_entry(
    entry: &mut Map<String, Value>,
    id: Option<u16>,
    taken: &mut BTreeSet<u16>,
    groups: &BTreeSet<i32>,
    messages: &mut Vec<String>,
) -> Result<(), String> {
    let name = text(entry.get("name"));
    let id = match id {
        Some(id) => id,
        None => {
            let id = next_id(taken).ok_or("The map has too many articulation IDs.")?;
            taken.insert(id);
            let name = name.clone().unwrap_or_else(|| format!("#{id}"));
            warn(messages, || {
                format!(
                    "\"{name}\": its id was missing or repeated and is now {id}. Notes that used the old id play the default."
                )
            });
            id
        }
    };
    let name = name.unwrap_or_else(|| format!("#{id}"));
    if text(entry.get("shortName")).is_none() {
        entry.insert("shortName".into(), json!(short_name(&name)));
    }
    entry.insert("id".into(), json!(id));
    entry.insert("name".into(), json!(name));
    let colour = |value: &Value| value.as_u64().is_some_and(|n| u32::try_from(n).is_ok());
    drop_unless(entry, "colorArgb", colour);
    whole(entry, "sourceColorIndex");
    whole(entry, "groupId");
    if integer(entry.get("groupId")).is_some_and(|id| id != 0 && !groups.contains(&id)) {
        entry.insert("groupId".into(), json!(0));
    }
    drop_unless(entry, "enabled", Value::is_boolean);
    drop_unless(entry, "metadata", Value::is_object);
    drop_unless(entry, "trigger", Value::is_string);
    if let Some(trigger) = entry.get("trigger").and_then(Value::as_str)
        && !matches!(trigger, "latching" | "momentary")
    {
        warn(messages, || {
            format!("\"{name}\": unknown trigger mode {trigger:?}; it plays as Latching.")
        });
        entry.insert("trigger".into(), json!("latching"));
    }
    let mut clamped = false;
    for (key, low) in [("noteOffsetMs", -MAX_MIDI_OFFSET), ("triggerLeadMs", 0.)] {
        drop_unless(entry, key, Value::is_number);
        let Some(value) = entry.get(key).and_then(Value::as_f64) else {
            continue;
        };
        let held = value.clamp(low, MAX_MIDI_OFFSET);
        if held != value {
            clamped = true;
            entry.insert(key.into(), json!(held));
        }
    }
    if clamped {
        warn(messages, || {
            format!("\"{name}\": an offset or lead time out of range was brought into range.")
        });
    }
    let mut dropped = false;
    let actions = objects(entry.remove("actions"))
        .filter_map(|mut action| {
            let valid = repair_action(&mut action);
            dropped |= !valid;
            valid.then_some(Value::Object(action))
        })
        .collect();
    entry.insert("actions".into(), Value::Array(actions));
    if dropped {
        warn(messages, || {
            format!("\"{name}\": an invalid MIDI action was dropped.")
        });
    }
    Ok(())
}

/// True when the action holds MIDI that its kind can send (MidiAction.IsValid).
fn repair_action(action: &mut Map<String, Value>) -> bool {
    let kind = action
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| ACTION_KINDS.contains(kind))
        .map(str::to_owned);
    let Some(kind) = kind else { return false };
    let any_channel = action.get("channel").is_none_or(Value::is_null);
    let channel = integer(action.get("channel"));
    if !any_channel && !channel.is_some_and(|channel| (1..=16).contains(&channel)) {
        return false;
    }
    if let Some(channel) = channel {
        action.insert("channel".into(), json!(channel));
    }
    // A program change has no second value, and a bank select picks its own controller.
    let unused = match kind.as_str() {
        "programChange" => "data2",
        "bankSelectMsb" | "bankSelectLsb" => "data1",
        _ => "",
    };
    ["data1", "data2"].into_iter().all(|key| {
        let value = integer(action.get(key)).unwrap_or(0);
        let valid = (0..=127).contains(&value);
        action.insert(key.into(), json!(if valid { value } else { 0 }));
        valid || key == unused
    })
}

fn next_id(taken: &BTreeSet<u16>) -> Option<u16> {
    match taken.last() {
        None => Some(1),
        // NDMS keeps ids in 16 bits, so after the last one it takes the first free one.
        Some(&last) => last
            .checked_add(1)
            .or_else(|| (1..=u16::MAX).find(|id| !taken.contains(id))),
    }
}

fn objects(value: Option<Value>) -> impl Iterator<Item = Map<String, Value>> {
    let rows = match value {
        Some(Value::Array(rows)) => rows,
        _ => Vec::new(),
    };
    rows.into_iter().filter_map(|row| match row {
        Value::Object(row) => Some(row),
        _ => None,
    })
}

fn text(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.replace('\0', "");
    (!text.trim().is_empty()).then_some(text)
}

/// A whole number, also when the file writes it as `2.0`.
fn integer(value: Option<&Value>) -> Option<i32> {
    let value = value?;
    value
        .as_i64()
        .or_else(|| {
            let number = value.as_f64().filter(|number| number.fract() == 0.)?;
            (number.abs() < 1e10).then_some(number as i64)
        })
        .and_then(|number| i32::try_from(number).ok())
}

fn whole(row: &mut Map<String, Value>, key: &str) {
    if let Some(value) = integer(row.get(key)) {
        row.insert(key.into(), json!(value));
    } else {
        row.remove(key);
    }
}

fn drop_unless(row: &mut Map<String, Value>, key: &str, keep: impl Fn(&Value) -> bool) {
    if row
        .get(key)
        .is_some_and(|value| !value.is_null() && !keep(value))
    {
        row.remove(key);
    }
}
