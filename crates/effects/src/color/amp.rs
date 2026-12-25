// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Amp.cpp and Amp.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::oversample::Oversampler;
use super::{Biquad, Coeff, DcBlock, Ramp, exp_map, parameter_index, tanh};
use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor, db_gain};
use std::f64::consts::TAU;

const DEFAULTS: [f32; 24] = [
    2.0, 3.0, 5.0, 5.0, 5.0, 5.0, 5.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5119, 0.4732, 0.0, 0.0,
    1.0, 0.0, 0.0, 0.0, 0.0, 0.0,
];
const NAMES: [&str; 24] = [
    "Model",
    "Gain",
    "Bass",
    "Middle",
    "Treble",
    "Presence",
    "Output",
    "Mix",
    "Cab On",
    "Cabinet",
    "Mic",
    "Axis",
    "Gate",
    "Oversampling",
    "Mid Freq",
    "Mic Distance",
    "Mic Position",
    "Low Cut",
    "High Cut",
    "Even Only",
    "Auto Comp",
    "Bright",
    "Deep",
    "View",
];
const MAX: [f32; 24] = [
    6.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 1.0, 1.0, 4.0, 2.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
    1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
];

struct Model {
    drive: f32,
    bias: f32,
    stages: usize,
    pre_hp: f64,
    cab_hp: f32,
    cab_lp: f32,
}

const MODELS: [Model; 7] = [
    Model {
        drive: 1.5,
        bias: 0.00,
        stages: 1,
        pre_hp: 20.0,
        cab_hp: 70.0,
        cab_lp: 7000.0,
    },
    Model {
        drive: 3.0,
        bias: 0.05,
        stages: 1,
        pre_hp: 30.0,
        cab_hp: 75.0,
        cab_lp: 6500.0,
    },
    Model {
        drive: 6.0,
        bias: 0.10,
        stages: 1,
        pre_hp: 45.0,
        cab_hp: 80.0,
        cab_lp: 6000.0,
    },
    Model {
        drive: 12.0,
        bias: 0.15,
        stages: 2,
        pre_hp: 70.0,
        cab_hp: 85.0,
        cab_lp: 5200.0,
    },
    Model {
        drive: 22.0,
        bias: 0.20,
        stages: 2,
        pre_hp: 95.0,
        cab_hp: 90.0,
        cab_lp: 5000.0,
    },
    Model {
        drive: 40.0,
        bias: 0.28,
        stages: 3,
        pre_hp: 120.0,
        cab_hp: 95.0,
        cab_lp: 4500.0,
    },
    Model {
        drive: 4.0,
        bias: 0.0,
        stages: 1,
        pre_hp: 20.0,
        cab_hp: 40.0,
        cab_lp: 3800.0,
    },
];

pub(super) struct Amp {
    params: [f32; 24],
    rate: f64,
    filters: [[Biquad; 16]; 2],
    os: Oversampler,
    dc: [DcBlock; 2],
    gate_envelope: Frame,
    gate_gain: Frame,
    power: [f64; 2],
    compensation: f32,
    output: Ramp,
    mix: Ramp,
    quiet_frames: usize,
    feed_peak: f32,
}

impl Amp {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        let mut params = state.parameters(DEFAULTS)?;
        for (value, max) in params.iter_mut().zip(MAX) {
            *value = value.clamp(0.0, max);
        }
        Ok(Self::from_params(params, rate))
    }

    fn from_params(params: [f32; 24], rate: f64) -> Self {
        Self {
            params,
            rate,
            filters: Default::default(),
            os: Default::default(),
            dc: Default::default(),
            gate_envelope: [0.0; 2],
            gate_gain: [1.0; 2],
            power: [0.0; 2],
            compensation: 1.0,
            output: Default::default(),
            mix: Default::default(),
            quiet_frames: 0,
            feed_peak: 0.0,
        }
    }

    fn coefficients(&self, model: &Model) -> [Coeff; 16] {
        let p = self.params;
        let rate = self.rate;
        let cab = p[9].round() as usize;
        let mic = p[10].round() as usize;
        let axis = f64::from(p[11]);
        let g = f64::from(p[1] / 10.0);
        let hp = |f| Coeff::pass(rate, f, 0.707, true);
        let lp = |f| Coeff::pass(rate, f, 0.707, false);
        let shelf = |f, db, high| Coeff::shelf(rate, f, db, high);
        let peak = |f, db, q| Coeff::peak(rate, f, db, q);
        let cab_lp =
            f64::from(model.cab_lp * [1.0, 0.9, 1.0, 1.15, 0.72][cab] * [1.0, 1.28, 0.8][mic]);
        let cab_hp = f64::from(model.cab_hp * [1.0, 1.10, 1.0, 0.90, 0.70][cab]);
        let halvings = (5.0 / exp_map(p[15], 1.0, 30.0).max(1.0)).log2();
        [
            hp(model.pre_hp),
            shelf(
                2500.0,
                if p[21] >= 0.5 {
                    6.0 * (1.0 - 0.7 * g)
                } else {
                    0.0
                },
                true,
            ),
            shelf(110.0, f64::from((p[2] - 5.0) / 5.0 * 12.0), false),
            peak(
                exp_map(p[14], 200.0, 2000.0),
                f64::from((p[3] - 5.0) / 5.0 * 10.0),
                0.70,
            ),
            shelf(3000.0, f64::from((p[4] - 5.0) / 5.0 * 12.0), true),
            shelf(4500.0, f64::from((p[5] - 5.0) / 5.0 * 8.0), true),
            peak(85.0, if p[22] >= 0.5 { 5.0 } else { 0.0 }, 0.9),
            hp(cab_hp),
            lp((cab_lp * (1.0 - axis * 0.45)).max(800.0).min(rate * 0.45)),
            peak(
                [100.0, 125.0, 105.0, 90.0, 70.0][cab],
                [0.0, 2.0, 3.0, 4.5, 4.0][cab],
                1.4,
            ),
            peak(
                [2500.0, 2200.0, 2600.0, 2900.0, 1800.0][cab],
                [0.0, 3.0, 3.0, 4.0, 2.0][cab] * (1.0 - 0.6 * axis),
                1.0,
            ),
            shelf(
                150.0,
                ([2.0, 0.8, 3.0][mic] * halvings).clamp(-6.0, 9.0),
                false,
            ),
            shelf(5000.0, halvings.min(0.0) * 2.0, true),
            shelf(
                3000.0,
                (if p[16] >= 0.5 { -4.5 } else { 0.0 }) - 6.0 * axis,
                true,
            ),
            if p[17] > 0.005 {
                hp(exp_map(p[17], 20.0, 300.0))
            } else {
                Coeff::default()
            },
            if p[18] < 0.995 {
                lp(exp_map(p[18], 2000.0, 20000.0))
            } else {
                Coeff::default()
            },
        ]
    }
}

