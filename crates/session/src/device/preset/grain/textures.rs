// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from GrainSources.cs and KitDsp.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::factory_kits::factory_kits;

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

// Sixteenth notes at 120 BPM.
const STEP: f64 = 0.125;

/// A two-bar break on the Kompakt kit.
pub(super) fn drums(frames: &mut [Frame], _: &mut Rng) {
    let kick = [
        (0, 1.0),
        (3, 0.6),
        (10, 0.9),
        (16, 1.0),
        (19, 0.55),
        (24, 0.8),
        (26, 0.9),
    ];
    let snare = [
        (4, 1.0),
        (7, 0.35),
        (12, 1.0),
        (15, 0.4),
        (20, 1.0),
        (23, 0.35),
        (28, 1.0),
        (30, 0.5),
        (31, 0.4),
    ];
    let open_hat = [(14, 0.6), (30, 0.5)];
    // Closed hats on every eighth that the open hat leaves free.
    let closed_hat: Vec<_> = (0..32)
        .step_by(2)
        .filter(|step| ![14, 30].contains(step))
        .map(|step| (step, if step % 4 == 0 { 0.7 } else { 0.45 }))
        .collect();
    let kit = factory_kits()
        .iter()
        .find(|kit| kit.id == "kompakt")
        .expect("catalog kit");
    for (note, pan, hits) in [
        (36, 0.0, &kick[..]),
        (38, 0.0, &snare),
        (46, 0.25, &open_hat),
        (42, 0.25, &closed_hat),
    ] {
        let index = kit.pads.iter().position(|pad| pad.note == note);
        let (hit, _) = index
            .and_then(|index| kit.render_pad_with_seed(index, 0x51 + u32::from(note)))
            .expect("catalog pad");
        for &(step, velocity) in hits {
            let start = samples(f64::from(step) * STEP);
            for (frame, [l, r]) in frames[start..].iter_mut().zip(&hit.frames) {
                let x = f64::from(l + r) * 0.5 * velocity;
                frame[0] += x * (1.0 - pan) * 0.5;
                frame[1] += x * (1.0 + pan) * 0.5;
            }
        }
    }
    space(frames, 0.15, 0.35, 0.25, 0.5);
}

pub(super) fn arp(frames: &mut [Frame], _: &mut Rng) {
    let notes = [
        48, 51, 55, 60, 63, 60, 55, 51, 48, 51, 55, 60, 63, 67, 63, 60, 44, 48, 51, 56, 60, 56, 51,
        48, 46, 50, 53, 58, 62, 58, 53, 50,
    ];
    let mut phase = 0.0;
    let mut filter = Svf::default();
    for (step, midi) in frames.chunks_mut(samples(STEP)).zip(notes) {
        let f = hz(f64::from(midi));
        for (i, frame) in step.iter_mut().enumerate() {
            let t = time(i);
            let x = pulse(&mut phase, f, 0.32);
            let lp = filter.run(x, 400.0 + 3200.0 * (-t / 0.06).exp(), 2.2).lp;
            let env = (-t / 0.09).exp() * smooth(t, 0.002);
            *frame = [lp * env * 0.3; 2];
        }
    }
    ping_pong(frames, STEP * 3.0, 0.45, 0.45);
    edges(frames, 0.0, 0.05);
}

/// Delay a mono sum that enters on the left and crosses sides on every repeat.
fn ping_pong(frames: &mut [Frame], seconds: f64, feedback: f64, mix: f64) {
    let mut line = vec![[0.0; 2]; samples(seconds)];
    let len = line.len();
    for (i, [l, r]) in frames.iter_mut().enumerate() {
        let slot = &mut line[i % len];
        let [wet_l, wet_r] = *slot;
        *slot = [(*l + *r) * 0.5 + wet_r * feedback, wet_l * feedback];
        *l += wet_l * mix;
        *r += wet_r * mix;
    }
}
