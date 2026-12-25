// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Snapshot names and row formats follow Nota RemoteHub.State.cs at ea4778c2.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ndms_session::{ProjectSession, TrackId};
use ndms_transport::{PlaybackState, Transport};
use serde_json::{Value, json};

use crate::{Access, Core};

const MAX_TRACKS: usize = 128;
const MAX_SCENES: usize = 128;

#[derive(Default)]
pub(crate) struct Catalog {
    tracks: Vec<Track>,
    pub(crate) scenes: usize,
}

#[derive(Clone)]
struct Track {
    id: TrackId,
    kind: &'static str,
    row: Value,
    mixer: Value,
    slots: Value,
}

impl Catalog {
    pub(crate) fn from_session(session: &ProjectSession) -> Self {
        let manifest = session.document().manifest();
        let scenes = manifest["sceneCount"]
            .as_u64()
            .unwrap_or(8)
            .min(MAX_SCENES as u64) as usize;
        let tracks = manifest["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_TRACKS)
            .enumerate()
            .filter_map(|(index, source)| {
                let id = session.track_id(index)?;
                let kind = match source["type"].as_i64().unwrap_or(0) {
                    1 if source["instrument"]["kind"].as_str() == Some("drumRack") => "drum",
                    1 => "inst",
                    2 => "return",
                    3 => "group",
                    _ => "audio",
                };
                let group = source["groupId"]
                    .as_u64()
                    .and_then(|group| usize::try_from(group).ok())
                    .and_then(|group| session.track_id(group));
                let name = text(&source["name"], &format!("Track {}", index + 1));
                let device = text(
                    &source["instrument"]["name"],
                    match kind {
                        "drum" => "Drum rack",
                        "inst" => "Instrument",
                        "group" => "Group",
                        "return" => "Return",
                        _ => "Audio",
                    },
                );
                let pads = if kind == "drum" {
                    json!(
                        (36..52)
                            .map(|pitch| (pitch, pitch.to_string()))
                            .collect::<Vec<_>>()
                    )
                } else {
                    Value::Null
                };
                let row = json!({"id":id,"name":name,"kind":kind,"color":"#5470A2","dev":device,
                    "grp":group.map_or(json!(0), |group| json!(group)),"pads":pads});
                let mut slots = vec![(0, 0.0, 0.0); scenes];
                for slot in source["sessionSlots"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(MAX_SCENES)
                {
                    let index = slot["scene"].as_u64().unwrap_or(u64::MAX) as usize;
                    let length = slot["midiClip"]["lengthBeats"]
                        .as_f64()
                        .or_else(|| slot["audioClip"]["lengthBeats"].as_f64())
                        .or_else(|| slot["lengthBeats"].as_f64())
                        .unwrap_or(0.0);
                    if index < scenes && length > 0.0 {
                        slots[index] = (1, length, 0.0);
                    }
                }
                let slots = if kind == "group" {
                    json!({"id":id,"k":[],"c":[]})
                } else {
                    json!({"id":id,"c":slots})
                };
                Some(Track {
                    id,
                    kind,
                    row,
                    mixer: mixer(id, source),
                    slots,
                })
            })
            .collect();
        Self { tracks, scenes }
    }

    pub(crate) fn refresh_mixer(&mut self, session: &ProjectSession) {
        let manifest = session.document().manifest();
        for track in &mut self.tracks {
            if let Some(index) = session.track_index(track.id) {
                track.mixer = mixer(track.id, &manifest["tracks"][index]);
            }
        }
    }

    pub(crate) fn playable(&self, id: TrackId) -> bool {
        self.tracks
            .iter()
            .any(|track| track.id == id && Self::plays(track))
    }

    pub(crate) fn choose_track(
        &self,
        current: Option<TrackId>,
        follow: Option<TrackId>,
    ) -> Option<TrackId> {
        follow
            .filter(|&id| self.playable(id))
            .or_else(|| current.filter(|&id| self.playable(id)))
            .or_else(|| {
                self.tracks
                    .iter()
                    .find(|track| matches!(track.kind, "inst" | "drum"))
                    .map(|track| track.id)
            })
            .or_else(|| {
                self.tracks
                    .iter()
                    .find(|track| Self::plays(track))
                    .map(|track| track.id)
            })
    }

    fn plays(track: &Track) -> bool {
        matches!(track.kind, "inst" | "drum" | "audio")
    }

    pub(crate) fn step_track(&self, track: Option<TrackId>, direction: i32) -> Option<TrackId> {
        let tracks: Vec<_> = self
            .tracks
            .iter()
            .filter(|track| Self::plays(track))
            .collect();
        let current = tracks.iter().position(|entry| Some(entry.id) == track)?;
        tracks
            .get(current.saturating_add_signed(direction.signum() as isize))
            .map(|entry| entry.id)
            .or(track)
    }
}

fn mixer(id: TrackId, source: &Value) -> Value {
    let bit = |key| u8::from(source[key].as_bool().unwrap_or(false));
    json!([
        id,
        source["volume"].as_f64().unwrap_or(1.0),
        source["pan"].as_f64().unwrap_or(0.0),
        bit("mute"),
        bit("solo"),
        bit("armed"),
        0,
        0,
        "",
        0
    ])
}

fn text(value: &Value, fallback: &str) -> String {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .chars()
        .take(80)
        .collect()
}

pub(crate) fn push(core: &Core, session: &ProjectSession, transport: &Transport, host: &str) {
    let stamp = session.stamp();
    let manifest = session.document().manifest();
    let tracks: Vec<_> = core.catalog.tracks.iter().map(|track| &track.row).collect();
    let mixer_rows: Vec<_> = core
        .catalog
        .tracks
        .iter()
        .map(|track| &track.mixer)
        .collect();
    let slots: Vec<_> = core
        .catalog
        .tracks
        .iter()
        .filter(|track| track.kind != "return")
        .map(|track| &track.slots)
        .collect();
    let sections: Vec<_> = manifest["sections"]
        .as_array()
        .into_iter()
        .flatten()
        .take(MAX_SCENES)
        .filter_map(|section| Some((text(&section["name"], ""), section["start"].as_f64()?)))
        .collect();
    let (loop_start, loop_end) = core
        .flags
        .range
        .as_ref()
        .map_or((0.0, 16.0), |range| (range.start, range.end));
    let playhead = transport.position_beats();
    let playing = matches!(transport.state(), PlaybackState::Playing { .. });
    let recording = transport.state() == (PlaybackState::Playing { recording: true });
    let tp = json!({"t":"tp","play":playing,"rec":recording,"loop":core.flags.loop_on,"met":core.flags.metronome,
        "pos":(playhead * 1000.0).round() / 1000.0, "bpm":(transport.tempo().bpm_at(playhead) * 100.0).round() / 100.0,
        "ls":loop_start,"le":loop_end,"can":session.can_undo()});
    let mix = json!({"t":"mix","ch":mixer_rows,"m":[manifest["transport"]["masterVolume"].as_f64().unwrap_or(1.0),0,0,"",0]});
    let ses = json!({"t":"ses","n":core.catalog.scenes,"tr":slots,"q":[],"sel":null});
    let mut who: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for peer in core.connections.values() {
        if let Some(device) = peer
            .device
            .as_deref()
            .and_then(|id| core.pairing.device(id))
            && let Some(track) = peer.selection.track
        {
            who.entry(json!(track).to_string())
                .or_default()
                .push(&device.name);
        }
    }
    let who = json!({"t":"who","p":who});
    for peer in core.connections.values() {
        let Some(device) = peer
            .device
            .as_deref()
            .and_then(|id| core.pairing.device(id))
        else {
            continue;
        };
        let track = peer.selection.track;
        let lit: BTreeSet<_> = core
            .connections
            .values()
            .flat_map(|connection| connection.held.iter())
            .filter_map(|(&pitch, held)| (Some(held.track) == track).then_some(pitch))
            .collect();
        let project = json!({"t":"proj","host":host,"dark":true,"tracks":tracks,"key":null,
            "scenes":core.catalog.scenes,"sections":sections,"you":track.map_or(json!(0), |track| json!(track)),
            "follow":peer.selection.follow,"g":stamp.generation,"rev":stamp.revision,
            "access":if device.access == Access::Control { "control" } else { "play" }});
        let mut packets = vec![
            project,
            tp.clone(),
            mix.clone(),
            who.clone(),
            json!({"t":"lit","id":track,"n":lit}),
        ];
        if !core.extras.iter().any(|extra| extra["t"] == "ses") {
            packets.push(ses.clone());
        }
        packets.extend(
            core.extras
                .iter()
                .filter(|extra| {
                    core.controls.stamp.is_none()
                        || !matches!(extra["t"].as_str(), Some("mac" | "xy"))
                })
                .cloned(),
        );
        if core.controls.stamp == Some(stamp) {
            match peer.selection.screen.as_str() {
                "Macros" => packets.push(peer.control_cursor.macros(
                    &core.controls,
                    track,
                    peer.selection.macro_pages != 0,
                )),
                "XY" => packets.push(crate::controls::xy(&core.controls, track)),
                _ => {}
            }
        }
        peer.snapshot.send_if_modified(|snapshot| {
            if **snapshot == packets {
                return false;
            }
            *snapshot = Arc::new(packets);
            true
        });
    }
}
