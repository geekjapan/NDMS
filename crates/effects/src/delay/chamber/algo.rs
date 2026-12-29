// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's ChamberAlgo at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::super::{Ring, exp_map, sin_phase};
use super::{cubic, flush, ir::Rng, one_pole};
use crate::Frame;

const LINES: usize = 8;
const ALLPASS_MS: [f32; LINES] = [3.1, 4.7, 6.3, 7.9, 3.9, 5.5, 7.1, 8.7];
const LEFT: [f32; LINES] = [1., -1., 1., -1., 1., -1., 1., -1.];
const RIGHT: [f32; LINES] = [1., 1., -1., -1., 1., 1., -1., -1.];
const INPUT: [f32; LINES] = [1., 1., -1., 1., -1., -1., 1., -1.];

struct Mode {
    times: [f32; LINES],
    diffusion: f32,
    allpass: f32,
    early: f32,
    cutoff: f32,
    gain: f32,
}

const MODES: [Mode; 4] = [
    Mode {
        times: [43.1, 49.7, 55.3, 62.9, 69.4, 77.9, 85.1, 93.7],
        diffusion: 1.0,
        allpass: 0.50,
        early: 0.20,
        cutoff: 9000.0,
        gain: 2.40,
    },
    Mode {
        times: [9.7, 12.1, 14.9, 17.3, 20.3, 23.9, 27.1, 31.3],
        diffusion: 0.40,
        allpass: 0.62,
        early: 0.00,
        cutoff: 18000.0,
        gain: 1.60,
    },
    Mode {
        times: [57.1, 68.3, 79.9, 91.7, 107.3, 121.9, 139.1, 157.7],
        diffusion: 0.55,
        allpass: 0.00,
        early: 0.50,
        cutoff: 15000.0,
        gain: 1.45,
    },
    Mode {
        times: [47.3, 56.1, 63.7, 71.9, 81.3, 89.9, 98.3, 109.1],
        diffusion: 1.15,
        allpass: 0.55,
        early: 0.12,
        cutoff: 14000.0,
        gain: 2.20,
    },
];

pub(super) struct Control {
    mode: usize,
    decay: f32,
    size: f32,
    diffuse: f32,
    damping: f32,
    low_decay: f32,
    high_decay: f32,
    rate: f32,
    depth: f32,
    freeze: bool,
    vintage: bool,
    cubic: bool,
    shimmer: f32,
    ratio: f32,
    shimmer_feedback: bool,
}

impl Control {
    pub fn new(p: &[f32; 46]) -> Self {
        Self {
            mode: (p[15] * 3.0).round() as usize,
            decay: exp_map(p[16], 0.2, 20.0) as f32,
            size: exp_map(p[17], 0.4, 2.5) as f32,
            diffuse: p[18],
            damping: exp_map(p[19], 500.0, 18000.0) as f32,
            low_decay: exp_map(p[22], 0.25, 4.0) as f32,
            high_decay: exp_map(p[23], 0.25, 4.0) as f32,
            rate: exp_map(p[27], 0.05, 8.0) as f32,
            depth: p[28],
            freeze: p[24] >= 0.5,
            vintage: p[26] >= 0.5,
            cubic: (p[42] * 2.0).round() == 2.0,
            shimmer: p[29],
            ratio: [0.5, 1.4983071, 2.0][(p[30] * 2.0).round() as usize],
            shimmer_feedback: p[31] >= 0.5,
        }
    }

    fn decay_bands(&self) -> [f32; 3] {
        [
            (self.decay * self.low_decay).max(0.1),
            self.decay.max(0.1),
            (self.decay * self.high_decay).max(0.05),
        ]
        .map(|rt| rt * (1.0 + 0.028 * rt.min(20.0)))
    }

    pub(super) fn preview_seconds(&self) -> f64 {
        let decay = if self.freeze {
            3.0
        } else {
            f64::from(self.decay * self.low_decay.max(self.high_decay).max(1.0))
        };
        (decay * 1.15 + 0.1).clamp(0.4, 12.0)
    }

    pub fn tail_seconds(&self) -> f64 {
        let rt60 = self.decay_bands().into_iter().fold(0.0_f32, f32::max);
        f64::from(rt60) * 2.0 + 0.6
    }
}

struct Pitch {
    line: Ring,
    phase: f32,
    window: usize,
}

