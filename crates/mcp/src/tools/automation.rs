// SPDX-License-Identifier: AGPL-3.0-only
// Automation wire names adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::automation_controls::{ApprovedHostedAutomation, AutomationPublication};
use ndms_session::{
    AutomationBreakpoint, AutomationLaneKey, AutomationTarget, BuiltinAutomationEdit, Command,
    DeviceKind, ProjectSession, Stamp, TrackId, builtin_instrument_parameter_index,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    arrangement::{controller_id, controller_name},
    index, items, session_error, track_at,
};

const TARGETS: [&str; 8] = [
    "volume",
    "pan",
    "device_param",
    "plugin_param",
    "midi_param",
    "send",
    "tempo",
    "midi_cc",
];

fn lane_owner<'a>(
    args: &Value,
    session: &'a ProjectSession,
) -> Result<(Option<TrackId>, &'a Value), String> {
    if args["trackId"].as_u64() == Some(0) {
        return Ok((None, &session.document().manifest()["master"]));
    }
    let (track, node) = track_at(session, args)?;
    Ok((Some(track), node))
}

fn get_lane<'a>(args: &Value, owner: &'a Value) -> Result<&'a Value, String> {
    items(&owner["automation"])
        .get(index(args, "laneIndex")?)
        .ok_or_else(|| "Unknown automation lane index".into())
}

fn instrument_kind(owner: &Value) -> Option<i32> {
    let instrument = &owner["instrument"];
    if owner["type"] != 1 || !instrument["pluginId"].is_null() {
        return None;
    }
    let kind = match &instrument["kind"] {
        Value::Null => 0,
        value => i32::try_from(value.as_i64()?).ok()?,
    };
    // A rack's macros are named like an instrument's parameters.
    (DeviceKind::is_instrument_leaf(kind) || matches!(kind, 3 | 4)).then_some(kind)
}

// Nota reports the live index for a named lane, even when the saved index is stale.
fn listed_parameter(owner: &Value, lane: &Value) -> i64 {
    if let Some(key) = AutomationLaneKey::named_control(owner, lane) {
        return key.2;
    }
    if lane["target"] == 3
        && (lane["deviceIndex"].is_null() || lane["deviceIndex"] == -1)
        && lane["chain"].is_null()
        && (lane["slot"].is_null() || lane["slot"] == -1)
        && !lane["pluginParamId"].is_null()
        && instrument_kind(owner).is_some()
    {
        return -1;
    }
    lane["paramIndex"].as_i64().unwrap_or(-1)
}

pub(super) fn query(name: &str, args: &Value, session: &ProjectSession) -> Result<Value, String> {
    let (track, owner) = lane_owner(args, session)?;
    if name == "list_automation" {
        let all = items(&owner["automation"]);
        let overridden: std::collections::HashSet<_> =
            session.overridden_automation(track).collect();
        return Ok(json!(all.iter().enumerate().map(|(index, lane)| {
            let kind = lane["target"].as_u64().and_then(|kind| usize::try_from(kind).ok()).unwrap_or(0);
            let target = TARGETS.get(kind).copied().unwrap_or("unknown");
            let param = listed_parameter(owner, lane);
            let controller = (kind == 7).then(|| u64::try_from(param).map_or_else(
                |_| format!("CC {param}"), controller_name
            ));
            json!({"index":index,"target":target,"deviceIndex":lane["deviceIndex"].as_i64().unwrap_or(-1),
                "paramIndex":param,"pointCount":items(&lane["points"]).len(),"controller":controller,"overridden":overridden.contains(&index)})
        }).collect::<Vec<_>>()));
    }
    let lane = get_lane(args, owner)?;
    Ok(json!(items(&lane["points"]).iter().map(|point| json!({
        "beat": point["beat"], "value": point["value"], "curve": point["curve"].as_f64().unwrap_or(0.)
    })).collect::<Vec<_>>()))
}