impl Processor for Amp {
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
        let i = index as usize;
        self.params[i] = value.clamp(0.0, MAX[i]);
        self.quiet_frames = 0;
        self.feed_peak = 0.0;
    }

    fn process(&mut self, frames: &mut [Frame], _: ProcessContext<'_>) {
        let silent = frames.iter().flatten().all(|sample| sample.abs() <= 1e-5);
        if silent && self.quiet_frames > 16_384 + 512 {
            return;
        }
        let p = self.params;
        let model = &MODELS[p[0].round() as usize];
        let coefficients = self.coefficients(model);
        let gain = p[1] / 10.0;
        let drive = model.drive * (0.35 + gain * gain * 3.0);
        let even = p[19] >= 0.5;
        let makeup = if even {
            1.0
        } else {
            (1.6 / drive.max(0.001).sqrt()).clamp(0.2, 2.5)
        };
        let bias_dc = model.bias.tanh();
        let shape = |input| {
            if even {
                let pre = input * drive * 0.5;
                let harmonic = 0.5 * (tanh(pre + 0.6) + tanh(0.6 - pre)) - 0.537_049_6;
                input - harmonic * (0.4 + 1.4 * gain)
            } else {
                let mut sample = tanh(input * drive + model.bias);
                for _ in 1..model.stages {
                    sample = tanh(sample * 2.0);
                }
                sample - bias_dc
            }
        };
        let threshold = if p[12] > 0.001 {
            db_gain(-75.0 + p[12] * 55.0)
        } else {
            0.0
        };
        let pole = (-TAU * 8.0 / self.rate).exp() as f32;
        let rms = (-1.0 / (0.3 * self.rate)).exp();
        let comp = (-1.0 / (0.05 * self.rate)).exp() as f32;
        self.os.set((p[13] * 3.0).round() as usize);
        self.output
            .begin(db_gain((p[6] - 5.0) / 5.0 * 12.0), frames.len());
        self.mix.begin(p[7], frames.len());
        let mut peak = 0.0_f32;
        let mut feed = 0.0_f32;
        for frame in frames.iter_mut() {
            let dry = *frame;
            let pre = std::array::from_fn(|c| {
                let high = self.filters[c][0].run(dry[c], coefficients[0]);
                self.filters[c][1].run(high, coefficients[1])
            });
            let mut wet = self.os.run(pre, |samples| samples.map(shape));
            for (c, sample) in wet.iter_mut().enumerate() {
                *sample = self.dc[c].run(*sample, pole);
                for (i, coefficient) in coefficients.iter().copied().enumerate().skip(2) {
                    if p[8] >= 0.5 || !(7..14).contains(&i) {
                        *sample = self.filters[c][i].run(*sample, coefficient);
                    }
                }
                *sample *= makeup;
                feed = feed.max(sample.abs());
            }
            if p[20] >= 0.5 {
                for (power, [l, r]) in self.power.iter_mut().zip([dry, wet]) {
                    *power = *power * rms + (1.0 - rms) * 0.5 * f64::from(l * l + r * r);
                }
                if self.power[0] > 1e-8 && self.power[1] > 1e-10 {
                    let target = (self.power[0] / self.power[1]).sqrt().clamp(0.125, 8.0) as f32;
                    self.compensation = target + (self.compensation - target) * comp;
                }
            } else if self.compensation != 1.0 {
                self.compensation = 1.0;
                self.power = [0.0; 2];
            }
            let gains = self.compensation * self.output.next();
            let mix = self.mix.next();
            for c in 0..2 {
                if threshold > 0.0 {
                    let level = dry[c].abs();
                    let envelope = &mut self.gate_envelope[c];
                    *envelope +=
                        (level - *envelope) * if level > *envelope { 0.30 } else { 0.0015 };
                    let gate = &mut self.gate_gain[c];
                    let target = if *envelope > threshold { 1.0 } else { 0.0 };
                    *gate += (target - *gate) * if target > *gate { 0.30 } else { 0.02 };
                } else {
                    self.gate_gain[c] = 1.0;
                }
                frame[c] = dry[c] * (1.0 - mix) + wet[c] * gains * self.gate_gain[c] * mix;
                peak = peak.max(frame[c].abs());
            }
        }
        self.feed_peak = if feed > self.feed_peak {
            feed
        } else {
            self.feed_peak * 0.90
        };
        self.quiet_frames = if silent && peak <= 1e-5 && self.feed_peak <= 1e-5 {
            self.quiet_frames.saturating_add(frames.len())
        } else {
            0
        };
    }
}
