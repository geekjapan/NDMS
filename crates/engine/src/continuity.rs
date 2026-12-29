// SPDX-License-Identifier: AGPL-3.0-only

//! What a replacement graph takes over from the graph that is playing.
//!
//! Nota clones only the shell of an edited track and shares every state object
//! (core/EngineLifecycle.cpp, `cloneTrack` 166-219). Undo and Redo publish the restored tracks
//! with the same objects (core/EngineHistory.cpp 88-125). Here each edit prepares a new graph,
//! so the control thread matches both graphs by ID and the audio thread moves the state.

use ndms_mixer::{EffectId, NodeId};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::{Renderer, TrackMap, TrackSource};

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
    instruments: Box<[Carried]>,
    midi: Box<[bool]>,
    // One list per track, then Master. Each names the previous strip and slot of an insert.
    effects: Box<[Box<[Option<InsertLink>]>]>,
}

/// What happens to the voices of a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Carried {
    /// A new or replaced device starts silent.
    Fresh,
    Kept,
    /// The bypass switch fades the voices out over one block.
    Faded,
}

#[derive(Clone, Debug)]
struct InsertLink {
    strip: usize,
    slot: usize,
    // Controls that the edit changed, applied to the running device.
    controls: Box<[(u32, f32)]>,
}

/// These fields route audio or MIDI to a device. They are not part of the device.
const ROUTING: [&str; 6] = [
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
    let ignored = |key: &str| ROUTING.contains(&key) || ignored.contains(&key);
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
        let row = |graph: GraphIdentity<'_>, track: usize| {
            graph.document.manifest()["tracks"][track].clone()
        };
        let mut instruments = Vec::with_capacity(next.tracks.len());
        let mut midi = Vec::with_capacity(next.tracks.len());
        for (track, strip) in next.tracks.iter().enumerate() {
            let Some(from) = tracks.previous(track) else {
                instruments.push(Carried::Fresh);
                midi.push(false);
                continue;
            };
            let before = &previous.tracks[from];
            let (old_row, row) = (row(previous, from), row(next, track));
            instruments.push(if before.instrument != strip.instrument {
                Carried::Fresh
            } else {
                carried_instrument(previous.document, &old_row, next.document, &row)
            });
            midi.push(before.midi == strip.midi && same_midi_chain(&old_row, &row));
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
                        let controls = changed_controls(&old[strip].1[from], &rows[slot])?;
                        Some(InsertLink {
                            strip,
                            slot: from,
                            controls,
                        })
                    })
                    .collect()
            })
            .collect();
        Self {
            tracks,
            instruments: instruments.into(),
            midi: midi.into(),
            effects,
        }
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

    /// The previous place of an insert, with the controls that changed.
    pub(crate) fn insert_before(&self, id: EffectId) -> Option<(EffectId, &[(u32, f32)])> {
        let strip = self.effects.get(self.next_strip(id.node))?;
        let link = strip.get(id.slot?)?.as_ref()?;
        // Master is the last strip of the previous graph too.
        let node = if link.strip == self.tracks.previous_len() {
            NodeId::Master
        } else {
            NodeId::Track(link.strip)
        };
        let id = EffectId {
            node,
            slot: Some(link.slot),
        };
        Some((id, &link.controls))
    }

    /// Whether the notes held on this track go through the same MIDI effects as before.
    pub(crate) fn keeps_midi(&self, track: usize) -> bool {
        self.midi[track]
    }

    /// Where the held notes of a previous track continue. The notes of a changed MIDI chain
    /// enter the new chain again.
    pub(crate) fn notes_after(&self, previous: usize) -> Option<usize> {
        self.tracks.next(previous).filter(|&track| self.midi[track])
    }
}

