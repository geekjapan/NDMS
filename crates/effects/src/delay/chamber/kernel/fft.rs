// SPDX-License-Identifier: AGPL-3.0-only
// Packed spectrum layout adapted from Nota's RealFft and ComplexOps at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::Bin;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

pub(super) enum RealFft {
    #[cfg(target_os = "macos")]
    Accelerate(crate::spectral::accelerate::AccelerateFft),
    Portable {
        forward: Arc<dyn Fft<f32>>,
        inverse: Arc<dyn Fft<f32>>,
        buffer: Vec<Bin>,
        scratch: Vec<Bin>,
    },
}

impl RealFft {
    pub fn new(size: usize) -> Self {
        #[cfg(target_os = "macos")]
        if let Some(plan) = crate::spectral::accelerate::AccelerateFft::new(size, false) {
            return Self::Accelerate(plan);
        }

        let mut planner = FftPlanner::new();
        let forward = planner.plan_fft_forward(size);
        let inverse = planner.plan_fft_inverse(size);
        let len = forward
            .get_inplace_scratch_len()
            .max(inverse.get_inplace_scratch_len());
        Self::Portable {
            forward,
            inverse,
            buffer: vec![Bin::default(); size],
            scratch: vec![Bin::default(); len],
        }
    }

    pub fn forward(&mut self, time: &[f32], bins: &mut [Bin]) {
        match self {
            #[cfg(target_os = "macos")]
            Self::Accelerate(fft) => fft.forward(time, bins),
            Self::Portable {
                forward,
                buffer,
                scratch,
                ..
            } => {
                for (bin, &sample) in buffer.iter_mut().zip(time) {
                    *bin = Bin::new(sample, 0.0);
                }
                forward.process_with_scratch(buffer, scratch);
                bins.copy_from_slice(&buffer[..bins.len()]);
                bins[0].im = buffer[bins.len()].re;
            }
        }
    }

    pub fn inverse(&mut self, bins: &[Bin], time: &mut [f32]) {
        match self {
            #[cfg(target_os = "macos")]
            Self::Accelerate(fft) => fft.inverse(bins, time),
            Self::Portable {
                inverse,
                buffer,
                scratch,
                ..
            } => {
                let (low, high) = buffer.split_at_mut(bins.len());
                low.copy_from_slice(bins);
                low[0].im = 0.0;
                high[0] = Bin::new(bins[0].im, 0.0);
                for (out, bin) in high[1..].iter_mut().rev().zip(&bins[1..]) {
                    *out = bin.conj();
                }
                inverse.process_with_scratch(buffer, scratch);
                for (out, bin) in time.iter_mut().zip(buffer) {
                    *out = bin.re;
                }
            }
        }
    }
}

pub(super) fn accumulate(sum: &mut [Bin], input: &[Bin], kernel: &[Bin]) {
    // Packed real spectra store independent DC and Nyquist values in bin zero.
    sum[0].re += input[0].re * kernel[0].re;
    sum[0].im += input[0].im * kernel[0].im;
    for ((acc, x), h) in sum[1..].iter_mut().zip(&input[1..]).zip(&kernel[1..]) {
        *acc += x * h;
    }
}
