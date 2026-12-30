// SPDX-License-Identifier: AGPL-3.0-only
// Key and pedal ownership follows Nota ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use ndms_midi::MidiEventKind;

pub(crate) const PEDALS: [u8; 3] = [64, 66, 67];
const OWNERS: usize = 4;
const PHONES: u64 = 0xa000_0000_0000_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Input {
    pub device: u64,
    pub channel: u8,
}

/// The device of an input is the ID of its note 0, so its notes keep their own IDs.
impl Input {
    pub(crate) const KEYBOARD: Self = Self {
        device: 0xc000_0000_0000_0000,
        channel: 0,
    };
    pub(crate) const GAMEPAD: Self = Self {
        device: 0xc000_0000_0000_0100,
        channel: 0,
    };

    pub(crate) fn port(id: i32, channel: u8) -> Self {
        Self {
            device: 0x8000_0000_0000_0000
                | (u64::from(id as u32) << 11)
                | (u64::from(channel) << 7),
            channel,
        }
    }

    /// The IDs of phone notes start with 101, apart from live controllers and scheduled
    /// keyswitches. Remote connections are numbered below 2^54.
    pub(crate) fn remote(connection: u64, channel: u8) -> Self {
        Self {
            device: PHONES | (connection << 7),
            channel,
        }
    }

    pub(crate) fn is_phone(self) -> bool {
        self.device >> 61 == PHONES >> 61
    }

    fn is_phone_client(self) -> bool {
        self.is_phone() && self.device != PHONES
    }

    /// Who plays this input. Phones address a track, so all of them are one player
    /// (render/RenderLiveMidi.cpp:610).
    pub(crate) fn player(self) -> Self {
        let phone = self.is_phone();
        Self {
            device: if phone { PHONES } else { self.device },
            ..self
        }
    }

    pub(crate) fn note_id(self, pitch: u8) -> u64 {
        self.device | u64::from(pitch)
    }

    pub(crate) fn press(self, pitch: u8, velocity: f32) -> MidiEventKind {
        MidiEventKind::NoteOn {
            note_id: self.note_id(pitch),
            pitch,
            velocity,
        }
    }

    pub(crate) fn lift(self, pitch: u8, velocity: u8) -> MidiEventKind {
        note_off(self.note_id(pitch), pitch, velocity)
    }
}

/// A key that is down on the computer keyboard, a gamepad or Remote.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Press {
    pub at: u64,
    /// The track Remote plays. The other inputs play every armed track.
    pub track: Option<usize>,
    pub input: Input,
    pub kind: MidiEventKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dial {
    Controller(u8),
    Bend,
    Pressure,
}

/// The keys that inputs hold down and where they left each controller.
/// A take that starts now begins with them (render/RenderLiveMidi.cpp:645-705).
#[derive(Clone, Default)]
pub(crate) struct Down {
    keys: Vec<(Option<u64>, Input, MidiEventKind)>,
    dials: Vec<(u64, Input, Dial, MidiEventKind)>,
}

impl Down {
    /// Follow one message. A key keeps when it went down if the transport is `rolling`.
    pub(crate) fn fold(&mut self, at: u64, rolling: bool, input: Input, kind: MidiEventKind) {
        let dial = match kind {
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } => {
                self.lift(input, pitch);
                if velocity > 0.0 {
                    self.keys.push((rolling.then_some(at), input, kind));
                }
                return;
            }
            MidiEventKind::NoteOff { pitch, .. } => return self.lift(input, pitch),
            MidiEventKind::AllNotesOff
            | MidiEventKind::ControlChange {
                controller: 120 | 123,
                ..
            } => return self.keys.retain(|&(_, owner, _)| owner != input),
            MidiEventKind::ControlChange {
                controller: 6 | 38 | 96..=101 | 121..,
                ..
            } => return,
            MidiEventKind::ControlChange { controller, .. } => Dial::Controller(controller),
            MidiEventKind::PitchBend { .. } => Dial::Bend,
            MidiEventKind::ChannelPressure { .. } => Dial::Pressure,
            _ => return,
        };
        self.dials
            .retain(|&(_, owner, moved, _)| (owner, moved) != (input, dial));
        self.dials.push((at, input, dial, kind));
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The same keys and controllers on `device`. A key keeps when it went down only if the
    /// transport has been running since.
    pub(crate) fn played_by(mut self, device: u64, rolling_since: Option<u64>) -> Self {
        for (at, input, _) in &mut self.keys {
            *at = at.filter(|&at| rolling_since.is_some_and(|start| at >= start));
            input.device = device;
        }
        for (_, input, ..) in &mut self.dials {
            input.device = device;
        }
        self
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = (Option<u64>, Input, MidiEventKind)> + '_ {
        self.keys.iter().copied()
    }

