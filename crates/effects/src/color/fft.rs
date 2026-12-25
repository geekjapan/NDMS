// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ColorDsp.cpp and ColorHelpers.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Frame;
use std::f64::consts::TAU;

#[derive(Clone, Copy, Default)]
pub(super) struct Complex {
    pub(super) re: f32,
    pub(super) im: f32,
}

impl Complex {
    fn multiply(self, other: Self) -> Self {
        Self {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }

    pub(super) fn power(self) -> f32 {
        self.re * self.re + self.im * self.im
    }

    pub(super) fn scale(&mut self, gain: f32) {
        self.re *= gain;
        self.im *= gain;
    }
}

pub(super) struct Fft {
    pub(super) size: usize,
    pub(super) hop: usize,
    pub(super) window: Vec<f32>,
    reversed: Vec<usize>,
    twiddle: Vec<Complex>,
    work: Vec<Complex>,
}

impl Fft {
    pub(super) fn new(size: usize) -> Self {
        let shift = usize::BITS - size.ilog2();
        Self {
            size,
            hop: size / 4,
            window: (0..size)
                .map(|i| (0.5 - 0.5 * (TAU * i as f64 / size as f64).cos()).sqrt() as f32)
                .collect(),
            reversed: (0..size).map(|i| i.reverse_bits() >> shift).collect(),
            twiddle: (0..size / 2)
                .map(|i| {
                    let (im, re) = (-TAU * i as f64 / size as f64).sin_cos();
                    Complex {
                        re: re as f32,
                        im: im as f32,
                    }
                })
                .collect(),
            work: vec![Complex::default(); size],
        }
    }

    fn transform(&mut self, inverse: bool) {
        for (i, j) in self.reversed.iter().copied().enumerate() {
            if j > i {
                self.work.swap(i, j);
            }
        }
        let mut span = 2;
        while span <= self.size {
            let half = span / 2;
            let step = self.size / span;
            for chunk in self.work.chunks_exact_mut(span) {
                let (lower, upper) = chunk.split_at_mut(half);
                for (i, (a, b)) in lower.iter_mut().zip(upper).enumerate() {
                    let mut w = self.twiddle[i * step];
                    if inverse {
                        w.im = -w.im;
                    }
                    let odd = w.multiply(*b);
                    *b = Complex {
                        re: a.re - odd.re,
                        im: a.im - odd.im,
                    };
                    *a = Complex {
                        re: a.re + odd.re,
                        im: a.im + odd.im,
                    };
                }
            }
            span *= 2;
        }
    }

    pub(super) fn forward(&mut self, mut input: impl FnMut(usize) -> f32, bins: &mut [Complex]) {
        for (i, value) in self.work.iter_mut().enumerate() {
            *value = Complex {
                re: input(i) * self.window[i],
                im: 0.0,
            };
        }
        self.transform(false);
        bins.copy_from_slice(&self.work[..=self.size / 2]);
    }

    pub(super) fn inverse(&mut self, bins: &[Complex], time: &mut [f32]) {
        let half = self.size / 2;
        self.work[..=half].copy_from_slice(bins);
        for (i, value) in bins[1..half].iter().enumerate() {
            self.work[self.size - 1 - i] = Complex {
                re: value.re,
                im: -value.im,
            };
        }
        self.transform(true);
        for ((time, value), window) in time.iter_mut().zip(&self.work).zip(&self.window) {
            *time = value.re * window;
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Phase {
    analysis: f64,
    synthesis: f64,
}

pub(super) struct Pitch {
    pub(super) bins: [Vec<Complex>; 2],
    phases: [Vec<Phase>; 2],
    first: bool,
}

impl Pitch {
    pub(super) fn new(size: usize) -> Self {
        Self {
            bins: std::array::from_fn(|_| vec![Complex::default(); size / 2 + 1]),
            phases: std::array::from_fn(|_| vec![Phase::default(); size / 2]),
            first: true,
        }
    }

    pub(super) fn reset(&mut self) {
        self.first = true;
    }

    pub(super) fn analyze(
        &mut self,
        fft: &mut Fft,
        input: impl Fn(usize) -> Frame,
        ratio: f64,
        onset: bool,
        pre: bool,
    ) {
        let half = fft.size / 2;
        for c in 0..2 {
            let bins = &mut self.bins[c];
            fft.forward(|i| input(i)[c], bins);
            bins[half] = Complex::default();
            if pre {
                bins[0] = Complex::default();
            }
            for (k, (bin, state)) in bins.iter_mut().zip(&mut self.phases[c]).enumerate().skip(1) {
                let phase = f64::from(bin.im.atan2(bin.re));
                if self.first || onset {
                    state.synthesis = phase;
                } else {
                    let advance = (TAU / 4.0) * k as f64;
                    let delta = wrap(phase - state.analysis - advance);
                    state.synthesis = wrap(state.synthesis + ratio * (advance + delta));
                }
                state.analysis = phase;
                if pre && k as f64 * ratio >= half as f64 {
                    *bin = Complex::default();
                } else if pre || (!onset && !self.first) {
                    let (im, re) = (state.synthesis as f32).sin_cos();
                    let magnitude = bin.re.hypot(bin.im);
                    *bin = Complex {
                        re: magnitude * re,
                        im: magnitude * im,
                    };
                }
            }
        }
        self.first = false;
    }
}

fn wrap(angle: f64) -> f64 {
    (-(angle / TAU).round_ties_even()).mul_add(TAU, angle)
}

pub(super) fn cubic(samples: &[f32], index: usize, fraction: f32) -> f32 {
    let a = samples[index.saturating_sub(1)];
    let b = samples[index];
    let c = samples[(index + 1).min(samples.len() - 1)];
    let d = samples[(index + 2).min(samples.len() - 1)];
    let slope = 0.5 * (c - a);
    let curve = b - c + slope;
    let cubic = 0.5 * (d - b) + curve + b - c;
    ((cubic * fraction - (cubic + curve)) * fraction + slope) * fraction + b
}

pub(super) fn lerp(a: f32, b: f32, amount: f32) -> f32 {
    a + (b - a) * amount
}
