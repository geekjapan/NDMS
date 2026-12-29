// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ShifterPitchEngine. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{LowPass, dc_block};
use crate::{Frame, Fused};
use std::f32::consts::{FRAC_1_SQRT_2, TAU};

const MARGIN: f64 = 4.0;

#[derive(Clone, Copy, Default)]
struct Taps {
    phase: f64,
    delay: [f64; 2],
    exponent: f32,
    initialized: bool,
}

struct History {
    frames: Vec<Frame>,
    write: usize,
    rate: f64,
    onset_x: f32,
    onset_y: f32,
    onset_coef: f32,
    fast_coef: f32,
    slow_coef: f32,
    fast: f32,
    slow: f32,
    onset_age: i32,
    refractory: i32,
}

impl History {
    fn at(&self, delay: i32) -> Frame {
        self.frames[self.write.wrapping_sub(1 + delay as usize) & (self.frames.len() - 1)]
    }

    fn record(&mut self, samples: Frame, dry: Frame) {
        self.frames[self.write] = samples;
        self.write = (self.write + 1) & (self.frames.len() - 1);
        let mono = 0.5 * (dry[0] + dry[1]);
        let hp = dc_block(mono, &mut self.onset_x, &mut self.onset_y, self.onset_coef);
        let magnitude = hp.abs().max(0.5 * dry[0].abs().max(dry[1].abs()));
        self.fast = self.fast_coef.fma(magnitude - self.fast, self.fast);
        self.slow = self.slow_coef.fma(magnitude - self.slow, self.slow);
        self.onset_age = (self.onset_age + 1).min(self.frames.len() as i32);
        self.refractory = (self.refractory - 1).max(0);
        if self.refractory == 0 && self.fast > 0.02 && self.fast > 2.8 * self.slow {
            self.onset_age = 0;
            self.refractory = (0.040 * self.rate) as i32;
        }
    }

    fn interpolate(&self, channel: usize, delay: f64) -> f32 {
        let delay = delay.clamp(3.0, (self.frames.len() - 4) as f64);
        let d = delay as i32;
        let t = delay.fract() as f32;
        let [a, b, c, d1, e, f] = [t + 2.0, t + 1.0, t, t - 1.0, t - 2.0, t - 3.0];
        let coefficients = [
            b * c * d1 * e * f * (-1.0 / 120.0),
            a * c * d1 * e * f * (1.0 / 24.0),
            a * b * d1 * e * f * (-1.0 / 12.0),
            a * b * c * e * f * (1.0 / 12.0),
            a * b * c * d1 * f * (-1.0 / 24.0),
            a * b * c * d1 * e * (1.0 / 120.0),
        ];
        let at = |i: usize| self.at(d + i as i32 - 2)[channel];
        let ends = coefficients[0].fma(at(0), coefficients[1] * at(1));
        (2..6).fold(ends, |sum, i| coefficients[i].fma(at(i), sum))
    }

    fn render(&self, channel: usize, taps: Taps) -> f32 {
        let first = 0.5 - 0.5 * (TAU * taps.phase as f32).cos();
        let second = 1.0 - first;
        first.powf(taps.exponent).fma(
            self.interpolate(channel, taps.delay[0]),
            second.powf(taps.exponent) * self.interpolate(channel, taps.delay[1]),
        )
    }

    fn radius(&self, window: f32) -> f32 {
        (0.35 * window).min((0.012 * self.rate) as f32)
    }

    fn advance(&self, taps: &mut Taps, ratio: f32, window: f32, channel: Option<usize>) {
        let min = f64::from(4.0 + self.radius(window));
        let max = (self.frames.len() - 6) as f64;
        let nominal = if ratio >= 1.0 {
            min + f64::from(window)
        } else {
            min
        };
        if !taps.initialized {
            *taps = Taps {
                phase: 0.0,
                delay: [
                    nominal.clamp(MARGIN, max),
                    (min + f64::from(0.5 * window)).clamp(MARGIN, max),
                ],
                exponent: 1.0,
                initialized: true,
            };
        }
        let slope = 1.0 - f64::from(ratio);
        let prev = taps.phase;
        taps.phase += slope.abs() / f64::from(window);
        if taps.phase >= 1.0 {
            taps.phase = taps.phase.fract();
            let (delay, exponent) = self.splice(taps.delay[1], nominal, ratio, window, channel);
            taps.delay[0] = delay;
            taps.exponent = exponent;
        } else if prev < 0.5 && taps.phase >= 0.5 {
            let (delay, exponent) = self.splice(taps.delay[0], nominal, ratio, window, channel);
            taps.delay[1] = delay;
            taps.exponent = exponent;
        }
        for delay in &mut taps.delay {
            *delay = (*delay + slope).clamp(MARGIN, max);
        }
    }

