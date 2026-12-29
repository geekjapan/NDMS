// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota AudioOnsets at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::{AnalysisError, Cancellation};

/// Sample offsets of local peaks in log-energy flux. Drum conversion, slicing
/// and harmony use the same 20 ms windows and 50 ms refractory period.
pub fn detect_onsets(
    mono: &[f32],
    rate: usize,
    cancel: &Cancellation,
) -> Result<Vec<usize>, AnalysisError> {
    cancel.check()?;
    if rate == 0 {
        return Err(AnalysisError::Audio("sample rate must be positive"));
    }
    for chunk in mono.chunks(8192) {
        cancel.check()?;
        if chunk.iter().any(|sample| !sample.is_finite()) {
            return Err(AnalysisError::Audio("samples must be finite"));
        }
    }
    let hop = (rate / 200).max(1);
    let window = (rate / 50).max(hop);
    let frames = mono.len().saturating_sub(window) / hop;
    if frames <= 2 {
        return Ok(if mono.iter().any(|sample| *sample != 0.0) {
            vec![0]
        } else {
            Vec::new()
        });
    }

    let mut flux = Vec::new();
    flux.try_reserve_exact(frames)
        .map_err(|_| AnalysisError::TooLarge)?;
    let mut previous = 0.0;
    for i in 0..frames {
        cancel.check()?;
        let energy: f64 = mono[i * hop..i * hop + window]
            .iter()
            .map(|&sample| f64::from(sample).powi(2))
            .sum();
        let envelope = (1e-9 + energy / window as f64).ln();
        flux.push(if i == 0 {
            0.0
        } else {
            (envelope - previous).max(0.0)
        });
        previous = envelope;
    }

    let gap = (rate / 20 / hop).max(1);
    let mean_radius = ((0.120 * rate as f64 / hop as f64) as usize).max(3);
    let mut onsets = Vec::new();
    let mut next = 1;
    for i in 1..frames - 1 {
        if i.is_multiple_of(8192) {
            cancel.check()?;
        }
        if i < next || flux[i] < flux[i - 1] || flux[i] <= flux[i + 1] {
            continue;
        }
        let nearby = &flux[i.saturating_sub(mean_radius)..=(i + mean_radius).min(frames - 1)];
        let mean = nearby.iter().sum::<f64>() / nearby.len() as f64;
        if flux[i] > mean + 0.20 {
            onsets.try_reserve(1).map_err(|_| AnalysisError::TooLarge)?;
            onsets.push(i * hop);
            next = i + gap;
        }
    }
    cancel.check()?;
    Ok(onsets)
}
