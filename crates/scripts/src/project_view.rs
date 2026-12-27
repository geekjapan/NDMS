// SPDX-License-Identifier: AGPL-3.0-only
// Track and transport tool conventions adapted from Nota DAW Team and contributors (2026).

use ndms_session::ProjectSession;
use serde::{Deserialize, Serialize};

use crate::{ScriptError, ScriptTransport};
use serde_json::Value;

#[cfg(feature = "worker")]
use ndms_session::{BuiltinDeviceEdit, DeviceKind, TrackKind};

#[cfg(feature = "worker")]
use crate::wire::{Edit, loop_range};

const RETURN_BUSES: usize = 4;
pub(crate) const MAX_DEVICES: usize = 1024;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectView {
    pub tracks: Vec<Track>,
    pub transport: Transport,
    pub tempo_automated: bool,
    pub key: Option<ndms_project::ProjectKey>,
    pub master_devices: DeviceChain,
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
    mute_before_solo: bool,
    #[serde(rename = "type")]
    kind: String,
    pub group_id: i64,
    pub piano_fold: bool,
    pub edit_link: bool,
    instrument_kind: i32,
    instrument_off: bool,
    editable_instrument: bool,
    midi_effects: DeviceChain,
    audio_devices: DeviceChain,
    return_index: Option<usize>,
    pub sends: [f64; RETURN_BUSES],
}

impl Track {
    pub(crate) fn new(id: u32, track: &Value) -> Self {
        let instrument = (track["type"].as_u64() == Some(1)).then(|| &track["instrument"]);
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
            mute_before_solo: track["muteBeforeSolo"].as_bool().unwrap_or(false),
            kind: match track["type"].as_u64() {
                Some(0) => "audio",
                Some(1) => "instrument",
                Some(2) => "return",
                Some(3) => "group",
                _ => "unknown",
            }
            .into(),
            group_id: -1,
            piano_fold: track["pianoFold"] == true,
            edit_link: track["type"] == 3 && track["editLink"] == true,
            instrument_kind: instrument
                .and_then(|instrument| instrument["kind"].as_i64())
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(-1),
            instrument_off: instrument
                .and_then(|instrument| instrument["bypassed"].as_bool())
                .unwrap_or(false),
            editable_instrument: instrument.is_some_and(|node| {
                node["pluginId"].is_null()
                    && (node.is_object() || node.is_null())
                    && node["kind"]
                        .as_i64()
                        .map_or(node["kind"].is_null(), |kind| {
                            u32::try_from(kind)
                                .is_ok_and(ndms_session::DeviceKind::supports_builtin_instrument)
                        })
            }),
            midi_effects: DeviceChain::default(),
            audio_devices: DeviceChain::default(),
            return_index: track["returnIndex"]
                .as_u64()
                .and_then(|value| usize::try_from(value).ok()),
            sends: std::array::from_fn(|bus| track["sends"][bus].as_f64().unwrap_or(0.)),
        }
    }

    pub(crate) fn capture_devices(&mut self, track: &Value, budget: &mut usize) {
        self.midi_effects = DeviceChain::capture(&track["midiEffects"], "kind", budget);
        self.audio_devices = DeviceChain::capture(&track["devices"], "builtinKind", budget);
    }
}

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct DeviceChain(Option<Vec<Device>>);

impl Default for DeviceChain {
    fn default() -> Self {
        Self(Some(Vec::new()))
    }
}

impl DeviceChain {
    pub(crate) fn capture(chain: &Value, kind_field: &str, budget: &mut usize) -> Self {
        let devices = chain.as_array().map_or(&[][..], Vec::as_slice);
        let Some(remaining) = budget.checked_sub(devices.len()) else {
            return Self(None);
        };
        *budget = remaining;
        Self(Some(
            devices
                .iter()
                .map(|device| Device {
                    kind: device[kind_field]
                        .as_i64()
                        .and_then(|value| i32::try_from(value).ok())
                        .unwrap_or(-1),
                    hosted: !device["pluginId"].is_null(),
                    name: device["name"]
                        .as_str()
                        .filter(|name| !name.is_empty())
                        .map(|name| name.chars().take(256).collect()),
                    bypassed: device["bypassed"].as_bool().unwrap_or(false),
                })
                .collect(),
        ))
    }

