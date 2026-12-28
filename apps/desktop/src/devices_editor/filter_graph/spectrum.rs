// SPDX-License-Identifier: AGPL-3.0-only
// Instrument output spectrum follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::f32::consts::TAU;

use super::response::Filter;

pub(in crate::devices_editor) const SPECTRUM_SAMPLES: usize = 2048;
const BANDS: usize = 128;

pub(super) fn bands(rate: f64, samples: &[f32], filter: &Filter) -> Option<[f32; BANDS]> {
    spectrum_bands(rate, samples, |x| filter.hz(x))
}

pub(in crate::devices_editor) fn spectrum_bands(
    rate: f64,
    samples: &[f32],
    hz: impl Fn(f64) -> f64,
) -> Option<[f32; BANDS]> {
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let samples = samples.last_chunk::<SPECTRUM_SAMPLES>()?;
    if !samples.iter().all(|sample| sample.is_finite())
        || !samples.iter().any(|sample| sample.abs() > 1e-5)
    {
        return None;
    }

    let mut bins = [[0.0; 2]; SPECTRUM_SAMPLES];
    for (i, &sample) in samples.iter().enumerate() {
        let index = i.reverse_bits() >> (usize::BITS - SPECTRUM_SAMPLES.trailing_zeros());
        let window = 0.5 - 0.5 * (TAU * i as f32 / (SPECTRUM_SAMPLES - 1) as f32).cos();
        bins[index][0] = sample * window;
    }
    let mut size = 2;
    while size <= SPECTRUM_SAMPLES {
        let half = size / 2;
        for i in 0..half {
            let (sin, cos) = (-TAU * i as f32 / size as f32).sin_cos();
            for chunk in bins.chunks_exact_mut(size) {
                let [re, im] = chunk[i + half];
                let rotated = [re * cos - im * sin, re * sin + im * cos];
                let [re, im] = chunk[i];
                chunk[i] = [re + rotated[0], im + rotated[1]];
                chunk[i + half] = [re - rotated[0], im - rotated[1]];
            }
        }
        size *= 2;
    }

    Some(std::array::from_fn(|band| {
        let index_at = |edge| hz(edge as f64 / BANDS as f64) * SPECTRUM_SAMPLES as f64 / rate;
        let from = (index_at(band).floor() as usize).max(1);
        let to = (index_at(band + 1).ceil() as usize).min(SPECTRUM_SAMPLES / 2 - 1);
        let peak = if from <= to {
            bins[from..=to]
                .iter()
                .map(|&[re, im]| re.hypot(im))
                .fold(0.0, f32::max)
        } else {
            0.0
        };
        let magnitude = peak * (4.0 / (SPECTRUM_SAMPLES - 1) as f32);
        20.0 * magnitude.max(1e-6).log10()
    }))
}
