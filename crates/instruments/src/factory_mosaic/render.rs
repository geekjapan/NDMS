// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Port of the procedural samples in MosaicSources.cs at ea4778c2.

use std::f64::consts::{PI, TAU};

use super::{RATE, Recipe};
use crate::dsp::xorshift32;

const SAMPLE_RATE: f64 = RATE as f64;

pub(super) fn sample(
    recipe: Recipe,
    root: u8,
    layer: usize,
    rr: u8,
    release: bool,
    seed: &mut u32,
) -> Vec<[f64; 2]> {
    let mut frames = match recipe {
        Recipe::Piano if release => piano_release(root, seed),
        Recipe::Piano => piano(root, layer, seed),
        Recipe::Mallets => mallets(root, layer, rr, seed),
        Recipe::Nylon => nylon(root, layer, rr, seed),
        Recipe::Brass => brass(root, layer),
        Recipe::Pad => pad(root, seed),
        Recipe::MusicBox => music_box(root, rr),
    };
    let fade = frames.len().min((0.03 * SAMPLE_RATE) as usize);
    for (index, frame) in frames.iter_mut().rev().take(fade).enumerate() {
        let gain = index as f64 / fade as f64;
        frame[0] *= gain;
        frame[1] *= gain;
    }
    frames
}

// Nota seeds each source once and shares that stream across its samples.
pub(super) fn advance(seed: &mut u32, recipe: Recipe, root: u8, rr: u8, release: bool) {
    let draws = match recipe {
        Recipe::Piano if release => (0.35 * SAMPLE_RATE) as usize * 3,
        Recipe::Piano => piano_modes(root).count() * 3 + RATE as usize / 25 * 3,
        Recipe::Mallets => mallet_modes(root, 0.0, rr).count(),
        Recipe::Nylon => nylon_period(root),
        Recipe::Pad => 5,
        Recipe::Brass | Recipe::MusicBox => 0,
    };
    for _ in 0..draws {
        xorshift32(seed);
    }
}

fn hz(note: u8) -> f64 {
    440.0 * 2_f64.powf((f64::from(note) - 69.0) / 12.0)
}

fn frames(seconds: f64) -> Vec<[f64; 2]> {
    vec![[0.0; 2]; ((seconds * SAMPLE_RATE) as usize).max(1)]
}

fn envelope(index: usize, attack: f64, decay: f64) -> f64 {
    let time = index as f64 / SAMPLE_RATE;
    let rise = if attack <= 0.0 {
        1.0
    } else {
        (time / attack).min(1.0)
    };
    rise * (-time / decay.max(1e-4)).exp()
}

fn low_pass(samples: &mut [f64], cutoff: f64) {
    let pole = (-TAU * cutoff / SAMPLE_RATE).exp();
    let mut previous = 0.0;
    for sample in samples {
        previous = (1.0 - pole) * *sample + pole * previous;
        *sample = previous;
    }
}

fn scale(frames: &mut [[f64; 2]], gain: f64) {
    for sample in frames.iter_mut().flatten() {
        *sample *= gain;
    }
}

fn uniform(seed: &mut u32) -> f64 {
    f64::from(xorshift32(seed))
}

fn signed(seed: &mut u32) -> f64 {
    2.0 * uniform(seed) - 1.0
}

fn gaussian(seed: &mut u32) -> f64 {
    (signed(seed) + signed(seed) + signed(seed)) * 0.5774
}

struct Partial {
    hz: f64,
    gain: f64,
    decay: f64,
    attack: f64,
    stereo: [f64; 2],
    phase: f64,
    tremolo: bool,
}

impl Partial {
    fn add(self, frames: &mut [[f64; 2]]) {
        let angle = TAU * self.hz / SAMPLE_RATE;
        let cosine = angle.cos();
        let sine = angle.sin();
        let mut x = (TAU * self.phase).cos();
        let mut y = (TAU * self.phase).sin();
        let damping = (-1.0 / (self.decay.max(1e-4) * SAMPLE_RATE)).exp();
        let mut gain = self.gain;
        let attack_frames = ((self.attack * SAMPLE_RATE) as usize).max(1);
        for (index, frame) in frames.iter_mut().enumerate() {
            let attack = if index < attack_frames {
                index as f64 / attack_frames as f64
            } else {
                1.0
            };
            let sample = y * gain * attack;
            if self.tremolo {
                let motion = 1.0 + 0.12 * (TAU * 5.2 * index as f64 / SAMPLE_RATE).sin();
                frame[0] += sample * self.stereo[0] * motion;
                frame[1] += sample * self.stereo[1] * (2.0 - motion);
            } else {
                frame[0] += sample * self.stereo[0];
                frame[1] += sample * self.stereo[1];
            }
            let next_x = x * cosine - y * sine;
            y = x * sine + y * cosine;
            x = next_x;
            gain *= damping;
            if (index & 1023) == 0 {
                let normalize = 1.0 / (x * x + y * y).sqrt();
                x *= normalize;
                y *= normalize;
                if gain < 1e-5 * self.gain + 1e-9 {
                    break;
                }
            }
        }
    }
}

