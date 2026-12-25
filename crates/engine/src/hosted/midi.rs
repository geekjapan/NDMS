// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_plugins::{MidiEvent as Message, wire::MAX_MIDI_EVENTS};

const MAX_KEYS: usize = 512;

#[derive(Clone, Copy)]
struct Key {
    id: u64,
    channel: u8,
    pitch: u8,
    articulation: bool,
}

pub(super) struct MidiBlock {
    keys: [Option<Key>; MAX_KEYS],
    messages: [Message; MAX_MIDI_EVENTS],
    len: usize,
}

impl MidiBlock {
    pub(super) fn new() -> Self {
        Self {
            keys: [None; MAX_KEYS],
            messages: [Message::default(); MAX_MIDI_EVENTS],
            len: 0,
        }
    }

    pub(super) fn messages(&self) -> &[Message] {
        &self.messages[..self.len]
    }

    pub(super) fn finish(&mut self) {
        self.len = 0;
    }

    pub(super) fn reset(&mut self) {
        self.finish();
        self.keys.fill(None);
    }

    pub(super) fn push(&mut self, event: &MidiEvent, offset: usize) -> bool {
        let channel = event.channel;
        if channel >= 16 {
            return false;
        }
        let mut note_id = None;
        let (kind, articulation) = match event.kind {
            MidiEventKind::ArticulationAction(action) => (action.as_midi(), true),
            kind => (kind, false),
        };
        let data = match kind {
            MidiEventKind::NoteOn {
                note_id: id,
                pitch,
                velocity,
            } if velocity > 0 => {
                let index = if let Some(index) = self.key_index(id, channel, pitch, articulation) {
                    // Live key events can retrigger the same source ID before releasing it.
                    if !articulation
                        && !self.append(offset, [0x80 | channel, pitch, 0], Some(index as i32))
                    {
                        return false;
                    }
                    index
                } else if let Some(index) = self.keys.iter().position(Option::is_none) {
                    index
                } else {
                    return false;
                };
                self.keys[index] = Some(Key {
                    id,
                    channel,
                    pitch,
                    articulation,
                });
                note_id = Some(index as i32);
                [0x90 | channel, pitch, velocity]
            }
            MidiEventKind::NoteOn {
                note_id: id,
                pitch,
                velocity,
            }
            | MidiEventKind::NoteOff {
                note_id: id,
                pitch,
                velocity,
            } => {
                // A seek may encounter releases for notes that were never played in this host.
                let Some(index) = self.key_index(id, channel, pitch, articulation) else {
                    if articulation {
                        return self.append(offset, [0x80 | channel, pitch, velocity], None);
                    }
                    return true;
                };
                self.keys[index] = None;
                note_id = Some(index as i32);
                [0x80 | channel, pitch, velocity]
            }
            MidiEventKind::ControlChange { controller, value } => {
                [0xb0 | channel, controller, value]
            }
            MidiEventKind::PolyPressure { pitch, value } => [0xa0 | channel, pitch, value],
            MidiEventKind::ChannelPressure { value } => [0xd0 | channel, value, 0],
            MidiEventKind::PitchBend { value } if value < 16_384 => {
                [0xe0 | channel, (value & 127) as u8, (value >> 7) as u8]
            }
            MidiEventKind::ProgramChange { program } => [0xc0 | channel, program, 0],
            MidiEventKind::AllNotesOff => {
                for (index, key) in self.keys.iter_mut().enumerate() {
                    if key.is_some_and(|key| key.channel == channel) {
                        let Some(message) = self.messages.get_mut(self.len) else {
                            return false;
                        };
                        let key = key.take().expect("matching active key");
                        *message = Message {
                            frame_offset: offset as u32,
                            data: [0x80 | channel, key.pitch, 0],
                            note_id: Some(index as i32),
                        };
                        self.len += 1;
                    }
                }
                [0xb0 | channel, 123, 0]
            }
            MidiEventKind::Expression {
                pitch,
                dimension: ExpressionDimension::Pressure,
                value,
                ..
            } if value.is_finite() => [
                0xa0 | channel,
                pitch,
                (value.clamp(0.0, 1.0) * 127.0).round() as u8,
            ],
            // The MIDI actions themselves are queued. The trigger has no wire encoding.
            MidiEventKind::Articulation { .. } | MidiEventKind::ArticulationAction(_) => {
                return true;
            }
            // Bend and timbre expression need a per-note native route or a configured MPE zone.
            MidiEventKind::Expression { .. } => return true,
            MidiEventKind::PitchBend { .. } => return false,
        };
        self.append(offset, data, note_id)
    }

    fn key_index(&self, id: u64, channel: u8, pitch: u8, articulation: bool) -> Option<usize> {
        self.keys.iter().position(|key| {
            key.is_some_and(|key| {
                key.id == id
                    && key.channel == channel
                    && key.pitch == pitch
                    && key.articulation == articulation
            })
        })
    }

    fn append(&mut self, offset: usize, data: [u8; 3], note_id: Option<i32>) -> bool {
        let Some(message) = self.messages.get_mut(self.len) else {
            return false;
        };
        *message = Message {
            frame_offset: offset as u32,
            data,
            note_id,
        };
        self.len += 1;
        message.is_valid()
    }
}
