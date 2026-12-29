// SPDX-License-Identifier: AGPL-3.0-only
// Packed FFT layout adapted from Nota RealFft and Signalsmith Linear's Accelerate backend.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use num_complex::Complex32 as Complex;
use std::f64::consts::TAU;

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

// The phase tracker depends on the rounding of *every* hop. Use the
// Signalsmith Linear radix-4 order and f32 twiddles for both transforms.
// Copyright (c) 2025 Signalsmith Audio. See crates/clip/vendor/signalsmith-linear/LICENSE.txt.
struct PortableFft {
    roots: Vec<Complex>,
    buffer: Vec<Complex>,
}

impl PortableFft {
    fn new(size: usize) -> Self {
        // Convolution uses a window twice the normal size. The regular
        // transform shares every other twiddle and uses half the workspace.
        let n = 2 * size;
        Self {
            roots: (0..n * 3 / 4)
                .map(|i| Complex::from_polar(1.0, (-TAU * i as f64 / n as f64) as f32))
                .collect(),
            buffer: vec![Complex::default(); n],
        }
    }

    fn transform<'a, const INVERSE: bool>(
        buffer: &'a mut [Complex],
        roots: &[Complex],
        bins: usize,
        step: usize,
    ) -> &'a [Complex] {
        let (mut src, mut dst) = buffer[..2 * bins].split_at_mut(bins);
        let mut stride = bins;
        if !bins.ilog2().is_multiple_of(2) {
            stride /= 2;
            for i in 0..stride {
                dst[i] = src[i] + src[i + stride];
                dst[i + stride] = src[i] - src[i + stride];
            }
            std::mem::swap(&mut src, &mut dst);
        }
        let quarter = bins / 4;
        while stride > 1 {
            stride /= 4;
            for base in (0..quarter).step_by(stride) {
                let [wb, wc, wd] = [2, 4, 6].map(|factor| {
                    let w = roots[base * factor * step];
                    if INVERSE { w.conj() } else { w }
                });
                for j in 0..stride {
                    let i = base + j;
                    let source = base * 4 + j;
                    let a = src[source];
                    let b = src[source + stride] * wb;
                    let c = src[source + 2 * stride] * wc;
                    let d = src[source + 3 * stride] * wd;
                    let diff = if INVERSE { b - d } else { d - b };
                    let rot = Complex::new(-diff.im, diff.re);
                    dst[i] = (a + c) + (b + d);
                    dst[i + quarter] = (a - c) + rot;
                    dst[i + 2 * quarter] = (a + c) - (b + d);
                    dst[i + 3 * quarter] = (a - c) - rot;
                }
            }
            std::mem::swap(&mut src, &mut dst);
        }
        src
    }

    fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        let bins = input.len() / 2;
        let step = self.buffer.len() / input.len();
        for (sample, pair) in self.buffer.iter_mut().zip(input.chunks_exact(2)) {
            *sample = Complex::new(pair[0], pair[1]);
        }
        let src = Self::transform::<false>(&mut self.buffer, &self.roots, bins, step);
        output[0] = Complex::new(src[0].re + src[0].im, src[0].re - src[0].im);
        for k in 1..=bins / 2 {
            let mirror = src[bins - k].conj();
            let sum = (src[k] + mirror) * 0.5;
            let diff = (src[k] - mirror) * 0.5 * self.roots[(k + bins / 2) * step];
            output[k] = sum + diff;
            output[bins - k] = Complex::new(sum.re - diff.re, diff.im - sum.im);
        }
    }

    fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        let bins = output.len() / 2;
        let step = self.buffer.len() / output.len();
        self.buffer[0] = Complex::new(input[0].re + input[0].im, input[0].re - input[0].im);
        for k in 1..=bins / 2 {
            let mirror = input[bins - k].conj();
            let sum = input[k] + mirror;
            let diff = (input[k] - mirror) * self.roots[(k + bins / 2) * step].conj();
            self.buffer[k] = sum + diff;
            self.buffer[bins - k] = Complex::new(sum.re - diff.re, diff.im - sum.im);
        }
        let src = Self::transform::<true>(&mut self.buffer, &self.roots, bins, step);
        for (pair, value) in output.chunks_exact_mut(2).zip(src) {
            pair[0] = value.re;
            pair[1] = value.im;
        }
    }
}