    /// The messages that set the controllers again, each with when it was moved.
    pub(crate) fn controllers(&self) -> Vec<(u64, (Input, MidiEventKind))> {
        self.dials
            .iter()
            .map(|&(at, input, _, kind)| (at, (input, kind)))
            .collect()
    }

    fn lift(&mut self, input: Input, pitch: u8) {
        self.keys.retain(|&(_, owner, kind)| {
            owner != input
                || !matches!(kind, MidiEventKind::NoteOn { pitch: held, .. } if held == pitch)
        });
    }
}

struct Key {
    channel: u8,
    owners: Vec<Input>,
    active: Vec<u64>,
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
                    channel: input.channel,
                    owners: Vec::new(),
                    active: Vec::new(),
                });
                let sounding = !key.owners.is_empty();
                if !key.owners.contains(&input) {
                    if key.owners.len() == OWNERS {
                        key.owners.remove(0);
                    }
                    key.owners.push(input);
                }
                // The only player that holds a key strikes it again. Remote clients keep their
                // own note IDs so each phone's release reaches the instrument directly while
                // another phone's key stays pressed (RemoteHub.cs:153, Synth.cpp:153-154).
                let player = input.player();
                if !sounding || key.owners.iter().all(|owner| owner.player() == player) {
                    let id = if !sounding || input.is_phone_client() {
                        if !key.active.contains(&note_id) {
                            key.active.push(note_id);
                        }
                        note_id
                    } else {
                        key.active[0]
                    };
                    emit(
                        key.channel,
                        MidiEventKind::NoteOn {
                            note_id: id,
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
                    && let Some(id) = key
                        .active
                        .iter()
                        .copied()
                        .find(|&id| id == input.note_id(pitch))
                        .or_else(|| key.active.first().copied())
                {
                    emit(
                        key.channel,
                        MidiEventKind::Expression {
                            note_id: id,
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

    /// Strike a key that `input` still holds after its voice was lost.
    pub(crate) fn restore(
        &mut self,
        input: Input,
        press: MidiEventKind,
        mut emit: impl FnMut(u8, MidiEventKind),
    ) {
        let MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity,
        } = press
        else {
            return;
        };
        let key = self.keys.entry(pitch).or_insert_with(|| Key {
            channel: input.channel,
            owners: Vec::new(),
            active: Vec::new(),
        });
        if !key.owners.contains(&input) && key.owners.len() < OWNERS {
            key.owners.push(input);
        }
        let id = if key.active.is_empty() || input.is_phone_client() {
            if !key.active.contains(&note_id) {
                key.active.push(note_id);
            }
            note_id
        } else {
            key.active[0]
        };
        emit(
            key.channel,
            MidiEventKind::NoteOn {
                note_id: id,
                pitch,
                velocity,
            },
        );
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
            let mut left_phones = Vec::new();
            key.owners.retain(|&owner| {
                if leaves(owner) {
                    if owner.is_phone_client() {
                        left_phones.push(owner.note_id(pitch));
                    }
                    false
                } else {
                    true
                }
            });
            let held = !key.owners.is_empty();
            if !held {
                for id in key.active.drain(..) {
                    emit(key.channel, note_off(id, pitch, 0));
                }
            } else if !left_phones.is_empty()
                && key.owners.iter().all(|owner| owner.is_phone_client())
            {
                for id in left_phones {
                    if let Some(pos) = key.active.iter().position(|&active| active == id) {
                        key.active.remove(pos);
                        emit(key.channel, note_off(id, pitch, 0));
                    }
                }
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
        let had = key.owners.contains(&input);
        key.owners.retain(|&owner| owner != input);
        if key.owners.is_empty() {
            for id in key.active.drain(..) {
                emit(key.channel, note_off(id, pitch, velocity));
            }
            self.keys.remove(&pitch);
        } else if had
            && input.is_phone_client()
            && key.owners.iter().all(|owner| owner.is_phone_client())
        {
            let id = input.note_id(pitch);
            if let Some(pos) = key.active.iter().position(|&active| active == id) {
                key.active.remove(pos);
                emit(key.channel, note_off(id, pitch, velocity));
            }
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
