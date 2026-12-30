// SPDX-License-Identifier: AGPL-3.0-only
// Card state follows DeviceChainView.Clipboard.cs at Nota ea4778c2.

use ndms_racks::grouping::{Family, GroupPlan, Ungrouped};
use serde_json::{Value, json};

use crate::{DeviceKind, DeviceSnapshot, RackEdit, SessionError, device::field};

pub(crate) const FIELD: &str = "ndmsGroupedCards";

fn capture(row: &mut Value, kind: DeviceKind) -> Result<Value, SessionError> {
    if !DeviceSnapshot::supports_track_device(kind, row)
        || ["preview", "state"].iter().any(|field| {
            !row[*field].is_null()
                && row[*field]
                    .as_str()
                    .is_none_or(|s| !s.is_empty() && !s.starts_with("plugin-states/"))
        })
    {
        return Err(SessionError::InvalidEdit(
            "cannot preserve this device in a rack",
        ));
    }
    let extra = metadata(row, kind);
    if kind == DeviceKind::Audio && row["builtinKind"] == 28 {
        // Grouped effects start bypassed until explicitly enabled in their new location.
        row["bypassed"] = json!(true);
    }
    Ok(extra)
}

fn metadata(row: &Value, kind: DeviceKind) -> Value {
    let mut extra = json!({});
    for field in ["preset", "folded", "pluginName"] {
        if !row[field].is_null() {
            extra[field] = row[field].clone();
        }
    }
    if kind == DeviceKind::Instrument {
        if row["bypassed"] == true {
            extra["bypassed"] = json!(true);
        }
        if !row["pluginId"].is_null() && row["params"].is_array() {
            extra["params"] = row["params"].clone();
        }
    } else if kind == DeviceKind::Audio && row["builtinKind"] == 28 {
        extra["bypassed"] = json!(row["bypassed"] == true);
    }
    if extra == json!({}) {
        return Value::Null;
    }
    extra["kind"] = row[if kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    }]
    .clone();
    extra["pluginId"] = row["pluginId"].clone();
    extra
}

pub(super) fn wrap(bus: &mut Value, plan: GroupPlan) -> Result<Value, SessionError> {
    let mut saved = json!({});
    for (field, run, kind) in [
        ("devices", plan.effects, DeviceKind::Audio),
        ("midiEffects", plan.midi, DeviceKind::Midi),
    ] {
        let cards = (run.first..run.end())
            .map(|i| capture(&mut bus[field][i], kind))
            .collect::<Result<Vec<_>, _>>()?;
        if cards.iter().any(|card| !card.is_null()) {
            saved[field] = Value::Array(cards);
        }
    }
    if plan.family == Family::Instrument {
        let card = capture(&mut bus["instrument"], DeviceKind::Instrument)?;
        if !card.is_null() {
            saved["instrument"] = card;
        }
    }
    Ok(saved)
}

pub(crate) fn restore_card(row: &mut Value, extra: &Value, kind: DeviceKind) {
    let key = if kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    };
    if !extra.is_object() || row[key] != extra["kind"] || row["pluginId"] != extra["pluginId"] {
        return;
    }
    for field in ["preset", "folded", "pluginName"] {
        if !extra[field].is_null() {
            row[field] = extra[field].clone();
        }
    }
    if (kind == DeviceKind::Instrument || row["builtinKind"] == 28)
        && extra["bypassed"].is_boolean()
    {
        row["bypassed"] = extra["bypassed"].clone();
    }
    if kind == DeviceKind::Instrument && row["kind"] == -1 && extra["params"].is_array() {
        row["params"] = extra["params"].clone();
    }
}

/// What ungrouping `rack` gives back to the device in `slot` of its only chain.
pub fn restore_grouped_card(rack: &Value, kind: DeviceKind, slot: usize, row: &mut Value) {
    let saved = &rack[FIELD];
    let card = match kind {
        DeviceKind::Instrument => &saved["instrument"],
        _ => &saved[field(kind)][slot],
    };
    restore_card(row, card, kind);
}