    fn splice(
        &self,
        outgoing: f64,
        nominal: f64,
        ratio: f32,
        window: f32,
        channel: Option<usize>,
    ) -> (f64, f32) {
        let dir = if ratio >= 1.0 { -1 } else { 1 };
        let len = ((0.5 * f64::from(window)).min(0.012 * self.rate) as i32).clamp(32, 640);
        let size = self.frames.len() as i32;
        let base = nominal.round() as i32;
        let mut old = outgoing.round() as i32;
        let max_index = size - 6;
        let radius = self.radius(window) as i32;
        let radius = if dir < 0 {
            old = old.max(4 + len);
            radius.min(base - len - 4)
        } else {
            old = old.min(max_index - len);
            radius.min(max_index - len - base)
        };
        if radius < 2 {
            return (nominal, 0.5);
        }

        let lo = -radius;
        let mut hi = radius;
        let guard = (0.002 * self.rate) as i32;
        let limit = self.onset_age - guard.max(16) - base;
        if self.onset_age < size / 2
            && outgoing < f64::from(self.onset_age)
            && lo < limit
            && hi > limit
        {
            hi = limit.max(lo + 2);
            if limit < lo + 2 {
                hi = radius;
            }
        }
        let correlation = |lag: i32, len: i32, stride: usize| {
            let mut dot = 0.0;
            let mut e0 = 0.0;
            let mut e1 = 0.0;
            for i in (0..len).step_by(stride) {
                let [a, b] = self.at(old + dir * i).map(f64::from);
                let [c, d] = self.at(base + lag + dir * i).map(f64::from);
                let (cross, first, second) = match channel {
                    Some(0) => (a * c, a * a, c * c),
                    Some(_) => (b * d, b * b, d * d),
                    None => (a * c + b * d, a * a + b * b, c * c + d * d),
                };
                dot += cross;
                e0 += first;
                e1 += second;
            }
            let denominator = (e0 * e1).sqrt();
            (denominator >= 1.0e-12).then(|| dot / denominator)
        };

        let stride = match hi - lo {
            96.. => 6,
            24.. => 2,
            _ => 1,
        };
        let mut energetic = false;
        let mut best = -2.0;
        let mut best_lag = 0;
        for lag in (lo..=hi).step_by(stride as usize) {
            let score = correlation(lag, len, stride as usize);
            energetic |= score.is_some();
            let score = score.unwrap_or(0.0);
            if score > best {
                best = score;
                best_lag = lag;
            }
        }
        if !energetic {
            return (nominal, 0.5);
        }
        let fine_lo = lo.max(best_lag - stride);
        let fine_hi = hi.min(best_lag + stride);
        let mut scores = [0.0; 13];
        let count = (fine_hi - fine_lo + 1) as usize;
        let mut best_index = 0;
        best = -2.0;
        for (index, score) in scores[..count].iter_mut().enumerate() {
            *score = correlation(fine_lo + index as i32, len.min(256), 1).unwrap_or(0.0);
            if *score > best {
                best = *score;
                best_index = index;
            }
        }
        let mut fraction = 0.0;
        if best_index > 0 && best_index + 1 < count {
            let [a, b, c] = scores[best_index - 1..=best_index + 1].try_into().unwrap();
            let denominator = a - 2.0 * b + c;
            if denominator < -1.0e-9 {
                fraction = (0.5_f64 * (a - c) / denominator).clamp(-0.5, 0.5);
            }
        }
        let chosen =
            f64::from(base + fine_lo + best_index as i32) + fraction + (outgoing - f64::from(old));
        (
            chosen.clamp(MARGIN, f64::from(max_index)),
            0.5 + 0.5 * best.clamp(0.0, 1.0) as f32,
        )
    }
}

#[derive(Default)]
struct AntiAlias {
    filters: [LowPass; 3],
    ratio: f32,
}

