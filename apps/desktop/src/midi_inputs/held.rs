// SPDX-License-Identifier: AGPL-3.0-only
// Key and pedal ownership follows Nota ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use ndms_midi::MidiEventKind;

const PEDALS: [u8; 3] = [64, 66, 67];
const OWNERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Input {
    pub device: u64,
    pub channel: u8,
}

struct Key {
    note_id: u64,
    channel: u8,
    owners: Vec<Input>,
}

#[derive(Default)]
struct Pedal {
    down: BTreeSet<Input>,
    /// Channels let go while another input kept the pedal down.
    waiting: u16,
}

/// The inputs that hold each key and pedal of one track. Inputs on one key play one note:
/// the first press starts it and the last input to let go ends it.
#[derive(Default)]
pub(crate) struct Held {
    keys: BTreeMap<u8, Key>,
    pedals: [Pedal; PEDALS.len()],
}

impl Pedal {
    fn lift(&mut self, controller: u8, value: u8, emit: &mut impl FnMut(u8, MidiEventKind)) {
        if !self.down.is_empty() {
            return;
        }
        let waiting = std::mem::take(&mut self.waiting);
        for channel in (0..16).filter(|channel| waiting & (1 << channel) != 0) {
            emit(channel, MidiEventKind::ControlChange { controller, value });
        }
    }
}

