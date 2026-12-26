// SPDX-License-Identifier: AGPL-3.0-only
// Automation wire names adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::automation_controls::AutomationPublication;
use ndms_session::{
    AutomationPoint, AutomationTarget, Command, DeviceKind, ProjectSession, Stamp, TrackId,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Point {
    beat: f64,
    value: f64,
    curve: f64,
}

fn lanes<'a>(
    args: &Value,
    session: &'a ProjectSession,
) -> Result<(Option<TrackId>, &'a [Value]), String> {
    if args["trackId"].as_u64() == Some(0) {
        return Ok((
            None,
            items(&session.document().manifest()["master"]["automation"]),
        ));
    }
    let (track, node) = track_at(session, args)?;
    Ok((Some(track), items(&node["automation"])))
}

fn get_lane<'a>(args: &Value, lanes: &'a [Value]) -> Result<&'a Value, String> {
    lanes
        .get(index(args, "laneIndex")?)
        .ok_or_else(|| "Unknown automation lane index".into())
}

pub(super) fn query(name: &str, args: &Value, session: &ProjectSession) -> Result<Value, String> {
    let (track, all) = lanes(args, session)?;
    if name == "list_automation" {
        let overridden: std::collections::HashSet<_> =
            session.overridden_automation(track).collect();
        return Ok(json!(all.iter().enumerate().map(|(index, lane)| {
            let kind = lane["target"].as_u64().and_then(|kind| usize::try_from(kind).ok()).unwrap_or(0);
            let target = TARGETS.get(kind).copied().unwrap_or("unknown");
            let param = lane["paramIndex"].as_i64().unwrap_or(-1);
            let controller = (kind == 7).then(|| u64::try_from(param).map_or_else(
                |_| format!("CC {param}"), controller_name
            ));
            json!({"index":index,"target":target,"deviceIndex":lane["deviceIndex"].as_i64().unwrap_or(-1),
                "paramIndex":param,"pointCount":items(&lane["points"]).len(),"controller":controller,"overridden":overridden.contains(&index)})
        }).collect::<Vec<_>>()));
    }
    let lane = get_lane(args, all)?;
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

fn lane_key(lane: &Value) -> Option<(i64, i64, i64)> {
    if !lane["chain"].is_null() || !lane["slot"].is_null() {
        return None;
    }
    Some((
        lane["target"].as_i64().unwrap_or(0),
        lane["deviceIndex"].as_i64().unwrap_or(-1),
        lane["paramIndex"].as_i64().unwrap_or(-1),
    ))
}

fn add_lane(args: &Value, session: &mut ProjectSession, stamp: Stamp) -> Result<Value, String> {
    let (track, all) = lanes(args, session)?;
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
    let index = lane_index(all, (kind, device, parameter));
    insert_lane(target, index, session, stamp)
}

fn lane_index(all: &[Value], address: (i64, i64, i64)) -> usize {
    all.iter()
        .position(|lane| lane_key(lane) == Some(address))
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

fn add_instrument_lane(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let (track, node) = track_at(session, args)?;
    let instrument = &node["instrument"];
    let Some(kind) = instrument["kind"]
        .as_i64()
        .and_then(|kind| i32::try_from(kind).ok())
    else {
        return Err("The track has no editable built-in instrument".into());
    };
    if !instrument["pluginId"].is_null() {
        return Err("Hosted instrument parameter automation requires its plugin host".into());
    }
    let parameter_id = args["paramId"].as_str().unwrap_or_default();
    let param = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == kind)
        .and_then(|entry| {
            entry
                .parameters
                .iter()
                .position(|parameter| parameter.id == parameter_id)
        })
        .ok_or("Unknown editable instrument parameter id; use describe_device")?;
    let device = session
        .device_id(track, DeviceKind::Instrument, 0)
        .ok_or("Unknown instrument")?;
    let index = lane_index(items(&node["automation"]), (2, -1, param as i64));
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
    if name == "add_instrument_param_automation" {
        return add_instrument_lane(args, session, stamp);
    }
    if name == "remove_automation_lane" {
        let (track, _) = lanes(args, session)?;
        let index = index(args, "laneIndex")?;
        session
            .apply(stamp, &[Command::RemoveAutomationLane { track, index }])
            .map_err(session_error)?;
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
    let Some(entry) = grant.hosted(session, track, slot) else {
        return Ok(json!(-1));
    };
    let Some(parameter) = entry.parameter_number(&args["paramId"]) else {
        return Ok(json!(-1));
    };
    let Some(target) = entry.target(parameter) else {
        return Ok(json!(-1));
    };
    let (_, all) = lanes(args, session)?;
    let index = all
        .iter()
        .position(|lane| {
            lane["target"] == 3
                && lane["deviceIndex"].as_u64() == Some(slot as u64)
                && lane["chain"].is_null()
                && lane["slot"].is_null()
                && entry.parameter_number(&lane["pluginParamId"]) == Some(parameter)
        })
        .unwrap_or(all.len());
    insert_lane(target, index, session, stamp)
}

pub(crate) fn set_points(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    granted: Option<&AutomationPublication>,
) -> Result<Value, String> {
    let (track, all) = lanes(args, session)?;
    let lane = get_lane(args, all)?;
    let (kind, device, parameter) =
        lane_key(lane).ok_or("Nested rack automation edits are unavailable")?;
    let hosted = if kind == 3 {
        let slot =
            usize::try_from(device).map_err(|_| "This hosted automation address is unavailable")?;
        let grant = granted
            .and_then(|grant| grant.hosted(session, track, slot))
            .ok_or("The owner has not shared this hosted effect's parameter automation")?;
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
    let mut points: Vec<Point> = serde_json::from_value(args["points"].clone())
        .map_err(|_| "Each point needs beat, value and curve numbers")?;
    points.sort_by(|left, right| left.beat.total_cmp(&right.beat));
    if points.windows(2).any(|pair| pair[0].beat == pair[1].beat) {
        return Err("Point beats must be unique for this edit".into());
    }
    let existing = items(&lane["points"]);
    if existing.len() > super::MAX_EDITS {
        return Err("Existing lane exceeds the MCP edit limit".into());
    }
    let mut commands = Vec::with_capacity(points.len() + existing.len());
    for point in existing {
        let beat = point["beat"]
            .as_f64()
            .ok_or("Invalid existing automation beat")?;
        commands.push(Command::SetAutomationPoint {
            target,
            beat,
            point: None,
        });
    }
    commands.extend(points.into_iter().map(|point| Command::SetAutomationPoint {
        target,
        beat: point.beat,
        point: Some(AutomationPoint {
            value: point.value,
            curve: point.curve,
        }),
    }));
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