impl AntiAlias {
    fn run(&mut self, input: f32, ratio: f32, rate: f64) -> f32 {
        if ratio <= 1.001 {
            if self.ratio > 1.001 {
                *self = Self::default();
            }
            return input;
        }
        if (ratio - self.ratio).abs() > 0.005 * ratio || self.ratio <= 1.001 {
            let frequency = ((0.43 * rate) as f32 / ratio).clamp(80.0, (0.45 * rate) as f32);
            for (filter, q) in
                self.filters
                    .iter_mut()
                    .zip([0.517_638_1, FRAC_1_SQRT_2, 1.931_851_6])
            {
                filter.set(frequency, q, rate);
            }
            self.ratio = ratio;
        }
        let output = self
            .filters
            .iter_mut()
            .fold(input, |value, filter| filter.run(value));
        let fraction = ((ratio - 1.001) / 0.079).clamp(0.0, 1.0);
        super::lerp(input, output, fraction)
    }
}

pub(super) struct Pitch {
    history: History,
    antialias: [AntiAlias; 2],
    taps: [Taps; 2],
    relink_taps: Taps,
    linked: bool,
    relink_mix: f32,
    relink_increment: f32,
}

impl Pitch {
    pub(super) fn new(rate: f64) -> Self {
        let size = ((rate * 0.35) as usize + 64).next_power_of_two().max(1024);
        Self {
            history: History {
                frames: vec![[0.0; 2]; size],
                write: 0,
                rate,
                onset_x: 0.0,
                onset_y: 0.0,
                onset_coef: (-std::f64::consts::TAU * 250.0 / rate).exp() as f32,
                fast_coef: (1.0 - (-1.0 / (0.001 * rate)).exp()) as f32,
                slow_coef: (1.0 - (-1.0 / (0.030 * rate)).exp()) as f32,
                fast: 0.0,
                slow: 0.0,
                onset_age: size as i32,
                refractory: 0,
            },
            antialias: Default::default(),
            taps: Default::default(),
            relink_taps: Taps::default(),
            linked: true,
            relink_mix: 1.0,
            relink_increment: (1.0 / (0.005 * rate).max(1.0)) as f32,
        }
    }

    pub(super) fn reset(&mut self) {
        self.history.frames.fill([0.0; 2]);
        self.history.write = 0;
        self.history.onset_x = 0.0;
        self.history.onset_y = 0.0;
        self.history.fast = 0.0;
        self.history.slow = 0.0;
        self.history.onset_age = self.history.frames.len() as i32;
        self.history.refractory = 0;
        self.antialias = Default::default();
        self.taps = Default::default();
        self.relink_taps = Taps::default();
        self.linked = true;
        self.relink_mix = 1.0;
    }

    pub(super) fn group_delay(&self, window: f32) -> f32 {
        4.0 + self.history.radius(window) + 0.5 * window
    }

    pub(super) fn max_latency(&self, window: f32) -> f32 {
        MARGIN as f32 + 2.0 * self.history.radius(window) + window
    }

    pub(super) fn push_dry(&mut self, input: Frame) {
        self.history.record(input, input);
    }

    pub(super) fn process(&mut self, input: Frame, shift: Frame, window: f32) -> Frame {
        let ratio = shift.map(|shift| (shift.clamp(-48.0, 48.0) / 12.0).exp2());
        let window = window.clamp(64.0, self.history.frames.len() as f32 * 0.4);
        let filtered = std::array::from_fn(|ch| {
            self.antialias[ch].run(input[ch], ratio[ch], self.history.rate)
        });
        self.history.record(filtered, input);
        if (shift[0] - shift[1]).abs() < 1.0e-3 {
            if !self.linked {
                self.relink_taps = self.taps[1];
                self.relink_mix = 0.0;
                self.linked = true;
            }
            self.history
                .advance(&mut self.taps[0], ratio[0], window, None);
            self.taps[1] = self.taps[0];
        } else {
            self.linked = false;
            for (ch, r) in ratio.into_iter().enumerate() {
                self.history
                    .advance(&mut self.taps[ch], r, window, Some(ch));
            }
        }
        let mut output = std::array::from_fn(|ch| self.history.render(ch, self.taps[ch]));
        if self.relink_mix < 1.0 {
            self.history
                .advance(&mut self.relink_taps, ratio[1], window, Some(1));
            let old = self.history.render(1, self.relink_taps);
            self.relink_mix = (self.relink_mix + self.relink_increment).min(1.0);
            output[1] = super::lerp(old, output[1], self.relink_mix);
        }
        output
    }
}
