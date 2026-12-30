// SPDX-License-Identifier: AGPL-3.0-only
// Based on DeviceTools.Eq3Read, Eq8Read and AnalyzerBands at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::text::Reader;
use serde_json::{Value, json};

const HEADER: usize = 16;
const POINTS: usize = 256;

fn tenth(value: f64) -> f64 {
    (value * 10.).round_ties_even() / 10.
}

fn spectrum(points: &[f32]) -> Value {
    let bands = (0..24).map(|k: usize| {
        let first = (k * (POINTS - 1)).div_ceil(24);
        let last = (k + 1) * (POINTS - 1) / 24;
        let db = points[first..=last].iter().copied().fold(-120., f32::max);
        let hz = 20. * 1000_f64.powf((k as f64 + 0.5) / 24.);
        json!({"hz":hz.round_ties_even(), "db":tenth(f64::from(db))})
    });
    Value::Array(bands.collect())
}

/// Levels read -120 while the EQ hears nothing.
pub(super) fn read(values: &mut Value, kind: i32, reader: &Reader) {
    let (length, valid, rate) = match kind {
        16 => (HEADER + POINTS, 7, 5),
        0 => (HEADER + 3 * POINTS, 5, 3),
        _ => return,
    };
    let mut scope = [0.; HEADER + 3 * POINTS];
    let count = reader.scope(&mut scope[..length]);
    if count < HEADER {
        return;
    }
    let value = |index: usize| f64::from(scope[index]);
    values["inputPeakDb"] = json!(tenth(value(0)));
    values["outputPeakDb"] = json!(tenth(value(1)));
    values["sampleRate"] = json!(if reader.plays() { value(rate) } else { 0. });
    if kind == 16 {
        for band in 0..3 {
            let gain = 20. * value(11 + band).max(1e-6).log10();
            values["bands"][band]["gainNowDb"] = json!(tenth(gain));
            values["bands"][band]["levelDb"] = json!(tenth(value(2 + band)));
        }
    } else {
        values["autoGainNowDb"] = json!(tenth(value(2)));
        values["latencySamples"] = json!(value(6).round_ties_even() as i32);
    }
    if count == length && scope[valid] > 0.5 {
        values["spectrumValid"] = json!(true);
        let first = spectrum(&scope[HEADER..HEADER + POINTS]);
        if kind == 16 {
            values["spectrum"] = first;
        } else {
            values["inputSpectrum"] = first;
            values["outputSpectrum"] = spectrum(&scope[HEADER + POINTS..HEADER + 2 * POINTS]);
        }
    }
}
