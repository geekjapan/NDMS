// SPDX-License-Identifier: AGPL-3.0-only
// One-hop MIDI fan-in semantics adapted from Nota's RenderMidiAndSynth.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};

use crate::{LiveMidiEvent, RenderError};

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
                    .then(|| NoteOwners::new(wire_capacity, input.len()))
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

    pub(super) fn is_receiver(&self, track: usize) -> bool {
        !self.inputs[track].is_empty()
    }

    pub(super) fn has_inputs(&self) -> bool {
        self.inputs.iter().any(|inputs| !inputs.is_empty())
    }

    pub(super) fn feeds(&self, source: usize, accepts: impl Fn(usize) -> bool) -> bool {
        self.inputs
            .iter()
            .enumerate()
            .any(|(track, inputs)| inputs.contains(&source) && accepts(track))
    }

    pub(super) fn participates(&self, track: usize) -> bool {
        self.own[track].is_some()
    }

    pub(super) fn continue_notes_from(&mut self, previous: &mut Self, track: usize) {
        if self.inputs[track] != previous.inputs[track] {
            return;
        }
        let (Some(next), Some(old)) = (&mut self.notes[track], &mut previous.notes[track]) else {
            return;
        };
        // Retain the larger allocation, even when the prepared wire has grown.
        if next.held.capacity() > old.held.capacity() {
            next.held.clear();
            next.held.append(&mut old.held);
            std::mem::swap(&mut next.held, &mut old.held);
        }
        std::mem::swap(next, old);
    }

    pub(super) fn reset(&mut self, preserve_live: bool) {
        for owner in self.notes.iter_mut().flatten() {
            owner.pedals.clear();
            owner
                .held
                .retain(|note| preserve_live && note.raw_id & LIVE_NOTE_ID != 0);
        }
    }

    pub(super) fn gather(
        &mut self,
        track: usize,
        live: &[LiveMidiEvent],
        suppress_note_replays: bool,
        external: bool,
    ) -> Option<&mut Vec<MidiEvent>> {
        self.merged.clear();
        let inputs = &self.inputs[track];
        if inputs.is_empty() {
            self.merged.extend(
                self.own[track]
                    .as_ref()?
                    .iter()
                    .copied()
                    .filter(|&event| !suppress_note_replays || !is_replayed_note(event, live)),
            );
            return Some(&mut self.merged);
        }
        // Read only each source's own post-FX wire. The audio mixer can traverse
        // a different order and reciprocal MIDI sends need no topological sort.
        let owners = self.notes[track].as_mut()?;
        owners.external = external;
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
                .min_by_key(|(_, event)| (event.frame_offset, priority(*event, live)));
            let Some((wire, event)) = next else {
                return Some(&mut self.merged);
            };
            cursors[wire] += 1;
            if suppress_note_replays && is_replayed_note(event, live) {
                continue;
            }
            if !owners.apply(inputs[wire], event, &mut self.merged) {
                return None;
            }
        }
    }
}

pub(super) fn is_replayed_note(event: MidiEvent, pending: &[LiveMidiEvent]) -> bool {
    pending.iter().any(|queued| queued.replays_note(event))
}

