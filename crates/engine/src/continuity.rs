// SPDX-License-Identifier: AGPL-3.0-only

//! What a replacement graph takes over from the graph that is playing.
//!
//! Nota clones only the shell of an edited track and shares every state object
//! (core/EngineLifecycle.cpp, `cloneTrack` 166-219). Undo and Redo publish the restored tracks
//! with the same objects (core/EngineHistory.cpp 88-125). Here each edit prepares a new graph,
//! so the control thread matches both graphs by ID and the audio thread moves the state.

use ndms_effects::EffectEdit;
use ndms_mixer::{EffectId, NodeId};
use ndms_project::ProjectDocument;
use ndms_racks::{RackKind, RackMap, RackSite, match_rows};
use ndms_transport::TempoMap;
use serde_json::Value;

use crate::{RackAddress, Renderer, TrackMap, TrackSource, rack::load as load_rack};

/// The IDs of one strip's devices, in slot order. An ID must survive moves, Undo and Redo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StripIds {
    pub id: u64,
    pub instrument: u64,
    pub midi: Vec<u64>,
    pub effects: Vec<u64>,
}

/// The document of one graph and the IDs of its tracks and devices.
#[derive(Clone, Copy, Debug)]
pub struct GraphIdentity<'a> {
    pub document: &'a ProjectDocument,
    pub tracks: &'a [StripIds],
    pub master: &'a [u64],
}

/// Where the state of a graph goes in the graph that replaces it. Build it on the control thread.
#[derive(Clone, Debug)]
pub struct GraphMap {
    tracks: TrackMap,
    instruments: Box<[InstrumentLink]>,
    midi: Box<[Option<MidiLink>]>,
    // One list per track, then Master.
    effects: Box<[Box<[Option<InsertLink>]>]>,
    /// The new row of each Session scene.
    scenes: Box<[Option<usize>]>,
    /// The schedules of two tempo maps do not line up at a frame.
    same_tempo: bool,
}

/// Where the voices of a track come from.
#[derive(Clone, Debug)]
pub(crate) struct InstrumentLink {
    track: usize,
    pub(crate) edit: InstrumentEdit,
}

#[derive(Clone, Debug)]
pub(crate) enum InstrumentEdit {
    /// A new or replaced device starts silent.
    Fresh,
    Kept,
    /// The program changed. Only a Sampler can keep its voices.
    Rebuilt,
    Rack(RackMap),
    /// The bypass switch fades the voices out over one block.
    Faded,
}

/// The MIDI effects of a track that keep their notes, with the changed Custom controls.
#[derive(Clone, Debug, Default)]
pub(crate) struct MidiLink {
    pub(crate) controls: Box<[(usize, u32, f32)]>,
}

/// The previous place of an insert.
#[derive(Clone, Debug)]
pub(crate) struct InsertLink {
    strip: usize,
    slot: usize,
    pub(crate) edit: EffectEdit,
    pub(crate) rack: RackMap,
    /// A bypassed device keeps its state until it runs again
    /// (render/RenderGraphExecutor.cpp 109-129).
    pub(crate) parked: bool,
}

/// These fields route audio or MIDI to a device, or describe its card. They are not part of
/// what it plays.
const NOT_PLAYED: [&str; 10] = [
    "folded",
    "preview",
    "preset",
    "pluginName",
    "sidechainSource",
    "sidechainPart",
    "sidechainTapPre",
    "sidechainGain",
    "ccDestDevice",
    "ccDestParam",
];

fn same_except(old: &Value, next: &Value, ignored: &[&str]) -> bool {
    let (Some(old), Some(next)) = (old.as_object(), next.as_object()) else {
        return old == next;
    };
    let ignored = |key: &str| NOT_PLAYED.contains(&key) || ignored.contains(&key);
    (old.iter()).all(|(key, value)| ignored(key) || next.get(key).unwrap_or(&Value::Null) == value)
        && (next.keys()).all(|key| ignored(key) || old.contains_key(key) || next[key].is_null())
}

