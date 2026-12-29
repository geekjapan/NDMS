// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind, PedalRoutes};
use ndms_plugins::{MidiEvent as Message, wire::MAX_MIDI_EVENTS};

const MAX_KEYS: usize = 512;
const MAX_DEFERRED_RELEASES: usize = MAX_KEYS + 256;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    id: u64,
    channel: u8,
    pitch: u8,
    articulation: bool,
}

pub(super) struct MidiBlock {
    keys: [Option<Key>; MAX_KEYS],
    releasing: [bool; MAX_KEYS],
    messages: [Message; MAX_MIDI_EVENTS],
    len: usize,
    pedals: [PedalRoutes; 2],
    deferred: VecDeque<Message>,
    suppressed: Vec<Key>,
    dropped: bool,
}

impl MidiBlock {
    pub(super) fn new() -> Self {
        Self {
            keys: [None; MAX_KEYS],
            releasing: [false; MAX_KEYS],
            messages: [Message::default(); MAX_MIDI_EVENTS],
            len: 0,
            pedals: [PedalRoutes::default(); 2],
            deferred: VecDeque::with_capacity(MAX_DEFERRED_RELEASES),
            suppressed: Vec::with_capacity(MAX_KEYS),
            dropped: false,
        }
    }

    pub(super) fn messages(&self) -> &[Message] {
        &self.messages[..self.len]
    }

    pub(super) fn incomplete(&self) -> bool {
        self.dropped || !self.deferred.is_empty()
    }

    pub(super) fn take_dropped(&mut self) -> bool {
        std::mem::take(&mut self.dropped)
    }

    pub(super) fn finish(&mut self) {
        self.len = 0;
        // A release that could not fit gets offset zero and first claim on the next packet.
        while self.len < MAX_MIDI_EVENTS {
            let Some(message) = self.deferred.pop_front() else {
                break;
            };
            self.complete_release(message);
        }
    }

    pub(super) fn reset(&mut self) {
        self.len = 0;
        self.keys.fill(None);
        self.releasing.fill(false);
        self.pedals.fill(PedalRoutes::default());
        self.deferred.clear();
        self.suppressed.clear();
        self.dropped = false;
    }

