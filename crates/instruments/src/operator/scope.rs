// SPDX-License-Identifier: AGPL-3.0-only
// OperatorSynth::scopeRead and spectrumRead, Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use super::{Operator, TAU};

const RING: usize = 2048;
const BINS: usize = 32;
const IDLE: [[f32; 2]; 4] = [[4., 0.]; 4];

pub(super) struct Tap {
    ring: Box<[f32; RING]>,
    head: u32,
    f0: f32,
    pub(super) envelopes: [[f32; 2]; 4],
}

impl Tap {
    pub(super) fn new() -> Self {
        Self {
            ring: Box::new([0.; RING]),
            head: 0,
            f0: 0.,
            envelopes: IDLE,
        }
    }

    pub(super) fn push(&mut self, mono: f32) {
        self.ring[self.head as usize % RING] = mono;
        self.head = self.head.wrapping_add(1);
    }

    pub(super) fn finish(&mut self, f0: f64) {
        if f0 > 0. {
            self.f0 = f0 as f32;
        }
    }

    /// The voices ended. The spectrum still shows what was heard last.
    pub(super) fn stop(&mut self) {
        self.envelopes = IDLE;
    }

    pub(super) fn reset(&mut self) {
        self.ring.fill(0.);
        self.head = self.head.wrapping_add(RING as u32);
        self.f0 = 0.;
        self.stop();
    }
}

pub(crate) struct Readback {
    rate: f64,
    ring: [AtomicU32; RING],
    head: AtomicU32,
    f0: AtomicU32,
    controls: [AtomicU32; 10],
}

impl Readback {
    pub(crate) fn new(rate: f64) -> Self {
        Self {
            rate,
            ring: std::array::from_fn(|_| AtomicU32::new(0)),
            head: AtomicU32::new(0),
            f0: AtomicU32::new(0),
            controls: Default::default(),
        }
    }

    pub(super) fn publish(&self, synth: &Operator) {
        let tap = &synth.tap;
        let added = tap
            .head
            .wrapping_sub(self.head.load(Relaxed))
            .min(RING as u32);
        for offset in 1..=added {
            let index = tap.head.wrapping_sub(offset) as usize % RING;
            self.ring[index].store(tap.ring[index].to_bits(), Relaxed);
        }
        self.head.store(tap.head, Relaxed);
        self.f0.store(tap.f0.to_bits(), Relaxed);
        let bend = synth
            .pitch_preview
            .unwrap_or(synth.manual_bend + 0.5 * synth.global[0]);
        let values = tap
            .envelopes
            .into_iter()
            .flatten()
            .chain([bend.clamp(0., 1.), synth.modulation()]);
        for (slot, value) in self.controls.iter().zip(values) {
            slot.store(value.to_bits(), Relaxed);
        }
    }

    pub(crate) fn read(&self, output: &mut [f32]) -> usize {
        let n = output.len().min(BINS);
        let (bars, controls) = output.split_at_mut(n);
        for (value, slot) in controls.iter_mut().zip(&self.controls) {
            *value = f32::from_bits(slot.load(Relaxed));
        }
        let count = n + controls.len().min(self.controls.len());
        let f0 = f64::from(f32::from_bits(self.f0.load(Relaxed)));
        if f0 <= 0. || bars.is_empty() {
            bars.fill(0.);
            return count;
        }
        let head = self.head.load(Relaxed) as usize;
        let samples = std::array::from_fn::<_, RING, _>(|i| {
            f64::from(f32::from_bits(self.ring[(head + i) % RING].load(Relaxed)))
        });
        // Nota uses the original sample rate even though its tap keeps every fourth frame.
        let mut peak = 1e-9_f64;
        let mut magnitudes = [0.; BINS];
        for (i, magnitude) in magnitudes[..n].iter_mut().enumerate() {
            let hz = (i + 1) as f64 * f0;
            if hz > self.rate * 0.45 {
                break;
            }
            let (sin, cos) = (TAU * hz / self.rate).sin_cos();
            let (mut s1, mut s2) = (0., 0.);
            for &sample in &samples {
                (s1, s2) = (sample + 2. * cos * s1 - s2, s1);
            }
            let (re, im) = (s1 - s2 * cos, s2 * sin);
            *magnitude = (re * re + im * im).sqrt();
            peak = peak.max(*magnitude);
        }
        for (bar, magnitude) in bars.iter_mut().zip(magnitudes) {
            *bar = (magnitude / peak) as f32;
        }
        count
    }
}
