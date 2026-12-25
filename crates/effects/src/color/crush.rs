// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Crush.cpp and Crush.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Biquad, Coeff, DcBlock, Ramp, exp_map, parameter_index, random, tanh};
use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor, db_gain};
use std::f64::consts::TAU;

const DEFAULTS: [f32; 14] = [
    0.55, 0.35, 0.0, 0.15, 0.0, 0.0, 0.85, 1.0, 0.0, 0.5, 0.333, 0.0, 0.0, 0.0,
];
const NAMES: [&str; 14] = [
    "Bits",
    "Rate",
    "Mode",
    "Dither",
    "Jitter",
    "Noise Floor",
    "Post Filter",
    "Dry/Wet",
    "Anti-Alias",
    "Output",
    "Drive",
    "Auto Gain",
    "DC Filter",
    "View",
];

pub(super) struct Crush {
    params: [f32; 14],
    rate: f64,
    hold: Frame,
    phase: [f64; 2],
    period: [f64; 2],
    anti_alias: [[Biquad; 2]; 2],
    lowpass: Frame,
    dc: [DcBlock; 2],
    power: [f64; 2],
    compensation: f32,
    output: Ramp,
    seed: u32,
    quiet_frames: usize,
    feed_peak: f32,
}

impl Crush {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        let params = state
            .parameters(DEFAULTS)?
            .map(|value| value.clamp(0.0, 1.0));
        Ok(Self::from_params(params, rate))
    }

    fn from_params(params: [f32; 14], rate: f64) -> Self {
        Self {
            params,
            rate,
            hold: [0.0; 2],
            phase: [1.0; 2],
            period: [1.0; 2],
            anti_alias: Default::default(),
            lowpass: [0.0; 2],
            dc: Default::default(),
            power: [0.0; 2],
            compensation: 1.0,
            output: Default::default(),
            seed: 0xDEAD_BEEF,
            quiet_frames: 0,
            feed_peak: 0.0,
        }
    }
}

fn shape(value: f32, mode: u8) -> f32 {
    match mode {
        1 => tanh(value * 1.5) / 0.905,
        2 => {
            let threshold = 0.7_f32;
            let mut folded = (value * 2.5 + threshold) % (4.0 * threshold);
            if folded < 0.0 {
                folded += 4.0 * threshold;
            }
            1.0 - (folded - 2.0 * threshold).abs() / threshold
        }
        _ => value,
    }
}

impl Processor for Crush {
    fn reset(&mut self) {
        *self = Self::from_params(self.params, self.rate);
    }

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
        self.quiet_frames = 0;
        self.feed_peak = 0.0;
    }

    fn process(&mut self, frames: &mut [Frame], _: ProcessContext<'_>) {
        let [
            bit_knob,
            rate_knob,
            mode,
            dither,
            jitter,
            noise,
            filter,
            wet,
            aa,
            output,
            drive,
            auto,
            dc,
            _,
        ] = self.params;
        let silent = frames.iter().flatten().all(|sample| sample.abs() <= 1e-5);
        let idle_rng = dither == 0.0 && jitter == 0.0 && noise == 0.0;
        if silent && idle_rng && self.quiet_frames > 16_384 + 4096 {
            return;
        }
        let scale = 2.0_f32.powf(1.0 + bit_knob * 23.0) - 1.0;
        let inverse = scale.recip();
        let target = exp_map(rate_knob, 500.0, self.rate * 0.48);
        let increment = target / self.rate;
        let filt = 1.0 - (-TAU * exp_map(filter, 200.0, 20000.0) / self.rate).exp() as f32;
        let dith = dither * 0.5 * inverse;
        let noise = noise * 0.003;
        let dc_pole = (-TAU * 10.0 / self.rate).exp() as f32;
        let rms = 1.0 - (-1.0 / (0.300 * self.rate)).exp();
        let slew = (1.0 - (-1.0 / (0.050 * self.rate)).exp()) as f32;
        let output_gain = db_gain((output - 0.5) * 24.0);
        let drive_gain = db_gain(-12.0 + drive * 36.0);
        let mode = (mode * 2.0).round() as u8;
        let aa_coefficients = [0.541_196_10, 1.306_562_96]
            .map(|q| Coeff::pass(self.rate, (target * 0.45).min(self.rate * 0.45), q, false));
        self.output.begin(output_gain, frames.len());
        let mut peak = 0.0_f32;
        let mut feed = 0.0_f32;
        for frame in frames.iter_mut() {
            let dry = *frame;
            for (c, dry_sample) in dry.into_iter().enumerate() {
                let mut input = dry_sample * drive_gain;
                if aa >= 0.5 {
                    for (filter, coefficient) in self.anti_alias[c].iter_mut().zip(aa_coefficients)
                    {
                        input = filter.run(input, coefficient);
                    }
                }
                self.phase[c] += increment;
                if self.phase[c] >= self.period[c] {
                    self.phase[c] -= self.period[c];
                    self.hold[c] = input;
                    self.period[c] = if jitter > 0.0 {
                        1.0 + f64::from((random(&mut self.seed) * 2.0 - 1.0) * jitter * 0.5)
                    } else {
                        1.0
                    };
                }
            }
            let mut value = self.hold;
            if dith > 0.0 {
                for sample in &mut value {
                    *sample += (random(&mut self.seed) - random(&mut self.seed)) * dith;
                }
            }
            for (c, sample) in value.iter_mut().enumerate() {
                *sample = (shape(*sample, mode) * scale).round() * inverse;
                if noise > 0.0 {
                    *sample += (random(&mut self.seed) * 2.0 - 1.0) * noise;
                }
                self.lowpass[c] += filt * (*sample - self.lowpass[c]);
                *sample = self.lowpass[c];
                if dc >= 0.5 {
                    *sample = self.dc[c].run(*sample, dc_pole);
                }
                if silent {
                    feed = feed.max(sample.abs());
                }
                *sample = dry[c] * (1.0 - wet) + *sample * wet;
            }
            for (power, [left, right]) in self.power.iter_mut().zip([dry, value]) {
                let squares =
                    f64::from(left) * f64::from(left) + f64::from(right) * f64::from(right);
                *power += rms * (0.5 * squares - *power);
            }
            let desired = if auto < 0.5 {
                1.0
            } else if self.power[0] > 1e-9 && self.power[1] > 1e-12 {
                (self.power[0] / self.power[1]).sqrt().clamp(0.063, 15.85) as f32
            } else {
                self.compensation
            };
            self.compensation += slew * (desired - self.compensation);
            let output = self.compensation * self.output.next();
            *frame = value.map(|sample| {
                let sample = sample * output;
                peak = peak.max(sample.abs());
                sample
            });
        }
        self.feed_peak = if feed > self.feed_peak {
            feed
        } else {
            self.feed_peak * 0.90
        };
        self.quiet_frames = if silent && idle_rng && peak <= 1e-5 && self.feed_peak <= 1e-5 {
            self.quiet_frames.saturating_add(frames.len())
        } else {
            0
        };
    }
}