fn bypassed(device: &Value) -> bool {
    device["bypassed"] == true || device["ndmsCustomDisabled"] == true
}

fn devices<'a>(strip: &'a Value, key: &str) -> &'a [Value] {
    strip[key].as_array().map_or(&[], Vec::as_slice)
}

impl GraphMap {
    pub fn new(previous: GraphIdentity<'_>, next: GraphIdentity<'_>) -> Self {
        let ids = |graph: GraphIdentity<'_>| -> Vec<u64> {
            graph.tracks.iter().map(|strip| strip.id).collect()
        };
        let tracks = TrackMap::new(&ids(previous), &ids(next));
        let mut instruments = Vec::with_capacity(next.tracks.len());
        let mut midi = Vec::with_capacity(next.tracks.len());
        for (track, strip) in next.tracks.iter().enumerate() {
            let site = Row::new(next, track);
            // A device can move to another track with its ID.
            let from = tracks
                .previous(track)
                .filter(|&from| previous.tracks[from].instrument == strip.instrument)
                .or_else(|| {
                    (previous.tracks.iter()).position(|old| old.instrument == strip.instrument)
                });
            instruments.push(from.map_or(
                InstrumentLink {
                    track: 0,
                    edit: InstrumentEdit::Fresh,
                },
                |from| InstrumentLink {
                    track: from,
                    edit: instrument_edit(Row::new(previous, from), site),
                },
            ));
            midi.push(tracks.previous(track).and_then(|from| {
                (previous.tracks[from].midi == strip.midi)
                    .then(|| midi_link(Row::new(previous, from), site))?
            }));
        }

