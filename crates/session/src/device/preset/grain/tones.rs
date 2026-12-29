// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from GrainSources.cs and KitDsp.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;

pub(super) fn saw_ensemble(frames: &mut [Frame], rng: &mut Rng) {
    let mut voices =
        [-14.0, -9.0, -4.0, 0.0, 4.0, 9.0, 14.0].map(|c| (rng.unit(), hz(48.0) * cents(c)));
    let mut filters = [Svf::default(); 2];
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        for (k, (phase, f)) in voices.iter_mut().enumerate() {
            let k = k as f64;
            let drift = 1.0 + 0.0015 * (TAU * (0.13 + 0.05 * k) * t + k).sin();
            let x = saw(phase, *f * drift);
            let pan = (k - 3.0) / 3.0 * 0.6;
            frame[0] += x * (1.0 - pan);
            frame[1] += x * (1.0 + pan);
        }
        let cut =
            700.0 + 1500.0 * (0.5 - 0.5 * (TAU * t / 6.0).cos()) + 150.0 * (TAU * 0.7 * t).sin();
        *frame =
            std::array::from_fn(|c| filters[c].run(frame[c], cut * [1.0, 1.03][c], 0.9).lp * 0.12);
    }
    space(frames, 0.35, 0.7, 0.6, 0.5);
    edges(frames, 0.25, 0.4);
}

pub(super) fn glass_pad(frames: &mut [Frame], rng: &mut Rng) {
    let ratios = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 2.002, 4.003];
    let amps = [1.0, 0.5, 0.28, 0.32, 0.12, 0.1, 0.08, 0.35, 0.18];
    for (k, (ratio, amp)) in ratios.into_iter().zip(amps).enumerate() {
        let k = k as f64;
        let f = hz(60.0) * ratio;
        let (lfo, mut l, mut r) = (rng.unit() * TAU, rng.unit(), rng.unit());
        for (i, frame) in frames.iter_mut().enumerate() {
            let t = time(i);
            let al = amp * (0.65 + 0.35 * (TAU * (0.11 + 0.07 * k) * t + lfo).sin());
            let ar = amp * (0.65 + 0.35 * (TAU * (0.09 + 0.05 * k) * t + lfo).cos());
            frame[0] += al * sine(&mut l, f) * 0.2;
            frame[1] += ar * sine(&mut r, f * 1.0007) * 0.2;
        }
    }
    space(frames, 0.4, 0.8, 0.7, 0.3);
    edges(frames, 0.3, 0.4);
}

#[derive(Default)]
pub(super) struct Formants([Svf; 3]);
impl Formants {
    pub(super) fn run(&mut self, x: f64, v: f64) -> f64 {
        const VOWELS: [[f64; 3]; 5] = [
            [800.0, 1150.0, 2900.0],
            [400.0, 2000.0, 2700.0],
            [300.0, 2250.0, 3000.0],
            [450.0, 800.0, 2830.0],
            [330.0, 700.0, 2500.0],
        ];
        let i = (v as usize).min(4);
        let mut y = 0.0;
        for (k, filter) in self.0.iter_mut().enumerate() {
            let f = VOWELS[i][k] + (VOWELS[(i + 1).min(4)][k] - VOWELS[i][k]) * v.fract();
            y += filter.run(x, f, f / (60.0 + 30.0 * k as f64)).bp * [1.0, 0.55, 0.3][k];
        }
        y
    }
}

pub(super) fn choir(frames: &mut [Frame], rng: &mut Rng) {
    let mut voices = [(); 6].map(|_| (rng.unit(), rng.signed() * 12.0, rng.unit() * TAU));
    let mut filters = [Formants::default(), Formants::default()];
    let mut breath = Svf::default();
    let base = hz(60.0);
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let depth = 18.0 * smooth(t, 0.8);
        for (k, (p, det, vib)) in voices.iter_mut().enumerate() {
            let f = base * cents(*det + depth * (TAU * (4.8 + 0.35 * k as f64) * t + *vib).sin());
            frame[k % 2] += pulse(p, f, 0.28 + 0.03 * k as f64);
        }
        let noise = breath.run(rng.signed(), 3000.0, 0.7).bp * 0.25;
        *frame = std::array::from_fn(|c| filters[c].run(frame[c] + noise, [0.15, 0.2][c]) * 0.35);
    }
    space(frames, 0.45, 0.75, 0.65, 0.5);
    edges(frames, 0.35, 0.4);
}