    #[cfg(feature = "worker")]
    fn list(&self, midi: bool) -> Result<Vec<Value>, &'static str> {
        let (family, kind_field) = if midi {
            (DeviceKind::Midi, "kind")
        } else {
            (DeviceKind::Audio, "builtinKind")
        };
        let devices = self
            .0
            .as_deref()
            .ok_or("device list exceeds the script snapshot limit")?;
        Ok(devices
            .iter()
            .enumerate()
            .map(|(index, device)| {
                let name = device
                    .name
                    .as_deref()
                    .or_else(|| ndms_mcp::builtin_device_name(family, device.kind))
                    .unwrap_or_default();
                let mut item = serde_json::json!({
                    "index": index, "name": name, "bypassed": device.bypassed,
                });
                item[kind_field] = device.kind.into();
                item
            })
            .collect())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Device {
    kind: i32,
    hosted: bool,
    name: Option<String>,
    bypassed: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Transport {
    pub bpm: f64,
    pub playing: bool,
    pub position_beats: f64,
    loop_enabled: bool,
    loop_start: f64,
    loop_end: f64,
    loop_record_replace: bool,
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            bpm: 120.,
            playing: false,
            position_beats: 0.,
            loop_enabled: false,
            loop_start: 0.,
            loop_end: 0.,
            loop_record_replace: false,
        }
    }
}

impl Transport {
    pub(crate) fn capture(
        session: &ProjectSession,
        live: ScriptTransport,
    ) -> Result<Self, ScriptError> {
        if !live.position_beats.is_finite() || live.position_beats < 0. {
            return Err(ScriptError::Input("invalid script playhead position"));
        }
        let stored = &session.document().manifest()["transport"];
        let tempo = session
            .playback_tempo()
            .map_err(|_| ScriptError::Input("project tempo map is invalid"))?;
        Ok(Self {
            bpm: tempo.bpm_at(live.position_beats),
            playing: live.playing,
            position_beats: live.position_beats,
            loop_enabled: stored["loopOn"].as_bool().unwrap_or(false),
            loop_start: stored["loopStart"].as_f64().unwrap_or(0.),
            loop_end: stored["loopEnd"].as_f64().unwrap_or(0.),
            loop_record_replace: live.loop_record_replace,
        })
    }
}

