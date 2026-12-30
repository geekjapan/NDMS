// SPDX-License-Identifier: AGPL-3.0-only
// Session wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, HashSet};

use ndms_session::{
    Command, ProjectSession, SessionError, SessionScenePatch, SessionSlotPatch,
    SessionTimeSignature, Stamp, TrackId, session_scenes,
};
use serde_json::{Value, json};

use super::{at_least, clip_at, index, items, number, parse_notes, session_error, track_at};

const MAX_SCENES: usize = 4096;
const MAX_SLOT_ROWS: usize = 16384;
const MODES: [&str; 4] = ["trigger", "gate", "toggle", "repeat"];
const FOLLOW: [&str; 10] = [
    "none", "stop", "again", "previous", "next", "first", "last", "any", "other", "jump",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionSlotState {
    Queued,
    Playing,
    Recording,
    RecordPending,
}

impl SessionSlotState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Playing => "playing",
            Self::Recording => "recording",
            Self::RecordPending => "record pending",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SessionSlotView {
    pub track: TrackId,
    pub scene: usize,
    pub state: SessionSlotState,
    pub position_beats: f64,
}

#[derive(Clone, Debug)]
pub struct SessionRuntimeView {
    pub stamp: Stamp,
    pub position_beats: f64,
    pub active_slots: Vec<SessionSlotView>,
}

impl SessionRuntimeView {
    pub(crate) fn validate(&self) -> bool {
        let mut slots = HashSet::new();
        self.position_beats.is_finite()
            && self.position_beats >= 0.0
            && self.active_slots.len() <= MAX_SLOT_ROWS
            && self.active_slots.iter().all(|entry| {
                entry.scene < MAX_SCENES
                    && (0.0..=1e8).contains(&entry.position_beats)
                    && slots.insert((entry.track, entry.scene))
            })
    }
}

pub(crate) fn scene_exists(manifest: &Value, scene: usize) -> bool {
    scene_count(manifest).is_ok_and(|count| scene < count)
}

pub(crate) fn can_insert_scene(manifest: &Value, at: usize) -> bool {
    scene_count(manifest).is_ok_and(|count| at <= count && count < MAX_SCENES)
}

pub(super) fn scene_count(manifest: &Value) -> Result<usize, String> {
    let count = manifest["sceneCount"].as_u64().unwrap_or(8);
    usize::try_from(count)
        .ok()
        .filter(|count| *count <= MAX_SCENES)
        .ok_or_else(|| "Project Session exceeds the supported scene count".into())
}

fn scene_index(value: &Value) -> Option<usize> {
    value.as_u64().and_then(|scene| usize::try_from(scene).ok())
}

fn slot_scene_index(slot: &Value) -> Option<usize> {
    scene_index(&slot["scene"])
        .or_else(|| (slot.is_object() && slot["scene"].is_null()).then_some(0))
}

pub(super) fn row_at(track: &Value, scene: usize) -> Option<&Value> {
    items(&track["sessionSlots"])
        .iter()
        .find(|slot| slot_scene_index(slot) == Some(scene))
}

fn label(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn mode<const N: usize>(value: &Value, names: [&'static str; N], default: usize) -> &'static str {
    names[scene_index(value).unwrap_or(default).min(N - 1)]
}

fn slot_row(track: TrackId, scene: usize, slot: &Value, state: Option<SessionSlotState>) -> Value {
    let quant = slot["quant"].as_f64().filter(|quant| *quant >= 0.0);
    let state = state.map(SessionSlotState::as_str).unwrap_or("filled");
    json!({"trackId":track,"scene":scene,"state":state,"lengthBeats":number(&slot["lengthBeats"],4.0),
        "name":label(&slot["name"]),"color":slot["color"].as_i64().unwrap_or(-1),
        "launchMode":mode(&slot["launchMode"],MODES,0),"quantBeats":quant,
        "legato":slot["legato"]==true,"loop":slot["loop"].as_bool().unwrap_or(true),
        "velocityAmount":number(&slot["velocityAmount"],0.0),"followBeats":number(&slot["followBeats"],0.0),
        "jumpScene":slot["jumpScene"].as_i64().unwrap_or(0),"followBypass":slot["followBypass"]==true,
        "a":{"action":mode(&slot["followA"],FOLLOW,0),"chance":slot["chanceA"].as_u64().unwrap_or(100)},
        "b":{"action":mode(&slot["followB"],FOLLOW,0),"chance":slot["chanceB"].as_u64().unwrap_or(0)}})
}

pub(crate) fn snapshot(
    session: &ProjectSession,
    runtime: &SessionRuntimeView,
) -> Result<Value, String> {
    if session.stamp() != runtime.stamp {
        return Err("Session playback snapshot is stale".into());
    }
    let manifest = session.document().manifest();
    let count = scene_count(manifest)?;
    let settings = &manifest["session"];
    let scene_data = items(&settings["scenes"])
        .iter()
        .filter_map(|scene| Some((scene_index(&scene["index"])?, scene)))
        .collect::<BTreeMap<_, _>>();
    let scenes = (0..count).map(|index| {
        let scene=scene_data.get(&index).copied().unwrap_or(&Value::Null);
        let signature=scene["sigNum"].as_u64().filter(|number|*number>0).zip(
            scene["sigDen"].as_u64().filter(|number|*number>0))
            .map(|(num,den)|format!("{num}/{den}"));
        json!({"index":index,"name":label(&scene["name"]),"color":scene["color"].as_i64().unwrap_or(-1),
            "tempo":scene["tempo"].as_f64().filter(|tempo|*tempo>0.0),"signature":signature,
            "followNextAfterBeats":(scene["follow"]==true).then(|| number(&scene["followBeats"],32.0))})
    }).collect::<Vec<_>>();
    let tracks = items(&manifest["tracks"]);
    let mut playing = Vec::new();
    let mut runtime_slots = BTreeMap::new();
    for entry in &runtime.active_slots {
        let Some(track) = session.track_index(entry.track) else {
            return Err("Unknown track in Session playback data".into());
        };
        if entry.scene >= count || !matches!(tracks[track]["type"].as_u64().unwrap_or(0), 0 | 1) {
            return Err("Invalid slot in Session playback data".into());
        }
        if entry.state == SessionSlotState::Playing {
            playing.push(json!({"trackId":entry.track,"playingScene":entry.scene,
                "positionBeats":(entry.position_beats*1000.0).round_ties_even()/1000.0}));
        }
        runtime_slots.insert((track, entry.scene), entry.state);
    }
    let mut filled = Vec::new();
    let mut no_stop = Vec::new();
    let mut prepared = Vec::new();
    let mut landings = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        if !matches!(track["type"].as_u64().unwrap_or(0), 0 | 1) {
            continue;
        }
        let Some(id) = session.track_id(index) else {
            continue;
        };
        let mut slots = BTreeMap::new();
        for slot in items(&track["sessionSlots"]) {
            let Some(scene) = slot_scene_index(slot).filter(|scene| *scene < count) else {
                continue;
            };
            slots.insert(scene, slot);
        }
        for ((_, scene), state) in runtime_slots.range((index, 0)..(index, count)) {
            if !slots.contains_key(scene)
                && matches!(
                    state,
                    SessionSlotState::Recording | SessionSlotState::RecordPending
                )
            {
                slots.insert(*scene, &Value::Null);
            }
        }
        for (&scene, slot) in &slots {
            filled.push(slot_row(
                id,
                scene,
                slot,
                runtime_slots.get(&(index, scene)).copied(),
            ));
        }
        for scene in items(&track["sessionNoStop"])
            .iter()
            .filter_map(scene_index)
        {
            if scene < count && !slots.contains_key(&scene) {
                no_stop.push(json!({"trackId":id,"scene":scene}));
            }
        }
        for take in items(&track["sessionTakeLengths"]) {
            let Some(scene) = scene_index(&take["scene"])
                .filter(|scene| *scene < count && !slots.contains_key(scene))
            else {
                continue;
            };
            let bars = take["bars"].as_u64().unwrap_or(0);
            let beats = take["beats"].as_u64().unwrap_or(0);
            let (mode, resolved) = match take["mode"].as_u64() {
                Some(1) => ("open", 0.0),
                Some(2) => (
                    "fixed",
                    session_scenes::fixed_take_beats(manifest, bars as f64, beats as f64),
                ),
                _ => continue,
            };
            prepared.push(json!({"trackId":id,"scene":scene,"mode":mode,"bars":bars,"beats":beats,"resolvedBeats":resolved}));
        }
        for landing in items(&track["sessionLandingRules"]) {
            let Some(scene) = scene_index(&landing["scene"]).filter(|scene| *scene < count) else {
                continue;
            };
            let action = match landing["action"].as_u64() {
                Some(1) => "next_scene",
                Some(2) => "scene",
                _ => continue,
            };
            landings.push(json!({"trackId":id,"scene":scene,"action":action,
                "targetScene":landing["targetScene"].as_u64().unwrap_or(0),"quantBeats":number(&landing["quantBeats"],-1.0)}));
        }
        if filled.len() + no_stop.len() + prepared.len() + landings.len() > MAX_SLOT_ROWS {
            return Err("Session export exceeds the supported slot count".into());
        }
    }
    Ok(
        json!({"sceneCount":count,"launchQuantBeats":number(&settings["launchQuant"],4.0),
        "followActions":settings["follow"].as_bool().unwrap_or(true),"recordLengthBeats":number(&settings["recordLength"],0.0),
        "scenes":scenes,"filledSlots":filled,"playing":playing,"noStopButton":no_stop,"preparedSlots":prepared,"landingRules":landings}),
    )
}

fn signature(wire: &str) -> Result<SessionTimeSignature, String> {
    if wire.trim().is_empty() {
        return Ok(SessionTimeSignature::Inherit);
    }
    let (numerator, denominator) = wire
        .split_once('/')
        .ok_or("Expected a signature like 3/4")?;
    Ok(SessionTimeSignature::Custom {
        numerator: numerator
            .trim()
            .parse()
            .map_err(|_| "Invalid signature numerator")?,
        denominator: denominator
            .trim()
            .parse()
            .map_err(|_| "Invalid signature denominator")?,
    })
}

fn named_option(value: &Value, names: &[&str]) -> Result<Option<u8>, String> {
    value
        .as_str()
        .map(|name| {
            names
                .iter()
                .position(|choice| choice.eq_ignore_ascii_case(name.trim()))
                .map(|index| index as u8)
                .ok_or_else(|| format!("Expected one of: {}", names.join(", ")))
        })
        .transpose()
}

fn color(args: &Value) -> Result<Option<i32>, String> {
    if args["color"].is_null() {
        return Ok(None);
    }
    args["color"]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .map(Some)
        .ok_or_else(|| "Invalid palette color".into())
}

fn chance(value: &Value) -> Option<u8> {
    value
        .as_i64()
        .map(|chance| chance.clamp(0, 100) as u8)
        .or_else(|| value.as_u64().map(|_| 100))
}

// As in the launcher UI, clearing and filling a destination share a single
// checked transaction. A failed conversion must leave the old clip in place.
fn transfer(
    session: &mut ProjectSession,
    stamp: Stamp,
    track: TrackId,
    scene: usize,
    command: Command,
) -> Result<Value, String> {
    let same_slot = matches!(&command, Command::CopySessionSlot { source_track, source_scene, .. }
        if (*source_track, *source_scene) == (track, scene));
    if !same_slot && session.session_clip_id(track, scene).is_some() {
        session.apply(
            stamp,
            &[Command::ClearSessionSlot { track, scene }, command],
        )
    } else {
        session.apply(stamp, &[command])
    }
    .map_err(session_error)?;
    Ok(json!(true))
}

fn set_notes(session: &mut ProjectSession, stamp: Stamp, args: &Value) -> Result<Value, String> {
    let (track, node) = track_at(session, args)?;
    let scene = index(args, "scene")?;
    let notes = parse_notes(&args["notes"]).map_err(|_| "Invalid Session note fields")?;
    let clip = session
        .session_clip_id(track, scene)
        .ok_or("Unknown Session clip")?;
    let ids = session.note_ids(clip).ok_or("Unknown Session notes")?;
    let previous = row_at(node, scene).ok_or("Unknown Session slot")?;
    // Use the piano roll's expression retiming for shortened notes. Only this
    // destructive tool authorizes deleting omitted rows with extra metadata.
    let changes: Vec<_> = ids
        .iter()
        .enumerate()
        .filter_map(|(i, &id)| match notes.get(i) {
            None => Some((id, None)),
            Some(note)
                if previous["notes"][i]["length"]
                    .as_f64()
                    .is_some_and(|length| note.length < length) =>
            {
                Some((id, Some(*note)))
            }
            _ => None,
        })
        .collect();
    let replace = Command::ReplaceSessionNotes {
        track,
        scene,
        notes,
    };
    if changes.is_empty() {
        session.apply(stamp, &[replace])
    } else {
        let transform = Command::EditSessionClip {
            track,
            scene,
            clip,
            edits: vec![Command::TransformMidiNotes {
                clip,
                changes,
                additions: Vec::new(),
            }],
        };
        session.apply(stamp, &[transform, replace])
    }
    .map_err(session_error)?;
    Ok(Value::Null)
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    playhead: f64,
) -> Result<Value, String> {
    let (command, result) = match name {
        "set_session_notes" => return set_notes(session, stamp, args),
        "set_launch_quant" => (
            Command::SetSessionLaunchQuant {
                beats: number(&args["beats"], 0.).max(0.),
            },
            Value::Null,
        ),
        "set_session_follow" => (
            Command::SetSessionFollowEnabled {
                enabled: args["on"] == true,
            },
            Value::Null,
        ),
        "set_session_record_length" => (
            Command::SetSessionRecordLength {
                beats: number(&args["beats"], 0.).max(0.),
            },
            Value::Null,
        ),
        "set_session_slot_take_length" => {
            use ndms_session::SessionTakeLength;
            let count = |key: &str| -> Result<u8, String> {
                if args[key].is_null() {
                    return Ok(0);
                }
                args[key]
                    .as_u64()
                    .and_then(|v| u8::try_from(v).ok())
                    .ok_or_else(|| format!("Invalid {key}"))
            };
            let length = match args["mode"]
                .as_str()
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("global") => SessionTakeLength::Global,
                Some("open") => SessionTakeLength::Open,
                Some("fixed") => SessionTakeLength::Fixed {
                    bars: count("bars")?,
                    beats: count("beats")?,
                },
                _ => return Err("Choose global, open or fixed".into()),
            };
            (
                Command::SetSessionSlotTakeLength {
                    track: super::track_id(args)?,
                    scene: index(args, "scene")?,
                    length,
                },
                Value::Null,
            )
        }
        "set_session_slot_landing_rule" => {
            use ndms_session::SessionLandingRule;
            let quant_beats = number(&args["quantBeats"], -1.0);
            if !quant_beats.is_finite() || quant_beats > 32.0 {
                return Err("Invalid landing quantization".into());
            }
            let rule = match args["action"]
                .as_str()
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("off") => SessionLandingRule::Off,
                Some("next_scene") => SessionLandingRule::NextScene { quant_beats },
                Some("scene") => SessionLandingRule::Scene {
                    target: if args["targetScene"].is_null() {
                        0
                    } else {
                        index(args, "targetScene")?
                    },
                    quant_beats,
                },
                _ => return Err("Choose off, next_scene or scene".into()),
            };
            (
                Command::SetSessionSlotLandingRule {
                    track: super::track_id(args)?,
                    scene: index(args, "scene")?,
                    rule,
                },
                Value::Null,
            )
        }
        "insert_scene" => {
            let scene = index(args, "at")?;
            (Command::InsertSessionScene { scene }, json!(scene))
        }
        "duplicate_scene" => {
            let scene = index(args, "scene")?;
            let below = scene.checked_add(1).ok_or("Invalid scene index")?;
            (Command::DuplicateSessionScene { scene }, json!(below))
        }
        "move_scene" => (
            Command::MoveSessionScene {
                from: index(args, "from")?,
                to: index(args, "to")?,
            },
            json!(true),
        ),
        "delete_scene" => (
            Command::DeleteSessionScene {
                scene: index(args, "scene")?,
            },
            json!(true),
        ),
        "set_scene" => (
            Command::SetSessionScene {
                scene: index(args, "scene")?,
                settings: SessionScenePatch {
                    name: args["name"].as_str().map(str::to_owned),
                    color: color(args)?,
                    tempo: args["tempo"].as_f64().map(|tempo| tempo.max(0.)),
                    signature: args["signature"].as_str().map(signature).transpose()?,
                    follow_next_after_beats: args["followNextAfterBeats"].as_f64(),
                },
            },
            Value::Null,
        ),
        "copy_session_slot" => {
            let track = serde_json::from_value(args["dstTrackId"].clone())
                .map_err(|_| "Invalid destination track id")?;
            let scene = index(args, "dstScene")?;
            let command = Command::CopySessionSlot {
                source_track: serde_json::from_value(args["srcTrackId"].clone())
                    .map_err(|_| "Invalid source track id")?,
                source_scene: index(args, "srcScene")?,
                track,
                scene,
                move_slot: args["move"] == true,
            };
            return transfer(session, stamp, track, scene, command);
        }
        _ => {
            let (track, node) = track_at(session, args)?;
            let scene = index(args, "scene")?;
            match name {
                "set_session_slot_stop_button" => (
                    Command::SetSessionSlotStopButton {
                        track,
                        scene,
                        enabled: args["on"] == true,
                    },
                    Value::Null,
                ),
                "set_session_clip" => (
                    Command::SetSessionSlot {
                        track,
                        scene,
                        settings: SessionSlotPatch {
                            name: args["name"].as_str().map(str::to_owned),
                            color: color(args)?,
                            launch_mode: named_option(&args["launchMode"], &MODES)?,
                            quant_beats: args["quantBeats"]
                                .as_f64()
                                .map(|quant| if quant < 0. { -1. } else { quant }),
                            legato: args["legato"].as_bool(),
                            loop_enabled: args["loop"].as_bool(),
                            velocity_amount: args["velocityAmount"]
                                .as_f64()
                                .map(|value| value.clamp(0., 1.)),
                            follow_a: named_option(&args["followA"], &FOLLOW)?,
                            follow_b: named_option(&args["followB"], &FOLLOW)?,
                            chance_a: chance(&args["chanceA"]),
                            chance_b: chance(&args["chanceB"]),
                            follow_beats: args["followBeats"].as_f64().map(|beats| beats.max(0.)),
                            jump_scene: (!args["jumpScene"].is_null())
                                .then(|| {
                                    if args["jumpScene"].as_i64().is_some_and(|scene| scene < 0) {
                                        Ok(0)
                                    } else {
                                        index(args, "jumpScene")
                                    }
                                })
                                .transpose()?,
                            follow_bypass: args["followBypass"].as_bool(),
                        },
                    },
                    Value::Null,
                ),
                "add_session_midi_clip" => (
                    Command::CreateSessionMidiClip {
                        track,
                        scene,
                        length_beats: number(&args["lengthBeats"], 4.0),
                    },
                    Value::Null,
                ),
                "clear_session_slot" => (Command::ClearSessionSlot { track, scene }, json!(true)),
                "set_session_slot_length" => (
                    Command::SetSessionSlotLength {
                        track,
                        scene,
                        length_beats: number(&args["lengthBeats"], f64::NAN),
                    },
                    Value::Null,
                ),
                "session_slot_to_arrangement" => {
                    let slot = row_at(node, scene).ok_or("The Session slot is empty")?;
                    let kind = if slot["audio"].is_null() {
                        "midiClips"
                    } else {
                        "audioClips"
                    };
                    let clip_index = items(&node[kind]).len();
                    (
                        Command::SessionSlotToArrangement {
                            track,
                            scene,
                            start_beat: at_least(&args["startBeat"], 0.),
                        },
                        json!(clip_index),
                    )
                }
                "arrangement_clip_to_session" => {
                    let (kind, index, _) = clip_at(node, args)?;
                    let clip = session.clip_id(track, kind, index).ok_or("Unknown clip")?;
                    let bpm = session
                        .playing_bpm(playhead)
                        .map_err(|error| error.to_string())?;
                    return transfer(
                        session,
                        stamp,
                        track,
                        scene,
                        Command::ArrangementClipToSession { clip, scene, bpm },
                    );
                }
                _ => return Err("Unknown Session clip edit".into()),
            }
        }
    };
    let commands = std::slice::from_ref(&command);
    let applied = match command {
        // Not an undo step (EngineSession.cpp:183-184).
        Command::SetSessionLaunchQuant { .. } => session.apply_manual(stamp, commands),
        _ => session.apply(stamp, commands),
    };
    match applied {
        Ok(_) => Ok(result),
        Err(SessionError::InvalidEdit("session slot is empty"))
            if matches!(command, Command::ClearSessionSlot { .. }) =>
        {
            Ok(json!(false))
        }
        Err(error) => Err(session_error(error)),
    }
}
