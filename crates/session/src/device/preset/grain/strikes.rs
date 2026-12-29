// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from GrainSources.cs and KitDsp.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;

pub(super) fn epiano(frames: &mut [Frame], _: &mut Rng) {
    let (mut p, mut q) = (0.0, 0.0);
    let f = hz(60.0);
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let index = 1.9 * (-t / 0.5).exp() + 0.35;
        let carrier = (TAU * p + sine(&mut p, f) * index).sin();
        let tine = sine(&mut q, f * 14.1) * 0.22 * (-t / 0.04).exp();
        let x = (carrier + tine) * (-t / 1.7).exp() * smooth(t, 0.002) * 0.45;
        let trem = 0.25 * (TAU * 4.6 * t).sin();
        *frame = [x * (1.0 + trem), x * (1.0 - trem)];
    }
    space(frames, 0.15, 0.4, 0.4, 0.5);
    edges(frames, 0.0, 0.2);
}

fn pan_gain(gain: f64, pan: f64) -> Frame {
    [
        (0.5 * (1.0 - pan)).sqrt() * gain,
        (0.5 * (1.0 + pan)).sqrt() * gain,
    ]
}

fn pluck(
    frames: &mut [Frame],
    rng: &mut Rng,
    midi: f64,
    gain: f64,
    decay: f64,
    pan: f64,
    bright: f64,
) {
    let f = hz(midi);
    let len = (RATE as f64 / f - 0.5).round_ties_even() as usize;
    let mut ex = Biquad::low_pass(1500.0 + 6000.0 * bright, 0.7);
    let mut line: Vec<_> = (0..len).map(|_| ex.tick(rng.signed())).collect();
    let loss = 10.0_f64.powf(-3.0 / (decay * f));
    let [l, r] = pan_gain(gain, pan);
    let mut prev = 0.0;
    for (i, frame) in frames.iter_mut().enumerate() {
        let x = line[i % len];
        line[i % len] = (x + prev) * 0.5 * loss;
        prev = x;
        frame[0] += x * l;
        frame[1] += x * r;
    }
}

pub(super) fn nylon(frames: &mut [Frame], rng: &mut Rng) {
    pluck(frames, rng, 48.0, 0.5, 2.8, -0.1, 0.35);
    pluck(
        &mut frames[samples(0.001)..],
        rng,
        48.03,
        0.25,
        2.4,
        0.3,
        0.2,
    );
    let mut body = [210.0, 230.0].map(|f| Biquad::peak(f, 1.4, 4.0));
    for frame in frames.iter_mut() {
        *frame = std::array::from_fn(|c| body[c].tick(frame[c]));
    }
    space(frames, 0.15, 0.35, 0.3, 0.5);
}

type Mode = (f64, f64, f64);
fn strike(
    frames: &mut [Frame],
    midi: f64,
    gain: f64,
    pan: f64,
    modes: &[Mode],
    mallet_ms: f64,
    detune: f64,
) {
    let f = hz(midi);
    let mut modes: Vec<_> = modes
        .iter()
        .map(|&(ratio, amp, decay)| {
            let freq = f * ratio;
            (
                [
                    Modal::new(freq, decay),
                    Modal::new(freq * (1.0 + detune), decay),
                ],
                amp,
            )
        })
        .collect();
    let [l, r] = pan_gain(gain, pan);
    let mallet = samples(mallet_ms * 0.001).max(1);
    for (i, frame) in frames.iter_mut().enumerate() {
        let x = if i < mallet {
            (PI * i as f64 / mallet as f64).sin() / mallet as f64 * 40.0
        } else {
            0.0
        };
        let (mut a, mut b) = (0.0, 0.0);
        for (mode, amp) in &mut modes {
            a += mode[0].tick(x) * *amp;
            b += mode[1].tick(x) * *amp;
        }
        frame[0] += a * l;
        frame[1] += b * r;
        if i > 4 * mallet && i % 4800 == 0 && a.abs() + b.abs() < 1e-7 {
            break;
        }
    }
}