impl Pitch {
    fn new(rate: f64) -> Self {
        let window = ((0.06 * rate) as usize).max(64);
        Self {
            line: Ring::power_of_two(window + 8),
            phase: 0.0,
            window,
        }
    }

    fn reset(&mut self) {
        self.line.clear();
        self.phase = 0.0;
    }

    fn tick(&mut self, sample: f32, ratio: f32) -> f32 {
        self.line.push(sample);
        self.phase += (1.0 - ratio) / self.window as f32;
        self.phase -= self.phase.floor();
        let other = (self.phase + 0.5).fract();
        let weight = sin_phase(self.phase * 0.5).powi(2);
        let length = (self.window - 4) as f32;
        let a = self.line.linear(self.phase.mul_add(length, 1.0));
        let b = self.line.linear(other.mul_add(length, 1.0));
        a.mul_add(weight, b * (1.0 - weight))
    }
}

struct Diffuser {
    ring: Ring,
    delay: f32,
    fraction: f32,
    sign: f32,
}

struct Voice {
    line: Ring,
    allpass: Ring,
    lfo: Frame,
    delay: f32,
    low: f32,
    mid: f32,
    feedback: f32,
}

pub(super) struct Algo {
    rate: f64,
    voices: [Voice; LINES],
    diffusion: [[Diffuser; LINES]; 4],
    pitch: [Pitch; 2],
    phase: Frame,
    vintage: [Frame; 2],
    hf: Frame,
    pitch_hp: Frame,
    pitch_lp: Frame,
    primed: bool,
    /// The loop gains, held for a chunk.
    gains: Option<[[f32; 3]; LINES]>,
}

impl Algo {
    pub fn new(rate: f64) -> Self {
        let mut rng = Rng(0xC4A3B1);
        Self {
            rate,
            voices: std::array::from_fn(|i| {
                let (sin, cos) = (std::f64::consts::TAU * i as f64 / LINES as f64).sin_cos();
                Voice {
                    line: Ring::power_of_two((0.5 * rate) as usize + 64),
                    allpass: Ring::power_of_two((0.012 * rate) as usize + 8),
                    lfo: [cos as f32, sin as f32],
                    delay: 0.0,
                    low: 0.0,
                    mid: 0.0,
                    feedback: 0.0,
                }
            }),
            diffusion: std::array::from_fn(|_| {
                std::array::from_fn(|i| Diffuser {
                    ring: Ring::power_of_two((0.085 * rate) as usize + 8),
                    delay: 0.0,
                    fraction: (i as f32 + 0.15 + 0.7 * rng.unit()) / LINES as f32,
                    sign: if rng.unit() < 0.5 { -1.0 } else { 1.0 },
                })
            }),
            pitch: std::array::from_fn(|_| Pitch::new(rate)),
            phase: [1.0, 0.0],
            vintage: [[0.0; 2]; 2],
            hf: [0.0; 2],
            pitch_hp: [0.0; 2],
            pitch_lp: [0.0; 2],
            primed: false,
            gains: None,
        }
    }

    pub fn reset(&mut self, restart: bool) {
        for voice in &mut self.voices {
            voice.line.clear();
            voice.allpass.clear();
            voice.low = 0.0;
            voice.mid = 0.0;
            voice.feedback = 0.0;
        }
        for diffuser in self.diffusion.iter_mut().flatten() {
            diffuser.ring.clear();
        }
        self.pitch.iter_mut().for_each(Pitch::reset);
        self.vintage = [[0.0; 2]; 2];
        self.hf = [0.0; 2];
        self.pitch_hp = [0.0; 2];
        self.pitch_lp = [0.0; 2];
        if restart {
            self.phase = [1.0, 0.0];
            self.primed = false;
        }
    }

    pub fn start_chunk(&mut self) {
        self.gains = None;
    }

    /// Keep the LFO on the unit circle.
    pub fn end_chunk(&mut self) {
        let magnitude = self.phase[0]
            .mul_add(self.phase[0], self.phase[1] * self.phase[1])
            .sqrt();
        if magnitude > 1.0e-6 {
            self.phase = self.phase.map(|value| value / magnitude);
        } else {
            self.phase = [1.0, 0.0];
        }
    }