#[cfg(feature = "worker")]
impl ProjectView {
    pub(crate) fn list_devices(
        &self,
        track_id: u32,
        midi: bool,
    ) -> Result<Vec<Value>, &'static str> {
        if track_id == 0 {
            return if midi {
                Ok(Vec::new())
            } else {
                self.master_devices.list(false)
            };
        }
        let track = self
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .ok_or("unknown trackId")?;
        if midi {
            track.midi_effects.list(true)
        } else {
            track.audio_devices.list(false)
        }
    }

    pub(crate) fn stage_device_edit(
        &mut self,
        track_id: u32,
        action: BuiltinDeviceEdit,
    ) -> Result<Value, &'static str> {
        if track_id == 0 {
            return Err("master device edits are unavailable");
        }
        if matches!(action, BuiltinDeviceEdit::Append { .. }) {
            let count = self
                .tracks
                .iter()
                .flat_map(|track| [&track.audio_devices, &track.midi_effects])
                .chain([&self.master_devices])
                .filter_map(|chain| chain.0.as_ref())
                .map(Vec::len)
                .sum::<usize>();
            if count >= MAX_DEVICES {
                return Err("device list exceeds the script snapshot limit");
            }
        }
        let track = self
            .tracks
            .iter_mut()
            .find(|track| track.id == track_id)
            .ok_or("unknown trackId")?;
        let chain = action.chain();
        if chain != DeviceKind::Audio && track.kind != "instrument" {
            return Err("MIDI effects and instruments require an instrument track");
        }
        let devices = match chain {
            DeviceKind::Audio => &mut track.audio_devices,
            DeviceKind::Midi => &mut track.midi_effects,
            DeviceKind::Instrument => {
                if let BuiltinDeviceEdit::SetBypass { bypassed, .. } = action
                    && track.editable_instrument
                {
                    track.instrument_off = bypassed;
                    return Ok(Value::Null);
                }
                return Err("device is not a supported built-in");
            }
        };
        let devices = devices
            .0
            .as_mut()
            .ok_or("device list exceeds the script snapshot limit")?;
        if let BuiltinDeviceEdit::Append { kind, .. } = action {
            if !chain.supports_builtin_effect(kind) {
                return Err("effect kind is unavailable");
            }
            let index = devices.len();
            devices.push(Device {
                kind,
                hosted: false,
                name: None,
                bypassed: false,
            });
            return Ok(index.into());
        }
        let index = action.index().expect("non-append edit has a target");
        let device = devices.get_mut(index).ok_or("unknown device index")?;
        if device.hosted || !chain.supports_builtin_effect(device.kind) {
            return Err("device is not a supported built-in");
        }
        match action {
            BuiltinDeviceEdit::Append { .. } => unreachable!(),
            BuiltinDeviceEdit::Remove { .. } => {
                devices.remove(index);
            }
            BuiltinDeviceEdit::MoveAudio { to, .. } => {
                if to >= devices.len() {
                    return Err("device destination is out of bounds");
                }
                let device = devices.remove(index);
                devices.insert(to, device);
            }
            BuiltinDeviceEdit::SetBypass { bypassed, .. } => device.bypassed = bypassed,
        }
        Ok(Value::Null)
    }

    pub(crate) fn return_count(&self) -> usize {
        self.tracks
            .iter()
            .filter(|track| track.kind == "return")
            .count()
    }

    pub(crate) fn has_return_slot(&self) -> bool {
        self.return_count() < RETURN_BUSES
    }

    pub(crate) fn add_track(
        &mut self,
        id: u32,
        kind: TrackKind,
        name: &str,
        instrument: Option<u32>,
    ) {
        let (kind, return_index) = match kind {
            TrackKind::Audio => (0, None),
            TrackKind::Instrument => (1, None),
            TrackKind::Return => (2, Some(self.return_count())),
            TrackKind::Group => (3, None),
        };
        self.tracks.push(Track::new(
            id,
            &serde_json::json!({
                "name": name,
                "type": kind,
                "returnIndex": return_index,
                "instrument": instrument.map(|kind| serde_json::json!({"kind":kind})),
            }),
        ));
    }

    pub(crate) fn send(&self, track_id: u32, bus: i32) -> f64 {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return 0.;
        };
        usize::try_from(bus)
            .ok()
            .and_then(|bus| track.sends.get(bus))
            .copied()
            .unwrap_or(0.)
    }

    pub(crate) fn stage(&mut self, edit: &Edit) {
        let track_id = match *edit {
            Edit::SetProjectKey { key } => {
                self.key = key;
                return;
            }
            Edit::SetTempo { bpm } => {
                self.transport.bpm = bpm;
                self.tempo_automated = false;
                return;
            }
            Edit::SetLoop {
                enabled,
                start_beat,
                end_beat,
            } => {
                let (start, end) = loop_range(start_beat, end_beat);
                self.transport.loop_enabled = enabled;
                self.transport.loop_start = start;
                self.transport.loop_end = end;
                return;
            }
            Edit::RenameTrack { track_id, .. }
            | Edit::SetTrackGroup { track_id, .. }
            | Edit::SetPianoFold { track_id, .. }
            | Edit::SetGroupLink { track_id, .. }
            | Edit::SetTrackColor { track_id, .. }
            | Edit::SetTrackVolume { track_id, .. }
            | Edit::SetTrackPan { track_id, .. }
            | Edit::SetTrackMute { track_id, .. }
            | Edit::SetTrackSolo { track_id, .. }
            | Edit::SetSend { track_id, .. } => track_id,
            _ => return,
        };
        let Some(track) = self.tracks.iter_mut().find(|track| track.id == track_id) else {
            return;
        };
        match *edit {
            Edit::RenameTrack { ref name, .. } => track.name.clone_from(name),
            Edit::SetTrackGroup { group_id, .. } => track.group_id = group_id,
            Edit::SetPianoFold { on, .. } => track.piano_fold = on,
            Edit::SetGroupLink { on, .. } => track.edit_link = on,
            Edit::SetTrackColor { color_index, .. } => track.color_index = color_index,
            Edit::SetTrackVolume { volume, .. } => track.volume = volume,
            Edit::SetTrackPan { pan, .. } => track.pan = pan,
            Edit::SetTrackMute { mute, .. } if mute || !track.soloed => {
                track.muted = mute;
                track.soloed = false;
                track.mute_before_solo = false;
            }
            Edit::SetTrackSolo { solo, .. } if track.soloed != solo => {
                if solo {
                    track.mute_before_solo = track.muted;
                    track.muted = false;
                } else {
                    track.muted |= track.mute_before_solo;
                    track.mute_before_solo = false;
                }
                track.soloed = solo;
            }
            Edit::SetSend {
                return_bus, level, ..
            } => {
                if let Some(send) = track.sends.get_mut(usize::from(return_bus)) {
                    *send = level.clamp(0., 1.);
                }
            }
            _ => {}
        }
    }
}
