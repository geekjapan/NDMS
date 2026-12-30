// SPDX-License-Identifier: AGPL-3.0-only
// Twin step record takes every note that reaches the instrument, from a key, a clip or a MIDI
// effect: Twin::noteOn and noteOff, TwinVoices.cpp:259-267 and 304-311 at ea4778c2.

use std::sync::{
    Arc,
    atomic::{
        AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

use ndms_midi::{MidiEvent, MidiEventKind};

use crate::Instrument;

const CAPACITY: usize = 256;

pub struct TwinInput {
    head: AtomicU64,
    events: [AtomicU64; CAPACITY],
}

impl Default for TwinInput {
    fn default() -> Self {
        Self {
            head: AtomicU64::new(0),
            events: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl TwinInput {
    /// The notes a Twin gets. Other instruments have no steps to record.
    pub fn observe(instrument: &Instrument) -> Option<Arc<Self>> {
        instrument.is_twin().then(Arc::default)
    }

    pub fn publish(&self, events: &[MidiEvent]) {
        for event in events {
            self.push(event.kind);
        }
    }

    /// The renderer dropped its notes without releasing them.
    pub fn interrupt(&self) {
        self.push(MidiEventKind::AllNotesOff);
    }

    fn push(&self, event: MidiEventKind) {
        let (pitch, velocity) = match event {
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } if velocity > 0.0 => (pitch, (velocity * 127.).round().clamp(1., 127.) as u8),
            MidiEventKind::NoteOff { pitch, .. } | MidiEventKind::NoteOn { pitch, .. } => {
                (pitch, 0)
            }
            MidiEventKind::AllNotesOff => (u8::MAX, 0),
            _ => return,
        };
        let head = self.head.load(Relaxed);
        let data = u16::from_be_bytes([pitch, velocity]);
        self.events[head as usize % CAPACITY].store((head << 16) | u64::from(data), Relaxed);
        self.head.store(head.wrapping_add(1), Release);
    }

    pub fn cursor(&self) -> u64 {
        self.head.load(Acquire)
    }

    /// A single producer publishes the serial and note together. If a reader
    /// falls behind, discard the incomplete chord instead of guessing releases.
    pub fn read(&self, cursor: &mut u64) -> Option<Vec<(u8, u8)>> {
        let end = self.cursor();
        let start = std::mem::replace(cursor, end);
        if end.wrapping_sub(start) > CAPACITY as u64 {
            return None;
        }
        (start..end)
            .map(|serial| {
                let event = self.events[serial as usize % CAPACITY].load(Relaxed);
                let [pitch, velocity] = (event as u16).to_be_bytes();
                (event >> 16 == (serial << 16) >> 16 && pitch < 128).then_some((pitch, velocity))
            })
            .collect()
    }
}
