// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's effects/ceiling/Ceiling.cpp and DSP TruePeakMeter.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::PI;

use super::{
    Biquad, Delay, Param, PeakWindow, Ramp, follow, initial, param, parameter_index, retain,
};
use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor, db_gain};

const PARAMS: [Param; 12] = [
    param("Ceiling", -1.0, -12.0, 0.0),
    param("Gain", 0.0, -12.0, 24.0),
    param("Release", 120.0, 1.0, 1000.0),
    param("AutoRelease", 0.0, 0.0, 1.0),
    param("Character", 0.0, 0.0, 2.0),
    param("Lookahead", 3.0, 0.0, 10.0),
    param("StereoLink", 100.0, 0.0, 100.0),
    param("True Peak", 0.0, 0.0, 1.0),
    param("Delta", 0.0, 0.0, 1.0),
    param("SC HP", 20.0, 20.0, 500.0),
    param("Target", -14.0, -30.0, -5.0),
    param("View", 0.0, 0.0, 1.0),
];

type TruePeakCoeffs = [[f32; 16]; 3];
const PROTECTION: usize = 16;

#[derive(Clone, Copy, Default)]
struct TruePeak {
    history: [f32; 32],
    write: usize,
}

impl TruePeak {
    fn detect(&mut self, value: f32, coefs: &TruePeakCoeffs) -> f32 {
        self.history[self.write] = value;
        self.history[self.write + 16] = value;
        self.write = (self.write + 1) & 15;
        let window = &self.history[self.write..self.write + 16];
        let mut peak = value.abs().max(window[7].abs());
        for row in coefs {
            let value: f32 = row.iter().zip(window).map(|(a, b)| a * b).sum();
            peak = peak.max(value.abs());
        }
        peak
    }
}

fn true_peak_coeffs() -> TruePeakCoeffs {
    std::array::from_fn(|p| {
        let phase = (p + 1) as f64 * 0.25;
        let taps: [f64; 16] = std::array::from_fn(|i| {
            let u = i as f64 - 7.0 - phase;
            let sinc = (PI * u).sin() / (PI * u);
            sinc * 0.5 * (1.0 + (PI * u / 8.5).cos())
        });
        let sum: f64 = taps.iter().sum();
        taps.map(|v| (f64::from(v as f32) / sum) as f32)
    })
}

impl Biquad {
    fn highpass(rate: f64, hz: f32) -> Self {
        let w = 2.0 * PI * f64::from(hz).min(rate * 0.49) / rate;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * (7071.0 / 10000.0));
        let norm = 1.0 / (1.0 + alpha);
        let b0 = ((1.0 + cos) * 0.5 * norm) as f32;
        Self {
            b: [b0, (-(1.0 + cos) * norm) as f32, b0],
            a: [(-2.0 * cos * norm) as f32, ((1.0 - alpha) * norm) as f32],
        }
    }
}

pub(super) struct Ceiling {
    rate: f64,
    params: [f32; PARAMS.len()],
    envelope: f32,
    reduction: f32,
    block_reduction: f32,
    delay: Delay,
    ramp: Ramp,
    highpass: [[f32; 2]; 4],
    coeffs: TruePeakCoeffs,
    true_peaks: [TruePeak; 2],
    filtered_peaks: [TruePeak; 2],
    guard: PeakWindow,
    guard_peak: f32,
    peak_active: bool,
    filtered_active: bool,
}

impl Ceiling {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        let capacity = ((rate * 0.010) as usize + 2).max(PROTECTION + 1);
        Ok(Self {
            rate,
            params: initial(state, &PARAMS)?,
            envelope: 1.0,
            reduction: 0.0,
            block_reduction: 0.0,
            delay: Delay::new(capacity),
            ramp: Ramp::default(),
            highpass: [[0.0; 2]; 4],
            coeffs: true_peak_coeffs(),
            true_peaks: [TruePeak::default(); 2],
            filtered_peaks: [TruePeak::default(); 2],
            guard: PeakWindow::new(capacity + PROTECTION, true),
            guard_peak: 0.0,
            peak_active: false,
            filtered_active: false,
        })
    }
}

impl Processor for Ceiling {
    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let [
            ceiling,
            gain,
            release,
            auto,
            character,
            _,
            link,
            tp,
            delta,
            hp,
            _,
            _,
        ] = self.params;
        let character = character.round() as usize;
        let ceiling = db_gain(ceiling);
        let attack = retain(self.rate, f64::from([0.20f32, 2.0, 0.6][character]) * 0.001);
        let release_ms = release * [1.0, 0.65, 2.6][character];
        let mut effective_release_ms = release_ms;
        let mut release = retain(self.rate, f64::from(release_ms) * 0.001);
        let soft = character == 2;
        let tp = tp > 0.5;
        let delay_frames = self.latency_frames();
        let link = link * 0.01;
        let hp = (hp > 20.5).then(|| Biquad::highpass(self.rate, hp));
        let filtered = tp && hp.is_some();
        if tp != self.peak_active {
            self.peak_active = tp;
            self.guard_peak = 0.0;
            self.guard.reset();
            self.true_peaks = [TruePeak::default(); 2];
        }
        if filtered != self.filtered_active {
            self.filtered_active = filtered;
            self.filtered_peaks = [TruePeak::default(); 2];
        }
        let key = context
            .sidechain
            .filter(|key| key.frames.len() >= frames.len());
        let key_gain = key.map_or(1.0, |key| db_gain(key.gain_db));
        self.ramp.begin(db_gain(gain), frames.len());
        let required = |peak: f32| if peak > ceiling { ceiling / peak } else { 1.0 };

