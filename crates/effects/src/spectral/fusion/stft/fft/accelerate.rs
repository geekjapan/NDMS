// SPDX-License-Identifier: AGPL-3.0-only
// Packed real FFT scaling follows Nota's pinned Signalsmith Linear Accelerate backend.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::Complex;
use std::{
    ffi::{c_int, c_void},
    ptr::NonNull,
};

const RADIX_TWO: c_int = 0;
const FORWARD: c_int = 1;
const INVERSE: c_int = -1;

#[repr(C)]
struct SplitComplex {
    real: *mut f32,
    imag: *mut f32,
}

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vDSP_create_fftsetup(log2: usize, radix: c_int) -> *mut c_void;
    fn vDSP_destroy_fftsetup(setup: *mut c_void);
    fn vDSP_fft_zrip(
        setup: *mut c_void,
        bins: *const SplitComplex,
        stride: isize,
        log2: usize,
        direction: c_int,
    );
}

struct Setup {
    handle: NonNull<c_void>,
    log2: usize,
}

// The handle is used exclusively by its owning processor and never used concurrently.
unsafe impl Send for Setup {}

impl Setup {
    fn new(size: usize) -> Option<Self> {
        debug_assert!(size.is_power_of_two());
        let log2 = size.trailing_zeros() as usize;
        // SAFETY: Fusion only prepares supported powers of two.
        let handle = NonNull::new(unsafe { vDSP_create_fftsetup(log2, RADIX_TWO) })?;
        Some(Self { handle, log2 })
    }

    fn process(&mut self, real: &mut [f32], imag: &mut [f32], direction: c_int) {
        debug_assert_eq!(real.len(), 1 << (self.log2 - 1));
        debug_assert_eq!(imag.len(), real.len());
        let bins = SplitComplex {
            real: real.as_mut_ptr(),
            imag: imag.as_mut_ptr(),
        };
        // SAFETY: Both non-overlapping buffers have N/2 elements and stride one.
        // This processor owns the FFT setup and keeps it live during the call.
        unsafe { vDSP_fft_zrip(self.handle.as_ptr(), &bins, 1, self.log2, direction) };
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        // SAFETY: Each setup is uniquely owned and released exactly once.
        unsafe { vDSP_destroy_fftsetup(self.handle.as_ptr()) };
    }
}

pub(super) struct AccelerateFft {
    setups: [Setup; 2],
    real: Vec<f32>,
    imag: Vec<f32>,
    size: usize,
}

impl AccelerateFft {
    pub(super) fn new(size: usize) -> Option<Self> {
        Some(Self {
            setups: [Setup::new(size)?, Setup::new(2 * size)?],
            real: vec![0.0; size],
            imag: vec![0.0; size],
            size,
        })
    }

    pub(super) fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        let n = input.len();
        debug_assert!(n == self.size || n == 2 * self.size);
        let (real, imag) = (&mut self.real[..n / 2], &mut self.imag[..n / 2]);
        for ((real, imag), pair) in real
            .iter_mut()
            .zip(imag.iter_mut())
            .zip(input.chunks_exact(2))
        {
            // vDSP's packed forward transform doubles all coefficients.
            *real = 0.5 * pair[0];
            *imag = 0.5 * pair[1];
        }
        self.setups[usize::from(n != self.size)].process(real, imag, FORWARD);
        for (bin, (&real, &imag)) in output.iter_mut().zip(real.iter().zip(imag.iter())) {
            *bin = Complex::new(real, imag);
        }
    }

    pub(super) fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        let n = output.len();
        debug_assert!(n == self.size || n == 2 * self.size);
        let (real, imag) = (&mut self.real[..n / 2], &mut self.imag[..n / 2]);
        for ((real, imag), bin) in real.iter_mut().zip(imag.iter_mut()).zip(input) {
            *real = bin.re;
            *imag = bin.im;
        }
        self.setups[usize::from(n != self.size)].process(real, imag, INVERSE);
        for (pair, (&real, &imag)) in output.chunks_exact_mut(2).zip(real.iter().zip(imag.iter())) {
            pair[0] = real;
            pair[1] = imag;
        }
    }
}
