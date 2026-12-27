// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use ndms_session::{Command, DeviceKind, SessionNote, SessionSlotPatch, TrackId, TrackKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::arrangement::Arrangement;
use crate::controller::{ControllerPoint, replacement};
use crate::project_view::ProjectView;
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
    pub project: ProjectView,
    pub new_track_ids: Option<Vec<u32>>,
    pub arrangement: Arrangement,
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
    AddAudioTrack {},
    AddInstrumentTrack {
        #[serde(deserialize_with = "builtin_instrument_kind")]
        kind: u32,
    },
    AddReturnTrack {},
    AddGroupTrack {},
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
    SetProjectKey {
        #[serde(deserialize_with = "project_key")]
        key: Option<ndms_project::ProjectKey>,
    },
    SetTimeSignature {
        numerator: u8,
        denominator: u8,
    },
    SetMetronome {
        enabled: bool,
    },
    SetMasterVolume {
        volume: f64,
    },
    SetMasterPan {
        pan: f64,
    },
    SetTrackGroup {
        track_id: u32,
        group_id: i64,
    },
    SetGroupLink {
        track_id: u32,
        on: bool,
    },
    SetPianoFold {
        track_id: u32,
        on: bool,
    },
    SetLoop {
        enabled: bool,
        start_beat: f64,
        end_beat: f64,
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
    AddSessionMidiClip {
        track_id: u32,
        scene: usize,
        #[serde(default = "default_slot_length")]
        length_beats: f64,
    },
    SetSessionSlotLength {
        track_id: u32,
        scene: usize,
        length_beats: f64,
    },
    SetSessionClip(SessionClipEdit),
    SessionSlotToArrangement {
        track_id: u32,
        scene: i32,
        start_beat: f64,
    },
    ConsolidateClips {
        track_ids: Vec<u32>,
        start_beat: f64,
        end_beat: f64,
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

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SessionClipEdit {
    pub track_id: u32,
    pub scene: usize,
    pub name: Option<String>,
    color: Option<i32>,
    launch_mode: Option<String>,
    quant_beats: Option<f64>,
    legato: Option<bool>,
    #[serde(rename = "loop")]
    loop_enabled: Option<bool>,
    velocity_amount: Option<f64>,
    follow_a: Option<String>,
    follow_b: Option<String>,
    chance_a: Option<i32>,
    chance_b: Option<i32>,
    follow_beats: Option<f64>,
    jump_scene: Option<i32>,
    follow_bypass: Option<bool>,
}

impl SessionClipEdit {
    fn settings(self) -> Result<SessionSlotPatch, ScriptError> {
        const LAUNCH: [&str; 4] = ["trigger", "gate", "toggle", "repeat"];
        const FOLLOW: [&str; 10] = [
            "none", "stop", "again", "previous", "next", "first", "last", "any", "other", "jump",
        ];
        let choice = |input: Option<String>, choices: &[&str], error| {
            input
                .map(|input| {
                    choices
                        .iter()
                        .position(|choice| choice.eq_ignore_ascii_case(input.trim()))
                        .map(|index| index as u8)
                        .ok_or(ScriptError::Input(error))
                })
                .transpose()
        };
        let chance = |value: i32| value.clamp(0, 100) as u8;
        Ok(SessionSlotPatch {
            name: self.name,
            color: self.color,
            launch_mode: choice(
                self.launch_mode,
                &LAUNCH,
                "invalid session clip launch mode",
            )?,
            quant_beats: self.quant_beats,
            legato: self.legato,
            loop_enabled: self.loop_enabled,
            velocity_amount: self.velocity_amount.map(|value| value.clamp(0., 1.)),
            follow_a: choice(self.follow_a, &FOLLOW, "invalid session clip follow action")?,
            follow_b: choice(self.follow_b, &FOLLOW, "invalid session clip follow action")?,
            chance_a: self.chance_a.map(chance),
            chance_b: self.chance_b.map(chance),
            follow_beats: self.follow_beats.map(|value| value.max(0.)),
            jump_scene: self.jump_scene.map(|scene| scene.max(0) as usize),
            follow_bypass: self.follow_bypass,
        })
    }
}

fn builtin_instrument_kind<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let kind = u32::deserialize(deserializer)?;
    if !DeviceKind::supports_builtin_instrument(kind) {
        return Err(serde::de::Error::custom(
            "unsupported built-in instrument kind",
        ));
    }
    Ok(kind)
}

pub(crate) const EDIT_OPERATIONS: &[(&str, &[&str])] = &[
    ("add_audio_track", &[]),
    ("add_instrument_track", &["kind"]),
    ("add_return_track", &[]),
    ("add_group_track", &[]),
    ("rename_track", &["trackId", "name"]),
    ("set_track_color", &["trackId", "colorIndex"]),
    ("set_track_volume", &["trackId", "volume"]),
    ("set_track_pan", &["trackId", "pan"]),
    ("set_track_mute", &["trackId", "mute"]),
    ("set_track_solo", &["trackId", "solo"]),
    ("set_send", &["trackId", "returnBus", "level"]),
    ("set_tempo", &["bpm"]),
    ("set_project_key", &["key"]),
    ("set_time_signature", &["numerator", "denominator"]),
    ("set_metronome", &["enabled"]),
    ("set_master_volume", &["volume"]),
    ("set_master_pan", &["pan"]),
    ("set_track_group", &["trackId", "groupId"]),
    ("set_group_link", &["trackId", "on"]),
    ("set_piano_fold", &["trackId", "on"]),
    ("set_loop", &["enabled", "startBeat", "endBeat"]),
    ("add_midi_clip", &["trackId", "startBeat", "lengthBeats"]),
    ("add_notes", &["trackId", "clipIndex", "notes"]),
    (
        "set_clip_controller",
        &["trackId", "clipIndex", "ctl", "points"],
    ),
    (
        "add_session_midi_clip",
        &["trackId", "scene", "lengthBeats"],
    ),
    (
        "set_session_slot_length",
        &["trackId", "scene", "lengthBeats"],
    ),
    (
        "set_session_clip",
        &[
            "trackId",
            "scene",
            "name",
            "color",
            "launchMode",
            "quantBeats",
            "legato",
            "loop",
            "velocityAmount",
            "followA",
            "followB",
            "chanceA",
            "chanceB",
            "followBeats",
            "jumpScene",
            "followBypass",
        ],
    ),
    (
        "session_slot_to_arrangement",
        &["trackId", "scene", "startBeat"],
    ),
    ("consolidate_clips", &["trackIds", "startBeat", "endBeat"]),
    ("move_clip", &["trackId", "clipIndex", "newStartBeat"]),
    (
        "trim_clip",
        &["trackId", "clipIndex", "newStartBeat", "newLengthBeats"],
    ),
];

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[
    ("get_theme_catalogue", &[]),
    ("validate_theme", &["theme"]),
    ("list_dsp_library", &[]),
    ("check_dsp", &["source"]),
    ("list_patch_blocks", &["kind"]),
    ("list_skills", &["kind"]),
    ("get_skill", &["id", "file"]),
    (
        "search_skills",
        &[
            "query",
            "kind",
            "tag",
            "deviceKind",
            "pluginId",
            "genre",
            "limit",
            "deviceFamily",
        ],
    ),
    ("list_device_kinds", &[]),
    ("list_midi_fx_kinds", &[]),
    ("list_devices", &["trackId"]),
    ("list_midi_fx", &["trackId"]),
    ("list_instrument_kinds", &[]),
    ("list_factory_presets", &[]),
    ("get_overview", &[]),
    ("get_transport", &[]),
    ("get_project_key", &[]),
    ("get_group_link", &["trackId"]),
    ("get_piano_fold", &["trackId"]),
    ("list_returns", &[]),
    ("get_send", &["trackId", "bus"]),
    ("get_clip_notes", &["trackId", "clipIndex"]),
    ("get_session_notes", &["trackId", "scene"]),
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
    pub(crate) fn requires_change_tool(&self) -> bool {
        matches!(
            self,
            Self::AddSessionMidiClip { .. }
                | Self::SetSessionSlotLength { .. }
                | Self::SetSessionClip(_)
                | Self::SessionSlotToArrangement { .. }
                | Self::ConsolidateClips { .. }
                | Self::SetProjectKey { .. }
                | Self::SetTimeSignature { .. }
                | Self::SetMetronome { .. }
                | Self::SetMasterVolume { .. }
                | Self::SetMasterPan { .. }
                | Self::SetTrackGroup { .. }
                | Self::SetPianoFold { .. }
                | Self::SetGroupLink { .. }
        )
    }

    pub(crate) fn new_track(&self) -> Option<(TrackKind, &'static str)> {
        Some(match self {
            Self::AddAudioTrack {} => (TrackKind::Audio, ""),
            Self::AddInstrumentTrack { .. } => {
                (TrackKind::Instrument, TrackKind::DEFAULT_INSTRUMENT_NAME)
            }
            Self::AddReturnTrack {} => (TrackKind::Return, "Return"),
            Self::AddGroupTrack {} => (TrackKind::Group, "Group"),
            _ => return None,
        })
    }

    pub fn command(self, ids: &[(u32, TrackId)]) -> Result<Command, ScriptError> {
        let track = |id| {
            ids.iter()
                .find(|(public_id, _)| *public_id == id)
                .map(|(_, track)| *track)
                .ok_or(ScriptError::Input("unknown trackId"))
        };
        Ok(match self {
            Self::AddAudioTrack {}
            | Self::AddInstrumentTrack { .. }
            | Self::AddReturnTrack {}
            | Self::AddGroupTrack {} => {
                return Err(ScriptError::Input(
                    "track creation requires a reserved identity",
                ));
            }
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
            Self::SetProjectKey { key } => Command::SetProjectKey { key },
            Self::SetTimeSignature {
                numerator,
                denominator,
            } => Command::SetTimeSignature {
                numerator,
                denominator,
            },
            Self::SetMetronome { enabled } => Command::SetMetronome { enabled },
            Self::SetMasterVolume { volume } => {
                if !(0.0..=1.0).contains(&volume) {
                    return Err(ScriptError::Input("volume must be between 0 and 1"));
                }
                Command::SetMasterVolume { volume }
            }
            Self::SetMasterPan { pan } => Command::SetMasterPan { pan },
            Self::SetTrackGroup { track_id, group_id } => Command::SetTrackGroup {
                track: track(track_id)?,
                group: match group_id {
                    -1 => None,
                    id => Some(track(
                        u32::try_from(id).map_err(|_| ScriptError::Input("invalid groupId"))?,
                    )?),
                },
            },
            Self::SetGroupLink { track_id, on } => Command::SetGroupLink {
                track: track(track_id)?,
                on,
            },
            Self::SetPianoFold { track_id, on } => Command::SetPianoFold {
                track: track(track_id)?,
                on,
            },
            Self::SetLoop {
                enabled,
                start_beat,
                end_beat,
            } => {
                let (start_beat, end_beat) = loop_range(start_beat, end_beat);
                Command::SetLoop {
                    enabled,
                    start_beat,
                    end_beat,
                }
            }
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
            Self::AddSessionMidiClip {
                track_id,
                scene,
                length_beats,
            } => Command::CreateSessionMidiClip {
                track: track(track_id)?,
                scene,
                length_beats: length_beats.max(0.25),
            },
            Self::SetSessionSlotLength {
                track_id,
                scene,
                length_beats,
            } => Command::SetSessionSlotLength {
                track: track(track_id)?,
                scene,
                length_beats: length_beats.max(0.25),
            },
            Self::SetSessionClip(edit) => Command::SetSessionSlot {
                track: track(edit.track_id)?,
                scene: edit.scene,
                settings: edit.settings()?,
            },
            Self::SessionSlotToArrangement {
                track_id,
                scene,
                start_beat,
            } => Command::SessionSlotToArrangement {
                track: track(track_id)?,
                scene: usize::try_from(scene).map_err(|_| ScriptError::Input("invalid scene"))?,
                start_beat: start_beat.max(0.),
            },
            Self::ConsolidateClips {
                track_ids,
                start_beat,
                end_beat,
            } => Command::ConsolidateMidiClips {
                tracks: track_ids.into_iter().map(track).collect::<Result<_, _>>()?,
                start_beat: start_beat.max(0.),
                end_beat,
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

fn project_key<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<ndms_project::ProjectKey>, D::Error> {
    let text = Option::<String>::deserialize(d)?;
    text.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            ndms_project::ProjectKey::parse(s)
                .ok_or_else(|| serde::de::Error::custom("invalid project key"))
        })
        .transpose()
}

fn default_slot_length() -> f64 {
    4.
}

pub(crate) fn loop_range(start: f64, end: f64) -> (f64, f64) {
    let start = start.max(0.);
    (start, end.max(start))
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
        articulation: i32,
    }

    Ok(Vec::<NoteInput>::deserialize(deserializer)?
        .into_iter()
        .map(|note| SessionNote {
            pitch: note.pitch,
            start: note.start,
            length: note.length,
            velocity: note.velocity.clamp(0., 1.),
            articulation: note.articulation.max(0) as u32,
        })
        .collect())
}
