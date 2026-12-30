// SPDX-License-Identifier: AGPL-3.0-only
// Wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{
    AutomationPoint, ClipKind, Command, ProjectSession, RecordInput, Stamp, TrackId,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{at_least, clip_at, items, number, session_error, track_at, track_id};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControllerPoint {
    beat: f64,
    value: f64,
}

pub(super) fn controller_id(name: &str) -> Result<u16, String> {
    let name = name.trim().to_ascii_lowercase().replace(' ', "_");
    let number = name
        .strip_prefix("cc")
        .unwrap_or(&name)
        .trim_start_matches('_');
    let id = match number {
        "sustain" | "sustain_pedal" | "pedal" => 64,
        "mod" | "mod_wheel" | "modwheel" | "modulation" => 1,
        "pitch_wheel" | "pitchwheel" | "pitch_bend" | "bend" | "wheel" => 128,
        "channel_pressure" | "pressure" | "aftertouch" => 129,
        "breath" => 2,
        "expression" => 11,
        _ => number.parse().map_err(|_| "Unknown MIDI controller")?,
    };
    if matches!(id, 6 | 38 | 96..=101 | 120..=127 | 130..) {
        return Err("Unknown or reserved MIDI controller".into());
    }
    Ok(id)
}

pub(super) fn controller_name(id: u64) -> String {
    match id {
        1 => "Mod wheel".into(),
        2 => "Breath".into(),
        11 => "Expression".into(),
        64 => "Sustain".into(),
        128 => "Pitch wheel".into(),
        129 => "Channel pressure".into(),
        _ => format!("CC {id}"),
    }
}

fn controller_curves(clip: &Value) -> impl Iterator<Item = &Value> {
    items(&clip["controllers"]).iter().filter(|curve| {
        curve["channel"].is_null() || matches!(curve["channel"].as_u64(), Some(0 | 1))
    })
}

fn controller_points(
    clip: &Value,
    controller: u16,
    input: &Value,
) -> Result<Vec<(f64, AutomationPoint)>, String> {
    let mut points = Vec::<ControllerPoint>::deserialize(input)
        .map_err(|_| "Controller points need beat and value numbers")?;
    let min = if controller == 128 { -1. } else { 0. };
    for point in &mut points {
        if !(min..=1.).contains(&point.value) {
            return Err("Controller value is outside its range".into());
        }
        point.beat = point.beat.max(-64.);
    }
    // Nota's normalizeCtlPoints keeps the later point, including chains of close beats.
    points.sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());
    points.dedup_by(|next, previous| {
        if next.beat - previous.beat >= 1e-9 {
            return false;
        }
        std::mem::swap(previous, next);
        true
    });

    let mut curves = controller_curves(clip).filter(|curve| curve["ctl"] == controller);
    let previous = curves.next().unwrap_or(&Value::Null);
    let beats = items(&previous["beats"]);
    let shapes = items(&previous["curves"]);
    if curves.next().is_some()
        || ["beats", "values", "curves"]
            .iter()
            .any(|key| !previous[*key].is_null() && !previous[*key].is_array())
        || beats.len() != items(&previous["values"]).len()
        || !beats.iter().all(Value::is_number)
        || !beats.iter().map(Value::as_f64).is_sorted()
        || (!shapes.is_empty() && shapes.len() != beats.len())
    {
        return Err("Ambiguous or inconsistent MIDI controller curve".into());
    }
    // The MCP point has no shape field. Keep bends at retained beats.
    let mut existing = beats
        .iter()
        .filter_map(Value::as_f64)
        .zip(shapes)
        .peekable();
    let mut result = Vec::with_capacity(points.len());
    for ControllerPoint { beat, value } in points {
        while existing.peek().is_some_and(|(time, _)| *time < beat) {
            existing.next();
        }
        let curve = match existing.peek() {
            Some((time, shape)) if *time == beat => {
                shape.as_f64().ok_or("Invalid controller shape")?
            }
            _ => 0.,
        };
        result.push((beat, AutomationPoint { value, curve }));
    }
    Ok(result)
}

pub(super) fn hardware_pick(node: &Value) -> (u16, u8) {
    let legacy = match node["inputChannels"].as_u64() {
        Some(1) => (1, 1),
        Some(2) => (2, 1),
        _ => (1, 2),
    };
    let first = node["inputFirst"]
        .as_u64()
        .and_then(|first| u16::try_from(first).ok())
        .unwrap_or(legacy.0);
    let width = node["inputWidth"]
        .as_u64()
        .and_then(|width| u8::try_from(width).ok())
        .unwrap_or(legacy.1);
    (first, width)
}

