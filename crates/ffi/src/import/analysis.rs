// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota TempoDetect.cpp and SampleAnalysis.cpp, Copyright (c) 2026 Nota DAW Team and contributors.

use std::f64::consts::TAU;

use ndms_analysis::{Cancellation, Job, timbre};
use ndms_import::AudioMetadata;
use ndms_media::Audio;

use super::{NotaSampleAnalysis, mix};

fn novelty(frames: &[[f32; 2]], rate: u32) -> Option<(usize, Vec<f64>)> {
    let hop = (f64::from(rate) * 0.01).round().max(1.0) as usize;
    if rate == 0 || frames.len() / hop < 64 {
        return None;
    }
    let mut previous = 0.0;
    let values = frames
        .chunks_exact(hop)
        .enumerate()
        .map(|(index, block)| {
            let energy = (block
                .iter()
                .map(|&[l, r]| ((f64::from(l) + f64::from(r)) * 0.5).powi(2))
                .sum::<f64>()
                / hop as f64)
                .ln_1p();
            let entry = if index == 0 {
                0.0
            } else {
                (energy - previous).max(0.0)
            };
            previous = energy;
            entry
        })
        .collect();
    Some((hop, values))
}

pub(crate) fn detect_tempo(frames: &[[f32; 2]], rate: u32) -> f64 {
    detect_warp(frames, rate, false).0
}

/// Detect tempo and optionally collect the native Beats-mode onset frame offsets.
pub(crate) fn detect_warp(frames: &[[f32; 2]], rate: u32, beats_mode: bool) -> (f64, Vec<usize>) {
    let Some((hop, mut novelty)) = novelty(frames, rate) else {
        return (0.0, Vec::new());
    };
    let len = novelty.len();
    let max = novelty.iter().copied().fold(0.0f64, f64::max);
    let mean = novelty.iter().sum::<f64>() / len as f64;
    if max <= 1e-9 || max < 5.0 * (mean + 1e-12) {
        return (0.0, Vec::new());
    }
    let transients = if beats_mode {
        let variance = novelty
            .iter()
            .map(|value| (value - mean).powi(2))
            .sum::<f64>()
            / len as f64;
        let threshold = mean + 0.8 * variance.sqrt();
        let gap = (0.05 * f64::from(rate) / hop as f64).round().max(1.0) as usize;
        let mut after = 0;
        novelty
            .windows(3)
            .enumerate()
            .filter_map(|(prior, values)| {
                let index = prior + 1;
                if index < after
                    || threshold <= 1e-9
                    || values[1] <= threshold
                    || values[1] < values[0]
                    || values[1] <= values[2]
                {
                    return None;
                }
                after = index + gap + 1;
                Some(index * hop)
            })
            .take(256)
            .collect()
    } else {
        Vec::new()
    };
    for sample in &mut novelty {
        *sample -= mean;
    }
    let correlation = |lag: usize| {
        if lag == 0 || lag >= len {
            return 0.0;
        }
        novelty[lag..]
            .iter()
            .zip(&novelty)
            .map(|(a, b)| a * b)
            .sum::<f64>()
            / (len - lag) as f64
    };
    let mut best = (0.0, 0.0);
    for half_bpm in 140..=360 {
        let bpm = f64::from(half_bpm) * 0.5;
        let lag = 60.0 / bpm / (hop as f64 / f64::from(rate));
        if lag < 2.0 || lag >= len as f64 {
            continue;
        }
        let frac = lag.fract();
        let lag = lag as usize;
        let score = (correlation(lag) * (1.0 - frac) + correlation(lag + 1) * frac)
            * (-0.5 * ((bpm / 120.0).log2() / 0.9).powi(2)).exp();
        if score > best.0 {
            best = (score, bpm);
        }
    }
    (best.1, transients)
}

