// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Consort BBD and digital delay from Nota ea4778c2.

use std::f32::consts::PI;

use super::Params;
use super::analog::Noise;
use crate::dsp::{exp_map, exp2_fast};

const LINE: usize = 1 << 17;
const MASK: usize = LINE - 1;

#[derive(Clone, Copy, Default)]
struct Lowpass([f32; 2]);

impl Lowpass {
    fn tick(&mut self, x: f32, g: f32) -> f32 {
        let [a, b] = self.0;
        let scale = 1.0 / (1.0 + g * (g + 1.2));
        let a2 = scale * g;
        let v3 = x - b;
        let v1 = scale * a + a2 * v3;
        let v2 = b + a2 * a + g * a2 * v3;
        self.0 = [2.0 * v1 - a, 2.0 * v2 - b];
        v2
    }
}

pub(super) struct Delay {
    line: Box<[[f32; 4]]>,
    position: usize,
    written: usize,
    divisor: usize,
    phase: usize,
    rate: f32,
    input: [f32; 2],
    old: [f32; 2],
    now: [f32; 2],
    time: [f32; 2],
    envelope: [f32; 2],
    pre: [Lowpass; 2],
    post: [Lowpass; 2],
    noise: Noise,
    base: f32,
    spacing: f32,
    digital: bool,
    ping: bool,
    slew: f32,
    attack: f32,
    release: f32,
    bandwidth: [f32; 2],
}

impl Delay {
    pub(super) fn new(sample_rate: f64, params: &Params) -> Self {
        let divisor = if sample_rate > 100_000.0 {
            4
        } else if sample_rate > 50_000.0 {
            2
        } else {
            1
        };
        let rate = sample_rate / divisor as f64;
        let mut delay = Self {
            // The wet mix can open mid-note. Keep the dry prefix in the line as well.
            line: vec![[0.0; 4]; LINE].into_boxed_slice(),
            position: 0,
            written: 0,
            divisor,
            phase: 0,
            rate: rate as f32,
            input: [0.0; 2],
            old: [0.0; 2],
            now: [0.0; 2],
            time: [-1.0; 2],
            envelope: [1e-6; 2],
            pre: [Lowpass::default(); 2],
            post: [Lowpass::default(); 2],
            noise: Noise(0x3c3c_3c3c),
            base: 0.,
            spacing: 0.,
            digital: false,
            ping: false,
            slew: 1.0 - (-1.0 / (0.12 * rate)).exp() as f32,
            attack: 1.0 - (-1.0 / (0.002 * rate)).exp() as f32,
            release: 1.0 - (-1.0 / (0.030 * rate)).exp() as f32,
            bandwidth: [0.0; 2],
        };
        delay.set_controls(params);
        delay
    }

    pub(super) fn set_controls(&mut self, params: &Params) {
        self.base = exp_map(params.dlytime, 0.02, 1.5) as f32;
        self.spacing = params.dlyspacing - 0.5;
        self.digital = params.dlydigital > 0.5;
        self.ping = params.dlyping > 0.5;
    }

    /// The longer line's length in frames of the delay's own rate.
    pub(super) fn flight(&self) -> u64 {
        self.time.into_iter().fold(0.0, f32::max) as u64
    }

    pub(super) fn times_ms(&self) -> [f32; 2] {
        self.time.map(|frames| frames.max(0.0) / self.rate * 1000.0)
    }

    pub(super) fn update_bandwidth(&mut self) {
        self.bandwidth = self.time.map(|delay| {
            let seconds = if delay > 0.0 {
                delay / self.rate
            } else {
                self.base
            };
            let clock = 8192.0 / (2.0 * seconds.max(0.005));
            let bandwidth =
                (0.42 * clock).clamp(600.0, if self.digital { 16000.0 } else { 11000.0 });
            (PI * bandwidth.min(self.rate * 0.45) / self.rate).tan()
        });
    }