fn resolve_target(
    session: &ProjectSession,
    track: Option<TrackId>,
    kind: i64,
    device_index: i64,
    parameter: i64,
) -> Result<AutomationTarget, String> {
    let slot = |value| usize::try_from(value).map_err(|_| "Invalid automation address");
    match (kind, track) {
        (0, Some(track)) => Ok(AutomationTarget::Volume { track }),
        (1, Some(track)) => Ok(AutomationTarget::Pan { track }),
        (1, None) => Ok(AutomationTarget::MasterPan),
        (2, None) => Ok(AutomationTarget::MasterDevice {
            index: slot(device_index)?,
            param: slot(parameter)?,
        }),
        (2 | 4, Some(track)) => {
            let (kind, position) = if kind == 4 {
                (DeviceKind::Midi, slot(device_index)?)
            } else if device_index == -1 {
                (DeviceKind::Instrument, 0)
            } else {
                (DeviceKind::Audio, slot(device_index)?)
            };
            let device = session
                .device_id(track, kind, position)
                .ok_or("Unknown automation device")?;
            Ok(AutomationTarget::Device {
                device,
                param: slot(parameter)?,
            })
        }
        (5, Some(track)) => Ok(AutomationTarget::Send {
            track,
            bus: u8::try_from(device_index).map_err(|_| "Invalid send bus")?,
        }),
        (6, None) => Ok(AutomationTarget::Tempo),
        (7, Some(track)) if (0..=129).contains(&parameter) => {
            Ok(AutomationTarget::MidiController {
                track,
                controller: u16::try_from(parameter).map_err(|_| "Invalid controller")?,
            })
        }
        _ => Err("Edits for this automation target are unavailable".into()),
    }
}

fn lane_key(owner: &Value, lane: &Value) -> Result<AutomationLaneKey, &'static str> {
    if let Some(key) = AutomationLaneKey::named_control(owner, lane) {
        return Ok(key);
    }
    let key =
        AutomationLaneKey::from_lane(lane).ok_or("Invalid or nested rack automation address")?;
    // A legacy numeric placeholder must not redirect edits to a different, named row.
    if instrument_kind(owner).is_some_and(|kind| key.instrument_parameter_id(kind).is_some()) {
        return Err("This numeric instrument lane has no editable target");
    }
    Ok(key)
}

fn add_lane(args: &Value, session: &mut ProjectSession, stamp: Stamp) -> Result<Value, String> {
    let (track, owner) = lane_owner(args, session)?;
    let target_name = args["target"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if target_name == "send" {
        return Ok(json!(-1));
    }
    let optional = |field: &str| {
        args[field]
            .as_i64()
            .ok_or_else(|| format!("Invalid {field}"))
    };
    let addr = |field: &str| {
        if args[field].is_null() {
            Ok(-1)
        } else {
            optional(field)
        }
    };
    let (kind, device, parameter) = match target_name.as_str() {
        "volume" => (0, -1, -1),
        "pan" => (1, -1, -1),
        "device_param" => (2, addr("deviceIndex")?, addr("paramIndex")?),
        "midi_param" => (4, addr("deviceIndex")?, addr("paramIndex")?),
        "tempo" => (6, -1, -1),
        "midi_cc" => {
            let controller = match args["ctl"].as_str().filter(|ctl| !ctl.is_empty()) {
                Some(ctl) => controller_id(ctl)?,
                None => controller_id(&optional("paramIndex")?.to_string())?,
            };
            (7, -1, i64::from(controller))
        }
        _ => return Err("Unknown automation target".into()),
    };
    let target = resolve_target(session, track, kind, device, parameter)?;
    let index = lane_index(owner, AutomationLaneKey(kind, device, parameter));
    insert_lane(target, index, session, stamp)
}

fn lane_index(owner: &Value, address: AutomationLaneKey) -> usize {
    let all = items(&owner["automation"]);
    all.iter()
        .position(|lane| lane_key(owner, lane) == Ok(address))
        .unwrap_or(all.len())
}

fn insert_lane(
    target: AutomationTarget,
    index: usize,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    session
        .apply(stamp, &[Command::AddAutomationLane { target }])
        .map_err(session_error)?;
    Ok(json!(index))
}

pub(crate) fn add_instrument_lane(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    granted: Option<&AutomationPublication>,
) -> Result<Value, String> {
    let (track, node) = track_at(session, args)?;
    if !node["instrument"]["pluginId"].is_null() {
        let grant = granted
            .and_then(|grant| grant.hosted(session, Some(track), None))
            .ok_or("Hosted instrument parameter automation requires its plugin host")?;
        let (target, index) = granted_lane(grant, node, None, &args["paramId"])
            .ok_or("Unknown hosted parameter ID")?;
        return insert_lane(target, index, session, stamp);
    }
    let kind = instrument_kind(node).ok_or("The track has no editable built-in instrument")?;
    let parameter_id = args["paramId"].as_str().unwrap_or_default();
    let param = builtin_instrument_parameter_index(kind, parameter_id)
        .ok_or("Unknown editable instrument parameter id; use describe_device")?;
    let device = session
        .device_id(track, DeviceKind::Instrument, 0)
        .ok_or("Unknown instrument")?;
    let index = lane_index(node, AutomationLaneKey(2, -1, param as i64));
    insert_lane(
        AutomationTarget::Device { device, param },
        index,
        session,
        stamp,
    )
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    if name == "add_automation_lane" {
        return add_lane(args, session, stamp);
    }
    if name == "remove_automation_lane" {
        let (track, owner) = lane_owner(args, session)?;
        let index = index(args, "laneIndex")?;
        let command = if track.is_none() && owner["automation"][index]["target"] == 6 {
            Command::EditBuiltinAutomation {
                track,
                expected: AutomationLaneKey(6, -1, -1),
                action: BuiltinAutomationEdit::Remove { index },
            }
        } else {
            Command::RemoveAutomationLane { track, index }
        };
        session.apply(stamp, &[command]).map_err(session_error)?;
        return Ok(Value::Null);
    }
    Err("Unknown automation edit".into())
}

pub(crate) fn add_hosted_lane(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    grant: &AutomationPublication,
    track: Option<TrackId>,
) -> Result<Value, String> {
    let Ok(slot) = index(args, "deviceIndex") else {
        return Ok(json!(-1));
    };
    let Some(entry) = grant.hosted(session, track, Some(slot)) else {
        return Ok(json!(-1));
    };
    let (_, owner) = lane_owner(args, session)?;
    let Some((target, index)) = granted_lane(entry, owner, Some(slot), &args["paramId"]) else {
        return Ok(json!(-1));
    };
    insert_lane(target, index, session, stamp)
}

/// The target of a shared parameter and the index of its lane.
fn granted_lane(
    grant: &ApprovedHostedAutomation,
    owner: &Value,
    slot: Option<usize>,
    id: &Value,
) -> Option<(AutomationTarget, usize)> {
    let parameter = grant.parameter_number(id)?;
    let target = grant.target(parameter)?;
    let device = slot.map_or(-1, |slot| slot as i64);
    let all = items(&owner["automation"]);
    let index = all
        .iter()
        .position(|lane| {
            lane["target"] == 3
                && lane["deviceIndex"].as_i64().unwrap_or(-1) == device
                && lane["chain"].is_null()
                && (lane["slot"].is_null() || lane["slot"] == -1)
                && grant.parameter_number(&lane["pluginParamId"]) == Some(parameter)
        })
        .unwrap_or(all.len());
    Some((target, index))
}

fn read_points(args: &Value) -> Result<Vec<AutomationBreakpoint>, &'static str> {
    Vec::deserialize(&args["points"]).map_err(|_| "Each point needs beat, value and curve numbers")
}