fn priority(event: MidiEvent, replayed: &[LiveMidiEvent]) -> u8 {
    match event.kind {
        // A held pedal chased onto a newly connected wire applies before key-up.
        MidiEventKind::ControlChange {
            controller: 64 | 66 | 67,
            value: 64..,
        } if replayed.iter().any(|queued| queued.replays(event)) => 0,
        MidiEventKind::NoteOff { .. } | MidiEventKind::AllNotesOff => 1,
        MidiEventKind::NoteOn { velocity: 0, .. } => 1,
        MidiEventKind::NoteOn { .. } => 2,
        _ => 3,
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
    expression: [Option<f32>; 3],
}

struct NoteOwners {
    held: Vec<RoutedNote>,
    pedals: Vec<(usize, u8)>,
    next: u64,
    external: bool,
}

impl NoteOwners {
    fn new(capacity: usize, sources: usize) -> Result<Self, RenderError> {
        Ok(Self {
            held: allocated(capacity)?,
            pedals: allocated(sources * 3)?,
            next: 1,
            external: false,
        })
    }

    fn apply(&mut self, source: usize, mut event: MidiEvent, merged: &mut Vec<MidiEvent>) -> bool {
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } if velocity > 0 => {
                let voice_id = if self.external {
                    note_id
                } else {
                    self.next | (note_id & LIVE_NOTE_ID)
                };
                self.next = (self.next + 1) & (LIVE_NOTE_ID - 1);
                let note = RoutedNote {
                    source,
                    raw_id: note_id,
                    voice_id,
                    pitch,
                    channel: event.channel,
                    role: event.role,
                    held: true,
                    expression: [None; 3],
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
                if let Some(index) = self.held.iter().position(|note| {
                    note.held
                        && note.source == source
                        && note.raw_id == note_id
                        && note.pitch == pitch
                        && note.channel == event.channel
                        && note.role == event.role
                }) {
                    let was_current = self.current(pitch) == Some(index);
                    self.held[index].held = false;
                    self.release(pitch, event, velocity, was_current, merged)
                } else if self.external && note_id & LIVE_NOTE_ID != 0 {
                    // Replay-derived Note Offs can close an already heard delayed chord
                    // voice even though the replacement processor never re-emitted it.
                    if self.current(pitch).is_some() {
                        push_bounded(
                            &mut self.held,
                            RoutedNote {
                                source,
                                raw_id: note_id,
                                voice_id: note_id,
                                pitch,
                                role: event.role,
                                channel: event.channel,
                                held: false,
                                expression: [None; 3],
                            },
                        )
                    } else {
                        push_bounded(merged, event)
                    }
                } else {
                    true
                }
            }
            MidiEventKind::ControlChange {
                controller: controller @ (64 | 66 | 67),
                value,
            } => {
                let owner = (source, controller);
                let prior = self.pedals.iter().position(|held| *held == owner);
                if value >= 64 {
                    if prior.is_some() {
                        return !self.external || push_bounded(merged, event);
                    }
                    let already_held = self.pedals.iter().any(|&(_, cc)| cc == controller);
                    if !push_bounded(&mut self.pedals, owner) {
                        return false;
                    }
                    (!self.external && already_held) || push_bounded(merged, event)
                } else {
                    if let Some(index) = prior {
                        self.pedals.swap_remove(index);
                    }
                    (!self.external && self.pedals.iter().any(|&(_, cc)| cc == controller))
                        || push_bounded(merged, event)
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
                for controller in [64, 66, 67] {
                    let Some(index) = self
                        .pedals
                        .iter()
                        .position(|owner| *owner == (source, controller))
                    else {
                        continue;
                    };
                    self.pedals.swap_remove(index);
                    if (self.external || !self.pedals.iter().any(|&(_, cc)| cc == controller))
                        && !push_bounded(
                            merged,
                            MidiEvent {
                                kind: MidiEventKind::ControlChange {
                                    controller,
                                    value: 0,
                                },
                                ..event
                            },
                        )
                    {
                        return false;
                    }
                }
                pitches.into_iter().enumerate().all(|(pitch, release)| {
                    !release || self.release(pitch as u8, event, 0, true, merged)
                })
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => {
                let owns_note =
                    |note: &RoutedNote| note.held && note.source == source && note.pitch == pitch;
                let index = self
                    .held
                    .iter()
                    .rposition(|note| owns_note(note) && note.raw_id == note_id)
                    .or_else(|| {
                        (note_id & LIVE_NOTE_ID != 0)
                            .then(|| self.held.iter().rposition(owns_note))
                            .flatten()
                    });
                if let Some(index) = index {
                    let note = &mut self.held[index];
                    note.expression[dimension as usize] = Some(value);
                    event.kind = MidiEventKind::Expression {
                        note_id: note.voice_id,
                        pitch,
                        dimension,
                        value,
                    };
                    if self.current(pitch) == Some(index) {
                        return push_bounded(merged, event);
                    }
                }
                true
            }
            _ => push_bounded(merged, event),
        }
    }

    fn current(&self, pitch: u8) -> Option<usize> {
        self.held
            .iter()
            .rposition(|note| note.held && note.pitch == pitch)
    }

    fn release(
        &mut self,
        pitch: u8,
        event: MidiEvent,
        velocity: u8,
        restore: bool,
        merged: &mut Vec<MidiEvent>,
    ) -> bool {
        if let Some(index) = self.current(pitch) {
            let note = &self.held[index];
            return !restore
                || [
                    ExpressionDimension::Pitch,
                    ExpressionDimension::Pressure,
                    ExpressionDimension::Timbre,
                ]
                .into_iter()
                .zip(note.expression)
                .all(|(dimension, value)| {
                    value.is_none_or(|value| {
                        push_bounded(
                            merged,
                            MidiEvent {
                                track: note.source,
                                channel: note.channel,
                                role: note.role,
                                kind: MidiEventKind::Expression {
                                    note_id: note.voice_id,
                                    pitch,
                                    dimension,
                                    value,
                                },
                                ..event
                            },
                        )
                    })
                });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routed_switch_stays_down_until_the_last_source_releases() {
        let mut owners = NoteOwners::new(4, 2).unwrap();
        let mut merged = Vec::with_capacity(4);
        for (source, value) in [(0, 127), (1, 127), (0, 0), (1, 0)] {
            assert!(owners.apply(
                source,
                MidiEvent {
                    frame_offset: 0,
                    track: source,
                    role: 0,
                    channel: 0,
                    kind: MidiEventKind::ControlChange {
                        controller: 64,
                        value
                    },
                },
                &mut merged
            ));
        }
        assert_eq!(merged.len(), 2);
        assert_eq!(
            merged[0].kind,
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127
            }
        );
        assert_eq!(
            merged[1].kind,
            MidiEventKind::ControlChange {
                controller: 64,
                value: 0
            }
        );
    }

    #[test]
    fn only_the_current_source_expresses_a_shared_pitch() {
        let mut owners = NoteOwners::new(8, 2).unwrap();
        let mut out = Vec::with_capacity(8);
        let on = MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: 100,
        };
        let bend = |value| MidiEventKind::Expression {
            note_id: 1,
            pitch: 60,
            dimension: ExpressionDimension::Pitch,
            value,
        };
        let mut push = |source, kind| {
            out.clear();
            assert!(owners.apply(
                source,
                MidiEvent {
                    track: source,
                    channel: 0,
                    role: 0,
                    frame_offset: 0,
                    kind,
                },
                &mut out
            ));
            out.first().map(|event| event.kind)
        };
        push(0, on);
        push(1, on);
        assert_eq!(push(0, bend(-7.0)), None);
        assert!(matches!(
            push(1, bend(7.0)),
            Some(MidiEventKind::Expression {
                note_id: 2,
                value: 7.0,
                ..
            })
        ));
        assert!(matches!(
            push(
                1,
                MidiEventKind::NoteOff {
                    note_id: 1,
                    pitch: 60,
                    velocity: 0
                }
            ),
            Some(MidiEventKind::Expression {
                note_id: 1,
                value: -7.0,
                ..
            })
        ));
    }
}
