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

/// The partitions of one filter.
struct Kernel {
    parts: Vec<[Spectrum; 4]>,
    matrix: bool,
}

/// Buffers that turn a magnitude response into a kernel without using the heap.
struct Design {
    fft: Fft,
    window: Vec<f32>,
    cosines: Vec<f64>,
    response: Vec<[f32; 4]>,
    impulse: Vec<Complex>,
}

pub(super) struct Linear {
    fft: Fft,
    design: Design,
    kernels: [Kernel; 2],
    active: usize,
    /// The next partition fades from the other kernel to the active one.
    fade: bool,
    input: Vec<StereoSpectrum>,
    latest: [Frame; PARTITION],
    output: [Frame; HOP],
    part: usize,
    offset: usize,
    latency: usize,
}

impl Linear {
    /// Allocate a filter that stays silent until the first [`Self::update`].
    pub(super) fn prepare(quality: usize) -> Self {
        let latency: usize = 512 << quality;
        let size = latency * 4;
        let center = latency - HOP;
        let taps = 2 * center + 1;
        let parts = taps.div_ceil(HOP);
        let denominator = bessel_i0(7.5);
        Self {
            fft: Fft::new(PARTITION),
            design: Design {
                fft: Fft::new(size),
                window: (0..taps)
                    .map(|tap| {
                        let offset = (tap as f64 - center as f64) / center as f64;
                        (bessel_i0(7.5 * (1.0 - offset * offset).sqrt()) / denominator) as f32
                    })
                    .collect(),
                cosines: (0..=size / 2)
                    .map(|bin| (TAU * bin as f64 / size as f64).cos())
                    .collect(),
                response: vec![[0.0; 4]; size / 2 + 1],
                impulse: vec![Complex::default(); size],
            },
            kernels: std::array::from_fn(|_| Kernel {
                parts: vec![[[Complex::default(); PARTITION]; 4]; parts],
                matrix: false,
            }),
            active: 0,
            fade: false,
            input: vec![[[Complex::default(); PARTITION]; 2]; parts],
            latest: [[0.0; 2]; PARTITION],
            output: [[0.0; 2]; HOP],
            part: 0,
            offset: 0,
            latency,
        }
    }

    /// Write the kernel that is not in use and change to it at the next partition, with a fade.
    /// `response` gets the bin, the cosine of its angular frequency and the synthesis size.
    /// Without `matrix`, both channels use the first of its four gains.
    pub(super) fn update(
        &mut self,
        matrix: bool,
        mut response: impl FnMut(usize, f64, usize) -> [f32; 4],
    ) {
        let size = self.design.impulse.len();
        let taps = self.design.window.len();
        let center = self.latency - HOP;
        for (bin, (gains, cosine)) in self
            .design
            .response
            .iter_mut()
            .zip(&self.design.cosines)
            .enumerate()
        {
            *gains = response(bin, *cosine, size);
        }
        self.active = 1 - self.active;
        self.fade = true;
        let kernel = &mut self.kernels[self.active];
        kernel.matrix = matrix;
        for channel in 0..if matrix { 4 } else { 1 } {
            for (bin, value) in self.design.impulse.iter_mut().enumerate() {
                *value = Complex {
                    real: self.design.response[bin.min(size - bin)][channel],
                    imaginary: 0.0,
                };
            }
            self.design.fft.transform(&mut self.design.impulse, true);
            for (part, kernels) in kernel.parts.iter_mut().enumerate() {
                let spectrum = &mut kernels[channel];
                spectrum.fill(Complex::default());
                let base = part * HOP;
                for (tap, coef) in spectrum[..HOP].iter_mut().enumerate() {
                    let index = base + tap;
                    if index >= taps {
                        break;
                    }
                    coef.real = self.design.impulse[(index + size - center) % size].real
                        * self.design.window[index];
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

    /// Forget the audio and fade in from silence, as after preparation. Without `keep`, also
    /// forget the kernel. The filter is then silent until the next [`Self::update`].
    pub(super) fn reset(&mut self, keep: bool) {
        self.latest.fill([0.0; 2]);
        self.output.fill([0.0; 2]);
        self.input.fill([[Complex::default(); PARTITION]; 2]);
        self.part = 0;
        self.offset = 0;
        for (index, kernel) in self.kernels.iter_mut().enumerate() {
            if !keep || index != self.active {
                kernel.parts.fill([[Complex::default(); PARTITION]; 4]);
            }
        }
        self.fade = true;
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
        self.output = self.convolve(self.active);
        if std::mem::take(&mut self.fade) {
            let previous = self.convolve(1 - self.active);
            for (index, (frame, previous)) in self.output.iter_mut().zip(previous).enumerate() {
                let t = (index + 1) as f32 / HOP as f32;
                for (sample, previous) in frame.iter_mut().zip(previous) {
                    *sample = previous * (1.0 - t) + *sample * t;
                }
            }
        }
        self.part = (self.part + 1) % self.input.len();
    }

    /// Filter the newest partition with one of the kernels.
    fn convolve(&self, kernel: usize) -> [Frame; HOP] {
        let Kernel { parts, matrix } = &self.kernels[kernel];
        let mut sums: StereoSpectrum = [[Complex::default(); PARTITION]; 2];
        for (delay, kernel) in parts.iter().enumerate() {
            let input = &self.input[(parts.len() + self.part - delay) % parts.len()];
            for bin in 0..PARTITION {
                let left = input[0][bin];
                let right = input[1][bin];
                sums[0][bin].accumulate(kernel[0][bin].multiply(left));
                if *matrix {
                    sums[0][bin].accumulate(kernel[1][bin].multiply(right));
                    sums[1][bin].accumulate(kernel[2][bin].multiply(left));
                    sums[1][bin].accumulate(kernel[3][bin].multiply(right));
                } else {
                    sums[1][bin].accumulate(kernel[0][bin].multiply(right));
                }
            }
        }
        let mut output = [[0.0; 2]; HOP];
        for (channel, spectrum) in sums.iter_mut().enumerate() {
            self.fft.transform(spectrum, true);
            for (frame, value) in output.iter_mut().zip(&spectrum[HOP..]) {
                frame[channel] = value.real;
            }
        }
        output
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