pub(super) fn restore(
    bus: &mut Value,
    family: Family,
    index: usize,
    result: &Ungrouped,
    saved: &Value,
) {
    if saved.is_null() {
        return;
    }
    let midi = if family == Family::Instrument {
        restore_card(
            &mut bus["instrument"],
            &saved["instrument"],
            DeviceKind::Instrument,
        );
        crate::identity::items(&bus["midiEffects"]).len() - result.midi_count
    } else {
        index
    };
    for (field, start, count, kind) in [
        ("devices", index, result.audio_count, DeviceKind::Audio),
        ("midiEffects", midi, result.midi_count, DeviceKind::Midi),
    ] {
        for offset in 0..count {
            restore_card(&mut bus[field][start + offset], &saved[field][offset], kind);
        }
    }
}

// Card extras are indexed by slot in a single chain. Follow structural edits
// even for two instances of the same plug-in, where kind alone is ambiguous.
pub(crate) fn insert(
    rack: &mut Value,
    kind: DeviceKind,
    index: usize,
    source: Option<&Value>,
) -> Result<(), SessionError> {
    let extra = source.map_or(Value::Null, |row| metadata(row, kind));
    if extra.is_null() && rack[FIELD][field(kind)].is_null() {
        return Ok(());
    }
    if rack[FIELD].is_null() {
        rack[FIELD] = json!({});
    }
    let slots = crate::edit::list(&mut rack[FIELD], field(kind))?;
    if slots.len() < index {
        slots.resize(index, Value::Null);
    }
    slots.insert(index, extra);
    Ok(())
}

pub(crate) fn remap(rack: &mut Value, edit: &RackEdit) {
    let Some(saved) = rack.get_mut(FIELD).and_then(Value::as_object_mut) else {
        return;
    };
    let (kind, slot, index) = match *edit {
        RackEdit::SetChildBypass {
            chain: 0,
            kind: DeviceKind::Audio,
            slot,
            ..
        } => {
            // A deliberate change in the rack supersedes the original group-time default.
            if let Some(card) = saved
                .get_mut("devices")
                .and_then(|cards| cards.get_mut(slot))
                .and_then(Value::as_object_mut)
                && card.get("kind").and_then(Value::as_i64) == Some(28)
            {
                card.remove("bypassed");
            }
            return;
        }
        RackEdit::MoveChild {
            chain: 0,
            kind,
            slot,
            index,
        }
        | RackEdit::DuplicateChild {
            chain: 0,
            kind,
            slot,
            index,
        } => (kind, slot, Some(index)),
        RackEdit::RemoveChild {
            chain: 0,
            kind,
            slot,
        } => (kind, slot, None),
        RackEdit::SetChainInstrument { chain: 0, .. } => {
            saved.remove("instrument");
            return;
        }
        RackEdit::RemoveChain { .. }
        | RackEdit::DuplicateChain { .. }
        | RackEdit::AddHostedInstrumentChain { .. }
        | RackEdit::AddChain { .. } => {
            // Multi-chain racks cannot be ungrouped. Never apply the old
            // single-chain extras to a different chain after a later removal.
            saved.clear();
            return;
        }
        _ => return,
    };
    let Some(slots) = saved.get_mut(field(kind)).and_then(Value::as_array_mut) else {
        return;
    };
    if let Some(index) = index {
        let card = if matches!(edit, RackEdit::DuplicateChild { .. }) {
            slots.get(slot).cloned().unwrap_or_default()
        } else if slot < slots.len() {
            slots.remove(slot)
        } else {
            Value::Null
        };
        if slots.len() < index {
            slots.resize(index, Value::Null);
        }
        slots.insert(index, card);
    } else if slot < slots.len() {
        slots.remove(slot);
    }
}