    pub(super) fn push(&mut self, event: &MidiEvent, offset: usize) -> bool {
        let channel = event.channel;
        if channel >= 16 || offset >= ndms_plugins::BLOCK_FRAMES {
            return false;
        }
        let (kind, articulation) = match event.kind.with_wire_controller() {
            MidiEventKind::ArticulationAction(action) => (action.as_midi(), true),
            MidiEventKind::AddressedPedal { controller, value } => {
                if !matches!(controller, 64 | 66) {
                    return false;
                }
                return self.pedal(channel, controller, value, true, offset);
            }
            kind => (kind, false),
        };
        let kind = match kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            } => MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            },
            kind => kind,
        };
        match kind {
            MidiEventKind::NoteOn {
                note_id: id,
                pitch,
                velocity,
            } => self.press(
                Key {
                    id,
                    channel,
                    pitch,
                    articulation,
                },
                ndms_midi::velocity_byte(velocity).max(1),
                offset,
            ),
            MidiEventKind::NoteOff {
                note_id: id,
                pitch,
                velocity,
            } => {
                let key = Key {
                    id,
                    channel,
                    pitch,
                    articulation,
                };
                if let Some(index) = self.keys.iter().position(|active| *active == Some(key)) {
                    self.release_key(channel, pitch, velocity, index, offset)
                } else if let Some(index) = self
                    .suppressed
                    .iter()
                    .position(|candidate| *candidate == key)
                {
                    self.suppressed.swap_remove(index);
                    true
                } else if articulation {
                    self.release(message(offset, [0x80 | channel, pitch, velocity], None))
                } else {
                    true
                }
            }
            MidiEventKind::ControlChange { controller, value } => {
                if !articulation && matches!(controller, 64 | 66) {
                    self.pedal(channel, controller, value, false, offset)
                } else if matches!(controller, 120 | 123) {
                    self.release(message(offset, [0xb0 | channel, controller, value], None))
                } else {
                    self.optional(message(offset, [0xb0 | channel, controller, value], None))
                }
            }
            MidiEventKind::PolyPressure { pitch, value } => {
                self.optional(message(offset, [0xa0 | channel, pitch, value], None))
            }
            MidiEventKind::ChannelPressure { value } => {
                self.optional(message(offset, [0xd0 | channel, value, 0], None))
            }
            MidiEventKind::PitchBend { value } if value < 16_384 => self.optional(message(
                offset,
                [0xe0 | channel, (value & 127) as u8, (value >> 7) as u8],
                None,
            )),
            MidiEventKind::ProgramChange { program } => {
                self.optional(message(offset, [0xc0 | channel, program, 0], None))
            }
            MidiEventKind::AllNotesOff => {
                for index in 0..self.keys.len() {
                    if let Some(key) = self.keys[index].filter(|key| key.channel == channel)
                        && !self.release_key(channel, key.pitch, 0, index, offset)
                    {
                        return false;
                    }
                }
                self.release(message(offset, [0xb0 | channel, 123, 0], None))
            }
            MidiEventKind::Expression {
                pitch,
                dimension: ExpressionDimension::Pressure,
                value,
                ..
            } if value.is_finite() => self.optional(message(
                offset,
                [
                    0xa0 | channel,
                    pitch,
                    (value.clamp(0.0, 1.0) * 127.0).round() as u8,
                ],
                None,
            )),
            MidiEventKind::Articulation { .. }
            | MidiEventKind::ArticulationAction(_)
            | MidiEventKind::Expression { .. } => true,
            MidiEventKind::Controller { .. }
            | MidiEventKind::PitchBend { .. }
            | MidiEventKind::AddressedPedal { .. } => false,
        }
    }

    fn pedal(
        &mut self,
        channel: u8,
        controller: u8,
        value: u8,
        addressed: bool,
        offset: usize,
    ) -> bool {
        let down = value >= 64;
        let event = message(offset, [0xb0 | channel, controller, value], None);
        if !event.is_valid() {
            return false;
        }
        if down && self.len == MAX_MIDI_EVENTS {
            self.dropped = true;
            return true;
        }
        if !self.pedals[usize::from(controller == 66)]
            .apply(channel, addressed, down)
            .1
        {
            return true;
        }
        if down {
            self.optional(event)
        } else {
            self.release(event)
        }
    }

    fn press(&mut self, key: Key, velocity: u8, offset: usize) -> bool {
        let existing = self.keys.iter().position(|active| *active == Some(key));
        let retrigger = existing.is_some() && !key.articulation;
        let free = existing.or_else(|| self.keys.iter().position(Option::is_none));
        let Some(index) = free.filter(|index| {
            !self.releasing[*index] && self.len + 1 + usize::from(retrigger) <= MAX_MIDI_EVENTS
        }) else {
            self.dropped = true;
            if existing.is_none() && key.articulation && !self.suppressed.contains(&key) {
                if self.suppressed.len() == self.suppressed.capacity() {
                    return false;
                }
                self.suppressed.push(key);
            }
            return true;
        };
        let note_id = Some(index as i32);
        let on = message(offset, [0x90 | key.channel, key.pitch, velocity], note_id);
        if !on.is_valid() {
            return false;
        }
        if retrigger {
            self.append(message(offset, [0x80 | key.channel, key.pitch, 0], note_id));
        }
        if let Some(index) = self
            .suppressed
            .iter()
            .position(|candidate| *candidate == key)
        {
            self.suppressed.swap_remove(index);
        }
        self.keys[index] = Some(key);
        self.append(on);
        true
    }

    fn release_key(
        &mut self,
        channel: u8,
        pitch: u8,
        velocity: u8,
        index: usize,
        offset: usize,
    ) -> bool {
        if self.releasing[index] {
            return true;
        }
        self.release(message(
            offset,
            [0x80 | channel, pitch, velocity],
            Some(index as i32),
        ))
    }

    fn release(&mut self, mut event: Message) -> bool {
        if !event.is_valid() {
            return false;
        }
        if self.len < MAX_MIDI_EVENTS {
            self.complete_release(event);
        } else {
            if self.deferred.len() == self.deferred.capacity() {
                return false;
            }
            if let Some(index) = event.note_id {
                self.releasing[index as usize] = true;
            }
            event.frame_offset = 0;
            self.deferred.push_back(event);
        }
        true
    }

    fn complete_release(&mut self, event: Message) {
        if let Some(index) = event.note_id {
            self.keys[index as usize] = None;
            self.releasing[index as usize] = false;
        }
        self.append(event);
    }

    fn optional(&mut self, event: Message) -> bool {
        if !event.is_valid() {
            return false;
        }
        if self.len < MAX_MIDI_EVENTS {
            self.append(event);
        } else {
            self.dropped = true;
        }
        true
    }

    fn append(&mut self, event: Message) {
        self.messages[self.len] = event;
        self.len += 1;
    }
}

fn message(offset: usize, data: [u8; 3], note_id: Option<i32>) -> Message {
    Message {
        frame_offset: offset as u32,
        data,
        note_id,
    }
}

#[test]
fn hosted_midi_quantizes_curves_at_the_event_offset_and_forwards_wire_values() {
    let mut block = MidiBlock::new();
    for (offset, (kind, data)) in [
        (MidiEventKind::controller(128, 0.5), [0xe2, 127, 95]),
        (MidiEventKind::PitchBend { value: 12288 }, [0xe2, 0, 96]),
        (MidiEventKind::controller(129, 0.75), [0xd2, 95, 0]),
        (MidiEventKind::controller(64, 0.5), [0xb2, 64, 64]),
        (MidiEventKind::controller(64, 0.25), [0xb2, 64, 32]),
    ]
    .into_iter()
    .enumerate()
    {
        let event = MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 2,
            kind,
        };
        assert!(block.push(&event, offset));
        let message = block.messages()[offset];
        assert_eq!(
            (message.frame_offset as usize, message.data),
            (offset, data)
        );
    }
}
