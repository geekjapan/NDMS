// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Color spectrum display and BassSpectrum.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Frame;
use crate::color::{
    Biquad, Coeff,
    color_fft::Gate,
    fft::{Complex, Fft, lerp},
};
use std::f64::consts::TAU;

const FFT: usize = 1024;
const BINS: usize = 512;
pub(super) const SCOPE: usize = 3 + 2 * BINS;
const NORMALIZER: f32 = 0.450_158 * FFT as f32;

type Spectrum = [f32; BINS + 1];
type History = [Frame; FFT];

pub(super) struct Meter {
    full: [History; 2],
    low: [History; 2],
    filter: [[[Biquad; 3]; 2]; 2],
    coefficients: [Coeff; 3],
    short_fft: Fft,
    bass_fft: Fft,
    short_power: Spectrum,
    low_power: [Spectrum; 2],
    bins: [Complex; BINS + 1],
    edges: Spectrum,
    weight: [f32; BINS],
    result: [[f32; BINS]; 2],
    samples: usize,
    bass_samples: usize,
    interval: usize,
    refresh: bool,
    stride: usize,
    window: usize,
    scale: f32,
    rate: f64,
}

impl Meter {
    pub(super) fn new(rate: f64) -> Self {
        let stride = (rate / 5600.0).ceil() as usize;
        let window = (0.180 * rate / stride as f64).round() as usize;
        let mut bass_fft = Fft::new(FFT);
        for (index, point) in bass_fft.window.iter_mut().enumerate() {
            *point = if index < window {
                (0.5 - 0.5 * (TAU * index as f64 / window as f64).cos()) as f32
            } else {
                0.0
            };
        }
        let coherent_sum = bass_fft
            .window
            .iter()
            .map(|value| f64::from(*value))
            .sum::<f64>();
        let edges = std::array::from_fn(|index| 40.0 * 500.0_f32.powf(index as f32 / BINS as f32));
        let weight = std::array::from_fn(|index| {
            let center = 0.5 * (edges[index] + edges[index + 1]);
            let t = ((center - 250.0) / 150.0).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        });
        Self {
            full: [[[0.0; 2]; FFT]; 2],
            low: [[[0.0; 2]; FFT]; 2],
            filter: Default::default(),
            coefficients: [
                0.517_638_090_205,
                std::f64::consts::FRAC_1_SQRT_2,
                1.931_851_652_578,
            ]
            .map(|q| Coeff::pass(rate, 650.0, q, false)),
            short_fft: Fft::new(FFT),
            bass_fft,
            short_power: [0.0; BINS + 1],
            low_power: [[0.0; BINS + 1]; 2],
            bins: [Complex::default(); BINS + 1],
            edges,
            weight,
            result: [[0.0; BINS]; 2],
            samples: 0,
            bass_samples: 0,
            interval: 256 * (rate / (50.0 * 256.0)).ceil() as usize,
            refresh: true,
            stride,
            window,
            scale: (f64::from(NORMALIZER) / (coherent_sum * std::f64::consts::FRAC_1_SQRT_2))
                .powi(2) as f32,
            rate,
        }
    }

    pub(super) fn reset(&mut self) {
        self.full.fill([[0.0; 2]; FFT]);
        self.low.fill([[0.0; 2]; FFT]);
        self.filter = Default::default();
        self.low_power.fill([0.0; BINS + 1]);
        self.result.fill([0.0; BINS]);
        self.samples = 0;
        self.bass_samples = 0;
        self.refresh = true;
    }

    pub(super) fn sample(&mut self, dry: Frame, tuned: Frame, gate: Option<&Gate>) {
        self.samples = self.samples.wrapping_add(1);
        let decimate = self.samples.is_multiple_of(self.stride);
        for ((history, filters), (low, input)) in self
            .full
            .iter_mut()
            .zip(&mut self.filter)
            .zip(self.low.iter_mut().zip([dry, tuned]))
        {
            history[(self.samples - 1) & (FFT - 1)] = input;
            let filtered = std::array::from_fn(|c| {
                filters[c]
                    .iter_mut()
                    .zip(self.coefficients)
                    .fold(input[c], |value, (section, coefficient)| {
                        section.run(value, coefficient)
                    })
            });
            if decimate {
                low[self.bass_samples & (FFT - 1)] = filtered;
            }
        }
        if decimate {
            self.bass_samples = self.bass_samples.wrapping_add(1);
        }
        if !self.samples.is_multiple_of(self.interval) {
            return;
        }

        let short_hz = FFT as f64 / self.rate;
        let low_hz = short_hz * self.stride as f64;
        for stream in 0..2 {
            if self.refresh {
                power(
                    &mut self.bass_fft,
                    &self.low[stream],
                    (self.bass_samples + FFT - self.window) & (FFT - 1),
                    &mut self.bins,
                    &mut self.low_power[stream],
                );
            }
            power(
                &mut self.short_fft,
                &self.full[stream],
                self.samples & (FFT - 1),
                &mut self.bins,
                &mut self.short_power,
            );
            for (index, point) in self.result[stream].iter_mut().enumerate() {
                let first = f64::from(self.edges[index]);
                let last = f64::from(self.edges[index + 1]);
                let bass =
                    self.scale * peak(&self.low_power[stream], first * low_hz, last * low_hz);
                let short = peak(&self.short_power, first * short_hz, last * short_hz);
                let gain = if stream == 1 {
                    gate.map_or(1.0, |gate| gate.gain_at(0.5 * (first + last), self.rate))
                } else {
                    1.0
                };
                let amplitude = lerp(bass, short, self.weight[index]).sqrt() * gain / NORMALIZER;
                *point = if amplitude > 1e-4 {
                    ((20.0 * amplitude.log10() + 80.0) / 80.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
            }
        }
        self.refresh = !self.refresh;
    }

    pub(super) fn write(&self, output: &mut [f32], latency: usize) {
        output[0] = self.rate as f32;
        output[1] = latency as f32;
        output[2..BINS + 2].copy_from_slice(&self.result[0]);
        output[BINS + 2..SCOPE - 1].copy_from_slice(&self.result[1]);
        // A MIDI-key source must be attached for native to return a held mask.
        output[SCOPE - 1] = 0.0;
    }
}

fn power(
    fft: &mut Fft,
    input: &History,
    start: usize,
    bins: &mut [Complex; BINS + 1],
    output: &mut Spectrum,
) {
    output.fill(0.0);
    for c in [0, 1] {
        fft.forward(|index| input[(start + index) & (FFT - 1)][c], bins);
        for (power, bin) in output[1..BINS].iter_mut().zip(&bins[1..BINS]) {
            *power += bin.power();
        }
    }
}

fn peak(input: &Spectrum, first: f64, last: f64) -> f32 {
    if first >= BINS as f64 {
        return 0.0;
    }
    let center = (0.5 * (first + last)).min((BINS - 1) as f64);
    let index = center as usize;
    let mut peak = lerp(input[index], input[index + 1], center.fract() as f32);
    let start = (first.ceil() as usize).max(1);
    let end = (last as usize).min(BINS - 1);
    if start <= end {
        peak = input[start..=end].iter().copied().fold(peak, f32::max);
    }
    peak
}
