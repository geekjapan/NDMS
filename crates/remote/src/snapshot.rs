// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Snapshot names and row formats follow Nota RemoteHub.State.cs at ea4778c2.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ndms_session::{
    DeviceKind, ProjectSession, Stamp, TrackId, rack_layout::instrument_supports_mpe,
};
use ndms_transport::{PlaybackState, Transport};
use serde_json::{Value, json};

use crate::{Access, Core, Fader, protocol::ClientSettings};

#[derive(Default, PartialEq)]
pub(crate) struct Wire {
    pub(crate) packets: Vec<Value>,
    pub(crate) clips: Option<crate::previews::Previews>,
    pub(crate) macro_frame: Option<crate::controls::MacroFrame>,
}

impl Wire {
    pub(crate) fn changed_packets<'a>(&'a self, sent: &'a Self) -> impl Iterator<Item = &'a Value> {
        let project = self.packets.first().unwrap_or(&Value::Null);
        let last_project = sent.packets.first().unwrap_or(&Value::Null);
        let generation_changed = project["g"] != last_project["g"];
        // Project updates can invalidate controls or acknowledge a pending selection.
        let refresh_controls = project != last_project;
        let ordinary_changed = self.packets != sent.packets;
        self.packets.iter().filter(move |packet| {
            if generation_changed
                || (refresh_controls && matches!(packet["t"].as_str(), Some("xy" | "art")))
            {
                return true;
            }
            let same_type = |candidate: &&Value| candidate["t"] == packet["t"];
            ordinary_changed
                && !self
                    .packets
                    .iter()
                    .filter(same_type)
                    .eq(sent.packets.iter().filter(same_type))
        })
    }
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) stamp: Option<Stamp>,
    tracks: Vec<Track>,
    pub(crate) scenes: usize,
}

#[derive(Clone)]
struct Track {
    engine_index: usize,
    id: TrackId,
    kind: &'static str,
    row: Value,
    mixer: Value,
    display_level: f64,
    slots: Value,
    group_complete: bool,
}