fn piano_modes(root: u8) -> impl Iterator<Item = (i32, f64)> {
    let fundamental = hz(root);
    let stiffness = 0.00025 * 2_f64.powf((f64::from(root) - 60.0) / 18.0);
    let count = ((9000.0 / fundamental) as i32).clamp(3, 24);
    (1..=count)
        .map(move |mode| {
            let k = f64::from(mode);
            (mode, fundamental * k * (1.0 + stiffness * k * k).sqrt())
        })
        .take_while(|(_, frequency)| *frequency <= 16_000.0)
}

fn piano(root: u8, layer: usize, seed: &mut u32) -> Vec<[f64; 2]> {
    let root_distance = f64::from(root) - 24.0;
    let hard = if layer == 0 { 0.25 } else { 0.9 };
    let mut frames = frames((5.0 - root_distance * 0.045).clamp(1.6, 5.0));
    let decay = (3.2 - root_distance * 0.03).clamp(0.6, 3.2);
    for (index, frequency) in piano_modes(root) {
        let k = f64::from(index);
        let tilt = k.powf(-(1.55 - hard * 0.75));
        let strike = (PI * k / 7.3).sin().abs();
        let gain = tilt * (0.35 + 0.65 * strike);
        let decay = decay / (1.0 + 0.22 * (k - 1.0) * (1.2 - hard * 0.4));
        for (string, detune) in [-0.9, 0.0, 1.1].into_iter().enumerate() {
            let pan = (string as f64 - 1.0) * 0.25;
            Partial {
                hz: frequency * 2_f64.powf(detune / 1200.0),
                gain,
                decay,
                attack: 0.0015,
                stereo: [1.0 - pan, 1.0 + pan],
                phase: uniform(seed),
                tremolo: false,
            }
            .add(&mut frames);
        }
    }
    let mut knock = (0..frames.len().min(RATE as usize / 25))
        .map(|index| gaussian(seed) * envelope(index, 0.0005, 0.006))
        .collect::<Vec<_>>();
    low_pass(&mut knock, 1200.0 + hard * 2500.0);
    for (frame, noise) in frames.iter_mut().zip(knock) {
        let noise = noise * (0.15 + hard * 0.35);
        frame[0] += noise;
        frame[1] += noise;
    }
    scale(&mut frames, (if layer == 0 { 0.35 } else { 1.0 }) * 0.12);
    frames
}

fn piano_release(root: u8, seed: &mut u32) -> Vec<[f64; 2]> {
    let frequency = hz(root);
    let mut frames = frames(0.35);
    let mut noise = (0..frames.len())
        .map(|index| gaussian(seed) * envelope(index, 0.002, 0.03))
        .collect::<Vec<_>>();
    low_pass(&mut noise, 900.0);
    for (index, (frame, noise)) in frames.iter_mut().zip(noise).enumerate() {
        let time = index as f64 / SAMPLE_RATE;
        let thud =
            (TAU * frequency.min(220.0) * 0.5 * time).sin() * envelope(index, 0.001, 0.05) * 0.5;
        let buzz = (TAU * frequency * time).sin() * envelope(index, 0.001, 0.08) * 0.15;
        let sample = (thud + buzz + noise * 0.8) * 0.5;
        *frame = [sample, sample * 0.96];
    }
    frames
}

fn mallet_modes(root: u8, hard: f64, rr: u8) -> impl Iterator<Item = (f64, f64, f64)> {
    let base = hz(root);
    let detune = if rr == 2 { 1.0015 } else { 1.0 };
    [
        (1.0, 1.0, 1.6),
        (4.0, 0.35 * (0.3 + hard), 0.45),
        (10.0, 0.12 * hard, 0.12),
        (2.76, 0.05, 0.3),
    ]
    .into_iter()
    .map(move |(ratio, gain, decay)| (base * ratio * detune, gain, decay))
    .filter(|(frequency, _, _)| *frequency <= 18_000.0)
}

fn mallets(root: u8, layer: usize, rr: u8, seed: &mut u32) -> Vec<[f64; 2]> {
    let mut frames = frames(2.6);
    let hard = if layer == 0 { 0.2 } else { 1.0 };
    for (frequency, gain, decay) in mallet_modes(root, hard, rr) {
        Partial {
            hz: frequency,
            gain,
            decay,
            attack: 0.0008,
            stereo: [1.0; 2],
            phase: uniform(seed),
            tremolo: true,
        }
        .add(&mut frames);
    }
    scale(&mut frames, (if layer == 0 { 0.4 } else { 1.0 }) * 0.28);
    frames
}

fn nylon_period(root: u8) -> usize {
    ((SAMPLE_RATE / hz(root)).round_ties_even() as usize).max(2)
}

