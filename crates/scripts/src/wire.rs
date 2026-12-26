// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use ndms_session::{Command, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ListenerSpec, ScriptError, StopMode, ToolDeclaration};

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
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Track {
    pub id: u32,
    name: String,
    volume: f64,
    pan: f64,
    muted: bool,
    soloed: bool,
    #[serde(rename = "type")]
    kind: String,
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
    RenameTrack { track_id: u32, name: String },
    SetTrackVolume { track_id: u32, volume: f64 },
    SetTrackPan { track_id: u32, pan: f64 },
    SetTrackMute { track_id: u32, mute: bool },
    SetTrackSolo { track_id: u32, solo: bool },
    SetTempo { bpm: f64 },
}

pub(crate) const OPERATIONS: &[(&str, &[&str])] = &[
    ("rename_track", &["trackId", "name"]),
    ("set_track_volume", &["trackId", "volume"]),
    ("set_track_pan", &["trackId", "pan"]),
    ("set_track_mute", &["trackId", "mute"]),
    ("set_track_solo", &["trackId", "solo"]),
    ("set_tempo", &["bpm"]),
    ("get_overview", &[]),
    ("get_transport", &[]),
];

pub(crate) fn operation_fields(operation: &str) -> Option<&'static [&'static str]> {
    OPERATIONS
        .iter()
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
            Self::SetTempo { bpm } => Command::SetTempo { bpm },
        })
    }
}
