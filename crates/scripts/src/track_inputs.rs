// SPDX-License-Identifier: AGPL-3.0-only
// Track input conventions adapted from Nota DAW Team and contributors (2026).

use ndms_session::{Command, MidiInputRouting, RecordInput, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(feature = "worker")]
use serde_json::json;

use crate::{ScriptError, project_view::ProjectView, wire::Edit};

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) enum RecordSource {
    Hardware,
    Master,
    Track(u32),
    Unknown,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct TrackInputs {
    first: u16,
    width: u8,
    source: RecordSource,
    midi_channels: Option<u16>,
    pub(crate) midi_route: crate::midi_routes::MidiRouteInput,
    monitor: bool,
    armed: bool,
}

impl TrackInputs {
    pub(crate) fn capture(node: &Value, track_at: impl FnOnce(usize) -> Option<u32>) -> Self {
        let (legacy_first, legacy_width) = match node["inputChannels"].as_u64() {
            Some(1) => (1, 1),
            Some(2) => (2, 1),
            _ => (1, 2),
        };
        let source = match node["recordInput"].as_i64() {
            Some(0) => RecordSource::Hardware,
            Some(-1) => RecordSource::Master,
            Some(index @ 2..) => usize::try_from(index - 2)
                .ok()
                .and_then(track_at)
                .map_or(RecordSource::Unknown, RecordSource::Track),
            None if node["recordInput"].is_null() => RecordSource::Hardware,
            _ => RecordSource::Unknown,
        };
        let midi_route =
            crate::midi_routes::MidiRouteInput::from(MidiInputRouting::from_track(node));
        let midi_channels = if node["type"] == 1 && node["instrument"]["kind"] != 19 {
            match midi_route {
                crate::midi_routes::MidiRouteInput::All(mask) if mask != 0 => Some(mask),
                _ => None,
            }
        } else {
            None
        };
        Self {
            first: node["inputFirst"]
                .as_u64()
                .and_then(|first| u16::try_from(first).ok())
                .unwrap_or(legacy_first),
            width: node["inputWidth"]
                .as_u64()
                .and_then(|width| u8::try_from(width).ok())
                .unwrap_or(legacy_width),
            source,
            midi_channels,
            midi_route,
            monitor: node["monitor"] == true,
            armed: node["armed"] == true,
        }
    }

    pub(crate) fn sidechain_source(&self) -> Option<u32> {
        match self.source {
            RecordSource::Track(id) if self.monitor || self.armed => Some(id),
            _ => None,
        }
    }

    pub(crate) fn remove_source(&mut self, id: u32) {
        if matches!(self.source, RecordSource::Track(source) if source == id) {
            self.source = RecordSource::Hardware;
            self.monitor = false;
        }
    }
}

pub(crate) enum InputChange {
    Source(RecordSource),
    Hardware { first: u16, width: u8 },
    Midi(u16),
    MonitorOff,
    Disarm,
}

impl InputChange {
    pub(crate) fn from_edit(edit: &Edit) -> Result<Option<(u32, Self)>, &'static str> {
        let (id, change) = match *edit {
            Edit::SetRecordInput { track_id, source } => {
                let source = match source {
                    -1 => RecordSource::Master,
                    0 => RecordSource::Hardware,
                    1.. => RecordSource::Track(
                        u32::try_from(source).map_err(|_| "invalid recording source")?,
                    ),
                    _ => return Err("invalid recording source"),
                };
                (track_id, Self::Source(source))
            }
            Edit::SetTrackInput {
                track_id,
                first,
                width,
            } => {
                if first == 0
                    || !matches!(width, 1 | 2)
                    || u32::from(first) + u32::from(width) > 65
                    || (width == 2 && first % 2 == 0)
                {
                    return Err("invalid one-based audio channel or aligned stereo pair");
                }
                (track_id, Self::Hardware { first, width })
            }
            Edit::SetInputChannels { track_id, channels } => {
                let (first, width) = match channels {
                    0 => (1, 2),
                    1 => (1, 1),
                    2 => (2, 1),
                    _ => return Err("audio channels must be 0, 1 or 2"),
                };
                (track_id, Self::Hardware { first, width })
            }
            Edit::SetTrackMidiInput {
                track_id,
                channel,
                inputs,
                ..
            } => {
                let channels = match channel.unwrap_or(0) {
                    0 => u16::MAX,
                    channel @ 1..=16 if inputs.is_none() => 1 << (channel - 1),
                    _ => {
                        return Err(
                            "MIDI input expects a channel from 0 to 16 or an empty inputs list",
                        );
                    }
                };
                (track_id, Self::Midi(channels))
            }
            Edit::SetTrackMonitor {
                track_id,
                on: false,
            } => (track_id, Self::MonitorOff),
            Edit::SetTrackArm {
                track_id,
                armed: false,
            } => (track_id, Self::Disarm),
            Edit::SetTrackMonitor { .. } | Edit::SetTrackArm { .. } => {
                return Err("enabling monitoring or arming requires the owner outside the script");
            }
            _ => return Ok(None),
        };
        Ok(Some((id, change)))
    }

    pub(crate) fn stage(
        &self,
        project: &mut ProjectView,
        id: u32,
        local_change: bool,
    ) -> Result<(), &'static str> {
        if !local_change {
            return Err("track input edits require a local change tool run");
        }
        if let Self::Source(RecordSource::Track(source)) = *self {
            if source == id {
                return Err("recording input cannot route to itself");
            }
            if !project.tracks.iter().any(|track| track.id == source) {
                return Err("unknown recording source trackId");
            }
        }
        let track = project
            .tracks
            .iter_mut()
            .find(|track| track.id == id)
            .ok_or("unknown trackId")?;
        let inputs = &mut track.inputs;
        match *self {
            Self::Source(source) => {
                if track.kind != "audio" || inputs.armed || inputs.monitor {
                    return Err(
                        "recording source changes require an unarmed, unmonitored audio track",
                    );
                }
                inputs.source = source;
            }
            Self::Hardware { first, width } => {
                if track.kind != "audio"
                    || !matches!(inputs.source, RecordSource::Hardware)
                    || inputs.armed
                    || inputs.monitor
                {
                    return Err(
                        "hardware input changes require an unarmed, unmonitored audio track already using hardware input",
                    );
                }
                inputs.first = first;
                inputs.width = width;
            }
            Self::Midi(channels) => {
                if track.kind != "instrument" || inputs.armed || inputs.midi_channels.is_none() {
                    return Err(
                        "MIDI channel edits require an unarmed instrument using All inputs",
                    );
                }
                inputs.midi_channels = Some(channels);
                inputs.midi_route = crate::midi_routes::MidiRouteInput::All(channels);
            }
            Self::MonitorOff if track.kind == "audio" => inputs.monitor = false,
            Self::Disarm if matches!(track.kind.as_str(), "audio" | "instrument") => {
                inputs.armed = false;
            }
            Self::MonitorOff | Self::Disarm => {
                return Err("track kind does not support this input edit");
            }
        }
        Ok(())
    }

    pub(crate) fn command(
        self,
        track: TrackId,
        resolve_source: impl FnOnce(u32) -> Result<TrackId, ScriptError>,
    ) -> Result<Command, ScriptError> {
        Ok(match self {
            Self::Source(source) => Command::SetTrackRecordInput {
                track,
                input: match source {
                    RecordSource::Hardware => RecordInput::SavedHardware,
                    RecordSource::Master => RecordInput::Master,
                    RecordSource::Track(id) => RecordInput::Track {
                        track: resolve_source(id)?,
                    },
                    RecordSource::Unknown => {
                        return Err(ScriptError::Input("invalid recording source"));
                    }
                },
            },
            Self::Hardware { first, width } => Command::SetTrackRecordInput {
                track,
                input: RecordInput::Hardware { first, width },
            },
            Self::Midi(channels) => Command::SetTrackMidiInput {
                track,
                input: MidiInputRouting::All(channels),
            },
            Self::MonitorOff => Command::SetInputMonitor {
                track,
                value: false,
            },
            Self::Disarm => Command::SetArmed {
                track,
                value: false,
            },
        })
    }
}

