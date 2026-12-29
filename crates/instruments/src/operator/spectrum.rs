// SPDX-License-Identifier: AGPL-3.0-only
// OperatorSynth.cpp, scopeRead and spectrumRead at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

const RING: usize = 2048;
const BINS: usize = 32;

// The renderer records one pre-volume sample in four. Only a reader computes harmonics.
pub(crate) struct Spectrum {
    rate: f64,
    frequency: AtomicU32,
    head: AtomicU32,
    ring: [AtomicU32; RING],
}

impl Spectrum {
    pub(crate) fn new(rate: f64) -> Self {
        Self {
            rate,
            frequency: AtomicU32::new(0),
            head: AtomicU32::new(0),
            ring: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }

    pub(super) fn push(&self, sample: f32) {
        let head = self.head.load(Relaxed) as usize;
        self.ring[head].store(sample.to_bits(), Relaxed);
        self.head.store(((head + 1) % RING) as u32, Relaxed);
    }

    pub(super) fn set_frequency(&self, frequency: f32) {
        self.frequency.store(frequency.to_bits(), Relaxed);
    }

    pub(super) fn reset(&self) {
        self.set_frequency(0.);
        self.head.store(0, Relaxed);
        for sample in &self.ring {
            sample.store(0, Relaxed);
        }
    }

    pub(crate) fn read(&self, positions: &[f32; 8], output: &mut [f32]) -> usize {
        let count = output.len().min(BINS + positions.len());
        let (bars, envelopes) = output[..count].split_at_mut(count.min(BINS));
        envelopes.copy_from_slice(&positions[..envelopes.len()]);
        let base = f64::from(f32::from_bits(self.frequency.load(Relaxed)));
        if base <= 0. || bars.is_empty() {
            bars.fill(0.);
            return count;
        }

        let head = self.head.load(Relaxed) as usize;
        let samples: [f32; RING] =
            std::array::from_fn(|i| f32::from_bits(self.ring[(head + i) % RING].load(Relaxed)));
        // Advance independent Goertzel filters together, keeping the recurrence for each bin.
        let mut magnitudes = [0.; BINS];
        let mut peak = 1e-9_f64;
        const WIDTH: usize = 8;
        for first in (0..bars.len()).step_by(WIDTH) {
            let mut count = 0;
            let mut coefficients = [(0., 0.); WIDTH];
            for (i, pair) in coefficients.iter_mut().enumerate() {
                let frequency = (first + i + 1) as f64 * base;
                if frequency > self.rate * 0.45 || first + i >= bars.len() {
                    break;
                }
                *pair = (TAU * frequency / self.rate).sin_cos();
                count += 1;
            }
            if count == 0 {
                break;
            }
            let mut last = [0.; WIDTH];
            let mut previous = [0.; WIDTH];
            for &sample in &samples {
                for i in 0..WIDTH {
                    let next = f64::from(sample) + 2. * coefficients[i].1 * last[i] - previous[i];
                    previous[i] = last[i];
                    last[i] = next;
                }
            }
            for i in 0..count {
                let (sin, cos) = coefficients[i];
                let magnitude = (last[i] - previous[i] * cos).hypot(previous[i] * sin);
                magnitudes[first + i] = magnitude;
                peak = peak.max(magnitude);
            }
        }
        for (bar, magnitude) in bars.iter_mut().zip(magnitudes) {
            *bar = (magnitude / peak) as f32;
        }
        count
    }
}