        self.block_reduction = 0.0;
        for (index, frame) in frames.iter_mut().enumerate() {
            if index & 15 == 0 && auto > 0.5 {
                let depth = ((self.reduction - 1.0) / 6.0).clamp(0.0, 1.0);
                let next = release_ms * (1.0 + 4.0 * depth);
                if index == 0 || (next - effective_release_ms).abs() > 0.01 {
                    effective_release_ms = next;
                    release = retain(self.rate, f64::from(next) * 0.001);
                }
            }
            let input_gain = self.ramp.tick();
            let input = frame.map(|s| s * input_gain);
            let mut source_guard: f32 = 0.0;
            let mut detected: Frame = [0.0; 2];
            for c in 0..2 {
                let x = hp.map_or(input[c], |hp| hp.tick(&mut self.highpass[c], input[c]));
                detected[c] = if tp {
                    let peak = self.true_peaks[c].detect(input[c], &self.coeffs);
                    source_guard = source_guard.max(peak);
                    if filtered {
                        self.filtered_peaks[c].detect(x, &self.coeffs)
                    } else {
                        peak
                    }
                } else {
                    x.abs()
                };
            }
            let mut envelope_input = detected[0].max(detected[1]);
            if let Some(key) = key {
                for c in 0..2 {
                    let x = key.frames[index][c] * key_gain;
                    let x = hp.map_or(x, |hp| hp.tick(&mut self.highpass[2 + c], x));
                    envelope_input = envelope_input.max(x.abs());
                }
            }
            let coefficient = if envelope_input > self.envelope {
                attack
            } else {
                release
            };
            self.envelope = follow(self.envelope, envelope_input, coefficient);
            let linked = required(self.envelope);
            let safe = if tp {
                let peak = self.guard.tick(source_guard, delay_frames + PROTECTION + 1);
                self.guard_peak = peak.max(self.guard_peak * release as f32);
                required(self.guard_peak)
            } else {
                1.0
            };
            self.reduction = -20.0 * linked.min(safe).max(1e-6).log10();
            self.block_reduction = self.block_reduction.max(self.reduction);
            let dry = self.delay.tick(input, delay_frames);
            *frame = std::array::from_fn(|c| {
                let gain = if link < 0.999 {
                    link * linked + (1.0 - link) * linked.min(required(detected[c]))
                } else {
                    linked
                };
                let mut output = dry[c] * gain.min(safe);
                if soft {
                    let clipped = ceiling * tanh_precise(output / ceiling.max(1e-6));
                    output += 0.6 * (clipped - output);
                }
                output = output.clamp(-ceiling, ceiling);
                if delta > 0.5 { dry[c] - output } else { output }
            });
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::GainOnly)
    }

    fn observed_gain(&self) -> f32 {
        self.block_reduction
    }

    fn reset(&mut self) {
        self.envelope = 1.0;
        self.reduction = 0.0;
        self.block_reduction = 0.0;
        self.delay.reset();
        self.ramp = Ramp::default();
        self.highpass = [[0.0; 2]; 4];
        self.true_peaks = [TruePeak::default(); 2];
        self.filtered_peaks = [TruePeak::default(); 2];
        self.guard.reset();
        self.guard_peak = 0.0;
        self.peak_active = false;
        self.filtered_active = false;
    }

    fn parameter_count(&self) -> u32 {
        PARAMS.len() as u32
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        let index = index as usize;
        if let Some(spec) = PARAMS.get(index) {
            self.params[index] = spec.clamp(value);
        }
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count() && !matches!(index, 5 | 7)
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&PARAMS, key)
    }

    fn latency_frames(&self) -> usize {
        let delay = (f64::from(self.params[5]) * 0.001 * self.rate).round() as usize;
        if self.params[7] > 0.5 {
            delay.max(PROTECTION)
        } else {
            delay
        }
    }
}

fn tanh_precise(x: f32) -> f32 {
    if x.abs() >= 4.2 {
        return x.signum();
    }
    let x2 = x * x;
    x * (135135.0 + x2 * (17325.0 + x2 * (378.0 + x2)))
        / (135135.0 + x2 * (62370.0 + x2 * (3150.0 + 28.0 * x2)))
}
