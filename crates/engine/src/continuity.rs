// SPDX-License-Identifier: AGPL-3.0-only

//! What a replacement graph takes over from the graph that is playing.
//!
//! Nota clones only the shell of an edited track and shares every state object
//! (core/EngineLifecycle.cpp, `cloneTrack` 166-219). Undo and Redo publish the restored tracks
//! with the same objects (core/EngineHistory.cpp 88-125). Here each edit prepares a new graph,
//! so the control thread matches both graphs by ID and the audio thread moves the state.

use ndms_effects::EffectEdit;
use ndms_midi::Handover;
use ndms_mixer::{EffectId, NodeId, RackKeyPath};
use ndms_project::ProjectDocument;
use ndms_racks::{
    RackKind, RackMap, RackSite,
    grouping::{Family, same_devices},
    match_rows,
};
use ndms_transport::MeterMarker;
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

/// The project that a graph was prepared from, kept for the map to the next graph.
#[derive(Clone, Debug)]
pub struct GraphSource {
    pub document: ProjectDocument,
    pub tracks: Vec<StripIds>,
    pub master: Vec<u64>,
}

impl GraphSource {
    pub fn identity(&self) -> GraphIdentity<'_> {
        GraphIdentity {
            document: &self.document,
            tracks: &self.tracks,
            master: &self.master,
        }
    }

    /// Where the state of the previous graph goes.
    pub fn after(&self, previous: &Self) -> GraphMap {
        GraphMap::new(previous.identity(), self.identity())
    }
}

/// Where the state of a graph goes in the graph that replaces it. Build it on the control thread.
#[derive(Clone, Debug)]
pub struct GraphMap {
    tracks: TrackMap,
    instruments: Box<[InstrumentLink]>,
    midi: Box<[Option<MidiLink>]>,
    // One list per track, then Master.
    effects: Box<[Box<[Option<InsertLink>]>]>,
    regrouped: Box<[Regroup]>,
    /// The new row of each Session scene.
    scenes: Box<[Option<usize>]>,
    /// A scene and a hand edit set the same signature, and the last one counts
    /// (session/EngineSessionScenes.cpp 379 and core/EngineTransport.cpp 184).
    same_signature: bool,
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
    /// The instrument and the first effects went into the chain of a new rack.
    Grouped {
        effects: usize,
    },
    /// They came out of it.
    Ungrouped {
        effects: usize,
    },
}

/// Inserts that went into the single chain of a new rack at `slot`, or came out of it
/// (devices/EngineRackGrouping.cpp 360-440).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Regroup {
    pub(crate) old: NodeId,
    pub(crate) next: NodeId,
    pub(crate) slot: usize,
    pub(crate) count: usize,
    pub(crate) grouped: bool,
}

/// The same for MIDI effects, with a MIDI rack or the instrument rack.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MidiRegroup {
    pub(crate) first: usize,
    pub(crate) count: usize,
    pub(crate) grouped: bool,
    pub(crate) with_instrument: bool,
}

