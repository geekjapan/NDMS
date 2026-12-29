// SPDX-License-Identifier: AGPL-3.0-only
// Packed spectrum layout adapted from Nota's RealFft and ComplexOps at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use num_complex::Complex32 as Bin;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// Real FFT for the convolution and analyzer paths. Accelerate runs it on macOS and RustFFT
/// elsewhere. RustFFT already uses AVX and NEON, so NDMS does not add Nota's PFFFT there:
/// a 16384-point transform takes about 2% of one Lens refresh. Bin zero holds DC in its real part and Nyquist in its imaginary part.
pub(crate) enum RealFft {
    #[cfg(target_os = "macos")]
    Accelerate(super::accelerate::AccelerateFft),
    Portable {
        forward: Arc<dyn Fft<f32>>,
        inverse: Arc<dyn Fft<f32>>,
        buffer: Vec<Bin>,
        scratch: Vec<Bin>,
    },
}

impl RealFft {
    pub(crate) fn new(size: usize) -> Self {
        #[cfg(target_os = "macos")]
        if let Some(plan) = super::accelerate::AccelerateFft::new(size, false) {
            return Self::Accelerate(plan);
        }
        Self::portable(size)
    }

    pub(crate) fn portable(size: usize) -> Self {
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

    pub(crate) fn forward(&mut self, time: &[f32], bins: &mut [Bin]) {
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

    pub(crate) fn inverse(&mut self, bins: &[Bin], time: &mut [f32]) {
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn accelerate_matches_rustfft_at_every_analyzer_size() {
        for size in [512, 2048, 4096, 8192, 16_384] {
            let mut seed = 42_u32;
            let samples: Vec<_> = (0..size)
                .map(|index| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (f64::from(seed) / f64::from(u32::MAX) - 0.5) * 0.08;
                    let phase = std::f64::consts::TAU * index as f64 / 48_000.0;
                    let nyquist = if index % 2 == 0 { 0.125 } else { -0.125 };
                    (0.375
                        + nyquist
                        + 0.42 * (437.35 * phase).sin()
                        + 0.17 * (7213.4 * phase).cos()
                        + noise) as f32
                })
                .collect();
            let mut accelerate = RealFft::new(size);
            assert!(matches!(accelerate, RealFft::Accelerate(_)));
            let mut actual = vec![Bin::default(); size / 2];
            let mut expected = actual.clone();
            accelerate.forward(&samples, &mut actual);
            RealFft::portable(size).forward(&samples, &mut expected);
            for (index, (&actual, &expected)) in actual.iter().zip(&expected).enumerate() {
                let tolerance = 5e-4 + 2e-6 * expected.norm();
                assert!(
                    (actual - expected).norm() <= tolerance,
                    "FFT {size}, bin {index}: {actual:?} vs {expected:?}"
                );
            }
        }
    }
}
