// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::TAU;

pub(super) fn amplitudes<const N: usize, const K: usize>(
    curve: impl Fn(f32) -> f32,
    level: f32,
) -> [f64; K] {
    let phases = std::array::from_fn::<_, N, _>(|i| (TAU * i as f64 / N as f64).sin_cos());
    let samples = phases.map(|(sin, _)| f64::from(curve(level * sin as f32)));
    std::array::from_fn(|harmonic| {
        let [mut real, mut imag] = [0.0; 2];
        for (index, sample) in samples.iter().enumerate() {
            let (sin, cos) = phases[((harmonic + 1) * index) % N];
            real += sample * cos;
            imag += sample * sin;
        }
        2.0 * real.hypot(imag) / N as f64
    })
}
