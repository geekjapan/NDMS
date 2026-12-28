// SPDX-License-Identifier: AGPL-3.0-only
// Packed FFT layout adapted from Nota RealFft and Signalsmith Linear's Accelerate backend.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::Complex;
use rustfft::{Fft, FftPlanner};
use std::{f64::consts::TAU, sync::Arc};

#[cfg(target_os = "macos")]
use crate::spectral::accelerate::AccelerateFft;

pub(super) struct PackedFft(Backend);

enum Backend {
    #[cfg(target_os = "macos")]
    Accelerate(AccelerateFft),
    Portable(PortableFft),
}

impl PackedFft {
    pub(super) fn new(size: usize) -> Self {
        #[cfg(target_os = "macos")]
        if let Some(fft) = AccelerateFft::new(size, true) {
            return Self(Backend::Accelerate(fft));
        }
        Self(Backend::Portable(PortableFft::new(size)))
    }

    pub(super) fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        match &mut self.0 {
            #[cfg(target_os = "macos")]
            Backend::Accelerate(fft) => fft.forward(input, output),
            Backend::Portable(fft) => fft.forward(input, output),
        }
    }

    pub(super) fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        match &mut self.0 {
            #[cfg(target_os = "macos")]
            Backend::Accelerate(fft) => fft.inverse(input, output),
            Backend::Portable(fft) => fft.inverse(input, output),
        }
    }
    pub(super) fn smooth_cepstrum(
        &mut self,
        spec: &mut [Complex],
        time: &mut [f32],
        taper: &[f32],
    ) {
        debug_assert_eq!(time.len(), 2 * spec.len());
        #[cfg(target_os = "macos")]
        if let Backend::Accelerate(fft) = &mut self.0 {
            fft.smooth_cepstrum(spec, taper);
            return;
        }
        self.inverse(spec, time);
        let win = time.len();
        time[0] *= taper[0];
        for (q, &weight) in taper.iter().enumerate().skip(1) {
            time[q] *= weight;
            time[win - q] *= weight;
        }
        time[taper.len()..=win - taper.len()].fill(0.0);
        self.forward(time, spec);
    }
}

struct PortableFft {
    forward: [Arc<dyn Fft<f32>>; 2],
    inverse: [Arc<dyn Fft<f32>>; 2],
    rotations: [Vec<Complex>; 2],
    buffer: Vec<Complex>,
    scratch: Vec<Complex>,
    size: usize,
}

impl PortableFft {
    fn new(size: usize) -> Self {
        let mut planner = FftPlanner::new();
        let forward = [size / 2, size].map(|n| planner.plan_fft_forward(n));
        let inverse = [size / 2, size].map(|n| planner.plan_fft_inverse(n));
        let rotations = [size, size * 2].map(|n| {
            (0..n / 2)
                .map(|k| {
                    let (sin, cos) = (-TAU * k as f64 / n as f64).sin_cos();
                    Complex::new(sin as f32, -cos as f32)
                })
                .collect()
        });
        let scratch = forward
            .iter()
            .chain(&inverse)
            .map(|plan| plan.get_inplace_scratch_len())
            .max()
            .unwrap();
        Self {
            forward,
            inverse,
            rotations,
            buffer: vec![Complex::default(); size],
            scratch: vec![Complex::default(); scratch],
            size,
        }
    }

    fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        let n = input.len();
        debug_assert!(n == self.size || n == self.size * 2);
        let plan = usize::from(n != self.size);
        let bins = n / 2;
        let buffer = &mut self.buffer[..bins];
        for (sample, pair) in buffer.iter_mut().zip(input.chunks_exact(2)) {
            *sample = Complex::new(pair[0], pair[1]);
        }
        self.forward[plan].process_with_scratch(buffer, &mut self.scratch);
        output[0] = Complex::new(buffer[0].re + buffer[0].im, buffer[0].re - buffer[0].im);
        for (k, sample) in output[..bins].iter_mut().enumerate().skip(1) {
            let other = buffer[bins - k].conj();
            let pair = buffer[k];
            *sample = 0.5 * ((pair + other) + self.rotations[plan][k] * (pair - other));
        }
    }

    fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        let n = output.len();
        debug_assert!(n == self.size || n == self.size * 2);
        let plan = usize::from(n != self.size);
        let bins = n / 2;
        let buffer = &mut self.buffer[..bins];
        buffer[0] = Complex::new(input[0].re + input[0].im, input[0].re - input[0].im);
        for (k, sample) in buffer.iter_mut().enumerate().skip(1) {
            let other = input[bins - k].conj();
            let pair = input[k];
            *sample = (pair + other) + self.rotations[plan][k].conj() * (pair - other);
        }
        self.inverse[plan].process_with_scratch(buffer, &mut self.scratch);
        for (pair, value) in output.chunks_exact_mut(2).zip(buffer) {
            pair[0] = value.re;
            pair[1] = value.im;
        }
    }
}
