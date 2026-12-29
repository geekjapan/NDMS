// SPDX-License-Identifier: AGPL-3.0-only
// Partitioned convolution adapted from Nota's EqLinearPhase.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Frame;
use std::f64::consts::TAU;

const HOP: usize = 128;
const PARTITION: usize = 2 * HOP;

#[derive(Clone, Copy, Default)]
struct Complex {
    real: f32,
    imaginary: f32,
}

impl Complex {
    fn multiply(self, rhs: Self) -> Self {
        Self {
            real: self.real * rhs.real - self.imaginary * rhs.imaginary,
            imaginary: self.imaginary * rhs.real + self.real * rhs.imaginary,
        }
    }

    fn accumulate(&mut self, rhs: Self) {
        self.real += rhs.real;
        self.imaginary += rhs.imaginary;
    }
}

struct Fft {
    twiddle: Vec<Complex>,
    reversed: Vec<usize>,
}

impl Fft {
    fn new(size: usize) -> Self {
        let shift = usize::BITS - size.ilog2();
        Self {
            twiddle: (0..size / 2)
                .map(|index| {
                    let (imaginary, real) = (-TAU * index as f64 / size as f64).sin_cos();
                    Complex {
                        real: real as f32,
                        imaginary: imaginary as f32,
                    }
                })
                .collect(),
            reversed: (0..size)
                .map(|index| index.reverse_bits() >> shift)
                .collect(),
        }
    }

    fn transform(&self, values: &mut [Complex], inverse: bool) {
        for (index, &reversed) in self.reversed.iter().enumerate() {
            if reversed > index {
                values.swap(index, reversed);
            }
        }
        let mut span = 2;
        while span <= values.len() {
            let step = values.len() / span;
            let half = span / 2;
            for chunk in values.chunks_exact_mut(span) {
                for index in 0..half {
                    let mut w = self.twiddle[index * step];
                    if inverse {
                        w.imaginary = -w.imaginary;
                    }
                    let even = chunk[index];
                    let odd = w.multiply(chunk[index + half]);
                    chunk[index] = Complex {
                        real: even.real + odd.real,
                        imaginary: even.imaginary + odd.imaginary,
                    };
                    chunk[index + half] = Complex {
                        real: even.real - odd.real,
                        imaginary: even.imaginary - odd.imaginary,
                    };
                }
            }
            span *= 2;
        }
        if inverse {
            let scale = 1.0 / values.len() as f32;
            for value in values {
                value.real *= scale;
                value.imaginary *= scale;
            }
        }
    }
}

type Spectrum = [Complex; PARTITION];
type StereoSpectrum = [Spectrum; 2];

/// One set of kernel partitions. An empty bank is the silence before the first design, which
/// Nota fades from after each start (EqLinearPhase.cpp prepare).
struct Bank {
    kernel: Vec<[Spectrum; 4]>,
    matrix: bool,
    empty: bool,
}

/// Memory for a new kernel, so that a moving control designs it without allocating.
struct Design {
    fft: Fft,
    window: Vec<f32>,
    magnitude: Vec<[f32; 4]>,
    synthesized: Vec<Complex>,
}

pub(super) struct Linear {
    fft: Fft,
    banks: [Bank; 2],
    active: usize,
    /// Blend the other bank into the active one over the next partition.
    crossfade: bool,
    design: Design,
    input: Vec<StereoSpectrum>,
    scratch: StereoSpectrum,
    latest: [Frame; PARTITION],
    output: [Frame; HOP],
    part: usize,
    offset: usize,
    latency: usize,
}

impl Linear {
    pub(super) fn new(quality: usize) -> Self {
        let latency: usize = 512 << quality;
        let size = latency * 4;
        let center = latency - HOP;
        let taps = 2 * center + 1;
        let parts = taps.div_ceil(HOP);
        let denominator = bessel_i0(7.5);
        let window = (0..taps)
            .map(|tap| {
                let offset = (tap as f64 - center as f64) / center as f64;
                (bessel_i0(7.5 * (1.0 - offset * offset).sqrt()) / denominator) as f32
            })
            .collect();
        let bank = || Bank {
            kernel: vec![[[Complex::default(); PARTITION]; 4]; parts],
            matrix: false,
            empty: true,
        };
        Self {
            fft: Fft::new(PARTITION),
            banks: [bank(), bank()],
            active: 0,
            crossfade: false,
            design: Design {
                fft: Fft::new(size),
                window,
                magnitude: vec![[0.0; 4]; size / 2 + 1],
                synthesized: vec![Complex::default(); size],
            },
            input: vec![[[Complex::default(); PARTITION]; 2]; parts],
            scratch: [[Complex::default(); PARTITION]; 2],
            latest: [[0.0; 2]; PARTITION],
            output: [[0.0; 2]; HOP],
            part: 0,
            offset: 0,
            latency,
        }
    }

