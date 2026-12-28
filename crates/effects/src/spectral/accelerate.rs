// SPDX-License-Identifier: AGPL-3.0-only
// Packed real FFT adapted from Nota's pinned Signalsmith Linear Accelerate backend.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use num_complex::Complex32 as Complex;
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
        // SAFETY: The caller prepares a supported power of two.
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
        let (real, imag) = self.parts();
        SplitComplex {
            real: real.as_mut_ptr(),
            imag: imag.as_mut_ptr(),
        }
    }

    fn parts(&mut self) -> (&mut [f32], &mut [f32]) {
        self.storage[self.start..][..2 * self.size].split_at_mut(self.size)
    }
}

struct Plan {
    setup: Setup,
    twiddles: Vec<Complex>,
}

impl Plan {
    fn new(size: usize) -> Option<Self> {
        let setup = Setup::new(size / 2)?;
        let twiddles = (1..=size / 4)
            .map(|k| {
                let angle = -(k as f64) * (std::f64::consts::TAU / size as f64)
                    - std::f64::consts::FRAC_PI_2;
                Complex::from_polar(1.0, angle as f32)
            })
            .collect();
        Some(Self { setup, twiddles })
    }
}

pub(crate) struct AccelerateFft {
    plans: Vec<Plan>,
    time: SplitBuffer,
    frequency: SplitBuffer,
    size: usize,
}

impl AccelerateFft {
    pub(crate) fn new(size: usize, double_size: bool) -> Option<Self> {
        if size < 4 || !size.is_power_of_two() {
            return None;
        }
        let mut plans = vec![Plan::new(size)?];
        let bins = if double_size {
            plans.push(Plan::new(size.checked_mul(2)?)?);
            size
        } else {
            size / 2
        };
        Some(Self {
            plans,
            time: SplitBuffer::new(bins),
            frequency: SplitBuffer::new(bins),
            size,
        })
    }

    pub(crate) fn forward(&mut self, input: &[f32], output: &mut [Complex]) {
        let n = input.len();
        debug_assert!(n == self.size || n == 2 * self.size);
        let bins = n / 2;
        // The vDSP kernel can leak a constant even/odd pair into other bins.
        let even = input[0];
        let odd = input[1];
        if input.chunks_exact(2).rev().all(|pair| pair == [even, odd]) {
            output[..bins].fill(Complex::default());
            output[0] = Complex::new((even + odd) * bins as f32, (even - odd) * bins as f32);
            return;
        }
        let (time_re, time_im) = self.time.parts();
        for ((real, imag), pair) in time_re
            .iter_mut()
            .zip(time_im)
            .zip(input.as_chunks::<2>().0)
        {
            [*real, *imag] = *pair;
        }
        self.forward_packed(n, output);
    }

    fn forward_packed(&mut self, n: usize, output: &mut [Complex]) {
        let bins = n / 2;
        let plan = &mut self.plans[usize::from(n != self.size)];
        plan.setup
            .process(&mut self.time, &mut self.frequency, FORWARD);
        let (freq_re, freq_im) = self.frequency.parts();
        let (dc_re, dc_im) = (freq_re[0], freq_im[0]);
        output[0] = Complex::new(dc_re + dc_im, dc_re - dc_im);
        for (k, &twiddle) in (1..).zip(&plan.twiddles) {
            let a = Complex::new(freq_re[k], freq_im[k]);
            let b = Complex::new(freq_re[bins - k], -freq_im[bins - k]);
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

    pub(crate) fn inverse(&mut self, input: &[Complex], output: &mut [f32]) {
        let n = output.len();
        debug_assert!(n == self.size || n == 2 * self.size);
        self.inverse_packed(input, n);
        let (time_re, time_im) = self.time.parts();
        for ((&real, &imag), pair) in time_re
            .iter()
            .zip(time_im.iter())
            .zip(output.as_chunks_mut::<2>().0)
        {
            *pair = [real, imag];
        }
    }

    fn inverse_packed(&mut self, input: &[Complex], n: usize) {
        let bins = n / 2;
        let plan = &mut self.plans[usize::from(n != self.size)];
        let dc = input[0];
        let (freq_re, freq_im) = self.frequency.parts();
        freq_re[0] = dc.re + dc.im;
        freq_im[0] = dc.re - dc.im;
        for (k, &twiddle) in (1..).zip(&plan.twiddles) {
            let a = input[k];
            let b = input[bins - k].conj();
            let sum = a + b;
            let diff = a - b;
            let rotated = Complex::new(
                diff.re.mul_add(twiddle.re, diff.im * twiddle.im),
                diff.im.mul_add(twiddle.re, -diff.re * twiddle.im),
            );
            let low = sum + rotated;
            let high = sum - rotated;
            freq_re[k] = low.re;
            freq_im[k] = low.im;
            freq_re[bins - k] = high.re;
            freq_im[bins - k] = -high.im;
        }
        plan.setup
            .process(&mut self.frequency, &mut self.time, INVERSE);
    }

    pub(crate) fn smooth_cepstrum(&mut self, spec: &mut [Complex], taper: &[f32]) {
        let n = 2 * spec.len();
        let bins = n / 2;
        let order = taper.len();
        self.inverse_packed(spec, n);

        let (real, imag) = self.time.parts();
        real[0] *= taper[0];
        for (q, &weight) in taper.iter().enumerate().skip(1) {
            let k = q / 2;
            if q % 2 == 0 {
                real[k] *= weight;
                real[bins - k] *= weight;
            } else {
                imag[k] *= weight;
                imag[bins - 1 - k] *= weight;
            }
        }
        real[order.div_ceil(2)..=(n - order) / 2].fill(0.0);
        imag[order / 2..(n - order).div_ceil(2)].fill(0.0);

        let (even, odd) = (real[0], imag[0]);
        if even == 0.0
            && odd == 0.0
            && real[..bins].iter().all(|&value| value == 0.0)
            && imag[..bins].iter().all(|&value| value == 0.0)
        {
            spec.fill(Complex::default());
            spec[0] = Complex::new((even + odd) * bins as f32, (even - odd) * bins as f32);
        } else {
            self.forward_packed(n, spec);
        }
    }
}
