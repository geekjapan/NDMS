// SPDX-License-Identifier: AGPL-3.0-only
// Utility and Lens, adapted from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

use super::reading::{Readout, round};

const UTILITY_BANDS: usize = 32;
/// The header and six level histories come before the bands.
const UTILITY_BANDS_AT: usize = 48 + 6 * 80;
const UTILITY_BANDS_END: usize = UTILITY_BANDS_AT + 5 * UTILITY_BANDS;
pub(super) const UTILITY_SCOPE: usize = UTILITY_BANDS_END + 96;

pub(super) const UTILITY: &[Readout] = &[
    ("meter", "string", |r| {
        r.state(24, &["LUFS-S", "Peak", "RMS"])
    }),
    ("inLevel", "number", |r| r.level(16)),
    ("outLevel", "number", |r| r.level(17)),
    ("deltaDb", "number", |r| {
        let [input, output] = [16, 17].map(|slot| f64::from(r.level_db(slot)));
        json!(if input > -119. && output > -119. {
            round(output - input, 1)
        } else {
            0.
        })
    }),
    ("inLufsShort", "number", |r| r.level(5)),
    ("outLufsShort", "number", |r| r.level(6)),
    ("inPeakDb", "number", |r| r.level(9)),
    ("outPeakDb", "number", |r| r.level(10)),
    ("inRmsDb", "number", |r| r.level(7)),
    ("outRmsDb", "number", |r| r.level(8)),
    ("truePeakDb", "number", |r| r.level(11)),
    ("correlation", "number", |r| r.round(4, 2)),
    ("widthPercent", "number", |r| r.round(21, 0)),
    ("configuredWidthPercent", "number", |r| r.round(22, 0)),
    ("energyBalanceDb", "number", |r| r.round(20, 1)),
    ("autoMatchDb", "number", |r| r.round(14, 1)),
    ("limiterDb", "number", |r| r.round(15, 1)),
    ("monoHz", "number", |r| r.round(23, 0)),
    // Every fourth analysis band.
    ("bands", "object[]", |r| {
        if r.scope.len() < UTILITY_BANDS_END {
            return json!([]);
        }
        let low = if r.v(28) > 0. { r.v(28).into() } else { 30_f64 };
        let high = if f64::from(r.v(29)) > low {
            r.v(29).into()
        } else {
            16_000_f64
        };
        (1..UTILITY_BANDS)
            .step_by(4)
            .map(|band| {
                let hz = low * (high / low).powf((band as f64 + 0.5) / UTILITY_BANDS as f64);
                let row = |row: usize, digits| {
                    r.round(UTILITY_BANDS_AT + row * UTILITY_BANDS + band, digits)
                };
                json!({
                    "hz":round(hz, 0),"pan":row(0, 2),"width":row(1, 2),"correlation":row(2, 2),
                    "levelDb":row(3, 1),"setWidthPercent":row(4, 0)
                })
            })
            .collect()
    }),
    ("sampleRate", "number", |r| r.rate(3)),
];

/// The number at the start of a field such as "20 Hz".
fn number(field: &str) -> Option<f64> {
    let text = field.trim().replace('\u{2212}', "-");
    let end = text
        .find(|c: char| !c.is_ascii_digit() && !matches!(c, '-' | '+' | '.'))
        .unwrap_or(text.len());
    text[..end].parse().ok()
}

/// The lines of a tab-separated text whose first two fields are numbers.
fn rows(text: &str, row: impl Fn(f64, f64, &str) -> Option<Value>) -> Value {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let [hz, db] = [number(fields.next()?)?, number(fields.next()?)?];
            row(hz, db, fields.next().unwrap_or_default())
        })
        .collect()
}

pub(super) const LENS: &[Readout] = &[
    ("scope", "string", |r| json!(r.texts[1])),
    ("cursors", "string", |r| json!(r.texts[3])),
    ("bands", "object[]", |r| {
        rows(&r.texts[0], |hz, db, _| Some(json!({"hz":hz,"db":db})))
    }),
    ("peaks", "object[]", |r| {
        rows(&r.texts[2], |hz, db, note| {
            let note = note.split('\t').next()?.trim();
            Some(json!({"hz":hz,"db":db,"note":note}))
        })
    }),
];