    pub(super) fn tick(
        &mut self,
        dry: [f32; 2],
        time_modulation: f32,
        feedback: f32,
        mix: f32,
    ) -> [f32; 2] {
        self.input[0] += dry[0];
        self.input[1] += dry[1];
        self.phase += 1;
        if self.phase == self.divisor {
            self.phase = 0;
            let max_time = ((LINE - 8) as f32 / self.rate).clamp(0.005, 2.0);
            let left =
                (self.base * exp2_fast(time_modulation.clamp(-4.0, 4.0))).clamp(0.005, max_time);
            let seconds = [left, (left + self.spacing).clamp(0.005, max_time)];
            for (time, seconds) in self.time.iter_mut().zip(seconds) {
                let target = seconds * self.rate;
                if *time < 0.0 {
                    *time = target;
                }
                *time += (target - *time) * self.slew;
            }
            let mut echoes = [0.0; 2];
            for (ch, echo) in echoes.iter_mut().enumerate() {
                let cursor = self.position as f32 - self.time[ch].clamp(2.0, (LINE - 4) as f32);
                let floor = cursor.floor();
                let x = cursor - floor;
                let i = (floor as isize as usize) & MASK;
                let a = self.line[i.wrapping_sub(1) & MASK][ch];
                let b = self.line[i][ch];
                let c = self.line[(i + 1) & MASK][ch];
                let d = self.line[(i + 2) & MASK][ch];
                let c1 = 0.5 * (c - a);
                let c2 = a - 2.5 * b + 2.0 * c - 0.5 * d;
                let c3 = 0.5 * (d - a) + 1.5 * (b - c);
                let read = ((c3 * x + c2) * x + c1) * x + b;
                *echo = if self.digital {
                    read
                } else {
                    let g = self.line[i][ch + 2];
                    let gain = g + (self.line[(i + 1) & MASK][ch + 2] - g) * x;
                    self.post[ch].tick(read * gain, self.bandwidth[ch])
                };
            }
            let [l, r] = self.input.map(|v| v / self.divisor as f32);
            self.input = [0.0; 2];
            let write = if self.ping {
                [0.5 * (l + r) + feedback * echoes[1], feedback * echoes[0]]
            } else {
                [l + feedback * echoes[0], r + feedback * echoes[1]]
            };
            for (ch, v) in write.into_iter().enumerate() {
                let mut v = v / (1.0 + 0.35 * v.abs());
                let mut gain = 1.0;
                if !self.digital {
                    v = self.pre[ch].tick(v, self.bandwidth[ch]);
                    let delta = v.abs() - self.envelope[ch];
                    self.envelope[ch] += delta
                        * if delta > 0.0 {
                            self.attack
                        } else {
                            self.release
                        };
                    let root = self.envelope[ch].max(1e-6).sqrt();
                    v = v * (0.25 / root) + 2.5e-4 * self.noise.bipolar();
                    gain = root * 4.0;
                }
                self.line[self.position][ch] = if v.is_finite() { v } else { 0.0 };
                self.line[self.position][ch + 2] = if gain.is_finite() { gain } else { 0.0 };
            }
            self.written = (self.written + 1).min(LINE);
            self.position = (self.position + 1) & MASK;
            self.old = self.now;
            self.now = echoes;
        }
        let fraction = (self.phase + 1) as f32 / self.divisor as f32;
        std::array::from_fn(|ch| {
            dry[ch] + mix * (self.old[ch] + (self.now[ch] - self.old[ch]) * fraction)
        })
    }

    pub(super) fn reset(&mut self) {
        self.line[..self.written].fill([0.0; 4]);
        self.written = 0;
        self.position = 0;
        self.phase = 0;
        self.input = [0.0; 2];
        self.old = [0.0; 2];
        self.now = [0.0; 2];
        self.time = [-1.0; 2];
        self.envelope = [1e-6; 2];
        self.pre.fill(Lowpass::default());
        self.post.fill(Lowpass::default());
        self.noise = Noise(0x3c3c_3c3c);
    }
}