#[cfg(feature = "worker")]
pub(crate) fn query(
    project: &ProjectView,
    id: u32,
    operation: &str,
) -> Result<Value, &'static str> {
    let track = project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .ok_or("unknown trackId")?;
    let inputs = &track.inputs;
    let (first, width) = if track.kind == "audio" {
        (inputs.first, inputs.width)
    } else {
        (1, 2)
    };
    Ok(match operation {
        "get_track_input" => json!({"first":first,"width":width,"available":false}),
        "get_input_channels" => json!(match (first, width) {
            (1, 2) => 0,
            (1, 1) => 1,
            (2, 1) => 2,
            _ => -1,
        }),
        "get_track_monitor" => json!(inputs.monitor),
        "get_record_input" => match inputs.source {
            RecordSource::Hardware => json!(0),
            RecordSource::Master => json!(-1),
            RecordSource::Track(id) => json!(id),
            RecordSource::Unknown => return Err("unknown recording source"),
        },
        "get_track_midi_input" => {
            if track.kind != "instrument" {
                return Err("MIDI input requires an instrument track");
            }
            let channel = inputs.midi_channels.map(|mask| {
                if mask.is_power_of_two() {
                    mask.trailing_zeros() + 1
                } else {
                    0
                }
            });
            json!({"uid":null,"channel":channel,"connected":false,"inputs":[]})
        }
        _ => return Err("unknown track input query"),
    })
}

#[cfg(feature = "worker")]
pub(crate) fn describe(name: &str, tool: &mut Value) {
    let properties = &mut tool["inputSchema"]["properties"];
    let description = match name {
        "get_track_input" => {
            "Read the saved audio channel selection. Live availability is unavailable and reported as false."
        }
        "get_track_midi_input" => {
            "Read the saved All inputs channel. Port-specific routes are withheld and reported with a null channel. Live connection status is reported as false."
        }
        "get_track_monitor" => "Read the saved track input-monitor flag.",
        "set_record_input" => {
            properties["source"]["minimum"] = json!(-1);
            properties["source"]["maximum"] = json!(u32::MAX);
            properties["source"]["description"] = json!(
                "-1 selects master, 0 selects saved hardware channels, and a positive ID selects another track."
            );
            "Change the saved recording source on an unarmed, unmonitored audio track. Local tool runs only."
        }
        "set_track_input" => {
            "Change the saved audio channel selection on an unarmed, unmonitored audio track already using hardware input. Local tool runs only."
        }
        "set_input_channels" => {
            "Change the saved first-pair channel selection on an unarmed, unmonitored audio track already using hardware input. Local tool runs only."
        }
        "set_track_midi_input" => {
            properties["uid"] = json!({"type":"null"});
            properties["inputs"] = json!({"type":["array","null"],"maxItems":0});
            properties["channel"]["minimum"] = json!(0);
            properties["channel"]["maximum"] = json!(16);
            "Change the saved channel on an unarmed instrument already using All inputs. Local tool runs only."
        }
        "set_track_monitor" => {
            properties["on"]["const"] = json!(false);
            "Turn off the saved audio input-monitor flag. Local tool runs only."
        }
        "set_track_arm" => {
            properties["armed"]["const"] = json!(false);
            "Turn off the saved audio or instrument track arming flag. Local tool runs only."
        }
        _ => return,
    };
    tool["description"] = json!(description);
}
