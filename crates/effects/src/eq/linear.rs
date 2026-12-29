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

pub(super) struct Linear {
    fft: Fft,
    kernel: Vec<[Spectrum; 4]>,
    input: Vec<StereoSpectrum>,
    scratch: StereoSpectrum,
    latest: [Frame; PARTITION],
    output: [Frame; HOP],
    part: usize,
    offset: usize,
    latency: usize,
    matrix: bool,
}

impl Linear {
    pub(super) fn prepare(
        quality: usize,
        matrix: bool,
        mut response: impl FnMut(usize, usize) -> [f32; 4],
    ) -> Self {
        let latency: usize = 512 << quality;
        let size = latency * 4;
        let center = latency - HOP;
        let taps = 2 * center + 1;
        let parts = taps.div_ceil(HOP);
        let mut kernel = vec![[[Complex::default(); PARTITION]; 4]; parts];
        let fft = Fft::new(PARTITION);
        let synthesis_fft = Fft::new(size);
        let mut theoretical = vec![[0.0; 4]; size / 2 + 1];
        for (bin, magnitude) in theoretical.iter_mut().enumerate() {
            *magnitude = response(bin, size);
        }
        let denominator = bessel_i0(7.5);
        let window: Vec<_> = (0..taps)
            .map(|tap| {
                let offset = (tap as f64 - center as f64) / center as f64;
                (bessel_i0(7.5 * (1.0 - offset * offset).sqrt()) / denominator) as f32
            })
            .collect();
        let mut synthesized = vec![Complex::default(); size];
        for channel in if matrix { &[0, 1, 2, 3][..] } else { &[0][..] } {
            for (bin, spec) in synthesized.iter_mut().enumerate() {
                *spec = Complex {
                    real: theoretical[bin.min(size - bin)][*channel],
                    imaginary: 0.0,
                };
            }
            synthesis_fft.transform(&mut synthesized, true);
            for (part, kernels) in kernel.iter_mut().enumerate() {
                let spectrum = &mut kernels[*channel];
                let base = part * HOP;
                for (tap, coef) in spectrum[..HOP].iter_mut().enumerate() {
                    let index = base + tap;
                    if index >= taps {
                        break;
                    }
                    coef.real = synthesized[(index + size - center) % size].real * window[index];
                }
                fft.transform(spectrum, false);
            }
        }
        Self {
            fft,
            kernel,
            input: vec![[[Complex::default(); PARTITION]; 2]; parts],
            scratch: [[Complex::default(); PARTITION]; 2],
            latest: [[0.0; 2]; PARTITION],
            output: [[0.0; 2]; HOP],
            part: 0,
            offset: 0,
            latency,
            matrix,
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
        for spectrum in &mut self.scratch {
            spectrum.fill(Complex::default());
        }
        let parts = self.input.len();
        for (delay, kernel) in self.kernel.iter().enumerate() {
            let input = &self.input[(parts + self.part - delay) % parts];
            for bin in 0..PARTITION {
                let left = input[0][bin];
                let right = input[1][bin];
                self.scratch[0][bin].accumulate(kernel[0][bin].multiply(left));
                if self.matrix {
                    self.scratch[0][bin].accumulate(kernel[1][bin].multiply(right));
                    self.scratch[1][bin].accumulate(kernel[2][bin].multiply(left));
                    self.scratch[1][bin].accumulate(kernel[3][bin].multiply(right));
                } else {
                    self.scratch[1][bin].accumulate(kernel[0][bin].multiply(right));
                }
            }
        }
        for (channel, spectrum) in self.scratch.iter_mut().enumerate() {
            self.fft.transform(spectrum, true);
            for (frame, value) in self.output.iter_mut().zip(&spectrum[HOP..]) {
                frame[channel] = value.real;
            }
        }
        self.part = (self.part + 1) % parts;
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