impl Catalog {
    pub(crate) fn from_session(session: &ProjectSession) -> Self {
        let manifest = session.document().manifest();
        let scenes = session.session_scene_count().unwrap_or_default();
        let sources = manifest["tracks"].as_array().map_or(&[][..], Vec::as_slice);
        let mut groups = group_members(session, sources);
        let tracks = display_order(sources)
            .into_iter()
            .filter_map(|index| {
                let source = &sources[index];
                let id = session.track_id(index)?;
                let kind = match source["type"].as_i64().unwrap_or(0) {
                    1 if matches!(source["instrument"]["kind"].as_i64(), Some(4 | 12)) => "drum",
                    1 => "inst",
                    2 => "return",
                    3 => "group",
                    _ => "audio",
                };
                let group = parent_group(sources, source).and_then(|i| session.track_id(i));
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
                let pads = drum_pads(session, id, &source["instrument"], kind);
                let mut row = json!({"id":id,"name":name,"kind":kind,"color":"#5470A2","dev":device,
                    "grp":group.map_or(json!(0), |group| json!(group)),"pads":pads});
                if kind == "inst" && instrument_supports_mpe(session.document(), index) {
                    row["mpe"] = json!(true);
                }
                let mut slots = vec![(0, 0.0, 0.0); scenes];
                for slot in source["sessionSlots"].as_array().into_iter().flatten() {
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
                let (members, group_complete) = groups.remove(&index).unwrap_or_default();
                let slots = if kind == "group" {
                    let mut row = json!({"id":id,"k":members,"c":[]});
                    if !group_complete {
                        row["partial"] = json!(true);
                    }
                    row
                } else {
                    json!({"id":id,"c":slots})
                };
                Some(Track {
                    engine_index: index,
                    id,
                    kind,
                    row,
                    mixer: mixer(id, source),
                    display_level: 0.0,
                    slots,
                    group_complete,
                })
            })
            .collect();
        Self {
            stamp: Some(session.stamp()),
            tracks,
            scenes,
        }
    }

    pub(crate) fn refresh_mixer(&mut self, session: &ProjectSession) {
        let manifest = session.document().manifest();
        for track in &mut self.tracks {
            if let Some(index) = session.track_index(track.id) {
                track.mixer = mixer(track.id, &manifest["tracks"][index]);
            }
        }
    }

    fn refresh_display_levels(&mut self, meters: Option<&Meters>, stamp: Stamp) {
        let meters = meters.filter(|meters| meters.stamp == stamp && self.stamp == Some(stamp));
        for track in &mut self.tracks {
            let Some(pair) = meters.and_then(|meters| meters.tracks.get(track.engine_index)) else {
                track.display_level = 0.0;
                continue;
            };
            let peak = pair
                .iter()
                .copied()
                .filter(|peak| peak.is_finite())
                .fold(0.0, f32::max);
            let level = if peak > 0.001 {
                ((20.0 * f64::from(peak).log10() + 60.0) / 60.0).clamp(0.0, 1.0)
            } else {
                0.0
            };
            track.display_level = level.max(track.display_level * 0.85 + level * 0.15);
        }
    }

    pub(crate) fn track_level(&self, stamp: Stamp, track: Option<TrackId>) -> f64 {
        if self.stamp != Some(stamp) {
            return 0.0;
        }
        self.tracks
            .iter()
            .find(|entry| Some(entry.id) == track)
            .map_or(0.0, |entry| entry.display_level)
    }

    pub(crate) fn articulation_tracks(&self) -> impl Iterator<Item = (TrackId, &Value)> {
        self.tracks
            .iter()
            .filter(|track| matches!(track.kind, "inst" | "drum"))
            .map(|track| (track.id, &track.row["name"]))
    }

    pub(crate) fn playable(&self, id: TrackId) -> bool {
        self.tracks
            .iter()
            .any(|track| track.id == id && Self::plays(track))
    }

    pub(crate) fn session_target(&self, id: TrackId) -> bool {
        self.tracks.iter().any(|track| {
            track.id == id
                && (Self::plays(track)
                    || (track.group_complete
                        && track.slots["k"]
                            .as_array()
                            .is_some_and(|ids| !ids.is_empty())))
        })
    }

    /// Keep the phone on a real track, as Nota's RemoteHub.State.cs 309-337. A new phone starts on
    /// the desktop's instrument, and a deleted track hands over to its neighbour.
    pub(crate) fn choose_track(
        &self,
        wanted: &mut ClientSettings,
        desktop: Option<TrackId>,
    ) -> Option<TrackId> {
        let find = |id: Option<TrackId>, test: &dyn Fn(&Track) -> bool| {
            self.tracks
                .iter()
                .position(|track| Some(track.id) == id && test(track))
        };
        let notes = |track: &Track| matches!(track.kind, "inst" | "drum");
        // Nota follows its own selection to tracks that play, and keeps a return that the
        // controller led to.
        let macros = wanted.screen == "Macros";
        let followed = desktop.filter(|_| wanted.follow);
        let place = find(followed, &|track| {
            Self::plays(track) || (macros && track.kind != "return")
        })
        .or_else(|| find(wanted.track, &|track| macros || Self::plays(track)))
        .or_else(|| {
            // Zero is a phone that has not played yet.
            if wanted.track.is_some_and(|id| u64::from(id) > 0) {
                (wanted.place..self.tracks.len())
                    .find(|&place| Self::plays(&self.tracks[place]))
                    .or_else(|| self.tracks.iter().rposition(Self::plays))
            } else {
                find(desktop, &notes)
                    .or_else(|| self.tracks.iter().position(notes))
                    .or_else(|| self.tracks.iter().position(Self::plays))
            }
        })?;
        wanted.place = place;
        Some(self.tracks[place].id)
    }

    fn plays(track: &Track) -> bool {
        matches!(track.kind, "inst" | "drum" | "audio")
    }

    pub(crate) fn macro_track(&self, id: TrackId) -> bool {
        self.tracks.iter().any(|row| row.id == id)
    }

    pub(crate) fn step_track(&self, track: TrackId, direction: i32) -> Option<TrackId> {
        if direction == 0 {
            return None;
        }
        let current = self
            .tracks
            .iter()
            .position(|row| row.id == track && row.kind != "return")?;
        let next = current.checked_add_signed(direction.signum() as isize)?;
        self.tracks
            .get(next)
            .filter(|row| row.kind != "return")
            .map(|row| row.id)
    }
}

fn parent_group(tracks: &[Value], row: &Value) -> Option<usize> {
    let parent = usize::try_from(row["groupId"].as_u64()?).ok()?;
    (tracks.get(parent)?["type"] == 3).then_some(parent)
}

// RemoteHub.State.DisplayOrder: roots first, then any unreachable cycles, then returns.
fn display_order(tracks: &[Value]) -> Vec<usize> {
    let mut children = vec![Vec::new(); tracks.len()];
    let mut roots = Vec::new();
    let mut returns = Vec::new();
    for (index, row) in tracks.iter().enumerate() {
        if row["type"] == 2 {
            returns.push(index);
        } else if let Some(parent) = parent_group(tracks, row) {
            children[parent].push(index);
        } else {
            roots.push(index);
        }
    }
    let mut order = Vec::with_capacity(tracks.len());
    let mut seen = vec![false; tracks.len()];
    let mut stack = Vec::new();
    for start in roots.into_iter().chain(0..tracks.len()) {
        stack.push(start);
        while let Some(index) = stack.pop() {
            if seen[index] || tracks[index]["type"] == 2 {
                continue;
            }
            seen[index] = true;
            order.push(index);
            stack.extend(children[index].iter().rev().copied());
        }
    }
    order.extend(returns);
    order
}

fn group_members(
    session: &ProjectSession,
    tracks: &[Value],
) -> BTreeMap<usize, (Vec<TrackId>, bool)> {
    let mut groups: BTreeMap<_, _> = tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track["type"] == 3)
        .map(|(index, _)| (index, (Vec::new(), true)))
        .collect();
    if groups.is_empty() {
        return groups;
    }
    for (index, track) in tracks.iter().enumerate() {
        if matches!(track["type"].as_i64(), Some(2 | 3)) {
            continue;
        }
        let id = session.track_id(index);
        let mut child = track;
        for _ in 0..tracks.len() {
            let Some(parent) = parent_group(tracks, child) else {
                break;
            };
            if let Some((members, complete)) = groups.get_mut(&parent) {
                if let Some(id) = id {
                    if members.last() == Some(&id) {
                        break;
                    }
                    members.push(id);
                } else {
                    *complete = false;
                }
            }
            child = &tracks[parent];
        }
    }
    groups
}

