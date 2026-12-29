// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod amp;
mod color_fft;
mod crush;
mod fft;
mod forge;
mod harmonics;
mod note_color;
mod notes;
pub(crate) mod oversample;
mod vintage;

use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, Fused, Processor};
use std::f64::consts::TAU;

pub(crate) fn prepare(
    id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let rate = spec.sample_rate;
    match id {
        "amp" => Ok(Box::new(amp::Amp::new(state, rate)?)),
        "crush" => Ok(Box::new(crush::Crush::new(state, rate)?)),
        "forge" => Ok(Box::new(forge::Forge::new(state, rate)?)),
        "color" => Ok(Box::new(note_color::Color::new(state, rate)?)),
        "vintage" => Ok(Box::new(vintage::Vintage::new(state, rate)?)),
        _ => Err(EffectError::Unsupported(format!("{id} processor"))),
    }
}

fn exp_map(value: f32, lo: f64, hi: f64) -> f64 {
    lo * (hi / lo).powf(f64::from(value))
}

fn parameter_index(names: &[&str], key: &str) -> Option<u32> {
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(key))
        .map(|i| i as u32)
}

#[derive(Default)]
struct Ramp {
    current: Option<f32>,
    target: f32,
    step: f32,
    left: usize,
}

impl Ramp {
    /// `frames` may outlast this call; the next call then continues the same ramp.
    fn begin(&mut self, target: f32, frames: usize) {
        if self.left != 0 && target == self.target {
            return;
        }
        let current = self.current.unwrap_or(target);
        self.target = target;
        let delta = target - current;
        self.left = if delta.abs() <= 1e-6 * target.abs().max(1.0) {
            0
        } else {
            frames.min(crate::RAMP_FRAMES)
        };
        if self.left == 0 {
            self.current = Some(target);
        } else {
            self.current = Some(current);
            self.step = delta / self.left as f32;
        }
    }

    fn next(&mut self) -> f32 {
        if self.left == 0 {
            return self.target;
        }
        self.left -= 1;
        let value = if self.left == 0 {
            self.target
        } else {
            self.current.unwrap_or(self.target) + self.step
        };
        self.current = Some(value);
        value
    }
}

#[derive(Clone, Copy)]
struct Coeff([f32; 5]);

impl Default for Coeff {
    fn default() -> Self {
        Self([1.0, 0.0, 0.0, 0.0, 0.0])
    }
}

impl Coeff {
    fn norm(b: [f64; 3], a: [f64; 3]) -> Self {
        Self([b[0], b[1], b[2], a[1], a[2]].map(|v| (v / a[0]) as f32))
    }

    fn angular(rate: f64, frequency: f64) -> (f64, f64) {
        let max = rate * 0.45;
        (TAU * frequency.max(10.0).min(max) / rate).sin_cos()
    }

    fn pass(rate: f64, frequency: f64, q: f64, high: bool) -> Self {
        let (s, c) = Self::angular(rate, frequency);
        let a = s / (2.0 * q);
        let b = if high {
            (1.0 + c) / 2.0
        } else {
            (1.0 - c) / 2.0
        };
        Self::norm(
            [b, if high { -2.0 * b } else { 2.0 * b }, b],
            [1.0 + a, -2.0 * c, 1.0 - a],
        )
    }

    fn peak(rate: f64, frequency: f64, db: f64, q: f64) -> Self {
        if db.abs() < 0.001 {
            return Self::default();
        }
        let (s, c) = Self::angular(rate, frequency);
        let alpha = s / (2.0 * q);
        let gain = 10.0_f64.powf(db / 40.0);
        Self::norm(
            [1.0 + alpha * gain, -2.0 * c, 1.0 - alpha * gain],
            [1.0 + alpha / gain, -2.0 * c, 1.0 - alpha / gain],
        )
    }

    fn shelf(rate: f64, frequency: f64, db: f64, high: bool) -> Self {
        if db.abs() < 0.001 {
            return Self::default();
        }
        let (s, c) = Self::angular(rate, frequency);
        let a = 10.0_f64.powf(db / 40.0);
        let s = a.sqrt() * s / 0.707;
        let [p, m] = [a + 1.0, a - 1.0];
        if high {
            Self::norm(
                [
                    a * (p + m * c + s),
                    -2.0 * a * (m + p * c),
                    a * (p + m * c - s),
                ],
                [p - m * c + s, 2.0 * (m - p * c), p - m * c - s],
            )
        } else {
            Self::norm(
                [
                    a * (p - m * c + s),
                    2.0 * a * (m - p * c),
                    a * (p - m * c - s),
                ],
                [p + m * c + s, -2.0 * (m + p * c), p + m * c - s],
            )
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Biquad([f32; 2]);

impl Biquad {
    // Nota's filters round the feedforward products with their sums.
    fn run(&mut self, x: f32, coef: Coeff) -> f32 {
        let [b0, b1, b2, a1, a2] = coef.0;
        let y = b0.fma(x, self.0[0]);
        self.0 = [b1.fma(x, -(a1 * y)) + self.0[1], b2.fma(x, -(a2 * y))];
        y
    }
}

#[derive(Clone, Copy, Default)]
struct DcBlock {
    input: f32,
    output: f32,
}

impl DcBlock {
    fn run(&mut self, input: f32, pole: f32) -> f32 {
        self.output = pole.fma(self.output, input - self.input);
        self.input = input;
        self.output
    }
}

/// Follow the dry and wet loudness, and glide the gain that matches them.
fn match_loudness(power: &mut [f64; 2], gain: &mut f32, frames: [Frame; 2], rms: f64, glide: f32) {
    for (power, [l, r]) in power.iter_mut().zip(frames) {
        *power = power.fma(rms, (1.0 - rms) * 0.5 * f64::from(l.fma(l, r * r)));
    }
    if power[0] > 1e-8 && power[1] > 1e-10 {
        let target = (power[0] / power[1]).sqrt().clamp(0.125, 8.0) as f32;
        *gain = (*gain - target).fma(glide, target);
    }
}

fn random(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    (*seed >> 8) as f32 / 16_777_216.0
}

#[derive(Default)]
struct SongClock(Option<f64>);

impl SongClock {
    fn update(
        &mut self,
        context: crate::ProcessContext<'_>,
        rate: f64,
        frames: usize,
    ) -> (f64, Option<f64>) {
        if !(context.bpm > 0.0 && context.bpm.is_finite() && context.beat.is_finite()) {
            self.0 = None;
            return (0.0, None);
        }
        let samples_per_beat = rate * 60.0 / context.bpm;
        let jumped = self
            .0
            .is_none_or(|expected| (context.beat - expected).abs() * samples_per_beat > 2.0);
        self.0 = Some(context.beat + frames as f64 / samples_per_beat);
        (
            samples_per_beat,
            jumped.then_some(context.beat * samples_per_beat),
        )
    }
}
