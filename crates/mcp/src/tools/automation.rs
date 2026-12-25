// SPDX-License-Identifier: AGPL-3.0-only
// Automation wire names adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{
    AutomationPoint, AutomationTarget, Command, DeviceKind, ProjectSession, Stamp, TrackId,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{index, items, session_error, track_at};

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
    let (_, all) = lanes(args, session)?;
    if name == "list_automation" {
        return Ok(json!(all.iter().enumerate().map(|(index, lane)| {
            let kind = lane["target"].as_u64().and_then(|kind| usize::try_from(kind).ok()).unwrap_or(0);
            let target = TARGETS.get(kind).copied().unwrap_or("unknown");
            let param = lane["paramIndex"].as_i64().unwrap_or(-1);
            let controller = (kind == 7).then(|| match param {
                1 => "Mod wheel".into(),
                64 => "Sustain".into(),
                128 => "Pitch wheel".into(),
                129 => "Channel pressure".into(),
                _ => format!("CC {param}"),
            });
            json!({"index":index,"target":target,"deviceIndex":lane["deviceIndex"].as_i64().unwrap_or(-1),
                "paramIndex":param,"pointCount":items(&lane["points"]).len(),"controller":controller,"overridden":false})
        }).collect::<Vec<_>>()));
    }
    let lane = get_lane(args, all)?;
    Ok(json!(items(&lane["points"]).iter().map(|point| json!({
        "beat": point["beat"], "value": point["value"], "curve": point["curve"].as_f64().unwrap_or(0.)
    })).collect::<Vec<_>>()))
}

pub(super) fn edit(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let (track, all) = lanes(args, session)?;
    let lane = get_lane(args, all)?;
    if !lane["chain"].is_null() || !lane["slot"].is_null() {
        return Err("Nested rack automation edits are unavailable".into());
    }
    let kind = lane["target"].as_i64().unwrap_or(0);
    let address = lane["deviceIndex"].as_i64().unwrap_or(-1);
    let target = match (kind, track) {
        (0, Some(track)) => AutomationTarget::Volume { track },
        (1, Some(track)) => AutomationTarget::Pan { track },
        (2 | 4, Some(track)) => {
            let (kind, index) = if kind == 4 {
                (
                    DeviceKind::Midi,
                    usize::try_from(address).map_err(|_| "Invalid MIDI effect index")?,
                )
            } else if address == -1 {
                (DeviceKind::Instrument, 0)
            } else {
                (
                    DeviceKind::Audio,
                    usize::try_from(address).map_err(|_| "Invalid audio effect index")?,
                )
            };
            let device = session
                .device_id(track, kind, index)
                .ok_or("Unknown automation device")?;
            let param = index_from_value(&lane["paramIndex"])?;
            AutomationTarget::Device { device, param }
        }
        (5, Some(track)) => AutomationTarget::Send {
            track,
            bus: u8::try_from(address).map_err(|_| "Invalid send bus")?,
        },
        (6, None) => AutomationTarget::Tempo,
        _ => return Err("Edits for this automation target are unavailable".into()),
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
    session.apply(stamp, &commands).map_err(session_error)?;
    Ok(Value::Null)
}

fn index_from_value(value: &Value) -> Result<usize, String> {
    value
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .ok_or_else(|| "Invalid automation parameter index".into())
}
