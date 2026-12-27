// SPDX-License-Identifier: AGPL-3.0-only
// Live-key observation follows Nota DAW's played-key display.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use ndms_midi::{MidiEvent, MidiEventKind};

use crate::{LIVE_MIDI_CAPACITY, RenderError};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    id: u64,
    channel: u8,
    pitch: u8,
}

struct Owner {
    key: Key,
    revision: u64,
}

pub(super) struct PressedKeys {
    owners: Vec<Owner>,
    mask: u128,
}

impl PressedKeys {
    pub(super) fn new(instrument: bool) -> Result<Self, RenderError> {
        let mut owners = Vec::new();
        if instrument {
            owners
                .try_reserve_exact(LIVE_MIDI_CAPACITY)
                .map_err(RenderError::MidiAllocation)?;
        }
        Ok(Self { owners, mask: 0 })
    }

    pub(super) fn apply(&mut self, event: MidiEvent, revision: u64, readback: &PitchMask) {
        let previous = self.mask;
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } if velocity > 0.0 => {
                let key = Key {
                    id: note_id,
                    channel: event.channel,
                    pitch,
                };
                // shortcut: live owners per track share the batch-capacity bound, increase
                // the reservation if inputs can hold more simultaneous keys on one track.
                if let Some(owner) = self.owners.iter_mut().find(|owner| owner.key == key) {
                    owner.revision = revision;
                } else if self.owners.len() < self.owners.capacity() {
                    self.owners.push(Owner { key, revision });
                    self.mask |= 1 << pitch;
                }
            }
            MidiEventKind::NoteOff { note_id, pitch, .. }
            | MidiEventKind::NoteOn { note_id, pitch, .. } => {
                let key = Key {
                    id: note_id,
                    channel: event.channel,
                    pitch,
                };
                if let Some(index) = self.owners.iter().position(|owner| owner.key == key) {
                    self.owners.swap_remove(index);
                    if !self.owners.iter().any(|owner| owner.key.pitch == pitch) {
                        self.mask &= !(1 << pitch);
                    }
                }
            }
            MidiEventKind::AllNotesOff => {
                self.owners.clear();
                self.mask = 0;
            }
            _ => {}
        }
        if self.mask != previous {
            readback.publish(self.mask);
        }
    }

    pub(super) fn release_revision(&self, event: MidiEvent) -> Option<u64> {
        let (MidiEventKind::NoteOff { note_id, pitch, .. }
        | MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: 0.0,
        }) = event.kind
        else {
            return None;
        };
        let key = Key {
            id: note_id,
            channel: event.channel,
            pitch,
        };
        self.owners
            .iter()
            .find(|owner| owner.key == key)
            .map(|owner| owner.revision)
    }

    pub(super) fn clear(&mut self, readback: &PitchMask) {
        if self.mask != 0 {
            self.owners.clear();
            self.mask = 0;
            readback.publish(0);
        }
    }

    pub(super) fn continue_from(&mut self, previous: &mut Self, readback: &PitchMask) {
        std::mem::swap(self, previous);
        readback.publish(self.mask);
    }
}

#[derive(Default)]
pub(super) struct PitchMask([AtomicU64; 2]);

impl PitchMask {
    fn publish(&self, mask: u128) {
        self.0[0].store(mask as u64, Relaxed);
        self.0[1].store((mask >> 64) as u64, Relaxed);
    }

    pub(super) fn read(&self) -> u128 {
        u128::from(self.0[0].load(Relaxed)) | (u128::from(self.0[1].load(Relaxed)) << 64)
    }
}
