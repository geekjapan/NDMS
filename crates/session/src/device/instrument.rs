// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota EngineDevices.cpp, copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::{Value, json};

use crate::{SessionError, identity::items};

/// Install a fresh built-in or clear the instrument (-2) after caller-side authorization.
pub fn replace_instrument_row(
    manifest: &mut Value,
    source: usize,
    instrument: Value,
) -> Result<(), SessionError> {
    if instrument["kind"] == -1 {
        return Err(SessionError::InvalidEdit(
            "invalid built-in instrument replacement",
        ));
    }
    install_instrument(manifest, source, instrument)
}

pub(super) fn install_instrument(
    manifest: &mut Value,
    source: usize,
    instrument: Value,
) -> Result<(), SessionError> {
    let track = &manifest["tracks"][source];
    let kind = instrument["kind"]
        .as_i64()
        .ok_or(SessionError::MalformedField("kind"))?;
    if track["type"] != 1
        || !(-2..=20).contains(&kind)
        || kind == -1 && instrument["pluginId"].as_str().is_none_or(str::is_empty)
    {
        return Err(SessionError::InvalidEdit(
            "invalid built-in instrument replacement",
        ));
    }
    if kind != -2
        && matches!(track["instrument"]["kind"].as_i64(), Some(3 | 4))
        && uses_instrument_rack_routes(manifest, source)
    {
        return Err(SessionError::InvalidEdit(
            "instrument rack has routed children",
        ));
    }
    retire_parts(manifest, source);
    // As in DeviceOps, replacement keeps indexed controls. Only removal clears them.
    if kind == -2 {
        clear_instrument_controls(manifest, source, true);
    }
    manifest["tracks"][source]["instrument"] = instrument;
    Ok(())
}

/// Leave the keys on the instrument's parts without one, so they read silence. A part
/// belongs to its instance, even when the next one has the same indices.
pub(super) fn retire_parts(manifest: &mut Value, source: usize) {
    let retire = |bus: &mut Value| {
        let mark = |row: &mut Value, from, part| {
            if row[from].as_u64() == Some(source as u64) && row[part].as_u64().is_some() {
                row[part] = json!(-2);
            }
        };
        if let Some(instrument) = bus.get_mut("instrument") {
            mark(instrument, "sidechainSource", "sidechainPart");
        }
        if let Some(effects) = bus.get_mut("devices").and_then(Value::as_array_mut) {
            for effect in effects {
                mark(effect, "sidechainSource", "sidechainPart");
            }
        }
        if let Some(routes) = bus
            .get_mut("nestedSidechains")
            .and_then(Value::as_array_mut)
        {
            for route in routes {
                mark(route, "source", "part");
            }
        }
    };
    if let Some(tracks) = manifest["tracks"].as_array_mut() {
        tracks.iter_mut().for_each(retire);
    }
    if let Some(master) = manifest.get_mut("master") {
        retire(master);
    }
}

fn instrument_rack_host(host: &Value) -> bool {
    matches!(host.as_i64(), Some(-1 | ..=-100_000))
}

fn instrument_cv_link(link: &Value, owner: Option<usize>, source: usize, direct: bool) -> bool {
    let target = match link["targetTrack"].as_i64().unwrap_or(-1) {
        -1 => owner,
        target => usize::try_from(target).ok(),
    };
    let source_removed = owner == Some(source)
        && link["sourceKind"].as_i64() == Some(1)
        && link["sourceChain"].as_u64().is_some()
        && instrument_rack_host(&link["sourceDevice"]);
    let target_removed = target == Some(source)
        && if link["targetChain"].as_u64().is_some() {
            instrument_rack_host(&link["device"])
        } else {
            direct && link["targetKind"].as_i64() == Some(1)
        };
    source_removed || target_removed
}

fn rack_cc_destination(row: &Value, host: &str, chain: &str) -> bool {
    row[chain].as_u64().is_some() && instrument_rack_host(&row[host])
}

fn uses_instrument_rack_routes(manifest: &Value, source: usize) -> bool {
    let track = &manifest["tracks"][source];
    items(&track["nestedSidechains"])
        .iter()
        .any(|route| instrument_rack_host(&route["host"]) && route["source"].as_u64().is_some())
        || items(&track["midiEffects"]).iter().any(|row| {
            row["kind"].as_i64() == Some(0)
                && rack_cc_destination(row, "ccDestDevice", "ccDestChain")
        })
        || items(&track["nestedCcRoutes"]).iter().any(|route| {
            instrument_rack_host(&route["host"])
                || rack_cc_destination(route, "destDevice", "destChain")
        })
        || items(&manifest["tracks"])
            .iter()
            .enumerate()
            .map(|(index, track)| (Some(index), track))
            .chain([(None, &manifest["master"])])
            .any(|(owner, bus)| {
                items(&bus["cvLinks"])
                    .iter()
                    .any(|link| instrument_cv_link(link, owner, source, false))
            })
}

/// Rack child links always go. `direct` also clears controls on the instrument itself.
pub(super) fn clear_instrument_controls(manifest: &mut Value, source: usize, direct: bool) {
    let track = &mut manifest["tracks"][source];
    if let Some(lanes) = track.get_mut("automation").and_then(Value::as_array_mut) {
        lanes.retain(|lane| {
            !super::automation_targets_instrument_slot(lane)
                || !direct && lane["chain"].as_u64().is_none()
        });
    }
    if let Some(routes) = track
        .get_mut("nestedSidechains")
        .and_then(Value::as_array_mut)
    {
        routes.retain(|route| !instrument_rack_host(&route["host"]));
    }
    if let Some(routes) = track
        .get_mut("nestedCcRoutes")
        .and_then(Value::as_array_mut)
    {
        routes.retain(|route| {
            !instrument_rack_host(&route["host"])
                && !rack_cc_destination(route, "destDevice", "destChain")
        });
    }
    if let Some(effects) = track.get_mut("midiEffects").and_then(Value::as_array_mut) {
        for row in effects.iter_mut().filter(|row| {
            row["kind"].as_i64() == Some(0)
                && rack_cc_destination(row, "ccDestDevice", "ccDestChain")
        }) {
            row["ccDestDevice"] = json!(-2);
            row["ccDestParam"] = json!(-1);
            row["ccDestChain"] = Value::Null;
            row["ccDestSlot"] = Value::Null;
        }
    }
    let drop_cv = |owner: Option<usize>, bus: &mut Value| {
        if let Some(links) = bus.get_mut("cvLinks").and_then(Value::as_array_mut) {
            links.retain(|link| !instrument_cv_link(link, owner, source, direct));
        }
    };
    if let Some(tracks) = manifest["tracks"].as_array_mut() {
        for (index, track) in tracks.iter_mut().enumerate() {
            drop_cv(Some(index), track);
        }
    }
    if let Some(master) = manifest.get_mut("master") {
        drop_cv(None, master);
    }
}