fn carried_instrument(
    old_document: &ProjectDocument,
    old_track: &Value,
    document: &ProjectDocument,
    track: &Value,
) -> Carried {
    let (old, next) = (&old_track["instrument"], &track["instrument"]);
    if old_track["type"] != track["type"] || old["kind"] != next["kind"] {
        return Carried::Fresh;
    }
    match (bypassed(old), bypassed(next)) {
        // The audition of a bypassed instrument has no voices to keep.
        (true, false) => return Carried::Fresh,
        (false, true) if same_except(old, next, &["bypassed"]) => return Carried::Faded,
        (false, true) => return Carried::Fresh,
        _ => {}
    }
    if same_except(old, next, &[]) {
        return Carried::Kept;
    }
    let kind = next["kind"].as_i64().unwrap_or(0) as i32;
    let compatible = same_except(old, next, &["state", "params"])
        && ndms_instruments::compatible_control_edit(kind, (old_document, old), (document, next))
            .unwrap_or(false);
    if compatible {
        Carried::Kept
    } else {
        Carried::Fresh
    }
}

/// A changed chain resets every MIDI effect of the track (core/EngineLifecycle.cpp,
/// `publishRaw` 528-577, and render/RenderMidiAndSynth.cpp 653-661). A changed control does not.
fn same_midi_chain(old: &Value, next: &Value) -> bool {
    let (old, next) = (devices(old, "midiEffects"), devices(next, "midiEffects"));
    old.len() == next.len()
        && old
            .iter()
            .zip(next)
            .all(|(old, next)| same_except(old, next, &["params"]))
}

/// The controls to set on the running effect, or `None` when it has to start again.
fn changed_controls(old: &Value, next: &Value) -> Option<Box<[(u32, f32)]>> {
    if bypassed(old) || bypassed(next) || !same_except(old, next, &["params"]) {
        return None;
    }
    let kind = next["builtinKind"].as_u64().unwrap_or(0) as u32;
    let (old, next) = (&old["params"], &next["params"]);
    if old == next {
        return Some(Box::default());
    }
    let parameters = ndms_effects::builtin_parameters(kind)?;
    let value = |row: &Value, index: usize| {
        (row[index].as_f64()).map_or(parameters[index].default, |value| value as f32)
    };
    let live = |row: &Value, index| {
        ndms_effects::builtin_parameter_mappable_with(kind, index, |index| {
            row[index].as_f64().map(|value| value as f32)
        })
    };
    (0..parameters.len())
        .filter(|&index| value(old, index) != value(next, index))
        .map(|index| {
            // A control that sets up the device has no running value.
            (live(old, index) && live(next, index)).then(|| (index as u32, value(next, index)))
        })
        .collect()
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
        self.continue_live_preview_with(previous, |track| map.tracks.next(track));

        if let Some(old) = &mut previous.insert_waves {
            old.reclaim(&mut previous.effects);
            if let Some(next) = &mut self.insert_waves {
                next.continue_from(old, &previous.effects, |id| Some(map.insert_before(id)?.0));
            }
        }
        self.effects.continue_from(&mut previous.effects, map);
        self.mixer.continue_from(
            &mut previous.mixer,
            |node| map.node_before(node),
            |id| Some(map.insert_before(id)?.0),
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
            let Some(from) = map.tracks.previous(track) else {
                continue;
            };
            let (TrackSource::Instrument(next), TrackSource::Instrument(old)) =
                (&mut self.tracks[track], &mut previous.tracks[from])
            else {
                continue;
            };
            let kept = match map.instruments[track] {
                Carried::Fresh => false,
                Carried::Kept => next.instrument.continue_unchanged(&mut old.instrument),
                Carried::Faded => {
                    next.fade_from(old);
                    self.bypass_fade_track = Some(track);
                    false
                }
            };
            if kept && !map.keeps_midi(track) {
                // Nota sends no release here. A note held through a new Arpeggiator would sound
                // until the transport stops. Release it, and hold it again.
                next.release_voices((track, self.sample_rate), frame);
            }
            if map.keeps_midi(track) {
                next.chain.continue_midi_routing_from(&mut old.chain);
                std::mem::swap(&mut next.wire, &mut old.wire);
            }
            if let (Some(midi), Some(old)) = (&mut self.midi, &mut previous.midi) {
                midi.continue_notes(old, (track, from), kept && map.keeps_midi(track), map);
            }
        }
    }
}
