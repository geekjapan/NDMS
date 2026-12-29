// SPDX-License-Identifier: AGPL-3.0-only
// Card state follows DeviceChainView.Clipboard.cs at Nota ea4778c2.

use ndms_racks::grouping::{Family, GroupPlan, Ungrouped};
use serde_json::{Value, json};

use crate::{DeviceKind, DeviceSnapshot, SessionError};

pub(super) const FIELD: &str = "ndmsGroupedCards";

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
        // Only a top-level Custom card can request approval for its program.
        extra["bypassed"] = json!(row["bypassed"] == true);
        row["bypassed"] = json!(true);
    }
    if extra == json!({}) {
        return Ok(Value::Null);
    }
    extra["kind"] = row[if kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    }]
    .clone();
    extra["pluginId"] = row["pluginId"].clone();
    Ok(extra)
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

fn restore_card(row: &mut Value, extra: &Value, kind: DeviceKind) {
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
