// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SampleAnalysis and SampleLibraryIndex at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_media::Audio;

use crate::{AnalysisError, Job, Stage, dsp};

const BANDS: usize = 12;
const DIMS: usize = 16;
const FFT: usize = 2048;
const LIMIT: usize = 10;
const WEIGHTS: [f64; DIMS] = [
    1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 2.5, 2.0, 2.0, 1.5,
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timbre([f32; DIMS]);

impl Timbre {
    pub fn from_values(values: [f32; DIMS]) -> Result<Self, AnalysisError> {
        if values.iter().all(|value| value.is_finite()) {
            Ok(Self(values))
        } else {
            Err(AnalysisError::Audio("timbre values must be finite"))
        }
    }

    pub const fn values(&self) -> &[f32; DIMS] {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleKind {
    Unknown,
    Loop,
    OneShot,
}

#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
    pub id: &'a str,
    pub kind: SampleKind,
    pub timbre: Timbre,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match<'a> {
    pub id: &'a str,
    pub distance: f64,
}

pub fn timbre(audio: &Audio, job: &mut Job<'_>) -> Result<Timbre, AnalysisError> {
    dsp::validate_audio(audio, job.cancellation)?;
    if audio.frames.is_empty() {
        job.report(Stage::Similarity, 0, 0)?;
        return Ok(Timbre([0.0; DIMS]));
    }
    let rate = f64::from(audio.sample_rate);
    let len = audio
        .frames
        .len()
        .min((audio.sample_rate as usize).saturating_mul(LIMIT));
    let bins = FFT / 2;
    let hz_per_bin = rate / FFT as f64;
    let ratio = (16000.0_f64 / 40.0).powf(1.0 / BANDS as f64).ln();
    let band_of: [Option<usize>; FFT / 2] = std::array::from_fn(|bin| {
        let hz = bin as f64 * hz_per_bin;
        (40.0..16_000.0)
            .contains(&hz)
            .then(|| (((hz / 40.0).ln() / ratio) as usize).min(BANDS - 1))
    });
    let fft = dsp::Fft::new(FFT);
    let window: [f32; FFT] = std::array::from_fn(|i| dsp::hann(i, FFT) as f32);
    let mut spectrum = [[0.0; 2]; FFT];
    let mut band_power = [0.0; BANDS];
    let mut total = 0.0;
    let mut centroid = 0.0;
    let mut flat_power = 0.0;
    let mut flat_energy = 0.0;
    let limit = len.max(1);
    job.report(Stage::Similarity, 0, limit)?;
    for start in (0..limit).step_by(FFT / 2) {
        if start != 0 && start + FFT / 4 >= len {
            break;
        }
        if start % (FFT * 8) == 0 && start != 0 {
            job.report(Stage::Similarity, start, limit)?;
        }
        for (i, (bin, &window)) in spectrum.iter_mut().zip(&window).enumerate() {
            let at = start + i;
            let sample = if at < len {
                dsp::mono(audio.frames[at])
            } else {
                0.0
            };
            *bin = [f64::from(sample * window), 0.0];
        }
        fft.transform(&mut spectrum, false);
        let mut frame = 0.0;
        let mut log = 0.0;
        let mut count = 0;
        for (k, (&band, &[re, im])) in band_of.iter().zip(&spectrum[..bins]).enumerate().skip(1) {
            if let Some(band) = band {
                let power = re * re + im * im;
                band_power[band] += power;
                frame += power;
                centroid += power * k as f64 * hz_per_bin;
                log += (power + 1.0e-20).ln();
                count += 1;
            }
        }
        total += frame;
        if count > 0 && frame > 1.0e-12 {
            let count = f64::from(count);
            flat_power += (log / count).exp() * count;
            flat_energy += frame;
        }
        if start + FFT >= len {
            break;
        }
    }
    let envelope_hop = ((rate * 0.01) as usize).max(1);
    let rms = |frames: &[[f32; 2]]| {
        (frames
            .iter()
            .copied()
            .map(|frame| f64::from(dsp::mono(frame)).powi(2))
            .sum::<f64>()
            / frames.len() as f64)
            .sqrt()
    };
    let mut peak = 0.0_f64;
    let mut peak_index = 0;
    for (i, chunk) in audio.frames.chunks(envelope_hop).enumerate() {
        if i % 64 == 0 {
            job.cancellation.check()?;
        }
        let value = rms(chunk);
        if value > peak {
            peak = value;
            peak_index = i;
        }
    }
    let mut attack = 0;
    for (i, chunk) in audio
        .frames
        .chunks(envelope_hop)
        .take(peak_index + 1)
        .enumerate()
    {
        if i % 64 == 0 {
            job.cancellation.check()?;
        }
        if rms(chunk) >= 0.9 * peak {
            attack = i;
            break;
        }
    }
    let mut values = [0.0; DIMS];
    for (value, power) in values.iter_mut().zip(band_power) {
        *value = if total > 0.0 {
            (10.0 * (power / total + 1.0e-9).log10() / 30.0) as f32
        } else {
            -3.0
        };
    }
    values[12] = if total > 0.0 {
        ((centroid / total).max(20.0) / 1000.0).log2() as f32
    } else {
        0.0
    };
    values[13] = if flat_energy > 0.0 {
        (flat_power / flat_energy) as f32
    } else {
        1.0
    };
    values[14] = (attack as f64 * 0.01 + 0.001).log10() as f32;
    values[15] = (audio.frames.len() as f64 / rate + 0.05).log2() as f32;
    job.report(Stage::Similarity, limit, limit)?;
    Timbre::from_values(values)
}

pub fn rank_similar<'a>(
    anchor: Candidate<'_>,
    library: &[Candidate<'a>],
    limit: usize,
    job: &mut Job<'_>,
) -> Result<Vec<Match<'a>>, AnalysisError> {
    let count = library.len();
    job.report(Stage::Similarity, 0, count)?;
    if limit == 0 || count == 0 {
        return Ok(Vec::new());
    }
    let mut mean = [0.0; DIMS];
    let mut squares = [0.0; DIMS];
    for (i, sample) in library.iter().enumerate() {
        if i % 1024 == 0 {
            job.cancellation.check()?;
        }
        for (dimension, value) in sample.timbre.0.map(f64::from).into_iter().enumerate() {
            mean[dimension] += value;
            squares[dimension] += value * value;
        }
    }
    let size = count as f64;
    let mean = mean.map(|value| value / size);
    let std: [f32; DIMS] = std::array::from_fn(|i| {
        if count > 1 {
            (squares[i] / size - mean[i].powi(2))
                .max(0.0)
                .sqrt()
                .max(0.05) as f32
        } else {
            1.0
        }
    });
    let mean = mean.map(|value| value as f32);
    let normalize = |timbre: Timbre| {
        timbre
            .0
            .into_iter()
            .zip(mean)
            .zip(std)
            .map(|((value, mean), std)| (value - mean) / std)
    };
    let mut matches = Vec::new();
    for (position, sample) in library.iter().enumerate() {
        if position % 1024 == 0 && position != 0 {
            job.report(Stage::Similarity, position, count)?;
        }
        if sample.id == anchor.id
            || anchor.kind != SampleKind::Unknown
                && sample.kind != SampleKind::Unknown
                && anchor.kind != sample.kind
        {
            continue;
        }
        let sum = normalize(sample.timbre)
            .zip(normalize(anchor.timbre))
            .zip(WEIGHTS)
            .map(|((x, y), weight)| weight * f64::from(x - y).powi(2))
            .sum::<f64>();
        matches.push(Match {
            id: sample.id,
            distance: (sum / WEIGHTS.iter().sum::<f64>()).sqrt(),
        });
    }
    matches.sort_by(|a, b| {
        a.distance
            .total_cmp(&b.distance)
            .then_with(|| a.id.cmp(b.id))
    });
    matches.truncate(limit);
    job.report(Stage::Similarity, count, count)?;
    Ok(matches)
}