fn nylon(root: u8, layer: usize, rr: u8, seed: &mut u32) -> Vec<[f64; 2]> {
    let mut frames = frames((3.6 - (f64::from(root) - 40.0) * 0.04).clamp(1.4, 3.6));
    let period = nylon_period(root);
    let bright = if layer == 0 { 0.35 } else { 0.85 };
    let mut line: Vec<_> = (0..period)
        .map(|_| signed(seed) * if rr == 2 { -1.0 } else { 1.0 })
        .collect();
    let mut scratch = vec![0.0; period];
    for _ in 0..((1.0 - bright) * 6.0) as usize {
        for index in 0..period {
            scratch[index] = 0.5 * (line[index] + line[(index + 1) % period]);
        }
        std::mem::swap(&mut scratch, &mut line);
    }
    let loss = 0.4985 + 0.0013 * ((60.0 - f64::from(root)) / 30.0).clamp(0.0, 1.0);
    let mut current = 0;
    let mut previous = 0.0;
    for frame in &mut frames {
        let next = (current + 1) % period;
        let sample = line[current];
        line[current] = loss * (sample + line[next]) * (0.996 + 0.004 * bright);
        current = next;
        let body = sample + 0.25 * (sample - previous);
        previous = sample;
        *frame = [body, body * 0.92 + 0.08 * sample];
    }
    scale(&mut frames, (if layer == 0 { 0.45 } else { 1.0 }) * 0.5);
    frames
}

fn brass(root: u8, layer: usize) -> Vec<[f64; 2]> {
    let mut frames = frames(1.4);
    let frequency = hz(root);
    let hard = if layer == 0 { 0.3 } else { 1.0 };
    let mut phase = [0.0; 2];
    let mut pass = [0.0; 2];
    for (index, frame) in frames.iter_mut().enumerate() {
        let time = index as f64 / SAMPLE_RATE;
        let envelope = (time / 0.012).min(1.0) * (-time / 0.5).exp();
        let cutoff = 300.0
            + (900.0 + 5200.0 * hard) * (-time / (0.08 + 0.12 * hard)).exp()
            + 400.0 * envelope;
        let saw = phase.map(|phase| 2.0 * phase - 1.0);
        phase[0] += frequency / SAMPLE_RATE;
        phase[1] += frequency * 1.003 / SAMPLE_RATE;
        for phase in &mut phase {
            if *phase >= 1.0 {
                *phase -= 1.0;
            }
        }
        let pole = (-TAU * cutoff / SAMPLE_RATE).exp();
        pass[0] = (1.0 - pole) * (saw[0] + saw[1]) * 0.5 + pole * pass[0];
        pass[1] = (1.0 - pole) * pass[0] + pole * pass[1];
        *frame = [pass[1] * envelope; 2];
    }
    scale(&mut frames, (if layer == 0 { 0.45 } else { 1.0 }) * 0.5);
    frames
}

fn pad(root: u8, seed: &mut u32) -> Vec<[f64; 2]> {
    let mut frames = frames(4.0);
    let frequency = hz(root);
    let detunings =
        [-9.0, -3.0, 2.0, 8.0, 13.0].map(|detune| frequency * 2_f64.powf(detune / 1200.0));
    let mut phases = detunings.map(|_| uniform(seed));
    let mut pass = [[0.0; 2]; 2];
    for (i, frame) in frames.iter_mut().enumerate() {
        let time = i as f64 / SAMPLE_RATE;
        let mut sum = [0.0; 2];
        for (index, (phase, frequency)) in phases.iter_mut().zip(detunings).enumerate() {
            let saw = 2.0 * *phase - 1.0;
            *phase += frequency / SAMPLE_RATE;
            if *phase >= 1.0 {
                *phase -= 1.0;
            }
            let pan = (index as f64 - 2.0) / 2.5;
            sum[0] += saw * (1.0 - pan * 0.5);
            sum[1] += saw * (1.0 + pan * 0.5);
        }
        let cutoff = 900.0 + 500.0 * (TAU * 0.25 * time).sin();
        let pole = (-TAU * cutoff / SAMPLE_RATE).exp();
        let envelope = (time / 0.6).min(1.0);
        for channel in 0..2 {
            pass[channel][0] = (1.0 - pole) * sum[channel] + pole * pass[channel][0];
            pass[channel][1] = (1.0 - pole) * pass[channel][0] + pole * pass[channel][1];
            frame[channel] = pass[channel][1] * envelope * 0.09;
        }
    }
    frames
}

fn music_box(root: u8, rr: u8) -> Vec<[f64; 2]> {
    let mut frames = frames(2.2);
    let frequency = hz(root) * if rr == 2 { 1.002 } else { 0.999 };
    for (ratio, gain, decay) in [
        (1.0, 1.0, 1.1),
        (5.4, 0.25, 0.18),
        (11.2, 0.08, 0.05),
        (2.0, 0.1, 0.5),
    ] {
        let hz = frequency * ratio;
        if hz <= 18_000.0 {
            Partial {
                hz,
                gain,
                decay,
                attack: 0.0004,
                stereo: [1.0, if rr == 2 { 0.9 } else { 1.0 }],
                phase: 0.0,
                tremolo: false,
            }
            .add(&mut frames);
        }
    }
    scale(&mut frames, 0.3);
    frames
}
