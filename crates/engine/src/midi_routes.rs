// SPDX-License-Identifier: AGPL-3.0-only
// One-hop MIDI fan-in semantics adapted from Nota's RenderMidiAndSynth.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi::{MidiEvent, MidiEventKind};

use crate::RenderError;

use super::{MAX_MIDI_SOURCES, allocated, push_bounded};

pub(super) struct MidiRoutes {
    inputs: Vec<Vec<usize>>,
    own: Vec<Option<Vec<MidiEvent>>>,
    merged: Vec<MidiEvent>,
    notes: Vec<Option<NoteOwners>>,
}

impl MidiRoutes {
    pub(super) fn new(
        mut inputs: Vec<Vec<usize>>,
        wire_capacity: usize,
        key_sources: impl Iterator<Item = usize>,
    ) -> Result<Option<Self>, RenderError> {
        let mut required = vec![false; inputs.len()];
        let mut max_wires = 0;
        for source in key_sources {
            *required.get_mut(source).ok_or_else(|| {
                RenderError::InvalidSetting("MIDI sidechain source does not exist".into())
            })? = true;
            max_wires = 1;
        }
        for (receiver, input) in inputs.iter_mut().enumerate() {
            if input.is_empty() {
                continue;
            }
            input.push(receiver);
            input.sort_unstable();
            max_wires = max_wires.max(input.len());
            for &source in input.iter() {
                required[source] = true;
            }
        }
        if max_wires == 0 {
            return Ok(None);
        }
        let own = required
            .into_iter()
            .map(|required| required.then(|| allocated(wire_capacity)).transpose())
            .collect::<Result<_, _>>()?;
        let capacity = wire_capacity
            .checked_mul(max_wires)
            .ok_or(RenderError::MidiCapacity)?;
        let notes = inputs
            .iter()
            .map(|input| {
                (!input.is_empty())
                    .then(|| NoteOwners::new(wire_capacity))
                    .transpose()
            })
            .collect::<Result<_, _>>()?;
        Ok(Some(Self {
            inputs,
            own,
            merged: allocated(
                capacity
                    .checked_add(wire_capacity)
                    .ok_or(RenderError::MidiCapacity)?,
            )?,
            notes,
        }))
    }

    pub(super) fn wires(&mut self) -> &mut [Option<Vec<MidiEvent>>] {
        &mut self.own
    }

    pub(super) fn participates(&self, track: usize) -> bool {
        self.own[track].is_some()
    }

    pub(super) fn reset(&mut self, preserve_live: bool) {
        for owner in self.notes.iter_mut().flatten() {
            owner
                .held
                .retain(|note| preserve_live && note.raw_id & LIVE_NOTE_ID != 0);
        }
    }

    pub(super) fn gather(&mut self, track: usize) -> Option<&mut Vec<MidiEvent>> {
        self.merged.clear();
        let inputs = &self.inputs[track];
        if inputs.is_empty() {
            self.merged.extend_from_slice(self.own[track].as_ref()?);
            return Some(&mut self.merged);
        }

        // Read only each source's own post-FX wire. The audio mixer can traverse
        // a different order and reciprocal MIDI sends need no topological sort.
        let owners = self.notes[track].as_mut()?;
        let mut cursors = [0; MAX_MIDI_SOURCES + 1];
        loop {
            let next = inputs
                .iter()
                .zip(&cursors)
                .enumerate()
                .filter_map(|(wire, (&source, &cursor))| {
                    let event = *self.own[source].as_ref()?.get(cursor)?;
                    Some((wire, event))
                })
                .min_by_key(|(_, event)| (event.frame_offset, priority(event.kind)));
            let Some((wire, event)) = next else {
                return Some(&mut self.merged);
            };
            cursors[wire] += 1;
            if !owners.apply(inputs[wire], event, &mut self.merged) {
                return None;
            }
        }
    }
}

fn priority(kind: MidiEventKind) -> u8 {
    match kind {
        MidiEventKind::NoteOff { .. } | MidiEventKind::AllNotesOff => 0,
        MidiEventKind::NoteOn { velocity: 0, .. } => 0,
        MidiEventKind::NoteOn { .. } => 1,
        _ => 2,
    }
}

const LIVE_NOTE_ID: u64 = 1 << 63;

struct RoutedNote {
    source: usize,
    raw_id: u64,
    voice_id: u64,
    pitch: u8,
    role: u16,
    channel: u8,
    held: bool,
}

struct NoteOwners {
    held: Vec<RoutedNote>,
    next: u64,
}

impl NoteOwners {
    fn new(capacity: usize) -> Result<Self, RenderError> {
        Ok(Self {
            held: allocated(capacity)?,
            next: 1,
        })
    }

    fn apply(&mut self, source: usize, mut event: MidiEvent, merged: &mut Vec<MidiEvent>) -> bool {
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } if velocity > 0 => {
                let voice_id = self.next | (note_id & LIVE_NOTE_ID);
                self.next = (self.next + 1) & (LIVE_NOTE_ID - 1);
                let note = RoutedNote {
                    source,
                    raw_id: note_id,
                    voice_id,
                    pitch,
                    channel: event.channel,
                    role: event.role,
                    held: true,
                };
                event.kind = MidiEventKind::NoteOn {
                    note_id: voice_id,
                    pitch,
                    velocity,
                };
                push_bounded(&mut self.held, note) && push_bounded(merged, event)
            }
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            }
            | MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity,
            } => {
                if let Some(note) = self.held.iter_mut().find(|note| {
                    note.held
                        && note.source == source
                        && note.raw_id == note_id
                        && note.pitch == pitch
                        && note.channel == event.channel
                        && note.role == event.role
                }) {
                    note.held = false;
                    self.release(pitch, event, velocity, merged)
                } else {
                    true
                }
            }
            MidiEventKind::AllNotesOff => {
                let mut pitches = [false; 128];
                for note in &mut self.held {
                    if note.source == source && note.held {
                        note.held = false;
                        pitches[note.pitch as usize] = true;
                    }
                }
                pitches
                    .into_iter()
                    .enumerate()
                    .all(|(pitch, release)| !release || self.release(pitch as u8, event, 0, merged))
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => {
                if let Some(note) = self.held.iter().rfind(|note| {
                    note.held
                        && note.source == source
                        && note.raw_id == note_id
                        && note.pitch == pitch
                }) {
                    event.kind = MidiEventKind::Expression {
                        note_id: note.voice_id,
                        pitch,
                        dimension,
                        value,
                    };
                    push_bounded(merged, event)
                } else {
                    true
                }
            }
            _ => push_bounded(merged, event),
        }
    }

    fn release(
        &mut self,
        pitch: u8,
        event: MidiEvent,
        velocity: u8,
        merged: &mut Vec<MidiEvent>,
    ) -> bool {
        if self
            .held
            .iter()
            .any(|note| note.held && note.pitch == pitch)
        {
            return true;
        }

        // Each onset reaches the instrument. When the pitch's last owner lifts,
        // release all of its voices with the distinct IDs given at their onsets.
        let mut complete = true;
        self.held.retain(|note| {
            if note.pitch != pitch {
                return true;
            }
            complete &= push_bounded(
                merged,
                MidiEvent {
                    track: note.source,
                    channel: note.channel,
                    role: note.role,
                    kind: MidiEventKind::NoteOff {
                        note_id: note.voice_id,
                        pitch,
                        velocity,
                    },
                    ..event
                },
            );
            false
        });
        complete
    }
}