impl Held {
    /// Pass on what the track should hear. `emit` receives the channel of the sounding note.
    pub(crate) fn play(
        &mut self,
        input: Input,
        kind: MidiEventKind,
        mut emit: impl FnMut(u8, MidiEventKind),
    ) {
        match kind {
            MidiEventKind::NoteOn {
                pitch,
                velocity: 0.0,
                ..
            } => self.let_go(input, pitch, 0, &mut emit),
            MidiEventKind::NoteOff {
                pitch, velocity, ..
            } => self.let_go(input, pitch, velocity, &mut emit),
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => {
                let key = self.keys.entry(pitch).or_insert_with(|| Key {
                    note_id,
                    channel: input.channel,
                    owners: Vec::new(),
                });
                let sounding = !key.owners.is_empty();
                if !key.owners.contains(&input) {
                    if key.owners.len() == OWNERS {
                        key.owners.remove(0);
                    }
                    key.owners.push(input);
                }
                // The only input that holds a key strikes it again.
                if !sounding || key.owners.len() == 1 {
                    emit(
                        key.channel,
                        MidiEventKind::NoteOn {
                            note_id: key.note_id,
                            pitch,
                            velocity,
                        },
                    );
                }
            }
            MidiEventKind::Expression {
                pitch,
                dimension,
                value,
                ..
            } => {
                if let Some(key) = self.keys.get(&pitch)
                    && key.owners.contains(&input)
                {
                    emit(
                        key.channel,
                        MidiEventKind::Expression {
                            note_id: key.note_id,
                            pitch,
                            dimension,
                            value,
                        },
                    );
                }
            }
            MidiEventKind::ControlChange { controller, value } if PEDALS.contains(&controller) => {
                let pedal = PEDALS.iter().position(|&pedal| pedal == controller);
                let pedal = &mut self.pedals[pedal.expect("checked pedal")];
                if value >= 64 {
                    pedal.down.insert(input);
                    pedal.waiting &= !(1 << input.channel);
                    emit(input.channel, kind);
                } else {
                    pedal.down.remove(&input);
                    pedal.waiting |= 1 << input.channel;
                    pedal.lift(controller, value, &mut emit);
                }
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::ControlChange {
                controller: 120 | 123,
                ..
            } => self.release_keys(|owner| owner.channel == input.channel, emit),
            _ => emit(input.channel, kind),
        }
    }

    /// Drop a key whose note never started.
    pub(crate) fn forget(&mut self, pitch: u8) {
        self.keys.remove(&pitch);
    }

    /// End the keys that only the leaving inputs hold.
    pub(crate) fn release_keys(
        &mut self,
        leaves: impl Fn(Input) -> bool,
        mut emit: impl FnMut(u8, MidiEventKind),
    ) {
        self.keys.retain(|&pitch, key| {
            key.owners.retain(|&owner| !leaves(owner));
            let held = !key.owners.is_empty();
            if !held {
                emit(key.channel, note_off(key.note_id, pitch, 0));
            }
            held
        });
    }

    /// Lift the pedals that only the leaving inputs hold.
    pub(crate) fn release_pedals(
        &mut self,
        leaves: impl Fn(Input) -> bool,
        mut emit: impl FnMut(u8, MidiEventKind),
    ) {
        for (pedal, controller) in self.pedals.iter_mut().zip(PEDALS) {
            let waiting = &mut pedal.waiting;
            pedal.down.retain(|&owner| {
                let leaving = leaves(owner);
                *waiting |= u16::from(leaving) << owner.channel;
                !leaving
            });
            pedal.lift(controller, 0, &mut emit);
        }
    }

    fn let_go(
        &mut self,
        input: Input,
        pitch: u8,
        velocity: u8,
        emit: &mut impl FnMut(u8, MidiEventKind),
    ) {
        let Some(key) = self.keys.get_mut(&pitch) else {
            return;
        };
        key.owners.retain(|&owner| owner != input);
        if key.owners.is_empty() {
            emit(key.channel, note_off(key.note_id, pitch, velocity));
            self.keys.remove(&pitch);
        }
    }
}

fn note_off(note_id: u64, pitch: u8, velocity: u8) -> MidiEventKind {
    MidiEventKind::NoteOff {
        note_id,
        pitch,
        velocity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: Input = Input {
        device: 7,
        channel: 0,
    };
    const RIGHT: Input = Input {
        device: 9,
        channel: 3,
    };

    fn on(input: Input) -> MidiEventKind {
        MidiEventKind::NoteOn {
            note_id: input.device,
            pitch: 60,
            velocity: 0.5,
        }
    }

    fn heard(held: &mut Held, input: Input, kind: MidiEventKind) -> Vec<(u8, MidiEventKind)> {
        let mut events = Vec::new();
        held.play(input, kind, |channel, kind| events.push((channel, kind)));
        events
    }

    fn cc(controller: u8, value: u8) -> MidiEventKind {
        MidiEventKind::ControlChange { controller, value }
    }

    #[test]
    fn a_key_two_inputs_hold_is_one_note_that_only_its_last_holder_strikes_or_ends() {
        let mut held = Held::default();
        assert_eq!(heard(&mut held, LEFT, on(LEFT)), [(0, on(LEFT))]);
        assert_eq!(heard(&mut held, RIGHT, on(RIGHT)), []);
        assert_eq!(heard(&mut held, LEFT, on(LEFT)), []);
        assert_eq!(heard(&mut held, LEFT, note_off(7, 60, 5)), []);
        // The remaining input plays the voice the first press started.
        assert_eq!(heard(&mut held, RIGHT, on(RIGHT)), [(0, on(LEFT))]);
        let end = heard(&mut held, RIGHT, note_off(9, 60, 6));
        assert_eq!(end, [(0, note_off(7, 60, 6))]);
        assert_eq!(heard(&mut held, RIGHT, note_off(9, 60, 6)), []);
    }

    #[test]
    fn a_leaving_input_ends_only_what_no_other_input_holds() {
        let mut held = Held::default();
        for input in [LEFT, RIGHT] {
            heard(&mut held, input, on(input));
            heard(&mut held, input, cc(64, 127));
        }
        heard(&mut held, LEFT, cc(67, 90));
        let mut events = Vec::new();
        held.release_keys(|input| input == LEFT, |_, kind| events.push(kind));
        held.release_pedals(|input| input == LEFT, |_, kind| events.push(kind));
        assert_eq!(events, [cc(67, 0)]);
        held.release_keys(|_| true, |_, kind| events.push(kind));
        assert_eq!(events[1..], [note_off(7, 60, 0)]);
    }

    #[test]
    fn a_pedal_lifts_on_every_channel_once_its_last_input_lets_go() {
        for controller in PEDALS {
            let mut held = Held::default();
            for input in [LEFT, RIGHT] {
                heard(&mut held, input, cc(controller, 127));
            }
            assert_eq!(heard(&mut held, RIGHT, cc(controller, 0)), []);
            assert_eq!(
                heard(&mut held, LEFT, cc(controller, 12)),
                [(0, cc(controller, 12)), (3, cc(controller, 12))]
            );
        }
    }
}
