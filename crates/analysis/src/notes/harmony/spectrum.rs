// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota AudioHarmony at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{f64::consts::TAU, ops::RangeInclusive};

use super::{Frame, LOW, PITCHES};
use crate::{
    AnalysisError, Job, Stage,
    dsp::{Fft, hann},
};

const PARTIALS: usize = 10;
const VOICES: usize = 6;

pub(super) fn measure(
    samples: &[f32],
    rate: usize,
    n: usize,
    hop: usize,
    job: &mut Job<'_>,
) -> Result<Vec<Frame>, AnalysisError> {
    let count = (samples.len() - n) / hop + 1;
    let mut fft = Spectrum::new(n);
    let step = (count / 200).max(1);
    let tuning_frames = count.div_ceil(step);
    let total = tuning_frames + count;
    job.report(Stage::Inference, 0, total)?;
    let mut tuning = Tuning::default();
    let rate = rate as f64;
    for (i, frame) in (0..count).step_by(step).enumerate() {
        let bins = fft.compute(&samples[frame * hop..]);
        tuning.add(bins, rate, n);
        job.report(Stage::Inference, i + 1, total)?;
    }
    let cents = tuning.cents();
    let grid: Vec<_> = (0..PITCHES)
        .filter_map(|pitch| Tone::new(pitch, cents, rate, n))
        .collect();
    let mut frames = Vec::new();
    frames
        .try_reserve_exact(count)
        .map_err(|_| AnalysisError::TooLarge)?;
    for i in 0..count {
        job.cancellation.check()?;
        let bins = fft.compute(&samples[i * hop..]);
        let frame = extract(bins, &grid, rate, n);
        if !frame.top.is_finite() {
            return Err(AnalysisError::Audio(
                "audio exceeds the harmony sample range",
            ));
        }
        frames.push(frame);
        if (i + 1).is_multiple_of(count.div_ceil(100)) || i + 1 == count {
            job.report(Stage::Inference, tuning_frames + i + 1, total)?;
        }
    }
    Ok(frames)
}

struct Spectrum {
    fft: Fft,
    window: Vec<f64>,
    work: Vec<[f64; 2]>,
    bins: Vec<f64>,
}

impl Spectrum {
    fn new(n: usize) -> Self {
        Self {
            fft: Fft::new(n),
            window: (0..n).map(|i| hann(i, n - 1)).collect(),
            work: vec![[0.0; 2]; n],
            bins: vec![0.0; n / 2],
        }
    }

    fn compute(&mut self, samples: &[f32]) -> &mut [f64] {
        for ((value, &w), &sample) in self.work.iter_mut().zip(&self.window).zip(samples) {
            *value = [w * f64::from(sample), 0.0];
        }
        self.fft.transform(&mut self.work, false);
        for (bin, &[re, im]) in self.bins.iter_mut().zip(&self.work) {
            *bin = (re * re + im * im).sqrt();
        }
        &mut self.bins
    }
}

// Weighted circular mean of the offsets of spectral peaks modulo one semitone.
#[derive(Default)]
struct Tuning {
    x: f64,
    y: f64,
}

impl Tuning {
    fn add(&mut self, bins: &[f64], rate: f64, n: usize) {
        let lo = ((100.0 * n as f64 / rate) as usize).max(2);
        let hi = ((4000.0 * n as f64 / rate) as usize).min(bins.len() - 2);
        if hi < lo {
            return;
        }
        let max = peak(&bins[lo..=hi]);
        if max < 1e-6 {
            return;
        }
        for i in lo..=hi {
            if bins[i] <= 0.1 * max || bins[i] < bins[i - 1] || bins[i] <= bins[i + 1] {
                continue;
            }
            let hz = interpolated_bin(bins, i) * rate / n as f64;
            let angle = TAU * (1200.0 * (hz / 440.0).log2()) / 100.0;
            let (sin, cos) = angle.sin_cos();
            self.x += bins[i] * cos;
            self.y += bins[i] * sin;
        }
    }

    fn cents(&self) -> f64 {
        self.y.atan2(self.x) / TAU * 100.0
    }
}

fn interpolated_bin(bins: &[f64], i: usize) -> f64 {
    let [a, b, c] = [bins[i - 1], bins[i], bins[i + 1]];
    let denominator = a - 2.0 * b + c;
    if denominator.abs() > 1e-12 {
        i as f64 + 0.5 * (a - c) / denominator
    } else {
        i as f64
    }
}

fn peak(values: &[f64]) -> f64 {
    values.iter().copied().fold(0.0, f64::max)
}

struct Partial {
    bins: RangeInclusive<usize>,
    expected: f64,
    weight: f64,
}

