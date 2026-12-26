// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use ndms_session::{Command, SessionNote, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::arrangement::Arrangement;
use crate::controller::{ControllerPoint, replacement};
use crate::{ListenerSpec, ScriptError, StopMode, ToolDeclaration};

const RETURN_BUSES: usize = 4;
pub(crate) const MAX_SOURCE: usize = 256 * 1024;
pub(crate) const MAX_ARGUMENTS: usize = 16 * 1024;
pub(crate) const MAX_TRACKS: usize = 1024;
pub(crate) const MAX_EDITS: usize = 256;
pub(crate) const MAX_REQUEST: usize = 3 * 1024 * 1024;
pub(crate) const MAX_RESPONSE: usize = 512 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RunMode {
    CheckSyntax,
    Run,
    Inspect,
    Published { expected: ToolDeclaration },
    Event { event: String },
}

impl RunMode {
    pub(crate) fn timeout(&self) -> Duration {
        match self {
            Self::Event { .. } => Duration::from_millis(50),
            _ => Duration::from_secs(2),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub mode: RunMode,
    pub source: String,
    pub arguments: Value,
    pub tracks: Vec<Track>,
    pub transport: Transport,
    pub arrangement: Arrangement,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Track {
    pub id: u32,
    name: String,
    color_index: i32,
    volume: f64,
    pan: f64,
    muted: bool,
    soloed: bool,
    #[serde(rename = "type")]
    kind: String,
    return_index: Option<usize>,
    pub sends: [f64; RETURN_BUSES],
}

impl Track {
    pub(crate) fn new(id: u32, track: &Value) -> Self {
        Self {
            id,
            name: track["name"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(256)
                .collect(),
            color_index: track["colorIndex"]
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(-1),
            volume: track["volume"].as_f64().unwrap_or(1.),
            pan: track["pan"].as_f64().unwrap_or(0.),
            muted: track["mute"].as_bool().unwrap_or(false),
            soloed: track["solo"].as_bool().unwrap_or(false),
            kind: match track["type"].as_u64() {
                Some(0) => "audio",
                Some(1) => "instrument",
                Some(2) => "return",
                Some(3) => "group",
                _ => "unknown",
            }
            .into(),
            return_index: track["returnIndex"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok()),
            sends: std::array::from_fn(|bus| track["sends"][bus].as_f64().unwrap_or(0.)),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Transport {
    bpm: f64,
    loop_enabled: bool,
    loop_start: f64,
    loop_end: f64,
}

impl Transport {
    pub(crate) fn new(transport: &Value) -> Self {
        Self {
            bpm: transport["bpm"].as_f64().unwrap_or(120.),
            loop_enabled: transport["loopOn"].as_bool().unwrap_or(false),
            loop_start: transport["loopStart"].as_f64().unwrap_or(0.),
            loop_end: transport["loopEnd"].as_f64().unwrap_or(0.),
        }
    }
}

pub(crate) type Outcome = Result<Output, String>;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Output {
    pub edits: Vec<Edit>,
    pub result: Value,
    pub log: Vec<String>,
    pub declaration: Option<ToolDeclaration>,
    pub listeners: Vec<ListenerSpec>,
    pub stop_mode: Option<StopMode>,
}

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "operation",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum Edit {
    RenameTrack {
        track_id: u32,
        name: String,
    },
    SetTrackColor {
        track_id: u32,
        color_index: i32,
    },
    SetTrackVolume {
        track_id: u32,
        volume: f64,
    },
    SetTrackPan {
        track_id: u32,
        pan: f64,
    },
    SetTrackMute {
        track_id: u32,
        mute: bool,
    },
    SetTrackSolo {
        track_id: u32,
        solo: bool,
    },
    SetSend {
        track_id: u32,
        return_bus: u8,
        level: f64,
    },
    SetTempo {
        bpm: f64,
    },
    AddMidiClip {
        track_id: u32,
        start_beat: f64,
        length_beats: f64,
    },
    AddNotes {
        track_id: u32,
        clip_index: usize,
        #[serde(deserialize_with = "note_arguments")]
        notes: Vec<SessionNote>,
    },
    SetClipController {
        track_id: u32,
        clip_index: usize,
        ctl: String,
        points: Vec<ControllerPoint<f64>>,
    },
    MoveClip {
        track_id: u32,
        clip_index: usize,
        new_start_beat: f64,
    },
    TrimClip {
        track_id: u32,
        clip_index: usize,
        new_start_beat: f64,
        new_length_beats: f64,
    },
}

pub(crate) const EDIT_OPERATIONS: &[(&str, &[&str])] = &[
    ("rename_track", &["trackId", "name"]),
    ("set_track_color", &["trackId", "colorIndex"]),
    ("set_track_volume", &["trackId", "volume"]),
    ("set_track_pan", &["trackId", "pan"]),
    ("set_track_mute", &["trackId", "mute"]),
    ("set_track_solo", &["trackId", "solo"]),
    ("set_send", &["trackId", "returnBus", "level"]),
    ("set_tempo", &["bpm"]),
    ("add_midi_clip", &["trackId", "startBeat", "lengthBeats"]),
    ("add_notes", &["trackId", "clipIndex", "notes"]),
    (
        "set_clip_controller",
        &["trackId", "clipIndex", "ctl", "points"],
    ),
    ("move_clip", &["trackId", "clipIndex", "newStartBeat"]),
    (
        "trim_clip",
        &["trackId", "clipIndex", "newStartBeat", "newLengthBeats"],
    ),
];

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[
    ("get_overview", &[]),
    ("get_transport", &[]),
    ("list_returns", &[]),
    ("get_send", &["trackId", "bus"]),
    ("get_clip_notes", &["trackId", "clipIndex"]),
    ("get_clip_controllers", &["trackId", "clipIndex"]),
];

pub(crate) fn operation_fields(operation: &str) -> Option<&'static [&'static str]> {
    EDIT_OPERATIONS
        .iter()
        .chain(READ_OPERATIONS)
        .find(|(name, _)| *name == operation)
        .map(|(_, fields)| *fields)
}

impl Edit {
    pub fn command(self, ids: &[(u32, TrackId)]) -> Result<Command, ScriptError> {
        let track = |id| {
            ids.iter()
                .find(|(public_id, _)| *public_id == id)
                .map(|(_, track)| *track)
                .ok_or(ScriptError::Input("unknown trackId"))
        };
        Ok(match self {
            Self::RenameTrack { track_id, name } => Command::RenameTrack {
                track: track(track_id)?,
                name,
            },
            Self::SetTrackColor {
                track_id,
                color_index,
            } => Command::SetTrackColor {
                track: track(track_id)?,
                color_index,
            },
            Self::SetTrackVolume { track_id, volume } => {
                if !(0. ..=1.).contains(&volume) {
                    return Err(ScriptError::Input("volume must be between 0 and 1"));
                }
                Command::SetVolume {
                    track: track(track_id)?,
                    value: volume,
                }
            }
            Self::SetTrackPan { track_id, pan } => Command::SetPan {
                track: track(track_id)?,
                value: pan,
            },
            Self::SetTrackMute { track_id, mute } => Command::SetMute {
                track: track(track_id)?,
                value: mute,
            },
            Self::SetTrackSolo { track_id, solo } => Command::SetSolo {
                track: track(track_id)?,
                value: solo,
            },
            Self::SetSend {
                track_id,
                return_bus,
                level,
            } => Command::SetSend {
                track: track(track_id)?,
                bus: return_bus,
                value: level.clamp(0., 1.),
            },
            Self::SetTempo { bpm } => Command::SetTempo { bpm },
            Self::AddMidiClip {
                track_id,
                start_beat,
                length_beats,
            } => Command::CreateMidiClip {
                track: track(track_id)?,
                start_beat: start_beat.max(0.),
                length_beats: length_beats.max(0.25),
            },
            Self::AddNotes {
                track_id,
                clip_index,
                notes,
            } => Command::AppendMidiNotes {
                track: track(track_id)?,
                index: clip_index,
                notes,
            },
            Self::SetClipController {
                track_id,
                clip_index,
                ctl,
                points,
            } => {
                let (controller, points) =
                    replacement(&ctl, &points).map_err(ScriptError::Input)?;
                Command::ReplaceMidiControllerCurve {
                    track: track(track_id)?,
                    index: clip_index,
                    controller,
                    points: points
                        .into_iter()
                        .map(|point| (point.beat, f64::from(point.value)))
                        .collect(),
                }
            }
            Self::MoveClip {
                track_id,
                clip_index,
                new_start_beat,
            } => Command::SetArrangementClipPlacement {
                track: track(track_id)?,
                index: clip_index,
                start_beat: new_start_beat.max(0.),
                length_beats: None,
            },
            Self::TrimClip {
                track_id,
                clip_index,
                new_start_beat,
                new_length_beats,
            } => Command::SetArrangementClipPlacement {
                track: track(track_id)?,
                index: clip_index,
                start_beat: new_start_beat.max(0.),
                length_beats: Some(new_length_beats.max(0.25)),
            },
        })
    }
}

fn note_arguments<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<SessionNote>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct NoteInput {
        pitch: u8,
        start: f64,
        length: f64,
        velocity: f64,
        #[serde(default)]
        articulation: u32,
    }

    Ok(Vec::<NoteInput>::deserialize(deserializer)?
        .into_iter()
        .map(|note| SessionNote {
            pitch: note.pitch,
            start: note.start,
            length: note.length,
            velocity: note.velocity.clamp(0., 1.),
            articulation: note.articulation,
        })
        .collect())
}
