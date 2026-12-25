// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    OnceLock,
    atomic::{AtomicU32, Ordering},
};

use ndms_instruments::{GRAIN_SCOPE_VALUES, LfoPlayback};

use crate::{Frame, rack::TrackInstrument};
use Ordering::{Acquire, Relaxed, Release};

const OUTPUT_LENGTH: usize = 4096;
const OUTPUT_MASK: usize = OUTPUT_LENGTH - 1;
const HOLD_BLOCKS: u32 = 400;

pub(super) struct GrainScope {
    samples: [AtomicU32; GRAIN_SCOPE_VALUES],
    written: AtomicU32,
}

impl Default for GrainScope {
    fn default() -> Self {
        Self {
            samples: std::array::from_fn(|_| AtomicU32::new(0)),
            written: AtomicU32::new(2),
        }
    }
}

impl GrainScope {
    pub(super) fn publish(&self, instrument: &TrackInstrument) {
        let mut samples = [0.0; GRAIN_SCOPE_VALUES];
        let written = instrument.grain_scope(&mut samples);
        for (dst, src) in self.samples.iter().zip(samples[..written].iter()) {
            dst.store(src.to_bits(), Relaxed);
        }
        self.written.store(written as u32, Release);
    }

    pub(super) fn read(&self, output: &mut [f32]) -> usize {
        if output.len() < 2 {
            return 0;
        }
        let written = (self.written.load(Acquire) as usize).min(self.samples.len());
        let grains = (written.saturating_sub(2) / 3).min((output.len() - 2) / 3);
        let count = 2 + grains * 3;
        for (dst, src) in output[..count].iter_mut().zip(&self.samples) {
            *dst = f32::from_bits(src.load(Relaxed));
        }
        output[1] = grains as f32;
        count
    }

    pub(super) fn reset(&self) {
        self.samples[0].store(0, Relaxed);
        self.samples[1].store(0, Relaxed);
        self.written.store(2, Release);
    }
}

pub(super) struct LfoTap {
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
    pub(super) fn publish(&self, playback: LfoPlayback) {
        self.value.store(playback.value.to_bits(), Relaxed);
        self.previous.store(playback.previous.to_bits(), Relaxed);
        self.next.store(playback.next.to_bits(), Relaxed);
        self.phase.store(playback.phase.to_bits(), Release);
    }

    pub(super) fn read(&self) -> LfoPlayback {
        LfoPlayback {
            phase: f32::from_bits(self.phase.load(Acquire)),
            value: f32::from_bits(self.value.load(Relaxed)),
            previous: f32::from_bits(self.previous.load(Relaxed)),
            next: f32::from_bits(self.next.load(Relaxed)),
        }
    }
}

#[derive(Default)]
pub(super) struct OutputTap {
    ring: OnceLock<Box<[AtomicU32]>>,
    position: AtomicU32,
    remaining: AtomicU32,
}

impl OutputTap {
    pub(super) fn read(&self, output: &mut [f32]) -> usize {
        if output.is_empty() {
            return 0;
        }
        let ring = self
            .ring
            .get_or_init(|| (0..OUTPUT_LENGTH).map(|_| AtomicU32::new(0)).collect());
        self.remaining.store(HOLD_BLOCKS, Relaxed);
        let count = output.len().min(OUTPUT_LENGTH);
        let end = self.position.load(Acquire) as usize;
        let start = end.wrapping_sub(count);
        for (index, sample) in output[..count].iter_mut().enumerate() {
            *sample = f32::from_bits(ring[start.wrapping_add(index) & OUTPUT_MASK].load(Relaxed));
        }
        count
    }

    pub(super) fn publish(&self, frames: &[Frame]) {
        if frames.is_empty() || self.remaining.load(Relaxed) == 0 {
            return;
        }
        let Some(ring) = self.ring.get() else {
            return;
        };
        self.remaining.fetch_sub(1, Relaxed);
        let start = self.position.load(Relaxed);
        for (index, frame) in frames.iter().enumerate() {
            let sample = 0.5 * (frame[0] + frame[1]);
            ring[start.wrapping_add(index as u32) as usize & OUTPUT_MASK]
                .store(sample.to_bits(), Relaxed);
        }
        self.position
            .store(start.wrapping_add(frames.len() as u32), Release);
    }

    pub(super) fn reset(&self) {
        if let Some(ring) = self.ring.get() {
            for sample in ring {
                sample.store(0, Relaxed);
            }
            self.position.store(0, Release);
        }
    }
}
