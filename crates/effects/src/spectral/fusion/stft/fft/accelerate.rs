// SPDX-License-Identifier: AGPL-3.0-only
// Packed real FFT adapted from Nota's pinned Signalsmith Linear Accelerate backend.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::Complex;
use std::{
    ffi::{c_int, c_void},
    ptr::NonNull,
};

const RADIX_TWO: c_int = 0;
const FORWARD: c_int = 1;
const INVERSE: c_int = -1;
const FFT_ALIGNMENT: usize = 64;

#[repr(C)]
struct SplitComplex {
    real: *mut f32,
    imag: *mut f32,
}

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vDSP_create_fftsetup(log2: usize, radix: c_int) -> *mut c_void;
    fn vDSP_destroy_fftsetup(setup: *mut c_void);
    fn vDSP_fft_zop(
        setup: *mut c_void,
        input: *const SplitComplex,
        input_stride: isize,
        output: *const SplitComplex,
        output_stride: isize,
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

    fn process(&mut self, input: &mut SplitBuffer, output: &mut SplitBuffer, direction: c_int) {
        debug_assert!(input.size >= 1 << self.log2);
        debug_assert!(output.size >= 1 << self.log2);
        let input = input.as_split();
        let output = output.as_split();
        // SAFETY: Both buffers have distinct real and imaginary arrays of at least FFT length.
        // This processor owns the FFT setup and keeps it live during the call.
        unsafe {
            vDSP_fft_zop(
                self.handle.as_ptr(),
                &input,
                1,
                &output,
                1,
                self.log2,
                direction,
            )
        };
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        // SAFETY: Each setup is uniquely owned and released exactly once.
        unsafe { vDSP_destroy_fftsetup(self.handle.as_ptr()) };
    }
}

struct SplitBuffer {
    storage: Vec<f32>,
    start: usize,
    size: usize,
}

impl SplitBuffer {
    fn new(size: usize) -> Self {
        // Keep Accelerate's FFT dispatch independent of heap placement.
        let padding = FFT_ALIGNMENT / size_of::<f32>() - 1;
        let storage = vec![0.0_f32; 2 * size + padding];
        let start = storage.as_ptr().align_offset(FFT_ALIGNMENT);
        Self {
            storage,
            start,
            size,
        }
    }

    fn as_split(&mut self) -> SplitComplex {
        let (real, imag) = self.storage[self.start..][..2 * self.size].split_at_mut(self.size);
        SplitComplex {
            real: real.as_mut_ptr(),
            imag: imag.as_mut_ptr(),
        }
    }

    fn get(&self, index: usize) -> Complex {
        Complex::new(
            self.storage[self.start + index],
            self.storage[self.start + self.size + index],
        )
    }

    fn set(&mut self, index: usize, value: Complex) {
        self.storage[self.start + index] = value.re;
        self.storage[self.start + self.size + index] = value.im;
    }
}

pub(super) struct AccelerateFft {
    setups: [Setup; 2],
    time: SplitBuffer,
    frequency: SplitBuffer,
    twiddles: [Vec<Complex>; 2],
    size: usize,
}

impl AccelerateFft {
    pub(super) fn new(size: usize) -> Option<Self> {
        let twiddles = [size, 2 * size].map(|length| {
            (1..=length / 4)
                .map(|k| {
                    let angle = -(k as f64) * (std::f64::consts::TAU / length as f64)
                        - std::f64::consts::FRAC_PI_2;
                    Complex::from_polar(1.0, angle as f32)
                })
                .collect()
        });
        Some(Self {
            setups: [Setup::new(size / 2)?, Setup::new(size)?],
            time: SplitBuffer::new(size),
            frequency: SplitBuffer::new(size),
            twiddles,
            size,
        })
    }

    pub(super) fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        let n = input.len();
        debug_assert!(n == self.size || n == 2 * self.size);
        let bins = n / 2;
        let plan = usize::from(n != self.size);
        // The vDSP kernel can leak a constant even/odd pair into other bins.
        let even = input[0];
        let odd = input[1];
        if input.chunks_exact(2).rev().all(|pair| pair == [even, odd]) {
            output[..bins].fill(Complex::default());
            output[0] = Complex::new((even + odd) * bins as f32, (even - odd) * bins as f32);
            return;
        }
        for (i, pair) in input.chunks_exact(2).enumerate() {
            self.time.set(i, Complex::new(pair[0], pair[1]));
        }
        self.setups[plan].process(&mut self.time, &mut self.frequency, FORWARD);
        let dc = self.frequency.get(0);
        output[0] = Complex::new(dc.re + dc.im, dc.re - dc.im);
        for (k, &twiddle) in (1..).zip(&self.twiddles[plan]) {
            let a = self.frequency.get(k);
            let b = self.frequency.get(bins - k).conj();
            let sum = (a + b) * 0.5;
            let diff = (a - b) * 0.5;
            let rotated = Complex::new(
                diff.re.mul_add(twiddle.re, -diff.im * twiddle.im),
                diff.im.mul_add(twiddle.re, diff.re * twiddle.im),
            );
            output[k] = sum + rotated;
            output[bins - k] = (sum - rotated).conj();
        }
    }

    pub(super) fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        let n = output.len();
        debug_assert!(n == self.size || n == 2 * self.size);
        let bins = n / 2;
        let plan = usize::from(n != self.size);
        let dc = input[0];
        self.frequency
            .set(0, Complex::new(dc.re + dc.im, dc.re - dc.im));
        for (k, &twiddle) in (1..).zip(&self.twiddles[plan]) {
            let a = input[k];
            let b = input[bins - k].conj();
            let sum = a + b;
            let diff = a - b;
            let rotated = Complex::new(
                diff.re.mul_add(twiddle.re, diff.im * twiddle.im),
                diff.im.mul_add(twiddle.re, -diff.re * twiddle.im),
            );
            self.frequency.set(k, sum + rotated);
            self.frequency.set(bins - k, (sum - rotated).conj());
        }
        self.setups[plan].process(&mut self.frequency, &mut self.time, INVERSE);
        for (i, pair) in output.chunks_exact_mut(2).enumerate() {
            let value = self.time.get(i);
            pair[0] = value.re;
            pair[1] = value.im;
        }
    }
}