impl Partial {
    fn strength(&self, bins: &[f64]) -> Option<f64> {
        if self.expected == 0.0 {
            return Some(peak(&bins[self.bins.clone()]));
        }
        // Neighboring low notes share FFT bins. Penalize peaks whose
        // interpolated frequency lies away from the expected partial.
        let mut best = *self.bins.start();
        for i in self.bins.clone() {
            if bins[i] > bins[best] {
                best = i;
            }
        }
        if bins[best] <= 0.0 {
            return Some(0.0);
        }
        let position = interpolated_bin(bins, best);
        // A maximum on a search boundary can put the fitted peak below DC.
        // Its log-frequency is undefined, invalidating the whole candidate.
        if position < 0.0 {
            return None;
        }
        let cents = (1200.0 * (position / self.expected).log2()).abs();
        Some(bins[best] * (1.0 - cents / 50.0).max(0.0))
    }
}

struct Tone {
    pitch: usize,
    hz: f64,
    partials: Vec<Partial>,
}

impl Tone {
    fn new(pitch: usize, tuning: f64, rate: f64, n: usize) -> Option<Self> {
        let hz = 440.0 * 2.0_f64.powf(((LOW + pitch) as f64 - 69.0) / 12.0 + tuning / 1200.0);
        if !(55.0..=2000.0).contains(&hz) {
            return None;
        }
        let mut partials = Vec::with_capacity(PARTIALS);
        for h in 1..=PARTIALS {
            let frequency = hz * h as f64;
            let center = frequency * n as f64 / rate;
            let width = (center * 0.02).max(1.0);
            let lo = (center - width).floor() as usize;
            let hi = (center + width).ceil() as usize;
            if frequency > 5000.0 || lo < 1 || hi >= n / 2 - 1 {
                break;
            }
            partials.push(Partial {
                bins: lo..=hi,
                expected: if center * 0.02 < 1.0 { center } else { 0.0 },
                weight: (hz + 27.0) / (frequency + 320.0),
            });
        }
        (!partials.is_empty()).then_some(Self {
            pitch,
            hz,
            partials,
        })
    }

    fn cents_off(&self, bins: &[f64], rate: f64, n: usize) -> f32 {
        let mut amplitude = 0.0;
        let mut best = 0;
        let mut harmonic = 1;
        for (index, partial) in self.partials.iter().take(4).enumerate() {
            for i in partial.bins.clone() {
                if bins[i] > amplitude {
                    amplitude = bins[i];
                    best = i;
                    harmonic = index + 1;
                }
            }
        }
        if amplitude == 0.0 {
            return 0.0;
        }
        let hz = interpolated_bin(bins, best) * rate / n as f64 / harmonic as f64;
        (1200.0 * (hz / self.hz).log2()) as f32
    }

    fn subtract(&self, bins: &mut [f64]) {
        let mut levels = [0.0; PARTIALS];
        for (v, partial) in levels.iter_mut().zip(&self.partials) {
            *v = peak(&bins[partial.bins.clone()]);
        }
        // Limit subtraction to the local mean above the fundamental to
        // preserve shared energy for the remaining voices.
        for (h, partial) in self.partials.iter().enumerate() {
            let value = levels[h];
            if value <= 0.0 {
                continue;
            }
            let keep = if h == 0 {
                0.0
            } else {
                let next = if h + 1 < self.partials.len() {
                    levels[h + 1]
                } else {
                    value
                };
                let mean = (levels[h - 1] + value + next) / 3.0;
                1.0 - value.min(mean) / value
            };
            for i in partial.bins.clone() {
                bins[i] *= keep;
            }
        }
    }
}

fn extract(bins: &mut [f64], grid: &[Tone], rate: f64, n: usize) -> Frame {
    let mut frame = Frame {
        top: 0.0,
        level: [0.0; PITCHES],
        cents: [0.0; PITCHES],
    };
    let max = peak(&bins[1..]);
    if max < 1e-6 {
        return frame;
    }
    let mut taken = [false; PITCHES];
    let mut first = 0.0;
    let mut voices = 0;
    while voices < VOICES {
        let mut best = None;
        let mut score = 0.0;
        for tone in grid {
            if taken[tone.pitch] {
                continue;
            }
            let Some(strength) = tone
                .partials
                .iter()
                .try_fold(0.0, |sum, p| Some(sum + p.weight * p.strength(bins)?))
            else {
                continue;
            };
            if strength > score {
                score = strength;
                best = Some(tone);
            }
        }
        let Some(tone) = best else {
            break;
        };
        if score < 0.08 * first {
            break;
        }
        taken[tone.pitch] = true;
        if peak(&bins[tone.partials[0].bins.clone()]) < 0.05 * max {
            continue;
        }
        if voices == 0 {
            first = score;
        }
        frame.level[tone.pitch] = score as f32;
        frame.cents[tone.pitch] = tone.cents_off(bins, rate, n);
        tone.subtract(bins);
        voices += 1;
    }
    frame.top = first as f32;
    frame
}
