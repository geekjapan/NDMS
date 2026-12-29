// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota AudioPitch and MainWindow.Convert at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod harmony;

pub use harmony::detect_harmony;
use ndms_media::Audio;

use crate::{AnalysisError, Job, Note, Stage, dsp, zeros};

fn mono_audio(audio: &Audio, job: &mut Job<'_>) -> Result<Vec<f32>, AnalysisError> {
    dsp::validate_audio(audio, job.cancellation)?;
    let len = audio.frames.len();
    let mut mono = Vec::new();
    mono.try_reserve_exact(len)
        .map_err(|_| AnalysisError::TooLarge)?;
    job.report(Stage::PrepareAudio, 0, len)?;
    for chunk in audio.frames.chunks(8192) {
        mono.extend(chunk.iter().copied().map(dsp::mono));
        job.report(Stage::PrepareAudio, mono.len(), len)?;
    }
    Ok(mono)
}

/// Monophonic YIN tracking for clean, pitched clips. Positions refer to the
/// source samples. Beat mapping and any minimum MIDI gate belong to the caller.
pub fn detect_melody(audio: &Audio, job: &mut Job<'_>) -> Result<Vec<Note>, AnalysisError> {
    let mono = mono_audio(audio, job)?;
    let rate = audio.sample_rate as usize;
    let hop = (rate / 100).max(1);
    let window = rate / 65;
    let min_lag = (rate / 1100).max(2);
    if window < 4 || window <= min_lag + 1 || mono.len() < 2 * window + hop {
        return Ok(Vec::new());
    }
    let count = (mono.len() - 2 * window) / hop + 1;
    let mut pitches = zeros::<i16>(count)?;
    let mut levels = zeros::<f32>(count)?;
    let mut differences = zeros::<f64>(window)?;
    job.report(Stage::Inference, 0, count)?;
    for frame in 0..count {
        job.cancellation.check()?;
        let start = frame * hop;
        let samples = &mono[start..start + 2 * window];
        let energy = samples[..window]
            .iter()
            .map(|&s| f64::from(s).powi(2))
            .sum::<f64>();
        let rms = (energy / window as f64).sqrt() as f32;
        levels[frame] = rms;
        pitches[frame] = if rms < 0.008 {
            -1
        } else if let Some(lag) = yin_period(samples, min_lag, &mut differences) {
            let hz = rate as f64 / lag;
            (69.0 + 12.0 * (hz / 440.0).log2()).round_ties_even() as i16
        } else {
            -1
        };
        if (frame + 1).is_multiple_of(count.div_ceil(100)) || frame + 1 == count {
            job.report(Stage::Inference, frame + 1, count)?;
        }
    }

    let min_frames = ((0.06 * rate as f64 / hop as f64) as usize).max(1);
    let mut notes = Vec::new();
    let mut first = 0;
    let mut pitch = -1;
    job.report(Stage::Decode, 0, count)?;
    for frame in 0..=count {
        if frame.is_multiple_of(8192) {
            job.cancellation.check()?;
        }
        // End with an unvoiced frame to flush a held final note.
        let next = if frame == count {
            -1
        } else {
            median(&pitches, frame)
        };
        if pitch == next {
            continue;
        }
        if (12..=108).contains(&pitch) && frame - first >= min_frames {
            let peak = levels[first..frame].iter().copied().fold(0.0, f32::max);
            notes.try_reserve(1).map_err(|_| AnalysisError::TooLarge)?;
            notes.push(Note {
                midi: pitch as u8,
                start_seconds: (first * hop) as f64 / rate as f64,
                end_seconds: (frame * hop) as f64 / rate as f64,
                amplitude: (0.25 + peak * 4.0).clamp(0.25, 1.0),
            });
        }
        pitch = next;
        first = frame;
    }
    job.report(Stage::Decode, count, count)?;
    Ok(notes)
}

// Use the upper median at truncated edges, including unvoiced frames.
fn median(pitches: &[i16], i: usize) -> i16 {
    let frame = &pitches[i.saturating_sub(2)..(i + 3).min(pitches.len())];
    let mut scratch = [0; 5];
    let window = &mut scratch[..frame.len()];
    window.copy_from_slice(frame);
    window.sort_unstable();
    window[frame.len() / 2]
}

// Cumulative mean normalized difference. The first valley below 0.15
// determines the result once its right neighbor is known.
fn yin_period(samples: &[f32], min_lag: usize, dn: &mut [f64]) -> Option<f64> {
    let window = dn.len();
    let reference = &samples[..window];
    let mut running = 0.0;
    let mut best = min_lag;
    dn[0] = 1.0;
    for lag in 1..window {
        let mut sum = 0.0;
        for (&a, &b) in reference.iter().zip(&samples[lag..lag + window]) {
            let diff = f64::from(a - b);
            sum += diff * diff;
        }
        running += sum;
        dn[lag] = if running > 1e-12 {
            sum * lag as f64 / running
        } else {
            1.0
        };
        if lag > min_lag && dn[lag - 1] < 0.15 && dn[lag] >= dn[lag - 1] {
            best = lag - 1;
            break;
        }
        if lag > min_lag && dn[lag] < dn[best] {
            best = lag;
        }
    }
    if dn[best] > 0.6 {
        return None;
    }
    let mut period = best as f64;
    if best + 1 < window {
        let left = dn[best - 1];
        let right = dn[best + 1];
        let denominator = 2.0 * (2.0 * dn[best] - right - left);
        if denominator.abs() > 1e-12 {
            period += (right - left) / denominator;
        }
    }
    (period > 0.0).then_some(period)
}
