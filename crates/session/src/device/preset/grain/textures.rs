// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from GrainSources.cs and KitDsp.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;

pub(super) fn metal(frames: &mut [Frame], rng: &mut Rng) {
    let mut modes = std::array::from_fn::<_, 6, _>(|k| {
        let f = hz(48.0) * [1.0, 2.32, 4.25, 6.63, 9.38, 12.1][k];
        let decay = 3.5 - 0.4 * k as f64;
        [Modal::new(f, decay), Modal::new(f * 1.0021, decay)]
    });
    let mut exciter = [Svf::default(); 2];
    let (w1, w2) = (rng.unit() * TAU, rng.unit() * TAU);
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let bow = smooth(t, 0.8)
            * (0.6 + 0.25 * (TAU * 0.37 * t + w1).sin() + 0.15 * (TAU * 1.1 * t + w2).sin());
        for c in 0..2 {
            let x = exciter[c].run(rng.signed(), [2500.0, 2600.0][c], 0.8).lp * bow * 0.02;
            for (k, mode) in modes.iter_mut().enumerate() {
                frame[c] += mode[c].tick(x) / (1.0 + 0.5 * k as f64);
            }
        }
    }
    space(frames, 0.4, 0.8, 0.75, 0.4);
    edges(frames, 0.1, 0.6);
}

pub(super) fn drone(frames: &mut [Frame], rng: &mut Rng) {
    let mut voices = [
        (1.0, -6.0, 1.0),
        (1.0, 7.0, 1.0),
        (1.5, -3.0, 0.6),
        (2.0, 4.0, 0.4),
    ]
    .map(|(ratio, c, amp)| (hz(36.0) * ratio * cents(c), amp, rng.unit(), rng.unit()));
    let mut phases = [rng.unit(), rng.unit()];
    let mut filters = [Svf::default(); 2];
    let mut rumble = Biquad::low_pass(120.0, 0.7);
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        for (f, amp, l, r) in &mut voices {
            frame[0] += *amp * saw(l, *f);
            frame[1] += *amp * saw(r, *f * cents(3.0));
        }
        let cut = 220.0
            + 700.0 * (0.5 - 0.5 * (TAU * t / 8.0 * 1.5).cos())
            + 60.0 * (TAU * 0.3 * t).sin();
        let n = rumble.tick(rng.signed()) * 0.6;
        for c in 0..2 {
            frame[c] += 1.4 * sine(&mut phases[c], hz(36.0));
            frame[c] = (filters[c].run(frame[c], cut * [1.0, 1.05][c], 2.0).lp + n) * 0.2;
        }
    }
    space(frames, 0.45, 0.9, 0.85, 0.6);
    edges(frames, 0.5, 0.6);
}

pub(super) fn ocean(frames: &mut [Frame], rng: &mut Rng) {
    let mut filters = [Svf::default(); 2];
    let mut pink = [0.0; 2];
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let wave =
            (0.5 + 0.5 * (TAU * t / 3.6 - 1.2).sin() * (0.7 + 0.3 * (TAU * t / 2.3).sin())).powi(2);
        let cut = 350.0 + 3200.0 * wave;
        for x in &mut pink {
            *x = *x * 0.97 + rng.signed() * 0.03 * 6.0;
        }
        for c in 0..2 {
            let x = pink[c] + rng.signed() * 0.15;
            frame[c] = filters[c].run(x, cut * [1.0, 1.1][c], 0.8).lp * (0.15 + 0.85 * wave) * 0.8;
        }
    }
    edges(frames, 0.5, 0.6);
}

pub(super) fn rain(frames: &mut [Frame], rng: &mut Rng) {
    let mut bed = [Svf::default(); 2];
    for frame in frames.iter_mut() {
        *frame = std::array::from_fn(|c| bed[c].run(rng.signed(), 4500.0, 0.6).bp * 0.08);
    }
    let mut t = 0.0;
    loop {
        t += 0.004 + 0.045 * rng.unit();
        if t >= time(frames.len()) {
            break;
        }
        let f = 1800.0 + 4200.0 * rng.unit();
        let pan = rng.signed();
        let mut mode = Modal::new(f, 0.02 + 0.04 * rng.unit());
        let gain = 0.04 + 0.12 * rng.unit() * rng.unit();
        for (j, frame) in frames[samples(t)..]
            .iter_mut()
            .take(samples(0.08))
            .enumerate()
        {
            let x = mode.tick(if j == 0 { 1.0 } else { 0.0 }) * gain;
            frame[0] += x * (1.0 - pan) * 0.7;
            frame[1] += x * (1.0 + pan) * 0.7;
        }
    }
    t = 0.0;
    loop {
        t += 0.02 + 0.2 * rng.unit();
        if t >= time(frames.len()) {
            break;
        }
        let gain = 0.04 + 0.1 * rng.unit();
        let pan = rng.signed();
        for (j, frame) in frames[samples(t)..].iter_mut().take(24).enumerate() {
            let x = rng.signed() * gain * (-(j as f64) / 5.0).exp();
            frame[0] += x * (1.0 - pan);
            frame[1] += x * (1.0 + pan);
        }
    }
    let energy = frames
        .iter()
        .map(|[l, r]| (l * l + r * r) * 0.5)
        .sum::<f64>();
    let threshold = (energy / frames.len() as f64).sqrt() * 10.0_f64.powf(12.0 / 20.0);
    if threshold > 1e-9 {
        for x in frames.iter_mut().flatten() {
            *x = threshold * (*x / threshold).tanh();
        }
    }
    edges(frames, 0.2, 0.3);
}

