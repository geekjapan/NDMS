// SPDX-License-Identifier: AGPL-3.0-only
// Spectrum analysis adapted from Nota's SpectrumAnalyzer.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    f64::consts::{PI, TAU},
    mem::size_of,
    slice,
};

use crate::guarded;

const POINTS: usize = 256;
const FLOOR: f64 = -150.0;

enum Bin {
    Linear { first: usize, t: f64 },
    Band { first: usize, weights: Vec<f32> },
}

fn bins(rate: f64, size: usize) -> Vec<Bin> {
    let width = rate / size as f64;
    let edge = 2.0_f64.powf(0.125);
    let max_bin = size / 2 - 1;
    (0..POINTS)
        .map(|index| {
            let hz = 20.0 * 1000.0_f64.powf(index as f64 / (POINTS - 1) as f64);
            let first = ((hz / edge / width).ceil() as usize).clamp(1, max_bin);
            let last = ((hz * edge / width).floor() as usize).clamp(1, max_bin);
            if last < first + 2 {
                let position = (hz / width).clamp(1.0, (max_bin - 1) as f64);
                return Bin::Linear {
                    first: position as usize,
                    t: position.fract(),
                };
            }
            let double = (first..=last)
                .map(|bin| {
                    let x = (bin as f64 * width / hz).log2() / 0.125;
                    0.5 + 0.5 * (PI * x.clamp(-1.0, 1.0)).cos()
                })
                .collect::<Vec<_>>();
            let sum: f64 = double.iter().sum();
            let ideal = 0.5 * (hz * edge - hz / edge) / width;
            let correction = if sum > 1e-12 {
                (ideal / sum) as f32
            } else {
                1.0
            };
            Bin::Band {
                first,
                weights: double.into_iter().map(|w| w as f32 * correction).collect(),
            }
        })
        .collect()
}

fn fft(samples: &mut [[f32; 2]], twiddles: &[[f32; 2]]) {
    let size = samples.len();
    let shift = usize::BITS - size.trailing_zeros();
    for index in 0..size {
        let reversed = index.reverse_bits() >> shift;
        if reversed > index {
            samples.swap(index, reversed);
        }
    }
    let mut length = 2;
    while length <= size {
        for block in samples.chunks_exact_mut(length) {
            let (left, right) = block.split_at_mut(length / 2);
            for (index, (left, right)) in left.iter_mut().zip(right).enumerate() {
                let [cos, sin] = twiddles[index * (size / length)];
                let re = right[0] * cos - right[1] * sin;
                let im = right[0] * sin + right[1] * cos;
                *right = [left[0] - re, left[1] - im];
                *left = [left[0] + re, left[1] + im];
            }
        }
        length *= 2;
    }
}

fn analyze(mono: &[f32], curves: &mut [f32], sample_rate: f64, size: usize, hop: usize, dt: f64) {
    let window = (0..size)
        .map(|index| (0.5 * (1.0 - (TAU * index as f64 / size as f64).cos())) as f32)
        .collect::<Vec<_>>();
    let sum = window.iter().map(|&w| f64::from(w)).sum::<f64>();
    let single_ref = (sum * 0.5).powi(2);
    let bin_map = bins(sample_rate, size);
    let twiddles = (0..size / 2)
        .map(|index| {
            let (s, c) = (-TAU * index as f64 / size as f64).sin_cos();
            [c as f32, s as f32]
        })
        .collect::<Vec<_>>();
    let mut frame = vec![[0.0; 2]; size];
    let mut power = vec![0.0; size / 2];
    let mut last = [FLOOR as f32; POINTS];
    let rise = 1.0 - (-dt / 0.020).exp();
    let fall = (20.0 / 0.3) * dt;
    for (index, curve) in curves.chunks_exact_mut(POINTS).enumerate() {
        let start = index * hop;
        for ((slot, &input), &weight) in frame
            .iter_mut()
            .zip(&mono[start..start + size])
            .zip(&window)
        {
            *slot = [input * weight, 0.0];
        }
        fft(&mut frame, &twiddles);
        for (value, &[r, i]) in power.iter_mut().zip(&frame) {
            *value = f64::from(r * r + i * i);
        }
        let snap = index == 0 || dt <= 0.0 || dt > 1.2;
        for ((out, history), bin) in curve.iter_mut().zip(&mut last).zip(&bin_map) {
            let (energy, reference) = match bin {
                Bin::Linear { first, t } => (
                    power[*first] * (1.0 - t) + power[*first + 1] * t,
                    single_ref,
                ),
                Bin::Band { first, weights } => (
                    weights
                        .iter()
                        .zip(&power[*first..])
                        .map(|(&w, &p)| f64::from(w) * p)
                        .sum(),
                    single_ref * 1.5,
                ),
            };
            let target = if energy > reference * 1e-15 {
                (10.0 * (energy / reference).log10()).max(FLOOR)
            } else {
                FLOOR
            };
            let previous = f64::from(*history);
            *history = if snap {
                target as f32
            } else if target >= previous {
                (previous + rise * (target - previous)) as f32
            } else {
                target.max(previous - fall) as f32
            };
            *out = *history;
        }
    }
}

/// # Safety
/// Input and output buffers must be aligned, respectively readable for `n`
/// floats and writable for `max_frames * 256` floats, and must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_spectrum_analyze_offline(
    mono: *const f32,
    n: i32,
    sample_rate: f64,
    hop: i32,
    dt: f64,
    curves: *mut f32,
    max_frames: i32,
) -> i32 {
    if mono.is_null()
        || curves.is_null()
        || !mono.is_aligned()
        || !curves.is_aligned()
        || n <= 0
        || hop <= 0
        || max_frames <= 0
        || sample_rate <= 0.0
        || !sample_rate.is_finite()
        || !dt.is_finite()
    {
        return 0;
    }
    let size = if sample_rate > 50_000.0 {
        16_384
    } else {
        8_192
    };
    let n = n as usize;
    if n < size || n > isize::MAX as usize / size_of::<f32>() {
        return 0;
    }
    let frames = (1 + (n - size) / hop as usize).min(max_frames as usize);
    let Some(out) = frames
        .checked_mul(POINTS)
        .filter(|count| *count <= isize::MAX as usize / size_of::<f32>())
    else {
        return 0;
    };
    guarded(0, || {
        let mono = unsafe { slice::from_raw_parts(mono, n) };
        let curves = unsafe { slice::from_raw_parts_mut(curves, out) };
        analyze(mono, curves, sample_rate, size, hop as usize, dt);
        frames as i32
    })
}
