// SPDX-License-Identifier: AGPL-3.0-only
// Track and transport tool conventions adapted from Nota DAW Team and contributors (2026).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(feature = "worker")]
use ndms_session::TrackKind;

#[cfg(feature = "worker")]
use crate::wire::{Edit, loop_range};

const RETURN_BUSES: usize = 4;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectView {
    pub tracks: Vec<Track>,
    pub transport: Transport,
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
            mute_before_solo: track["muteBeforeSolo"].as_bool().unwrap_or(false),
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

impl Default for Transport {
    fn default() -> Self {
        Self::new(&Value::Null)
    }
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

#[cfg(feature = "worker")]
impl ProjectView {
    pub(crate) fn return_count(&self) -> usize {
        self.tracks
            .iter()
            .filter(|track| track.kind == "return")
            .count()
    }

    pub(crate) fn has_return_slot(&self) -> bool {
        self.return_count() < RETURN_BUSES
    }

    pub(crate) fn add_track(&mut self, id: u32, kind: TrackKind, name: &str) {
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
            Edit::SetTempo { bpm } => {
                self.transport.bpm = bpm;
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