        let strips = |graph: GraphIdentity<'_>| -> Vec<(Vec<u64>, Value)> {
            let manifest = graph.document.manifest();
            let tracks = graph.tracks.iter().enumerate();
            tracks
                .map(|(track, strip)| {
                    (
                        strip.effects.clone(),
                        manifest["tracks"][track]["devices"].clone(),
                    )
                })
                .chain([(graph.master.to_vec(), manifest["master"]["devices"].clone())])
                .collect()
        };
        let old = strips(previous);
        let effects = (strips(next).iter())
            .map(|(ids, rows)| {
                ids.iter()
                    .enumerate()
                    .map(|(slot, id)| {
                        let (strip, from) =
                            old.iter().enumerate().find_map(|(strip, (ids, _))| {
                                Some((strip, ids.iter().position(|old| old == id)?))
                            })?;
                        let (before, after) = (&old[strip].1[from], &rows[slot]);
                        let (edit, rack) =
                            insert_edit((previous.document, before), (next.document, after))?;
                        Some(InsertLink {
                            strip,
                            slot: from,
                            edit,
                            rack,
                            parked: bypassed(after),
                        })
                    })
                    .collect()
            })
            .collect();
        Self {
            instruments: instruments.into(),
            midi: midi.into(),
            effects,
            scenes: scene_rows(previous, next, &tracks),
            same_tempo: same_tempo(previous.document, next.document),
            tracks,
        }
    }

    /// The new row of a Session scene, or `None` for a deleted one.
    pub fn scene_after(&self, scene: usize) -> Option<usize> {
        *self.scenes.get(scene)?
    }

    pub fn tracks(&self) -> &TrackMap {
        &self.tracks
    }

    fn strips(&self) -> usize {
        self.effects.len()
    }

    /// The strip index of a node in the next graph, with Master last.
    fn next_strip(&self, node: NodeId) -> usize {
        match node {
            NodeId::Track(track) => track,
            NodeId::Master => self.strips() - 1,
        }
    }

    pub(crate) fn node_before(&self, node: NodeId) -> Option<NodeId> {
        match node {
            NodeId::Track(track) => self.tracks.previous(track).map(NodeId::Track),
            NodeId::Master => Some(NodeId::Master),
        }
    }

    pub(crate) fn insert(&self, id: EffectId) -> Option<&InsertLink> {
        let strip = self.effects.get(self.next_strip(id.node))?;
        strip.get(id.slot?)?.as_ref()
    }

    pub(crate) fn insert_place(&self, link: &InsertLink) -> EffectId {
        // Master is the last strip of the previous graph too.
        let node = if link.strip == self.tracks.previous_len() {
            NodeId::Master
        } else {
            NodeId::Track(link.strip)
        };
        EffectId {
            node,
            slot: Some(link.slot),
        }
    }

    /// The previous place of an insert that plays on.
    pub fn insert_before(&self, id: EffectId) -> Option<EffectId> {
        Some(self.insert_place(self.insert(id)?))
    }

    /// The previous place of an insert, or of a device in its rack.
    pub(crate) fn device_before(
        &self,
        id: EffectId,
        child: Option<(usize, usize)>,
    ) -> Option<(EffectId, Option<(usize, usize)>)> {
        let link = self.insert(id)?;
        let child = match child {
            Some((chain, slot)) => Some(link.rack.effect_before(chain, slot)?),
            None => None,
        };
        Some((self.insert_place(link), child))
    }

    /// The previous place of a rack that plays on, and where its devices were.
    pub fn rack_before(
        &self,
        node: NodeId,
        address: RackAddress,
    ) -> Option<(NodeId, RackAddress, &RackMap)> {
        if let RackAddress::Audio(slot) = address {
            let link = self.insert(EffectId {
                node,
                slot: Some(slot),
            })?;
            let place = self.insert_place(link);
            return Some((place.node, RackAddress::Audio(place.slot?), &link.rack));
        }
        let NodeId::Track(track) = node else {
            return None;
        };
        let link = &self.instruments[track];
        let InstrumentEdit::Rack(map) = &link.edit else {
            return None;
        };
        let node = NodeId::Track(link.track);
        match address {
            RackAddress::Instrument => Some((node, address, map)),
            RackAddress::Drum(chain) => {
                let (chain, map) = map.drum_before(chain)?;
                Some((node, RackAddress::Drum(chain), map))
            }
            RackAddress::Audio(_) | RackAddress::Midi(_) => None,
        }
    }

    /// The MIDI effects through which the notes held on this track still go.
    pub(crate) fn midi_link(&self, track: usize) -> Option<&MidiLink> {
        self.midi[track].as_ref()
    }

    /// Whether a note that the edit puts under the playhead starts at once. Nota waits for the
    /// next onset, and so do an added track and a replaced instrument.
    pub(crate) fn starts_notes(&self, track: usize) -> bool {
        self.tracks.previous(track).is_some()
            && !matches!(self.instruments[track].edit, InstrumentEdit::Fresh)
    }

    /// Where the held notes of a previous track continue. The notes of a changed MIDI chain
    /// enter the new chain again.
    pub(crate) fn notes_after(&self, previous: usize) -> Option<usize> {
        (self.tracks.next(previous)).filter(|&track| self.midi[track].is_some())
    }
}

fn same_tempo(old: &ProjectDocument, next: &ProjectDocument) -> bool {
    let tempo = |document: &ProjectDocument| TempoMap::from_manifest(document.manifest()).ok();
    tempo(old).is_some_and(|map| tempo(next) == Some(map))
}

