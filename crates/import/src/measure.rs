// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SampleAnalysis.cpp, Copyright (c) 2026 Nota DAW Team and contributors.

use crate::{
    ImportError, SampleFacts,
    codec::{AudioBlocks, open_file},
    tempo::TempoDetector,
};
use ndms_media::Audio;
use std::f64::consts::TAU;
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct SampleSummary {
    pub duration: f64,
    pub bpm: f64,
    pub key: (i32, i32, f32),
    pub tail_ratio: f32,
}

impl SampleSummary {
    pub fn classify(self, path: &Path) -> SampleFacts {
        SampleFacts::classify(path, self.duration, self.bpm, self.tail_ratio, self.key)
    }
}

pub(crate) struct SampleProbe {
    rate: u32,
    tempo: TempoDetector,
    mono: Vec<f32>,
}

impl SampleProbe {
    pub(crate) fn new(rate: u32) -> Self {
        Self {
            rate,
            tempo: TempoDetector::new(rate),
            mono: Vec::new(),
        }
    }

    pub(crate) fn push(&mut self, block: &Audio) -> Result<(), ImportError> {
        self.tempo.push(&block.frames);
        let take = block
            .frames
            .len()
            .min(sample_analysis_frames(self.rate) - self.mono.len());
        self.mono
            .try_reserve(take)
            .map_err(|_| ImportError::TooLarge)?;
        self.mono
            .extend(block.frames[..take].iter().map(|[l, r]| l * 0.5 + r * 0.5));
        Ok(())
    }

    pub(crate) fn finish(self, frames: u64) -> Result<SampleSummary, ImportError> {
        let measured = measure_sample(&self.mono, self.rate)
            .ok_or(ImportError::InvalidAudio("missing audio samples"))?;
        Ok(SampleSummary {
            duration: frames as f64 / f64::from(self.rate),
            bpm: self.tempo.finish(false).0,
            key: measured.key,
            tail_ratio: measured.tail_ratio,
        })
    }
}

/// Stream the same analysis as a staged import and retain only the timbre window.
/// The decoded length also covers compressed files without a frame count.
pub fn inspect_sample(
    path: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<(SampleSummary, Audio), ImportError> {
    let blocks = AudioBlocks::open_import(open_file(path)?)?;
    let rate = blocks.metadata().sample_rate;
    let mut probe = SampleProbe::new(rate);
    let limit = (rate as usize)
        .saturating_mul(10)
        .min(sample_analysis_frames(rate));
    let mut audio = Audio {
        sample_rate: rate,
        frames: Vec::new(),
    };
    let frames = blocks.read_measured(|_, block| {
        if cancelled() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        let take = block.frames.len().min(limit - audio.frames.len());
        audio
            .frames
            .try_reserve(take)
            .map_err(|_| ImportError::TooLarge)?;
        audio.frames.extend_from_slice(&block.frames[..take]);
        probe.push(block)
    })?;
    Ok((probe.finish(frames)?, audio))
}

#[derive(Debug, Clone, Copy)]
pub struct SampleMeasurements {
    /// Tonic, mode and confidence. A negative tonic means no reliable pitch.
    pub key: (i32, i32, f32),
    pub tail_ratio: f32,
    pub peak_db: f32,
    pub rms_db: f32,
}

/// The Files browser analyzes the first minute of a sample, with a hard cap for untrusted rates.
pub fn sample_analysis_frames(rate: u32) -> usize {
    (rate as usize).saturating_mul(60).min(32 * 1024 * 1024)
}

pub fn measure_sample(samples: &[f32], rate: u32) -> Option<SampleMeasurements> {
    if samples.is_empty() || rate == 0 {
        return None;
    }
    let energy = |samples: &[f32]| {
        (samples.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    };
    let rms = energy(samples);
    let peak = f64::from(samples.iter().map(|s| s.abs()).fold(0.0, f32::max));
    let tail = (samples.len() / 10).max(1);
    Some(SampleMeasurements {
        key: key(samples, rate),
        tail_ratio: if rms > 1e-9 {
            (energy(&samples[samples.len() - tail..]) / rms).min(4.0) as f32
        } else {
            0.0
        },
        peak_db: (20.0 * (peak + 1e-6).log10()) as f32,
        rms_db: (20.0 * (rms + 1e-6).log10()) as f32,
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