    #[allow(clippy::needless_range_loop)]
    pub fn process(&mut self, frames: &mut [Frame], c: &Control) {
        if frames.is_empty() {
            return;
        }
        let rate = self.rate;
        let mode = &MODES[c.mode];
        let target = mode
            .times
            .map(|ms| ((f64::from(ms) * 0.001 * rate * f64::from(c.size)) as f32).max(4.0));
        let stage_lengths = [5.3_f32, 10.9, 21.7, 41.3]
            .map(|ms| (f64::from(ms * (mode.diffusion * c.size.sqrt())) * 0.001 * rate) as f32);
        let allpass = ALLPASS_MS.map(|ms| ((f64::from(ms) * 0.001 * rate) as usize).max(1));
        if !self.primed {
            for (voice, delay) in self.voices.iter_mut().zip(target) {
                voice.delay = delay;
            }
            for (stage, length) in self.diffusion.iter_mut().zip(stage_lengths) {
                for line in stage {
                    line.delay = length * line.fraction;
                }
            }
            self.primed = true;
        }
        let voices = &self.voices;
        let gains = *self.gains.get_or_insert_with(|| {
            let decay = c.decay_bands();
            std::array::from_fn(|i| {
                let loop_seconds =
                    (f64::from(voices[i].delay) + f64::from(ALLPASS_MS[i]) * 0.001 * rate) / rate;
                decay.map(|rt| {
                    if c.freeze {
                        1.0
                    } else {
                        (10.0_f64.powf(-3.0 * loop_seconds / f64::from(rt)) as f32).min(0.9999)
                    }
                })
            })
        });
        let low_c = one_pole(250.0, rate);
        let mid_c = one_pole(f64::from(c.damping.max(600.0)), rate);
        let ap_gain = mode.allpass * 0.65_f32.mul_add(c.diffuse, 0.35);
        let mix = c.diffuse * if c.mode == 2 { 0.6 } else { 1.0 };
        let glide = (1.0 - (-1.0 / (0.12 * rate)).exp()) as f32;
        let depth = c.depth * (0.0011 * rate) as f32 * if c.vintage { 2.0 } else { 1.0 };
        let (rot_sin, rot_cos) =
            (std::f64::consts::TAU * f64::from(c.rate.clamp(0.01, 20.0)) / rate).sin_cos();
        let (rot_sin, rot_cos) = (rot_sin as f32, rot_cos as f32);
        let hf_c = one_pole(
            f64::from(if c.vintage {
                mode.cutoff.min(8500.0)
            } else {
                mode.cutoff
            }),
            rate,
        );
        let vintage_c = one_pole(6500.0, rate);
        let shimmer = c.mode == 3 && c.shimmer > 0.001;
        let feedback = c.shimmer_feedback && !c.freeze;
        let shimmer_gain = 0.5 * 1.0_f32.min((2.5 / c.decay.max(0.1)).sqrt());
        let pitch_hp = one_pole(250.0, rate);
        let pitch_lp = one_pole(7000.0, rate);
        let out_gain = 0.30 * mode.gain;
        let early_gain = mode.early * 0.55;

        for frame in frames {
            let mut input = *frame;
            if c.vintage {
                for (value, filter) in input.iter_mut().zip(&mut self.vintage) {
                    filter[0] = vintage_c.mul_add(*value - filter[0], filter[0]);
                    filter[1] = vintage_c.mul_add(filter[0] - filter[1], filter[1]);
                    *value = filter[1];
                }
            }
            let direct: [f32; LINES] = std::array::from_fn(|i| input[i & 1] * INPUT[i]);
            let mut taps = direct;
            let mut early = [0.0; 2];
            for (stage_idx, stage) in self.diffusion.iter_mut().enumerate() {
                for (line, tap) in stage.iter_mut().zip(&mut taps) {
                    let target = stage_lengths[stage_idx] * line.fraction;
                    line.delay = glide.mul_add(target - line.delay, line.delay);
                    line.ring.push(*tap);
                    *tap = line.ring.linear(line.delay);
                }
                hadamard(&mut taps);
                for (tap, line) in taps.iter_mut().zip(stage) {
                    *tap *= line.sign;
                }
                if stage_idx == 1 {
                    early = [
                        taps[0] + taps[2] + taps[4] + taps[6],
                        taps[1] + taps[3] + taps[5] + taps[7],
                    ];
                }
            }
            let [cos, sin] = self.phase;
            let cos_next = cos.mul_add(rot_cos, -sin * rot_sin);
            let sin_next = sin.mul_add(rot_cos, cos * rot_sin);
            self.phase = [cos_next, sin_next];
            let mut filtered = [0.0; LINES];
            let mut sum = 0.0;
            for (i, voice) in self.voices.iter_mut().enumerate() {
                voice.delay = glide.mul_add(target[i] - voice.delay, voice.delay);
                let modulation = sin_next.mul_add(voice.lfo[0], cos_next * voice.lfo[1]);
                let delay = depth.mul_add(modulation, voice.delay).max(2.0) - 1.0;
                let tap = if c.cubic {
                    let k = delay as isize;
                    cubic(
                        voice.line.tap(k - 1),
                        voice.line.tap(k),
                        voice.line.tap(k + 1),
                        voice.line.tap(k + 2),
                        delay - k as f32,
                    )
                } else {
                    voice.line.linear(delay)
                };
                let old = voice.allpass.tap(allpass[i] as isize - 1);
                let new = ap_gain.mul_add(old, tap);
                voice.allpass.push(flush(new));
                let tap = (-ap_gain).mul_add(new, old);
                voice.low = low_c.mul_add(tap - voice.low, voice.low);
                voice.mid = mid_c.mul_add(tap - voice.mid, voice.mid);
                let [low, mid, high] = gains[i];
                let out = high.mul_add(
                    tap - voice.mid,
                    mid.mul_add(voice.mid - voice.low, low * voice.low),
                );
                filtered[i] = out;
                sum += out;
            }
            let householder = sum * (2.0 / LINES as f32);
            for (i, voice) in self.voices.iter_mut().enumerate() {
                let mixed = (taps[i] - direct[i]).mul_add(mix, direct[i]);
                let mut value = mixed.mul_add(0.42, filtered[i] - householder) + voice.feedback;
                if c.vintage {
                    value = value.mul_add(8192.0, 0.5).floor() / 8192.0;
                }
                if value.abs() > 2.0 {
                    value = (2.0 + (value.abs() - 2.0).tanh()).copysign(value);
                }
                voice.line.push(flush(value));
            }
            let mut output = [0.0; 2];
            for (i, sample) in filtered.into_iter().enumerate() {
                output[0] = sample.mul_add(LEFT[i], output[0]);
                output[1] = sample.mul_add(RIGHT[i], output[1]);
            }
            output = output.map(|sample| sample * out_gain);
            let mut shifted = [0.0; 2];
            if shimmer {
                for channel in 0..2 {
                    let sample = self.pitch[channel].tick(output[channel], c.ratio);
                    self.pitch_lp[channel] =
                        pitch_lp.mul_add(sample - self.pitch_lp[channel], self.pitch_lp[channel]);
                    self.pitch_hp[channel] = pitch_hp.mul_add(
                        self.pitch_lp[channel] - self.pitch_hp[channel],
                        self.pitch_hp[channel],
                    );
                    shifted[channel] = self.pitch_lp[channel] - self.pitch_hp[channel];
                    let gain = if feedback {
                        c.shimmer * 0.35
                    } else {
                        c.shimmer
                    };
                    output[channel] = shifted[channel].mul_add(gain, output[channel]);
                }
            }
            let gain = if shimmer && feedback {
                c.shimmer * shimmer_gain
            } else {
                0.0
            };
            for (i, voice) in self.voices.iter_mut().enumerate() {
                voice.feedback = shifted[i & 1] * gain * INPUT[i];
            }
            for channel in 0..2 {
                output[channel] = early[channel].mul_add(early_gain, output[channel]);
                self.hf[channel] =
                    hf_c.mul_add(output[channel] - self.hf[channel], self.hf[channel]);
            }
            *frame = self.hf;
        }
    }
}

fn hadamard(input: &mut [f32; LINES]) {
    let [a, b, c, d, e, f, g, h] = *input;
    let [a, b, c, d, e, f, g, h] = [a + b, a - b, c + d, c - d, e + f, e - f, g + h, g - h];
    let [a, b, c, d, e, f, g, h] = [a + c, b + d, a - c, b - d, e + g, f + h, e - g, f - h];
    *input =
        [a + e, b + f, c + g, d + h, a - e, b - f, c - g, d - h].map(|value| value * 0.35355339);
}
