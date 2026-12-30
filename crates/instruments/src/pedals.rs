// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::{MidiEvent, MidiEventKind, PedalRoutes};

pub(crate) struct Pedals {
    down: [PedalRoutes; 2],
    sustain: bool,
    /// The pitches whose note-off waits for the sustain pedal, and its velocity.
    waiting: u128,
    velocities: [u8; 128],
}

impl Default for Pedals {
    fn default() -> Self {
        Self {
            down: Default::default(),
            sustain: false,
            waiting: 0,
            velocities: [0; 128],
        }
    }
}

impl Pedals {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// A built-in voice engine has one switch for each pedal, shared across channels.
    pub(crate) fn message(&mut self, event: MidiEvent) -> Option<MidiEvent> {
        let (controller, value, addressed) = match event.kind.with_normalized_controller() {
            MidiEventKind::Controller {
                controller, value, ..
            } => (controller, value, false),
            MidiEventKind::AddressedPedal { controller, value } => {
                (controller, ndms_midi::normalized_velocity(value), true)
            }
            MidiEventKind::AllNotesOff => {
                self.clear();
                return Some(event);
            }
            _ => return Some(event),
        };
        let slot = match controller {
            64 => 0,
            66 => 1,
            _ => return Some(event),
        };
        self.down[slot]
            .apply(event.channel, addressed, value >= 0.5)
            .0
            .then_some(MidiEvent {
                kind: MidiEventKind::controller(controller, value),
                ..event
            })
    }

    /// Play an instrument that has no damper of its own. While the sustain pedal is down, the
    /// note-off of each pitch waits once. Striking the pitch again sends it, and so does the
    /// pedal coming up, from the lowest pitch (RenderHelpers.h 48-93 at ea4778c2).
    pub(crate) fn hold(&mut self, event: MidiEvent, mut send: impl FnMut(&MidiEvent)) {
        match event.kind {
            MidiEventKind::NoteOff { pitch, .. }
            | MidiEventKind::NoteOn {
                pitch,
                velocity: 0.0,
                ..
            } if self.sustain && pitch < 128 => {
                self.waiting |= 1 << pitch;
                self.velocities[usize::from(pitch)] = match event.kind {
                    MidiEventKind::NoteOff { velocity, .. } => velocity,
                    _ => 0,
                };
                return;
            }
            MidiEventKind::NoteOn { pitch, .. }
                if pitch < 128 && self.waiting & 1 << pitch != 0 =>
            {
                self.waiting &= !(1 << pitch);
                send(&self.note_off(pitch, event));
            }
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                self.sustain = value >= 0.5;
                while !self.sustain && self.waiting != 0 {
                    let pitch = self.waiting.trailing_zeros() as u8;
                    self.waiting &= self.waiting - 1;
                    send(&self.note_off(pitch, event));
                }
            }
            _ => {}
        }
        send(&event);
    }

    fn note_off(&self, pitch: u8, at: MidiEvent) -> MidiEvent {
        MidiEvent {
            kind: MidiEventKind::NoteOff {
                note_id: 0,
                pitch,
                velocity: self.velocities[usize::from(pitch)],
            },
            ..at
        }
    }
}