/// Match the scenes, which have no ID, by what they hold on the tracks that both graphs have.
/// The players move with their row (session/EngineSessionScenes.cpp 261-326).
fn scene_rows(
    previous: GraphIdentity<'_>,
    next: GraphIdentity<'_>,
    tracks: &TrackMap,
) -> Box<[Option<usize>]> {
    let kept: Vec<_> = (0..next.tracks.len())
        .filter_map(|track| Some((tracks.previous(track)?, track)))
        .collect();
    fn rows<'a>(
        document: &'a ProjectDocument,
        tracks: impl Iterator<Item = usize>,
    ) -> Vec<Vec<(usize, &'a Value)>> {
        let manifest = document.manifest();
        let count = manifest["sceneCount"].as_u64().unwrap_or(8) as usize;
        let mut rows = vec![vec![]; count];
        let mut add = |list: &'a Value, key: &str, column: usize| {
            for entry in list.as_array().into_iter().flatten() {
                let scene = entry[key].as_u64().unwrap_or(0) as usize;
                if let Some(row) = rows.get_mut(scene) {
                    row.push((column, entry));
                }
            }
        };
        add(&manifest["session"]["scenes"], "index", 0);
        for (column, track) in tracks.enumerate() {
            let slots = &manifest["tracks"][track]["sessionSlots"];
            add(slots, "scene", column + 1);
        }
        rows
    }
    let old = rows(previous.document, kept.iter().map(|pair| pair.0));
    let new = rows(next.document, kept.iter().map(|pair| pair.1));
    let links = match_rows(&old, &new, |old, new| {
        old.len() == new.len()
            && (old.iter().zip(new)).all(|((column, before), (at, after))| {
                column == at && same_except(before, after, &["scene", "index", "jumpScene"])
            })
    });
    let mut scenes = vec![None; old.len()];
    for (row, from) in links.into_iter().enumerate() {
        if let Some(from) = from {
            scenes[from] = Some(row);
        }
    }
    scenes.into()
}

#[derive(Clone, Copy)]
struct Row<'a> {
    document: &'a ProjectDocument,
    index: usize,
    track: &'a Value,
}

impl<'a> Row<'a> {
    fn new(graph: GraphIdentity<'a>, index: usize) -> Self {
        Self {
            document: graph.document,
            index,
            track: &graph.document.manifest()["tracks"][index],
        }
    }

    fn rack(self, device: &Value, kind: RackKind) -> Option<RackSite<'a>> {
        Some(RackSite {
            document: self.document,
            track: self.index,
            state: load_rack(self.document, device, kind, "edited rack").ok()?,
        })
    }
}

fn instrument_edit(old: Row<'_>, next: Row<'_>) -> InstrumentEdit {
    let (before, after) = (&old.track["instrument"], &next.track["instrument"]);
    if old.track["type"] != next.track["type"] || before["kind"] != after["kind"] {
        return InstrumentEdit::Fresh;
    }
    match (bypassed(before), bypassed(after)) {
        // The audition of a bypassed instrument has no voices to keep.
        (true, false) => return InstrumentEdit::Fresh,
        (false, true) if same_except(before, after, &["bypassed"]) => {
            return InstrumentEdit::Faded;
        }
        (false, true) => return InstrumentEdit::Fresh,
        _ => {}
    }
    let kind = after["kind"].as_i64().unwrap_or(0);
    let rack = match kind {
        3 => Some(RackKind::Instrument),
        4 => Some(RackKind::Drum),
        _ => None,
    };
    if same_except(before, after, &[]) {
        return rack.map_or(InstrumentEdit::Kept, |_| {
            InstrumentEdit::Rack(RackMap::Unchanged)
        });
    }
    // A destination belongs to its instance (devices/ExternalMidi.h 13-16).
    if kind == 19 && before["externalMidi"] != after["externalMidi"] {
        return InstrumentEdit::Fresh;
    }
    if let Some(kind) = rack {
        return match (old.rack(before, kind), next.rack(after, kind)) {
            (Some(old), Some(next)) => InstrumentEdit::Rack(RackMap::new(old, next)),
            _ => InstrumentEdit::Fresh,
        };
    }
    if after["pluginId"].as_str().is_some_and(|id| !id.is_empty()) {
        // The worker decides whether it runs on.
        return if before["pluginId"] == after["pluginId"] {
            InstrumentEdit::Kept
        } else {
            InstrumentEdit::Fresh
        };
    }
    let compatible = same_except(before, after, &["state", "params"])
        && ndms_instruments::compatible_control_edit(
            kind as i32,
            (old.document, before),
            (next.document, after),
        )
        .unwrap_or(false);
    if compatible {
        InstrumentEdit::Kept
    } else {
        InstrumentEdit::Rebuilt
    }
}