pub(super) fn vowels(frames: &mut [Frame], _: &mut Rng) {
    let (mut p, mut q) = (0.0, 0.3);
    let (mut l, mut r) = (Formants::default(), Formants::default());
    let len = time(frames.len());
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let f = hz(48.0) * cents(14.0 * smooth(t, 0.6) * (TAU * 5.1 * t).sin());
        let x = saw(&mut p, f) * 0.7 + saw(&mut q, f * cents(6.0)) * 0.3;
        let v = 4.0 * ((t - 0.25) / (len - 0.5)).clamp(0.0, 1.0);
        *frame = [l.run(x, v) * 0.5, r.run(x, v + 0.05) * 0.5];
    }
    space(frames, 0.25, 0.5, 0.4, 0.5);
    edges(frames, 0.12, 0.3);
}

pub(super) fn whisper(frames: &mut [Frame], rng: &mut Rng) {
    let (mut l, mut r) = (Formants::default(), Formants::default());
    let len = time(frames.len());
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let v = 2.0 + 2.0 * (TAU * t / len * 1.5 - 1.2).sin();
        let env = (0.55 + 0.45 * (PI * 2.2 * t).sin().abs().powf(0.6)) * 0.9;
        *frame = [
            l.run(rng.signed(), v) * env,
            r.run(rng.signed(), 4.0 - v) * env,
        ];
    }
    space(frames, 0.3, 0.5, 0.5, 0.5);
    edges(frames, 0.2, 0.3);
}

pub(super) fn strings(frames: &mut [Frame], rng: &mut Rng) {
    let mut voices = [(); 8].map(|_| (rng.unit(), rng.signed() * 10.0, rng.unit() * TAU));
    let mut body = [
        [280.0, 1100.0, 2800.0, 5200.0],
        [300.0, 1180.0, 2650.0, 5000.0],
    ]
    .map(|[a, b, c, d]| {
        [
            Biquad::peak(a, 1.2, 5.0),
            Biquad::peak(b, 1.5, 3.0),
            Biquad::peak(c, 2.0, 2.0),
            Biquad::low_pass(d, 0.7),
        ]
    });
    let mut bow = Svf::default();
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        for (k, (p, det, vib)) in voices.iter_mut().enumerate() {
            let f = hz(48.0) * cents(*det + 11.0 * (TAU * (5.2 + 0.3 * k as f64) * t + *vib).sin());
            frame[k % 2] += if k >= 6 {
                saw(p, 2.0 * f) * 0.45
            } else {
                saw(p, f)
            };
        }
        let n = bow.run(rng.signed(), 3200.0, 1.2).bp * 0.18 * (0.8 + 0.2 * (TAU * 1.3 * t).sin());
        for (x, filters) in frame.iter_mut().zip(&mut body) {
            *x = filters.iter_mut().fold(*x + n, |v, q| q.tick(v)) * smooth(t, 0.6) * 0.08;
        }
    }
    space(frames, 0.4, 0.75, 0.55, 0.5);
    edges(frames, 0.05, 0.4);
}

pub(super) fn flute(frames: &mut [Frame], rng: &mut Rng) {
    let (mut p, mut q, mut r) = (0.0, 0.0, 0.0);
    let (mut breath, mut air) = (Svf::default(), Svf::default());
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let f = hz(72.0) * cents(16.0 * smooth((t - 0.6).max(0.0), 0.8) * (TAU * 5.0 * t).sin());
        let env = smooth(t, 0.12) * (0.9 + 0.1 * (TAU * 0.4 * t).sin());
        let tone = sine(&mut p, f) + 0.25 * sine(&mut q, 2.0 * f) + 0.06 * sine(&mut r, 3.0 * f);
        let n = breath.run(rng.signed(), f * 2.0, 2.5).bp * (0.25 + (-t / 0.05).exp() * 0.6);
        let hiss = air.run(rng.signed(), 6000.0, 0.7).hp * 0.03;
        *frame = [env * (tone * 0.5 + n + hiss) * 0.6; 2];
    }
    space(frames, 0.35, 0.6, 0.55, 0.5);
    edges(frames, 0.005, 0.3);
}

pub(super) fn brass(frames: &mut [Frame], rng: &mut Rng) {
    let mut voices = [-7.0, -2.0, 3.0, 8.0, 1.0].map(|det| (rng.unit(), det));
    let mut filters = [Svf::default(); 2];
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let swell = smooth(t, 0.7);
        let vib = 9.0 * smooth((t - 1.2).max(0.0), 1.0) * (TAU * 5.4 * t).sin();
        for (k, (p, det)) in voices.iter_mut().enumerate() {
            let f = hz(48.0) * cents(*det + vib);
            frame[k % 2] += if k == 4 {
                saw(p, 2.0 * f) * 0.4
            } else {
                saw(p, f)
            };
        }
        let cut = 300.0 + 2600.0 * swell * swell + 300.0 * (TAU * 0.5 * t).sin();
        *frame = std::array::from_fn(|c| {
            let x = filters[c].run(frame[c], cut * [1.0, 1.02][c], 1.1).lp;
            saturate(x * 0.2 * (0.2 + 0.8 * swell), 0.25, 0.6)
        });
    }
    space(frames, 0.3, 0.6, 0.5, 0.5);
    edges(frames, 0.01, 0.3);
}