fn drum_pads(session: &ProjectSession, track: TrackId, instrument: &Value, kind: &str) -> Value {
    if kind != "drum" {
        return Value::Null;
    }
    if instrument["kind"] == 12 {
        // RhythmModel.MidiNotes and VoiceNames at the pinned Nota revision.
        return json!([
            (36, "Kick"),
            (38, "Snare"),
            (39, "Clap"),
            (37, "Rim"),
            (42, "Closed Hat"),
            (46, "Open Hat"),
            (45, "Tom"),
            (41, "Perc"),
        ]);
    }
    let pads: Vec<_> = session
        .device_id(track, DeviceKind::Instrument, 0)
        .and_then(|rack| session.rack_state(rack).ok())
        .into_iter()
        .flat_map(|rack| rack.chains)
        .filter(|chain| (0..=127).contains(&chain.trigger))
        .map(|chain| {
            (
                chain.trigger,
                chain.name.chars().take(80).collect::<String>(),
            )
        })
        .collect();
    json!(pads)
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

pub(crate) fn short_name(name: &str) -> &str {
    if let Some((owner, _)) = name.split_once(['\'', '’'])
        && !owner.is_empty()
    {
        return owner;
    }
    if name.encode_utf16().count() > 12
        && let Some((first, _)) = name.split_once(' ')
        && !first.is_empty()
    {
        return first;
    }
    name
}

pub(crate) struct Meters {
    pub(crate) stamp: Stamp,
    pub(crate) tracks: Vec<[f32; 2]>,
    pub(crate) master: [f32; 2],
}

fn meter_position(peak: f32) -> f64 {
    if !peak.is_finite() || peak <= 1e-6 {
        return 0.0;
    }
    let normalized = (20.0 * f64::from(peak).log10() + 60.0) / 66.0;
    (normalized.clamp(0.0, 1.0) * 1000.0).round_ties_even() / 1000.0
}

pub(crate) fn push(core: &mut Core, session: &ProjectSession, transport: &Transport, host: &str) {
    let stamp = session.stamp();
    core.catalog
        .refresh_display_levels(core.meters.as_ref(), stamp);
    let manifest = session.document().manifest();
    let colors = core
        .track_colors
        .as_ref()
        .filter(|(colors_stamp, _)| *colors_stamp == stamp)
        .map(|(_, colors)| colors);
    let tracks: Vec<_> = core
        .catalog
        .tracks
        .iter()
        .map(|track| {
            let mut row = track.row.clone();
            if let Some(color) = colors.and_then(|colors| colors.get(&track.id)) {
                row["color"] = json!(color);
            }
            row
        })
        .collect();
    let key = session.document().project_key().map(|key| {
        let (tonic, mode) = match key.short().strip_suffix('m') {
            Some(tonic) => (tonic, "minor"),
            None => (key.short(), "major"),
        };
        json!({"root":key.tonic(),"minor":key.is_minor(),"name":format!("{tonic} {mode}")})
    });
    let mut mixer_rows = core
        .catalog
        .tracks
        .iter()
        .map(|track| track.mixer.clone())
        .collect::<Vec<_>>();
    let mut master = json!([
        manifest["transport"]["masterVolume"]
            .as_f64()
            .unwrap_or(1.0),
        0,
        0,
        "",
        0
    ]);
    if let Some(meters) = &core.meters
        && meters.stamp == session.stamp()
    {
        for (row, track) in mixer_rows.iter_mut().zip(&core.catalog.tracks) {
            let Some(pair) = meters.tracks.get(track.engine_index) else {
                continue;
            };
            row[6] = json!(meter_position(pair[0]));
            row[7] = json!(meter_position(pair[1]));
        }
        master[1] = json!(meter_position(meters.master[0]));
        master[2] = json!(meter_position(meters.master[1]));
    }
    for (&connection, peer) in &core.connections {
        if peer.gestures.is_empty() {
            continue;
        }
        let Some(device) = peer
            .device
            .as_deref()
            .and_then(|id| core.pairing.device(id))
        else {
            continue;
        };
        let name = short_name(&device.name);
        for (&target, touch) in &peer.gestures {
            let Some(touch) = touch else { continue };
            match target {
                Fader::Volume(id) | Fader::Pan(id) => {
                    let Some(row) = mixer_rows
                        .iter_mut()
                        .find(|row| row[0].as_u64() == Some(id.into()))
                    else {
                        continue;
                    };
                    if matches!(target, Fader::Volume(_)) {
                        row[1] = json!(touch.value);
                        row[8] = json!(name);
                        row[9] = json!(connection);
                    } else {
                        row[2] = json!(touch.value);
                        // Preserve the ten fields read by the pinned Mixer.
                        row.as_array_mut().unwrap().push(json!(connection));
                    }
                }
                Fader::MasterVolume => {
                    master[0] = json!(touch.value);
                    master[3] = json!(name);
                    master[4] = json!(connection);
                }
            }
        }
    }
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
        .filter_map(|section| {
            let start = section["start"].as_f64()?;
            Some((
                text(&section["name"], ""),
                (start * 1000.0).round() / 1000.0,
            ))
        })
        .collect();
    let (loop_start, loop_end) = core
        .flags
        .range
        .as_ref()
        .map_or((0.0, transport.meter().beat_at_bar(4)), |range| {
            (range.start, range.end)
        });
    let playhead = transport.position_beats();
    let playing = matches!(transport.state(), PlaybackState::Playing { .. });
    let recording = core.capabilities.record_on
        || transport.state() == (PlaybackState::Playing { recording: true });
    let tp = json!({"t":"tp","play":playing,"rec":recording,"loop":core.flags.loop_on,"met":core.flags.metronome,
        "pos":(playhead * 1000.0).round() / 1000.0, "bpm":(transport.tempo().clock_bpm(playhead) * 100.0).round() / 100.0,
        "ls":loop_start,"le":loop_end,"can":session.can_undo(),"arm":core.capabilities.recording});
    let mix = json!({"t":"mix","ch":mixer_rows,"m":master});
    let mut extras = if core.presentation_generation == stamp.generation {
        core.extras.clone()
    } else {
        Vec::new()
    };
    let focus = core.focus.as_ref().filter(|(at, _)| *at == stamp);
    let focus_packet = focus.map_or_else(
        || {
            extras
                .iter()
                .find(|extra| extra["t"] == "foc")
                .cloned()
                .unwrap_or_else(|| json!({"t":"foc","on":false}))
        },
        |(_, focus)| focus.packet(session, &core.controls, &tracks),
    );
    if let Some(ses) = extras.iter_mut().find(|extra| extra["t"] == "ses") {
        if let Some(rows) = ses["tr"].as_array_mut() {
            let order: BTreeMap<_, _> = slots
                .iter()
                .enumerate()
                .map(|(index, slot)| (slot["id"].as_u64(), index))
                .collect();
            rows.sort_by_cached_key(|row| {
                order
                    .get(&row["id"].as_u64())
                    .copied()
                    .unwrap_or(usize::MAX)
            });
            for row in rows {
                if let Some(&index) = order.get(&row["id"].as_u64())
                    && let Some(members) = slots[index].get("k")
                {
                    row["k"] = members.clone();
                    if slots[index]["partial"] == true {
                        row["partial"] = json!(true);
                    }
                }
            }
        }
    } else {
        extras.push(json!({"t":"ses","n":core.catalog.scenes,"tr":slots,"q":[],"sel":null}));
    }
    let players = core.players();
    if core.connections.values().any(|peer| {
        peer.selection.screen == "CC"
            && peer
                .device
                .as_deref()
                .and_then(|id| core.pairing.device(id))
                .is_some_and(|device| device.access == Access::Control)
    }) {
        core.articulations.refresh(&core.catalog, session);
    }
    let clips = core.clip_notes.as_ref();
    let clips = clips.filter(|(at, _)| *at == stamp);
    let mut lit = clips.map_or_else(BTreeMap::new, |(_, notes)| notes.clone());
    for peer in core.connections.values() {
        for (&pitch, note) in &peer.held {
            lit.entry(note.track).or_default().insert(pitch);
        }
    }
    let unlit = BTreeSet::new();
    let moves = core.held_moves(stamp);
    for (&connection, peer) in &mut core.connections {
        let Some(device) = peer
            .device
            .as_deref()
            .and_then(|id| core.pairing.device(id))
        else {
            continue;
        };
        let track = peer.selection.track;
        let lit = track.and_then(|id| lit.get(&id)).unwrap_or(&unlit);
        let project = json!({"t":"proj","host":host,"dark":true,"tracks":tracks,"key":key,
            "scenes":core.catalog.scenes,"sections":sections,"you":track.map_or(json!(0), |track| json!(track)),
            "follow":peer.selection.follow,"g":stamp.generation,"rev":stamp.revision,
            "access":if device.access == Access::Control { "control" } else { "play" }});
        // Each phone sees the other players, including those on its own track.
        let mut who: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for (id, track, name) in &players {
            if *id != connection {
                who.entry(json!(track).to_string()).or_default().push(name);
            }
        }
        let mut packets = vec![
            project,
            focus_packet.clone(),
            tp.clone(),
            mix.clone(),
            json!({"t":"who","p":who}),
            json!({"t":"lit","id":track,"n":lit}),
        ];
        packets.extend(
            extras
                .iter()
                .filter(|extra| match extra["t"].as_str() {
                    Some("foc") => false,
                    Some("mac" | "xy") => core.controls.stamp.is_none(),
                    Some("led") => {
                        core.controls.stamp.is_none()
                            && peer.selection.screen == "Macros"
                            && peer.selection.macro_pages != 0
                            && extra["id"].as_u64() == Some(track.map_or(0, u64::from))
                    }
                    Some("clips") => peer.selection.screen == "Scenes",
                    _ => true,
                })
                .cloned(),
        );
        let mut macro_frame = None;
        let phone = core
            .phone
            .as_ref()
            .filter(|_| device.access == Access::Control);
        if core.phone.is_some() {
            let pending = phone.and_then(|p| p.pending.as_ref());
            let on = pending.is_some() || phone.is_some_and(|p| p.learning);
            packets.push(json!({"t":"learn","on":on,"pend":pending}));
        }
        if core.controls.stamp == Some(stamp) {
            // The phone already draws its own finger.
            let others = moves.iter().filter(|(owner, _)| *owner != connection);
            let held = crate::controls::Held::new(others.map(|(_, step)| step.clone()).collect());
            match peer.selection.screen.as_str() {
                "Macros" => {
                    let paged = peer.selection.macro_pages != 0;
                    let mut packet =
                        peer.control_cursor
                            .macros(&core.controls, track, paged, &held);
                    if let Some(phone) = phone {
                        phone.decorate(&mut packet, track);
                    }
                    packets.push(packet);
                    if paged {
                        macro_frame = Some(peer.control_cursor.display(
                            &core.controls,
                            track,
                            stamp.generation,
                            peer.control_gesture.as_ref(),
                            core.catalog.track_level(stamp, track),
                        ));
                    }
                }
                "XY" => {
                    let mut packet = crate::controls::xy(&core.controls, track, &held);
                    if let Some(phone) = phone {
                        phone.decorate(&mut packet, track);
                    }
                    packets.push(packet);
                }
                _ => {}
            }
        }
        if let Some(art) =
            core.articulations
                .present(connection, peer, device.access == Access::Control, session)
        {
            packets.push(art);
        }
        let clips = core
            .session_previews
            .as_ref()
            .filter(|clips| peer.selection.screen == "Scenes" && clips.stamp == stamp)
            .cloned();
        let wire = Wire {
            packets,
            clips,
            macro_frame,
        };
        peer.snapshot.send_if_modified(|snapshot| {
            if **snapshot == wire {
                return false;
            }
            *snapshot = Arc::new(wire);
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClipContent, ClipPreview, Peer, RemoteHub, lock};
    use ndms_project::ProjectDocument;
    use std::time::Instant;
    use tokio::sync::{mpsc, watch};

    #[test]
    fn scenes_preview_is_screen_scoped_and_project_metadata_is_current() {
        let mut hub = RemoteHub::new();
        let doc = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,"sceneCount":3,"transport":{"bpm":120,"key":"F#m"},
            "tracks":[{"type":1,"instrument":{"kind":0}},{"type":1,"instrument":{"kind":12}},{"type":0}]
        })).unwrap();
        let mut session = ProjectSession::new(doc.clone());
        let track = session.track_id(0).unwrap();
        let mut transport = Transport::from_manifest(doc.manifest(), 48_000).unwrap();
        let (direct, _) = mpsc::channel(16);
        let (snapshot, state) = watch::channel(Arc::new(Wire::default()));
        let (closed, _) = watch::channel(None);
        {
            let now = Instant::now();
            let mut core = lock(&hub.core);
            let code = core.pairing.code(now).unwrap();
            let (device, _) = core.pairing.pair(code.as_str(), "Synthetic", now).unwrap();
            core.connections.insert(
                1,
                Peer {
                    via: "wifi",
                    rtt: None,
                    device: Some(device.id),
                    selection: Default::default(),
                    held: Default::default(),
                    pedals: Default::default(),
                    gestures: Default::default(),
                    macro_gesture: None,
                    control_cursor: Default::default(),
                    followed_focus: None,
                    control_gesture: None,
                    articulations: Default::default(),
                    direct,
                    snapshot,
                    closed,
                    rate: (now, 0),
                },
            );
        }
        let stamp = session.stamp();
        hub.set_track_colors(stamp, BTreeMap::from([(track, "#7BC4BA".into())]));
        hub.set_session_previews(
            stamp,
            BTreeMap::from([(
                (track, 0),
                ClipPreview::new(
                    "Synthetic take",
                    [0x7B, 0xC4, 0xBA],
                    1.0,
                    false,
                    ClipContent::Peaks(vec![17, 99]),
                ),
            )]),
        );
        let other = ProjectSession::new(doc.clone());
        hub.set_presentation(
            other.stamp().generation,
            &[json!({"t":"ses","n":99,"tr":[]})],
        );
        assert!(hub.suspend().is_empty());
        hub.refresh_suspended(&session, &transport);
        {
            let wire = state.borrow();
            assert_eq!(wire.packets[0]["g"], stamp.generation);
            assert_eq!(
                wire.packets
                    .iter()
                    .find(|packet| packet["t"] == "ses")
                    .unwrap()["n"],
                3
            );
            assert_eq!(
                wire.packets[0]["key"],
                json!({"root":6,"minor":true,"name":"F# minor"})
            );
            assert_eq!(wire.packets[0]["tracks"][0]["mpe"], true);
            assert_eq!(wire.packets[0]["tracks"][0]["color"], "#7BC4BA");
            assert!(wire.packets[0]["tracks"][1].get("mpe").is_none());
            assert!(wire.packets[0]["tracks"][2].get("mpe").is_none());
            assert!(wire.clips.is_none());
        }
        let preview = |recording, peaks| {
            BTreeMap::from([(
                (track, 0),
                ClipPreview::new(
                    "Synthetic take",
                    [0x7B, 0xC4, 0xBA],
                    1.0,
                    recording,
                    ClipContent::Peaks(peaks),
                ),
            )])
        };
        let device = lock(&hub.core).connections[&1].device.clone().unwrap();
        assert!(hub.set_access(&device, Access::Control));
        hub.set_host_capabilities(crate::HostCapabilities {
            scenes: true,
            ..Default::default()
        });
        assert!(hub.suspend().is_empty());
        assert!(lock(&hub.core).receive(
            1,
            &json!({"t":"sub","s":"Scenes","g":stamp.generation}).to_string(),
            "Test"
        ));
        assert!(hub.has_scenes_clients());
        assert!(lock(&hub.core).receive(1, r#"{"t":"play"}"#, "Test"));
        assert!(lock(&hub.core).receive(1, r#"{"t":"stopAll"}"#, "Test"));
        hub.set_session_previews(stamp, preview(true, vec![17, 99]));
        hub.refresh_suspended(&session, &transport);
        let first = state.borrow().clips.clone().unwrap();
        let batch = crate::previews::changes(&first, None).next().unwrap();
        assert_eq!(batch["s"][0]["p"], json!([17, 99]));
        assert_eq!(batch["s"][0]["nm"], "Synthetic take");
        assert_eq!(batch["s"][0]["rec"], true);

        hub.set_session_previews(stamp, preview(true, vec![17, 72, 99]));
        hub.refresh_suspended(&session, &transport);
        let next = state.borrow().clips.clone().unwrap();
        let batch = crate::previews::changes(&next, Some(&first))
            .next()
            .unwrap();
        assert_eq!(batch["s"][0]["p"], json!([17, 72, 99]));
        assert_eq!(batch["all"], false);
        let previous = state.borrow().clone();
        hub.refresh_suspended(&other, &transport);
        assert!(Arc::ptr_eq(&state.borrow(), &previous));
        assert!(lock(&hub.core).receive(1, r#"{"t":"sub","s":"Keys"}"#, "Test"));
        hub.refresh_suspended(&session, &transport);
        assert!(state.borrow().clips.is_none());

        hub.tick(&mut session, &mut transport, |event| {
            panic!("a suspended command ran: {:?}", event.action)
        });
        assert_eq!(session.stamp(), stamp);
        assert_eq!(transport.state(), PlaybackState::Stopped);
        let mut next = ProjectSession::new(doc);
        hub.tick(&mut next, &mut transport, |_| {});
        assert!(state.borrow().clips.is_none());
    }
}