pub(super) fn query(name: &str, args: &Value, session: &ProjectSession) -> Result<Value, String> {
    if name == "list_sections" {
        let mut sections = items(&session.document().manifest()["sections"])
            .iter()
            .collect::<Vec<_>>();
        sections.sort_by(|a, b| number(&a["start"], 0.).total_cmp(&number(&b["start"], 0.)));
        return Ok(json!(sections.into_iter().enumerate().map(|(index, section)| {
            let custom = section["name"].as_str().filter(|name| !name.trim().is_empty());
            let name = custom.map(str::to_owned).unwrap_or_else(|| format!("Section {}", index + 1));
            json!({"startBeat":section["start"],"lengthBeats":section["length"],"name":name,"automatic":custom.is_none()})
        }).collect::<Vec<_>>()));
    }
    let known = session.track_index(track_id(args)?).is_some();
    match name {
        // What a track that is not there reads as (TrackTools.cs, MixerTools.cs).
        "get_piano_fold" | "get_group_link" | "get_track_monitor" if !known => {
            return Ok(json!(false));
        }
        "get_record_input" if !known => return Ok(json!(0)),
        "get_input_channels" if !known => return Ok(json!(-1)),
        _ => {}
    }
    let (_, node) = track_at(session, args)?;
    match name {
        "get_piano_fold" => Ok(json!(node["pianoFold"] == true)),
        "get_group_link" => Ok(json!(node["type"] == 3 && node["editLink"] == true)),
        "get_track_monitor" => Ok(json!(node["monitor"] == true)),
        "get_input_channels" => Ok(json!(match hardware_pick(node) {
            (1, 2) => 0,
            (1, 1) => 1,
            (2, 1) => 2,
            _ => -1,
        })),
        "get_record_input" => {
            let source = node["recordInput"].as_i64().unwrap_or(0);
            Ok(match source {
                -1 | 0 => json!(source),
                2.. => usize::try_from(source - 2)
                    .ok()
                    .and_then(|index| session.track_id(index))
                    .map(|track| json!(track))
                    .ok_or("Unknown recording source")?,
                _ => return Err("Invalid recording source".into()),
            })
        }
        "get_session_notes" => {
            let scene = super::index(args, "scene")?;
            let slot = super::launcher::row_at(node, scene);
            Ok(super::note_rows(
                slot.map_or(&[], |slot| items(&slot["notes"])),
            ))
        }
        "get_clip_controllers" => {
            let (kind, _, clip) = clip_at(node, args)?;
            if kind != ClipKind::Midi {
                return Err("Clip does not contain MIDI controllers".into());
            }
            let curves = controller_curves(clip)
                .map(|curve| {
                    let id = curve["ctl"].as_u64().ok_or("Invalid MIDI controller")?;
                    let beats = items(&curve["beats"]);
                    let values = items(&curve["values"]);
                    if beats.len() != values.len() {
                        return Err("MIDI controller arrays have different lengths");
                    }
                    let points = beats
                        .iter()
                        .zip(values)
                        .map(|(beat, value)| json!({"beat":beat,"value":value}))
                        .collect::<Vec<_>>();
                    Ok(json!({"ctl":id,"name":controller_name(id),"points":points}))
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!(curves))
        }
        _ => Err("Unsupported arrangement query".into()),
    }
}

fn consolidate_clips(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    sample_rate: u32,
) -> Result<Value, String> {
    let tracks: Vec<TrackId> =
        serde_json::from_value(args["trackIds"].clone()).map_err(|_| "Invalid track ids")?;
    let last_clip = |session: &ProjectSession, track: TrackId| {
        let position = session.track_index(track)?;
        let node = &session.document().manifest()["tracks"][position];
        let (kind, field, offset) = match node["type"].as_u64().unwrap_or(0) {
            0 => (
                ClipKind::Audio,
                "audioClips",
                items(&node["midiClips"]).len(),
            ),
            1 => (ClipKind::Midi, "midiClips", 0),
            _ => return None,
        };
        let index = items(&node[field]).len().checked_sub(1)?;
        Some((offset + index, session.clip_id(track, kind, index)?))
    };
    let mut before = tracks
        .iter()
        .map(|&track| {
            let position = session.track_index(track).ok_or("Unknown track id")?;
            Ok((position, track, last_clip(session, track)))
        })
        .collect::<Result<Vec<_>, String>>()?;
    before.sort_unstable_by_key(|(position, _, _)| *position);
    before.dedup_by_key(|(position, _, _)| *position);
    let start_beat = at_least(&args["startBeat"], 0.);
    let end_beat = number(&args["endBeat"], f64::NAN);
    if end_beat <= start_beat + 1e-9 {
        return Ok(json!([]));
    }
    session
        .apply(
            stamp,
            &[Command::ConsolidateClips {
                tracks,
                sample_rate,
                start_beat,
                end_beat,
            }],
        )
        .map_err(session_error)?;
    Ok(json!(
        before
            .into_iter()
            .filter_map(|(_, track, previous)| {
                let (index, clip) = last_clip(session, track)?;
                (Some((index, clip)) != previous)
                    .then(|| json!({"trackId":track,"clipIndex":index}))
            })
            .collect::<Vec<_>>()
    ))
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    sample_rate: u32,
) -> Result<Value, String> {
    if name == "consolidate_clips" {
        return consolidate_clips(args, session, stamp, sample_rate);
    }
    if name == "ungroup" {
        let group: TrackId =
            serde_json::from_value(args["groupId"].clone()).map_err(|_| "Invalid group id")?;
        let tracks = items(&session.document().manifest()["tracks"]);
        let Some(group_index) = session
            .track_index(group)
            .filter(|&index| tracks[index]["type"] == 3)
        else {
            return Ok(Value::Null);
        };
        let node = &tracks[group_index];
        let parent = node["groupId"]
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| session.track_id(index));
        let mut commands = tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track["groupId"] == group_index)
            .filter_map(|(index, _)| session.track_id(index))
            .map(|track| Command::SetTrackGroup {
                track,
                group: parent,
            })
            .collect::<Vec<_>>();
        commands.push(Command::DeleteTrack { track: group });
        session.apply(stamp, &commands).map_err(session_error)?;
        return Ok(Value::Null);
    }
    if matches!(name, "set_record_input" | "set_input_channels") {
        // Only an audio track has an input to choose.
        let tracks = &session.document().manifest()["tracks"];
        let audio = session
            .track_index(track_id(args)?)
            .is_some_and(|index| tracks[index]["type"].as_u64().unwrap_or(0) == 0);
        if !audio {
            return Ok(Value::Null);
        }
    }
    let (track, node) = track_at(session, args)?;
    let command = if name == "set_clip_controller" {
        let (kind, index, node) = clip_at(node, args)?;
        if kind != ClipKind::Midi {
            return Err("Clip does not contain MIDI controllers".into());
        }
        let clip = session
            .clip_id(track, kind, index)
            .ok_or("Unknown MIDI clip")?;
        let controller = controller_id(args["ctl"].as_str().unwrap_or_default())?;
        let points = controller_points(node, controller, &args["points"])?;
        Command::ReplaceClipControllerCurve {
            clip,
            controller,
            points,
        }
    } else {
        let (first, width) = hardware_pick(node);
        let input = match name {
            "set_record_input" => match args["source"].as_i64() {
                Some(-1) => RecordInput::Master,
                Some(0) => RecordInput::Hardware { first, width },
                _ => RecordInput::Track {
                    track: serde_json::from_value(args["source"].clone())
                        .map_err(|_| "Invalid recording source")?,
                },
            },
            "set_input_channels" | "set_track_input" => {
                let (first, width) = if name == "set_input_channels" {
                    // Track.h setInputChannels: any other option is the stereo pair 1/2.
                    match args["channels"].as_i64() {
                        Some(1) => (1, 1),
                        Some(2) => (2, 1),
                        _ => (1, 2),
                    }
                } else {
                    let first = args["first"]
                        .as_u64()
                        .and_then(|first| u16::try_from(first).ok())
                        .ok_or("Invalid input channel")?;
                    let width = args["width"]
                        .as_u64()
                        .and_then(|width| u8::try_from(width).ok())
                        .ok_or("Invalid input width")?;
                    if first == 0
                        || !matches!(width, 1 | 2)
                        || u32::from(first) + u32::from(width) > 65
                    {
                        return Err(
                            "Input must select one channel or a stereo pair within channels 1–64"
                                .into(),
                        );
                    }
                    if width == 2 && first % 2 == 0 {
                        return Err("Stereo input must start on an odd-numbered channel".into());
                    }
                    (first, width)
                };
                if node["recordInput"].as_i64().unwrap_or(0) == 0 {
                    RecordInput::Hardware { first, width }
                } else {
                    RecordInput::SavedChannels { first, width }
                }
            }
            _ => return Err("Unsupported arrangement edit".into()),
        };
        Command::SetTrackRecordInput { track, input }
    };
    session
        .apply_outside_history(stamp, command)
        .map_err(session_error)?;
    Ok(Value::Null)
}