pub(super) fn analyze(
    frames: &[[f32; 2]],
    metadata: AudioMetadata,
    total: usize,
) -> Option<NotaSampleAnalysis> {
    if frames.is_empty() {
        return None;
    }
    let audio = Audio {
        sample_rate: metadata.sample_rate,
        frames: frames.to_vec(),
    };
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let timbre = *timbre(&audio, &mut job).ok()?.values();
    let samples: Vec<_> = frames.iter().copied().map(mix).collect();
    let energy = |samples: &[f32]| {
        (samples.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    };
    let rms = energy(&samples);
    let peak = f64::from(samples.iter().map(|s| s.abs()).fold(0.0, f32::max));
    let tail = (samples.len() / 10).max(1);
    let (key_tonic, key_mode, key_confidence) = key(&samples, metadata.sample_rate);
    let sample_rate = f64::from(metadata.sample_rate);
    Some(NotaSampleAnalysis {
        duration_sec: total as f64 / sample_rate,
        sample_rate,
        bpm: detect_tempo(frames, metadata.sample_rate),
        channels: i32::from(metadata.channels),
        key_tonic,
        key_mode,
        key_confidence,
        tail_ratio: if rms > 1e-9 {
            (energy(&samples[samples.len() - tail..]) / rms).min(4.0) as f32
        } else {
            0.0
        },
        peak_db: (20.0 * (peak + 1e-6).log10()) as f32,
        rms_db: (20.0 * (rms + 1e-6).log10()) as f32,
        timbre,
    })
}

fn key(samples: &[f32], rate: u32) -> (i32, i32, f32) {
    const MAJOR: [f64; 12] = [
        6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
    ];
    const MINOR: [f64; 12] = [
        6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
    ];
    let n: usize = if rate > 32000 { 16384 } else { 8192 };
    let bins = n / 2;
    let hz_per_bin = f64::from(rate) / n as f64;
    let low = ((50.0 / hz_per_bin).ceil() as usize).max(2);
    let high = ((2500.0 / hz_per_bin).floor() as usize).min(bins - 2);
    if high <= low + 2 {
        return (-1, -1, 0.0);
    }
    let window: Vec<_> = (0..n)
        .map(|i| 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos())
        .collect();
    let mut values = vec![[0.0; 2]; n];
    let mut magnitude = vec![0.0f64; bins];
    let mut prefix = vec![0.0f64; bins + 1];
    let mut chroma = [0.0f64; 12];
    let mut band = 0.0;
    let mut partials = 0.0;
    for start in (0..samples.len()).step_by(bins) {
        if start != 0 && start + n / 4 >= samples.len() {
            break;
        }
        for (index, value) in values.iter_mut().enumerate() {
            *value = [
                samples
                    .get(start + index)
                    .map_or(0.0, |&sample| f64::from(sample) * window[index]),
                0.0,
            ];
        }
        fft(&mut values);
        for (bin, mag) in magnitude.iter_mut().enumerate() {
            *mag = values[bin][0].hypot(values[bin][1]);
            prefix[bin + 1] = prefix[bin] + *mag;
        }
        for bin in low..=high {
            let mag = magnitude[bin];
            band += mag;
            if mag <= magnitude[bin - 1] || mag < magnitude[bin + 1] {
                continue;
            }
            let a = bin.saturating_sub(16);
            let b = (bin + 16).min(bins - 1);
            let local = (prefix[b + 1] - prefix[a]) / (b - a + 1) as f64;
            if mag < 4.0 * local || mag <= 1e-9 {
                continue;
            }
            let [a, b, c] = [magnitude[bin - 1], mag, magnitude[bin + 1]].map(|x| (x + 1e-12).ln());
            let den = a - 2.0 * b + c;
            let shift = if den.abs() > 1e-12 {
                (0.5 * (a - c) / den).clamp(-0.5, 0.5)
            } else {
                0.0
            };
            let midi = 69.0 + 12.0 * (((bin as f64 + shift) * hz_per_bin) / 440.0).log2();
            chroma[(midi.round() as i32).rem_euclid(12) as usize] += mag;
            partials += mag;
        }
        if start + n >= samples.len() {
            break;
        }
    }
    let mean = chroma.iter().sum::<f64>() / 12.0;
    if band <= 1e-9
        || partials / band < 0.04
        || mean <= 0.0
        || chroma.iter().copied().fold(0.0, f64::max) / mean < 1.5
    {
        return (-1, -1, 0.0);
    }
    let mut best = (0.0, -1, -1);
    for tonic in 0..12 {
        let [major, minor] = [MAJOR, MINOR].map(|profile| {
            let rotated: [f64; 12] = std::array::from_fn(|i| profile[(i + 12 - tonic) % 12]);
            pearson(chroma, rotated)
        });
        let score = major.max(minor);
        if score > best.0 {
            best = (
                score,
                tonic as i32,
                if (major - minor).abs() < 0.04 {
                    -1
                } else {
                    i32::from(minor > major)
                },
            );
        }
    }
    if best.0 < 0.5 {
        (-1, -1, 0.0)
    } else {
        (best.1, best.2, best.0.min(1.0) as f32)
    }
}

fn pearson(mut a: [f64; 12], mut b: [f64; 12]) -> f64 {
    for data in [&mut a, &mut b] {
        let mean = data.iter().sum::<f64>() / 12.0;
        for value in data {
            *value -= mean;
        }
    }
    let variance =
        (a.iter().map(|x| x * x).sum::<f64>() * b.iter().map(|x| x * x).sum::<f64>()).sqrt();
    if variance <= 0.0 {
        0.0
    } else {
        a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>() / variance
    }
}

fn fft(signal: &mut [[f64; 2]]) {
    let n = signal.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            signal.swap(i, j);
        }
    }
    let mut span = 2;
    while span <= n {
        let (sine, cosine) = (-TAU / span as f64).sin_cos();
        for block in signal.chunks_exact_mut(span) {
            let (first, second) = block.split_at_mut(span / 2);
            let (mut real, mut imaginary) = (1.0, 0.0);
            for (a, b) in first.iter_mut().zip(second) {
                let product = [
                    real * b[0] - imaginary * b[1],
                    real * b[1] + imaginary * b[0],
                ];
                *b = [a[0] - product[0], a[1] - product[1]];
                *a = [a[0] + product[0], a[1] + product[1]];
                (real, imaginary) = (
                    real * cosine - imaginary * sine,
                    real * sine + imaginary * cosine,
                );
            }
        }
        span *= 2;
    }
}
