// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::{
    AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::{Instrument, LfoPlayback};

/// Where the LFOs of an instrument's two parts are, for the graphs on its card.
#[derive(Default)]
pub struct LfoReadback(Box<[[LfoTap; 3]; 2]>);

impl LfoReadback {
    pub fn observe(instrument: &Instrument) -> Option<Self> {
        instrument.supports_lfo_preview().then(Self::default)
    }

    pub fn publish(&self, playback: impl Fn(usize, usize) -> Option<LfoPlayback>) {
        for (part, taps) in self.0.iter().enumerate() {
            for (lfo, tap) in taps.iter().enumerate() {
                tap.publish(playback(part, lfo).unwrap_or_default());
            }
        }
    }

    pub fn read(&self, part: usize, lfo: usize) -> Option<LfoPlayback> {
        Some(self.0.get(part)?.get(lfo)?.read())
    }
}

struct LfoTap {
    phase: AtomicU32,
    value: AtomicU32,
    previous: AtomicU32,
    next: AtomicU32,
}

impl Default for LfoTap {
    fn default() -> Self {
        Self {
            phase: AtomicU32::new((-1.0_f32).to_bits()),
            value: AtomicU32::new(0),
            previous: AtomicU32::new(0),
            next: AtomicU32::new(0),
        }
    }
}

impl LfoTap {
    fn publish(&self, playback: LfoPlayback) {
        self.value.store(playback.value.to_bits(), Relaxed);
        self.previous.store(playback.previous.to_bits(), Relaxed);
        self.next.store(playback.next.to_bits(), Relaxed);
        self.phase.store(playback.phase.to_bits(), Release);
    }

    fn read(&self) -> LfoPlayback {
        LfoPlayback {
            phase: f32::from_bits(self.phase.load(Acquire)),
            value: f32::from_bits(self.value.load(Relaxed)),
            previous: f32::from_bits(self.previous.load(Relaxed)),
            next: f32::from_bits(self.next.load(Relaxed)),
        }
    }
}