pub(super) fn radio(frames: &mut [Frame], rng: &mut Rng) {
    let mut sweep = Svf::default();
    let mut voice = tones::Formants::default();
    let mut hp = Biquad::high_pass(350.0, 0.7);
    let mut lp = Biquad::low_pass(3200.0, 0.8);
    let (mut pw, mut pv) = (0.0, 0.0);
    let end = time(frames.len());
    for (i, frame) in frames.iter_mut().enumerate() {
        let t = time(i);
        let whistle = sine(
            &mut pw,
            700.0 + 900.0 * (0.5 + 0.5 * (TAU * t / end * 1.3).sin()),
        ) * (0.3 + 0.3 * (TAU * 0.8 * t).sin());
        let noise = sweep
            .run(
                rng.signed(),
                600.0 + 2400.0 * (0.5 + 0.5 * (TAU * 0.45 * t).sin()),
                3.0,
            )
            .bp;
        let station = (TAU * t / end * 2.5).sin().max(0.0).powi(2);
        let syll = (TAU * 3.7 * t).sin().max(0.0) * (TAU * 0.9 * t + 1.0).sin().max(0.0);
        let f = 118.0 * cents(60.0 * (TAU * 1.7 * t).sin());
        let vox = voice.run(pulse(&mut pv, f, 0.2), 2.0 + 2.0 * (TAU * 2.9 * t).sin()) * syll;
        let x = whistle * 0.25 * (1.0 - station)
            + noise * 0.6 * (1.0 - 0.6 * station)
            + vox * 1.4 * station;
        *frame = [saturate(lp.tick(hp.tick(x)) * 0.8, 0.4, 0.2); 2];
    }
    space(frames, 0.12, 0.3, 0.3, 0.5);
    edges(frames, 0.1, 0.2);
}

// Independent non-melodic transients for the two sequence-shaped source slots.
pub(super) fn drums(frames: &mut [Frame], rng: &mut Rng) {
    let mut start = 0;
    while start < frames.len() {
        let pan = rng.signed() * 0.45;
        let mut mode = Modal::new(60.0 + 145.0 * rng.unit(), 0.12 + 0.34 * rng.unit());
        let mut noise = Svf::default();
        let cut = 1100.0 + 5300.0 * rng.unit();
        for (j, frame) in frames[start..].iter_mut().take(samples(0.4)).enumerate() {
            let x = mode.tick(if j == 0 { 0.4 } else { 0.0 })
                + noise.run(rng.signed(), cut, 1.4).bp * (-time(j) / 0.035).exp();
            frame[0] += x * (1.0 - pan);
            frame[1] += x * (1.0 + pan);
        }
        start += samples(0.05 + 0.32 * rng.unit());
    }
    space(frames, 0.13, 0.3, 0.2, 0.5);
    edges(frames, 0.0, 0.12);
}

pub(super) fn arp(frames: &mut [Frame], rng: &mut Rng) {
    let mut phase = 0.0;
    let mut filter = Svf::default();
    for burst in frames.chunks_mut(RATE / 8) {
        let pan = rng.signed() * 0.8;
        let width = 0.2 + 0.6 * rng.unit();
        let cut = 1000.0 + 4200.0 * rng.unit();
        for (j, frame) in burst.iter_mut().enumerate() {
            let env = (-time(j) / 0.027).exp();
            let x = filter
                .run(pulse(&mut phase, hz(48.0), width), 250.0 + cut * env, 1.5)
                .lp;
            let y = x * env * smooth(time(j), 0.002);
            *frame = [y * (1.0 - pan), y * (1.0 + pan)];
        }
    }
    space(frames, 0.18, 0.45, 0.3, 0.5);
    edges(frames, 0.0, 0.04);
}