/// A changed chain resets every MIDI effect of the track (core/EngineLifecycle.cpp,
/// `publishRaw` 528-577, and render/RenderMidiAndSynth.cpp 653-661). A changed control does not.
fn midi_link(old: Row<'_>, next: Row<'_>) -> Option<MidiLink> {
    let (before, after) = (
        devices(old.track, "midiEffects"),
        devices(next.track, "midiEffects"),
    );
    if before.len() != after.len() {
        return None;
    }
    let mut controls = Vec::new();
    for (slot, (before, after)) in before.iter().zip(after).enumerate() {
        if same_except(before, after, &["params"]) {
            if after["kind"] == 7 {
                let values = changed_values(before, after);
                controls.extend(values.map(|(index, value)| (slot, index, value)));
            }
        } else if after["kind"] != 6 || !same_except(before, after, &["params", "state"]) || {
            let rack = |row: Row<'_>, device| Some(row.rack(device, RackKind::Midi)?.state);
            !RackMap::keeps_midi(&rack(old, before)?, &rack(next, after)?)
        } {
            return None;
        }
    }
    Some(MidiLink {
        controls: controls.into(),
    })
}

fn changed_values<'a>(old: &'a Value, next: &'a Value) -> impl Iterator<Item = (u32, f32)> + 'a {
    let params = next["params"].as_array().map_or(&[][..], Vec::as_slice);
    params.iter().enumerate().filter_map(|(index, value)| {
        (old["params"][index] != *value).then_some((index as u32, value.as_f64()? as f32))
    })
}

/// How the running insert takes the edit, or `None` when it has to start again.
fn insert_edit(
    (old_document, old): (&ProjectDocument, &Value),
    (document, next): (&ProjectDocument, &Value),
) -> Option<(EffectEdit, RackMap)> {
    let settings = ["params", "state", "bypassed", "ndmsCustomDisabled"];
    if !same_except(old, next, &settings) {
        return None;
    }
    let unchanged = (EffectEdit::default(), RackMap::Unchanged);
    let same_state = old.get("state") == next.get("state");
    let kind = next["builtinKind"].as_i64().unwrap_or(0);
    if next["pluginId"].as_str().is_some_and(|id| !id.is_empty()) {
        // The worker decides whether it runs on.
        return Some(unchanged);
    }
    match kind {
        5 if same_except(old, next, &["bypassed"]) => Some(unchanged),
        5 => {
            let rack = |document, device| {
                Some(RackSite {
                    document,
                    track: 0,
                    state: load_rack(document, device, RackKind::Audio, "edited rack").ok()?,
                })
            };
            let map = RackMap::new(rack(old_document, old)?, rack(document, next)?);
            Some((EffectEdit::default(), map))
        }
        28 => same_state.then(|| {
            let controls = changed_values(old, next).collect();
            (EffectEdit::Controls(controls), RackMap::Unchanged)
        }),
        _ => {
            let value =
                |row: &Value, index: usize| row["params"][index].as_f64().map(|value| value as f32);
            let edit = EffectEdit::between(
                u32::try_from(kind).ok()?,
                |index| value(old, index),
                |index| value(next, index),
                same_state,
            )?;
            Some((edit, RackMap::Unchanged))
        }
    }
}