    /// Design the kernel from the response at each bin and fade to it over the next partition.
    /// Like Nota, the fade starts from the bank designed before this one, heard or not
    /// (EqLinearPhase.cpp updateKernels and process).
    pub(super) fn design(
        &mut self,
        matrix: bool,
        mut response: impl FnMut(usize, usize) -> [f32; 4],
    ) {
        let Design {
            fft,
            window,
            magnitude,
            synthesized,
        } = &mut self.design;
        let size = synthesized.len();
        let center = self.latency - HOP;
        for (bin, magnitude) in magnitude.iter_mut().enumerate() {
            *magnitude = response(bin, size);
        }
        self.active = 1 - self.active;
        self.crossfade = true;
        let bank = &mut self.banks[self.active];
        bank.matrix = matrix;
        bank.empty = false;
        for channel in if matrix { &[0, 1, 2, 3][..] } else { &[0][..] } {
            for (bin, spec) in synthesized.iter_mut().enumerate() {
                *spec = Complex {
                    real: magnitude[bin.min(size - bin)][*channel],
                    imaginary: 0.0,
                };
            }
            fft.transform(synthesized, true);
            for (part, kernels) in bank.kernel.iter_mut().enumerate() {
                let spectrum = &mut kernels[*channel];
                spectrum.fill(Complex::default());
                let taps = window[part * HOP..].iter().enumerate();
                for (coef, (tap, window)) in spectrum[..HOP].iter_mut().zip(taps) {
                    let index = part * HOP + tap;
                    coef.real = synthesized[(index + size - center) % size].real * window;
                }
                self.fft.transform(spectrum, false);
            }
        }
    }

    pub(super) fn latency(&self) -> usize {
        self.latency
    }

    pub(super) fn tail(&self) -> u64 {
        (self.latency - HOP) as u64
    }

    pub(super) fn reset(&mut self) {
        self.latest.fill([0.0; 2]);
        self.output.fill([0.0; 2]);
        self.input.fill([[Complex::default(); PARTITION]; 2]);
        self.part = 0;
        self.offset = 0;
        for bank in &mut self.banks {
            bank.empty = true;
        }
        self.crossfade = false;
    }

    pub(super) fn run(&mut self, input: Frame) -> Frame {
        let output = self.output[self.offset];
        self.latest[HOP + self.offset] = input;
        self.offset += 1;
        if self.offset == HOP {
            self.offset = 0;
            self.process_partition();
        }
        output
    }

    fn process_partition(&mut self) {
        let input = &mut self.input[self.part];
        for (channel, spectrum) in input.iter_mut().enumerate() {
            for (value, frame) in spectrum.iter_mut().zip(self.latest) {
                *value = Complex {
                    real: frame[channel],
                    imaginary: 0.0,
                };
            }
            self.fft.transform(spectrum, false);
        }
        self.latest.copy_within(HOP.., 0);
        self.convolve(self.active);
        for (channel, spectrum) in self.scratch.iter().enumerate() {
            for (frame, value) in self.output.iter_mut().zip(&spectrum[HOP..]) {
                frame[channel] = value.real;
            }
        }
        if std::mem::take(&mut self.crossfade) {
            self.convolve(1 - self.active);
            for (channel, spectrum) in self.scratch.iter().enumerate() {
                for (index, (frame, old)) in
                    self.output.iter_mut().zip(&spectrum[HOP..]).enumerate()
                {
                    let t = (index + 1) as f32 / HOP as f32;
                    frame[channel] = old.real * (1.0 - t) + frame[channel] * t;
                }
            }
        }
        self.part = (self.part + 1) % self.input.len();
    }

    /// Leave the partition's output of one bank in the second half of `scratch`.
    fn convolve(&mut self, bank: usize) {
        for spectrum in &mut self.scratch {
            spectrum.fill(Complex::default());
        }
        let bank = &self.banks[bank];
        if bank.empty {
            return;
        }
        let parts = self.input.len();
        for (delay, kernel) in bank.kernel.iter().enumerate() {
            let input = &self.input[(parts + self.part - delay) % parts];
            for bin in 0..PARTITION {
                let left = input[0][bin];
                let right = input[1][bin];
                self.scratch[0][bin].accumulate(kernel[0][bin].multiply(left));
                if bank.matrix {
                    self.scratch[0][bin].accumulate(kernel[1][bin].multiply(right));
                    self.scratch[1][bin].accumulate(kernel[2][bin].multiply(left));
                    self.scratch[1][bin].accumulate(kernel[3][bin].multiply(right));
                } else {
                    self.scratch[1][bin].accumulate(kernel[0][bin].multiply(right));
                }
            }
        }
        for spectrum in &mut self.scratch {
            self.fft.transform(spectrum, true);
        }
    }
}

fn bessel_i0(value: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for step in 1..=16 {
        term *= (value / (2.0 * f64::from(step))).powi(2);
        sum += term;
    }
    sum
}