pub(super) fn organ(frames: &mut [Frame], rng: &mut Rng) {
    let mut phases = [0.0; 7];
    let mut click = Svf::default();
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let mut x = 0.0;
        for (k, p) in phases.iter_mut().enumerate() {
            let ratio = [0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0][k];
            x += [0.25, 1.0, 0.55, 0.6, 0.35, 0.3, 0.12][k] * sine(p, hz(48.0) * ratio);
        }
        x += click.run(rng.signed(), 2500.0, 0.8).bp * (-t / 0.008).exp() * 1.5;
        let am = 0.22 * (TAU * (5.6 + 0.4 * (TAU * 0.2 * t).sin()) * t).sin();
        *frame = [x * (0.78 + am) * 0.2, x * (0.78 - am) * 0.2];
    }
    space(frames, 0.25, 0.45, 0.35, 0.5);
    edges(frames, 0.004, 0.3);
}

pub(super) fn tape_chord(frames: &mut [Frame], rng: &mut Rng) {
    let mut phases = [(); 8].map(|_| [rng.unit(), rng.unit()]);
    let mut lp = [3200.0, 3000.0].map(|f| Biquad::low_pass(f, 0.6));
    let mut hiss = Biquad::high_pass(3000.0, 0.7);
    let offset = rng.unit() * TAU;
    let partials = [48.0, 55.0, 64.0, 67.0].map(hz);
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let wow = cents(11.0 * (TAU * 0.55 * t + offset).sin() + 3.0 * (TAU * 7.3 * t).sin());
        let n = hiss.tick(rng.signed()) * 0.012;
        for c in 0..2 {
            for (k, f) in partials.iter().enumerate() {
                let p = &mut phases[k * 2][c];
                let tri = 1.0 - 4.0 * (*p - 0.5).abs();
                *p = (*p + f * wow * [1.0, cents(4.0)][c] / RATE as f64).fract();
                let harmonic = sine(&mut phases[k * 2 + 1][c], f * wow * [2.001, 1.999][c]);
                frame[c] += (if k == 0 { 1.0 } else { 0.7 }) * (tri * 0.7 + harmonic * 0.2);
            }
            frame[c] = saturate(lp[c].tick(frame[c] * 0.22), 0.3, 0.8) + n;
        }
    }
    space(frames, 0.25, 0.55, 0.6, 0.6);
    edges(frames, 0.4, 0.5);
}

pub(super) fn sub(frames: &mut [Frame], _: &mut Rng) {
    let (mut p, mut q) = (0.0, 0.0);
    for (i, frame) in frames.iter_mut().enumerate() {
        let x = sine(&mut p, hz(36.0)) + 0.18 * sine(&mut q, 2.0 * hz(36.0));
        *frame = [saturate(x * 0.5 * smooth(time(i), 0.006), 0.35, 0.5); 2];
    }
    edges(frames, 0.004, 0.25);
}

pub(super) fn saw_bass(frames: &mut [Frame], _: &mut Rng) {
    let (mut p, mut q, mut r) = (0.0, 0.5, 0.0);
    let mut filter = Svf::default();
    let f = hz(36.0);
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let x = saw(&mut p, f) + 0.8 * pulse(&mut q, f * cents(6.0), 0.5) + 0.8 * sine(&mut r, f);
        let lp = filter.run(x, 400.0 + 2600.0 * (-t / 0.22).exp(), 1.6).lp;
        let amp = 0.72 + 0.28 * (-t / 0.3).exp();
        *frame = [saturate(lp * 0.35 * amp * smooth(t, 0.003), 0.4, 0.6); 2];
    }
    edges(frames, 0.002, 0.25);
}

pub(super) fn fm_growl(frames: &mut [Frame], _: &mut Rng) {
    let mut p = 0.0;
    let mut filter = Svf::default();
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let index = 2.2 - 2.0 * (TAU * 1.5 * t).cos();
        let angle = TAU * p;
        let sub = sine(&mut p, hz(36.0));
        let carrier = (angle + sub * index).sin();
        let lp = filter
            .run(carrier, 900.0 + 700.0 * (TAU * 1.5 * t).sin(), 2.2)
            .lp;
        *frame = [saturate((lp * 0.8 + carrier * 0.2 + sub * 0.45) * 0.4, 0.45, 0.4); 2];
    }
    edges(frames, 0.004, 0.25);
}