impl Renderer {
    /// Take over everything that the edit between the two graphs leaves alone: voices, MIDI
    /// effects, effect tails, compensation delays, modulators and Session slots. An edited device
    /// follows Nota. It keeps its state, starts again, or fades.
    ///
    /// Call it on the audio thread between two callbacks, on a freshly prepared graph, before the
    /// previous graph is retired. No worker may hold one of its jobs. It only swaps and looks
    /// up. It does not allocate, free or lock.
    ///
    /// Returns false without changing either graph when nothing can continue. The caller then
    /// seeks this graph to the playhead.
    pub fn continue_from(&mut self, previous: &mut Self, map: &GraphMap) -> bool {
        if self.sample_rate != previous.sample_rate
            || !map.same_tempo
            || map.tracks.next_len() != self.tracks.len()
            || map.tracks.previous_len() != previous.tracks.len()
        {
            return false;
        }
        let (frame, phase) = (previous.position, previous.tempo.sample_phase());
        if let Some(next) = &mut self.midi {
            if let Some(old) = &mut previous.midi {
                if !next.continue_edit(old, map, frame, phase) {
                    return false;
                }
            } else {
                next.seek(frame, phase, false, false);
            }
        }
        self.continue_position_from(previous, frame);
        self.loop_fade.continue_from(&previous.loop_fade);
        if let (Some(next), Some(old)) = (&mut self.metronome, &previous.metronome) {
            next.continue_from(old);
        }
        self.continue_live_preview_with(previous, |track| map.tracks.next(track));

        if let Some(old) = &mut previous.insert_waves {
            old.reclaim(&mut previous.effects);
            if let Some(next) = &mut self.insert_waves {
                next.continue_from(old, &previous.effects, |id| map.insert_before(id));
            }
        }
        self.effects.continue_from(&mut previous.effects, map);
        self.mixer.continue_from(
            &mut previous.mixer,
            |node| map.node_before(node),
            |id| map.insert_before(id),
        );
        if let (Some(next), Some(old)) = (&mut self.modulation, &mut previous.modulation) {
            next.continue_from(old, |strip| {
                if strip == map.strips() - 1 {
                    Some(map.tracks.previous_len())
                } else {
                    map.tracks.previous(strip)
                }
            });
        }
        self.continue_tracks_from(previous, map, frame);
        true
    }

    fn continue_tracks_from(&mut self, previous: &mut Self, map: &GraphMap, frame: u64) {
        for track in 0..self.tracks.len() {
            let TrackSource::Instrument(next) = &mut self.tracks[track] else {
                continue;
            };
            let from = map.tracks.previous(track);
            let link = &map.instruments[track];
            let moved = from != Some(link.track);
            let mut kept = false;
            if let Some(TrackSource::Instrument(old)) = previous.tracks.get_mut(link.track) {
                if matches!(link.edit, InstrumentEdit::Faded) {
                    next.fade_from(old);
                    self.bypass_fade_pending = true;
                } else {
                    kept = next
                        .instrument
                        .continue_from(&mut old.instrument, &link.edit);
                }
            }
            let chain = map.midi_link(track);
            if kept && (moved || chain.is_none()) {
                // Nota sends no release here. A note held through a new Arpeggiator would sound
                // until the transport stops. Release it, and hold it again.
                next.release_voices((track, self.sample_rate), frame);
            }
            let Some(from) = from else {
                if let Some(midi) = &mut self.midi {
                    midi.state_controllers(track, frame);
                }
                continue;
            };
            if let Some(chain) = chain
                && let TrackSource::Instrument(old) = &mut previous.tracks[from]
            {
                next.chain.continue_from(&mut old.chain, chain);
                std::mem::swap(&mut next.wire, &mut old.wire);
                if let Some(wire) = &mut next.wire {
                    wire.move_to(track);
                }
                std::mem::swap(&mut next.loading_midi, &mut old.loading_midi);
            }
            if let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) {
                if kept && chain.is_none() {
                    midi.chase_session_track(track);
                }
                midi.restate_controllers(old, (track, from), kept && !moved, frame);
                let kept = kept && !moved && chain.is_some();
                midi.continue_notes(old, (track, from), kept, map);
            }
        }
        if let Some(midi) = &mut self.midi {
            midi.player.finish_controllers();
        }
    }
}