pub(super) fn kalimba(frames: &mut [Frame], _: &mut Rng) {
    let modes = [(1.0, 1.0, 1.8), (5.4, 0.3, 0.35), (11.2, 0.12, 0.12)];
    strike(frames, 72.0, 0.5, 0.0, &modes, 1.0, 0.0006);
    let mut body = [380.0, 400.0].map(|f| Biquad::peak(f, 1.2, 4.0));
    for frame in frames.iter_mut() {
        *frame = std::array::from_fn(|c| body[c].tick(frame[c]));
    }
    space(frames, 0.2, 0.35, 0.35, 0.5);
}

pub(super) fn marimba(frames: &mut [Frame], _: &mut Rng) {
    let modes = [
        (1.0, 1.0, 1.1),
        (3.93, 0.4, 0.35),
        (9.2, 0.15, 0.1),
        (0.5, 0.05, 0.6),
    ];
    strike(frames, 60.0, 0.5, 0.0, &modes, 3.0, 0.0004);
    space(frames, 0.2, 0.4, 0.3, 0.5);
}

pub(super) fn bell(frames: &mut [Frame], _: &mut Rng) {
    let modes = [
        (0.5, 0.6, 6.0),
        (1.0, 1.0, 5.0),
        (1.19, 0.55, 4.2),
        (1.5, 0.35, 3.5),
        (2.0, 0.5, 3.0),
        (2.51, 0.25, 2.0),
        (3.01, 0.2, 1.5),
        (4.16, 0.14, 1.0),
        (5.43, 0.08, 0.6),
    ];
    strike(frames, 60.0, 0.35, 0.0, &modes, 1.2, 0.0012);
    space(frames, 0.35, 0.85, 0.75, 0.5);
}

pub(super) fn harp_run(frames: &mut [Frame], rng: &mut Rng) {
    let notes = [60, 62, 64, 67, 69, 72, 74, 76, 79, 81, 84];
    for (n, midi) in notes.into_iter().enumerate() {
        let start = samples(0.02 + n as f64 * 0.12);
        // The top note rings a little longer.
        let (decay, pan) = if n == 10 {
            (2.6, 0.6)
        } else {
            (2.4, -0.6 + 0.12 * n as f64)
        };
        pluck(
            &mut frames[start..],
            rng,
            f64::from(midi),
            0.32,
            decay,
            pan,
            0.5,
        );
    }
    space(frames, 0.35, 0.65, 0.55, 0.5);
}

pub(super) fn music_box(frames: &mut [Frame], _: &mut Rng) {
    let modes = [(1.0, 1.0, 1.4), (2.76, 0.18, 0.3), (5.4, 0.08, 0.1)];
    let tune = [
        72, 76, 79, 84, 83, 79, 76, 74, 72, 74, 76, 79, 77, 74, 71, 72, 76, 72, 67, 72,
    ];
    for (k, midi) in tune.into_iter().enumerate() {
        let start = samples(0.02 + k as f64 * 0.28);
        let pan = ((k % 3) as f64 - 1.0) * 0.3;
        strike(
            &mut frames[start..],
            f64::from(midi),
            0.35,
            pan,
            &modes,
            0.6,
            0.0008,
        );
    }
    space(frames, 0.3, 0.5, 0.5, 0.5);
}

pub(super) fn chimes(frames: &mut [Frame], rng: &mut Rng) {
    let modes = [
        (1.0, 1.0, 3.2),
        (2.76, 0.35, 1.2),
        (5.4, 0.18, 0.5),
        (8.93, 0.06, 0.2),
    ];
    let notes = [84.0, 86.0, 88.0, 91.0, 93.0];
    let end = time(frames.len()) - 0.5;
    let mut t = 0.01;
    while t < end {
        // The seed fixes the tune, so keep the draws in this order: note, level, gap.
        let k = (rng.unit() * notes.len() as f64) as usize;
        let gain = 0.12 + 0.12 * rng.unit();
        let pan = (k as f64 - 2.0) * 0.4;
        strike(
            &mut frames[samples(t)..],
            notes[k],
            gain,
            pan,
            &modes,
            0.8,
            0.0015,
        );
        t += 0.08 + 0.35 * rng.unit();
    }
    space(frames, 0.35, 0.7, 0.6, 0.4);
    edges(frames, 0.0, 0.8);
}