/// The MIDI effects of a track that keep their notes, with the changed Custom controls.
#[derive(Clone, Debug, Default)]
pub(crate) struct MidiLink {
    pub(crate) controls: Box<[(usize, u32, f32)]>,
    pub(crate) regroup: Option<MidiRegroup>,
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
    // A project can leave out a device that has only default values.
    let empty = serde_json::Map::new();
    let [Some(old), Some(next)] = [old, next].map(|value| match value {
        Value::Null => Some(&empty),
        value => value.as_object(),
    }) else {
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
    /// The map between two versions of a project whose tracks and devices keep their places.
    pub fn in_place(previous: &ProjectDocument, next: &ProjectDocument) -> Self {
        // A device ID is unique in the song. Master comes before the tracks.
        let strip = |id: usize, row: &Value| {
            // A device keeps its number on every strip it moves to, so no two may share one.
            let first = (id as u64) << 32;
            let slots = |key| (first..first + devices(row, key).len() as u64).collect();
            StripIds {
                id: id as u64,
                instrument: id as u64,
                midi: slots("midiEffects"),
                effects: slots("devices"),
            }
        };
        let strips = |document: &ProjectDocument| -> Vec<StripIds> {
            (devices(document.manifest(), "tracks").iter().enumerate())
                .map(|(track, row)| strip(track + 1, row))
                .collect()
        };
        let master = |document: &ProjectDocument| {
            strip(u32::MAX as usize, &document.manifest()["master"]).effects
        };
        let (old, new) = (strips(previous), strips(next));
        let (old_master, new_master) = (master(previous), master(next));
        Self::new(
            GraphIdentity {
                document: previous,
                tracks: &old,
                master: &old_master,
            },
            GraphIdentity {
                document: next,
                tracks: &new,
                master: &new_master,
            },
        )
    }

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
            let same_track = tracks
                .previous(track)
                .map(|from| (from, Row::new(previous, from)));
            let regroup = (same_track.filter(|_| from.is_none())).and_then(|(from, old)| {
                let ids = &previous.tracks[from];
                if let Some((effects, count)) = grouped_with_instrument(old, site) {
                    Some((InstrumentEdit::Grouped { effects }, count, ids, strip))
                } else {
                    let (effects, count) = grouped_with_instrument(site, old)?;
                    Some((InstrumentEdit::Ungrouped { effects }, count, strip, ids))
                }
            });
            let chain = same_track.and_then(|(from, old)| {
                if let Some((edit, count, flat, racked)) = &regroup
                    && *count != 0
                {
                    let first = flat.midi.len() - count;
                    let regroup = MidiRegroup {
                        first,
                        count: *count,
                        grouped: matches!(edit, InstrumentEdit::Grouped { .. }),
                        with_instrument: true,
                    };
                    return (flat.midi[..first] == racked.midi).then(|| MidiLink {
                        regroup: Some(regroup),
                        ..Default::default()
                    });
                }
                let ids = &previous.tracks[from].midi;
                if *ids == strip.midi {
                    midi_link(old, site)
                } else {
                    regrouped_midi((old, ids), (site, &strip.midi))
                }
            });
            midi.push(chain);
            instruments.push(match (from, regroup) {
                (Some(from), _) => InstrumentLink {
                    track: from,
                    edit: instrument_edit(Row::new(previous, from), site),
                },
                (None, Some((edit, ..))) => InstrumentLink {
                    track: same_track.map_or(0, |(from, _)| from),
                    edit,
                },
                (None, None) => InstrumentLink {
                    track: 0,
                    edit: InstrumentEdit::Fresh,
                },
            });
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
        let new = strips(next);
        let mut regrouped = Vec::new();
        for (strip, after) in new.iter().enumerate() {
            let (from, old_node, node) = if strip == next.tracks.len() {
                (previous.tracks.len(), NodeId::Master, NodeId::Master)
            } else if let Some(from) = tracks.previous(strip) {
                (from, NodeId::Track(from), NodeId::Track(strip))
            } else {
                continue;
            };
            let (before, after) = ((previous.document, &old[from]), (next.document, after));
            for (flat, racked, grouped) in [(before, after, true), (after, before, false)] {
                regrouped.extend(grouped_inserts(flat, racked).map(|(slot, count)| Regroup {
                    old: old_node,
                    next: node,
                    slot,
                    count,
                    grouped,
                }));
            }
        }
        let effects = (new.iter())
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
            regrouped: regrouped.into(),
            scenes: scene_rows(previous, next, &tracks),
            same_signature: base_signature(previous.document) == base_signature(next.document),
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

    /// Inserts that changed places with a rack.
    pub(crate) fn regrouped(&self) -> &[Regroup] {
        &self.regrouped
    }

    /// The chains of the instrument rack on a track that stays in its place in the song.
    fn instrument_rack(&self, track: usize) -> Option<&RackMap> {
        let link = self.instruments.get(track)?;
        match &link.edit {
            InstrumentEdit::Rack(map) if self.tracks.previous(track) == Some(link.track) => {
                Some(map)
            }
            _ => None,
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

fn base_signature(document: &ProjectDocument) -> MeterMarker {
    MeterMarker::base(document.manifest())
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

/// The devices that the single chain of the instrument rack in `racked` holds, if they are
/// those around the instrument of `flat`. Returns the number of effects and MIDI effects.
fn grouped_with_instrument(flat: Row<'_>, racked: Row<'_>) -> Option<(usize, usize)> {
    let (instrument, rack) = (&flat.track["instrument"], &racked.track["instrument"]);
    // A rack or an External MIDI instrument is no leaf.
    if rack["kind"] != 3 || matches!(instrument["kind"].as_i64()?, i64::MIN..=-1 | 3 | 4 | 19) {
        return None;
    }
    let state = racked.rack(rack, RackKind::Instrument)?.state;
    let [chain] = &state.chains[..] else {
        return None;
    };
    let (effects, midi) = (chain.effects.len(), chain.midi.len());
    let audio = devices(flat.track, "devices").get(..effects)?;
    let list = devices(flat.track, "midiEffects");
    let run = list.get(list.len().checked_sub(midi)?..)?;
    let same = |rows: &[Value], family, children| {
        same_devices(flat.document, rows.iter(), family, children)
    };
    (same_devices(
        flat.document,
        std::iter::once(instrument),
        Family::Instrument,
        std::slice::from_ref(&chain.instrument),
    ) && same(audio, Family::Effect, &chain.effects)
        && same(run, Family::Midi, &chain.midi)
        && run.iter().all(|row| row["kind"] != 7))
    .then_some((effects, midi))
}

/// One strip: its document, the IDs and the rows of its inserts.
type Inserts<'a> = (&'a ProjectDocument, &'a (Vec<u64>, Value));

/// The racks in `racked` that hold a run of inserts of `flat`, with the length of the run.
fn grouped_inserts<'a>(
    (flat_document, (flat_ids, flat)): Inserts<'a>,
    (document, (ids, rows)): Inserts<'a>,
) -> impl Iterator<Item = (usize, usize)> + 'a {
    ids.iter().enumerate().filter_map(move |(slot, id)| {
        if rows[slot]["builtinKind"] != 5 || flat_ids.contains(id) {
            return None;
        }
        let rack = load_rack(document, &rows[slot], RackKind::Audio, "edited rack").ok()?;
        let [chain] = &rack.chains[..] else {
            return None;
        };
        let run = slot..slot + chain.effects.len();
        let moved = flat_ids.get(run.clone())?;
        (!moved.is_empty()
            && !moved.iter().any(|id| ids.contains(id))
            && same_devices(
                flat_document,
                flat.as_array()?.get(run)?.iter(),
                Family::Effect,
                &chain.effects,
            ))
        .then_some((slot, chain.effects.len()))
    })
}

/// The run of MIDI effects that one new MIDI rack took in, or that came out of it.
fn regrouped_midi(old: (Row<'_>, &[u64]), next: (Row<'_>, &[u64])) -> Option<MidiLink> {
    let find = |(flat, flat_ids): (Row<'_>, &[u64]), (racked, ids): (Row<'_>, &[u64])| {
        let (slot, _) = (ids.iter().enumerate()).find(|(_, id)| !flat_ids.contains(id))?;
        let row = &devices(racked.track, "midiEffects")[slot];
        if row["kind"] != 6 {
            return None;
        }
        let state = racked.rack(row, RackKind::Midi)?.state;
        let [chain] = &state.chains[..] else {
            return None;
        };
        let end = slot + chain.midi.len();
        let run = devices(flat.track, "midiEffects").get(slot..end)?;
        (slot != end
            && flat_ids[..slot] == ids[..slot]
            && flat_ids[end..] == ids[slot + 1..]
            && run.iter().all(|row| row["kind"] != 7)
            && same_devices(flat.document, run.iter(), Family::Midi, &chain.midi))
        .then_some((slot, end - slot))
    };
    let (grouped, (first, count)) = match find(old, next) {
        Some(run) => (true, run),
        None => (false, find(next, old)?),
    };
    Some(MidiLink {
        regroup: Some(MidiRegroup {
            first,
            count,
            grouped,
            with_instrument: false,
        }),
        ..Default::default()
    })
}

fn instrument_edit(old: Row<'_>, next: Row<'_>) -> InstrumentEdit {
    let (before, after) = (&old.track["instrument"], &next.track["instrument"]);
    // The first edit can write out the kind of the default synth.
    let kind = |instrument: &Value| instrument["kind"].as_i64().unwrap_or(0);
    if old.track["type"] != next.track["type"] || kind(before) != kind(after) {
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
    let kind = kind(after);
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
    // The controls of a Sampler or Grain are also part of its sampler.
    let compatible = same_except(before, after, &["state", "params", "kind", "sampler"])
        // A Grain reads its root while it plays (devices/EngineDevices.cpp 497-504).
        && same_except(
            &before["sampler"],
            &after["sampler"],
            if kind == 10 {
                &["params", "rootNote"]
            } else {
                &["params"]
            },
        )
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
        regroup: None,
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

impl ndms_mixer::PlacesBefore for GraphMap {
    fn node(&self, node: NodeId) -> Option<NodeId> {
        self.node_before(node)
    }

    fn insert(&self, id: EffectId) -> Option<EffectId> {
        self.insert_before(id)
    }

    fn rack_key(&self, rack: EffectId, (drum, chain, slot): RackKeyPath) -> Option<RackKeyPath> {
        if rack.slot.is_some() {
            let (chain, slot) = self.insert(rack)?.rack.effect_before(chain, slot)?;
            return Some((None, chain, slot));
        }
        let NodeId::Track(track) = rack.node else {
            return None;
        };
        let map = self.instrument_rack(track)?;
        let (drum, map) = match drum {
            Some(drum) => {
                let (drum, map) = map.drum_before(drum)?;
                (Some(drum), map)
            }
            None => (None, map),
        };
        let (chain, slot) = map.effect_before(chain, slot)?;
        Some((drum, chain, slot))
    }

    fn part(&self, track: usize, chain: usize) -> Option<usize> {
        self.instrument_rack(track)?.chain_before(chain)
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
    /// A new tempo keeps the sample of the playhead (core/Transport.h 47-59), or its beat when a
    /// held tempo leads (core/Transport.cpp 28-46). The notes play on over a flat tempo. A changed
    /// Tempo lane ends them and starts those under a rolling playhead
    /// (render/RenderBlockLoop.cpp 396-499). Effects are not told in either case.
    ///
    /// Returns false without changing either graph when nothing can continue. The caller then
    /// seeks this graph to the playhead.
    pub fn continue_from(&mut self, previous: &mut Self, map: &GraphMap) -> bool {
        self.continue_from_with(previous, map, true, |_| {})
    }

    /// Say whether the transport rolls over the edit. Also report the tracks whose instrument
    /// still holds the notes that are played live.
    pub fn continue_from_with(
        &mut self,
        previous: &mut Self,
        map: &GraphMap,
        playing: bool,
        retained: impl FnMut(usize),
    ) -> bool {
        if self.sample_rate != previous.sample_rate
            || map.tracks.next_len() != self.tracks.len()
            || map.tracks.previous_len() != previous.tracks.len()
        {
            return false;
        }
        let last_beat = previous.session_beat();
        let mut handover = Handover::at(previous.position, previous.tempo.sample_phase());
        let retimed = !self.tempo.same_tempo(&previous.tempo);
        if retimed {
            handover.retimed = true;
            handover.after = self.tempo_position(previous);
        }
        let (frame, phase) = handover.after;
        let lane = self.tempo.has_tempo_lane() || previous.tempo.has_tempo_lane();
        let mut restarts = playing && retimed && lane;
        if let Some(next) = &mut self.midi {
            if let Some(old) = &mut previous.midi {
                let scene = old.player.scene_meter().filter(|_| map.same_signature);
                if !next.continue_edit(old, map, handover) {
                    if !retimed {
                        return false;
                    }
                    restarts = true;
                }
                next.player.set_scene_meter(scene);
            } else {
                next.seek(frame, phase, crate::Jump::INSTALL);
            }
        }
        self.continue_position_from(previous, handover.after);
        let wraps = playing && retimed && self.passed_loop(previous);
        restarts |= wraps;
        self.loop_fade.continue_from(&previous.loop_fade);
        if let (Some(next), Some(old)) = (&mut self.metronome, &previous.metronome) {
            next.continue_from(old);
            if playing && retimed && !restarts {
                next.continue_pulse_from(old);
            }
        }
        self.continue_live_preview_with(previous, |track| map.tracks.next(track));

        if let (Some(next), Some(old)) = (&mut self.waves, &mut previous.waves) {
            next.continue_from(old);
        }
        self.effects.continue_from(
            &mut previous.effects,
            map,
            &self.mixer,
            self.modulation.as_ref(),
            &self.midi_cc,
        );
        self.mixer.continue_from(&mut previous.mixer, map);
        if let (Some(next), Some(old)) = (&mut self.modulation, &mut previous.modulation) {
            next.continue_from(old, |strip| {
                if strip == map.strips() - 1 {
                    Some(map.tracks.previous_len())
                } else {
                    map.tracks.previous(strip)
                }
            });
        }
        let last_beat = retimed.then_some(last_beat);
        self.continue_tracks_from(previous, map, frame, retained);
        if let Some(last_beat) = last_beat {
            self.time_jump(self.session_beat() - last_beat);
            for track in &mut self.tracks {
                if let TrackSource::Instrument(source) = track {
                    source.chain.continue_at(frame);
                }
            }
        }
        if restarts {
            self.jump(handover.after, crate::Jump::Rolling, |_| {});
        }
        if wraps {
            self.wrap_to_loop_start();
        }
        true
    }

    fn continue_tracks_from(
        &mut self,
        previous: &mut Self,
        map: &GraphMap,
        frame: u64,
        mut retained: impl FnMut(usize),
    ) {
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
                    let automation = &next.automation;
                    let modulation = self.modulation.as_ref();
                    let cc = self.midi_cc.get(track).map_or(&[][..], Vec::as_slice);
                    kept = next.instrument.continue_from(
                        &mut old.instrument,
                        &link.edit,
                        |index| {
                            automation.drives_macro(index)
                                || modulation
                                    .is_some_and(|m| m.drives_instrument_macro(track, index))
                        },
                        |address, param| {
                            automation.drives_chain_effect(address, param)
                                || modulation.is_some_and(|m| {
                                    m.drives_instrument_audio(track, address, param)
                                })
                                || cc
                                    .iter()
                                    .any(|route| route.drives_rack_child(address, param))
                        },
                    );
                    (self.effects).regroup_with_instrument(
                        (track, &mut next.instrument),
                        (&mut previous.effects, link.track, &mut old.instrument),
                        &link.edit,
                    );
                    if kept && !moved {
                        next.continue_played_from(old);
                    }
                }
            }
            let chain = map.midi_link(track);
            next.wire.continued = false;
            // The notes that come over cables do not pass the track's own effects.
            let cabled = !moved
                && (previous.midi.as_ref()).is_some_and(|midi| midi.owns_routed_notes(link.track));
            if kept && (moved || chain.is_none() && !cabled) {
                // Nota sends no release here. A note held through a new Arpeggiator would sound
                // until the transport stops. Release it, and hold it again.
                next.release_voices((track, self.sample_rate), frame);
            }
            let Some(from) = from else {
                continue;
            };
            if let Some(chain) = chain
                && let TrackSource::Instrument(old) = &mut previous.tracks[from]
            {
                if let Some(regroup) = chain.regroup {
                    if !next.continue_regrouped_midi(old, regroup) {
                        next.release_voices((track, self.sample_rate), frame);
                    }
                } else {
                    next.chain.continue_from(&mut old.chain, chain);
                }
                std::mem::swap(&mut next.wire, &mut old.wire);
                next.wire.move_to(track);
                next.wire.continued = true;
                std::mem::swap(&mut next.loading_midi, &mut old.loading_midi);
            }
            if let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) {
                if kept && chain.is_none() {
                    midi.chase_session_track(track);
                }
                if kept && !moved {
                    midi.continue_lanes(old, (track, from));
                }
                let kept = kept && !moved && chain.is_some();
                midi.continue_notes(old, (track, from), kept);
                if kept {
                    retained(track);
                }
            }
        }
        if let Some(midi) = &mut self.midi
            && let Some(old) = &mut previous.midi
        {
            let rate = self.sample_rate;
            midi.continue_cables(old, &mut self.tracks, &map.tracks, rate, frame);
        }
        self.effects.midi_keys.join_held(&self.tracks);
    }
}
