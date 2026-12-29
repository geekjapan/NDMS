// SPDX-License-Identifier: AGPL-3.0-only
// Packed FFT layout adapted from Nota RealFft and Signalsmith Linear's Accelerate backend.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::Complex;
use crate::spectral::linear_fft::LinearFft;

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

struct PortableFft([LinearFft; 2]);

impl PortableFft {
    fn new(size: usize) -> Self {
        Self([size, 2 * size].map(LinearFft::new))
    }

    fn plan(&mut self, size: usize) -> &mut LinearFft {
        &mut self.0[usize::from(size != self.0[0].size())]
    }

    fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        self.plan(input.len()).forward(input, output);
    }

    fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        self.plan(output.len()).inverse(input, output);
    }
}