pub(crate) fn set_points(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    granted: Option<&AutomationPublication>,
) -> Result<Value, String> {
    let (track, owner) = lane_owner(args, session)?;
    let lane = get_lane(args, owner)?;
    // A lane of a device in a rack goes by its index: EngineAutomationWrite.cpp:708-743.
    if lane["chain"].as_i64().is_some_and(|chain| chain >= 0) {
        let command = Command::ReplaceLanePoints {
            track,
            index: index(args, "laneIndex")?,
            expected: None,
            points: read_points(args)?,
        };
        session.apply(stamp, &[command]).map_err(session_error)?;
        return Ok(Value::Null);
    }
    let AutomationLaneKey(kind, device, parameter) = lane_key(owner, lane)?;
    let hosted = if kind == 3 {
        let slot = match device {
            -1 => None,
            _ => Some(
                usize::try_from(device)
                    .map_err(|_| "This hosted automation address is unavailable")?,
            ),
        };
        let grant = granted
            .and_then(|grant| grant.hosted(session, track, slot))
            .ok_or("The owner has not shared this parameter's automation")?;
        Some((slot, grant))
    } else {
        None
    };
    let target = if let Some((_, grant)) = hosted {
        grant
            .parameter_number(&lane["pluginParamId"])
            .and_then(|id| grant.target(id))
            .ok_or("Unknown hosted parameter ID")?
    } else {
        resolve_target(session, track, kind, device, parameter)?
    };
    let mut points = read_points(args)?;
    if target == AutomationTarget::Tempo {
        for point in &mut points {
            point.beat = point.beat.max(0.);
            point.value = point.value.clamp(20., 300.);
        }
    }
    let commands = [Command::ReplaceAutomationPoints {
        target,
        index: index(args, "laneIndex")?,
        points,
    }];
    if let Some((slot, grant)) = hosted {
        let preview = session.preview(stamp, &commands).map_err(session_error)?;
        grant.validate(
            &preview,
            track.and_then(|track| session.track_index(track)),
            slot,
        )?;
        session.commit_preview(preview).map_err(session_error)?;
    } else {
        session.apply(stamp, &commands).map_err(session_error)?;
    }
    Ok(Value::Null)
}
