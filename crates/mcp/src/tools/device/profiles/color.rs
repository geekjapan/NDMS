// SPDX-License-Identifier: AGPL-3.0-only
// Valve, Vintage and Crush, adapted from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

use super::reading::{Reading, Readout, power_db, round};

/// Levels of the 2nd to 7th harmonic from slot `first`.
fn harmonics(r: &Reading, first: usize) -> Value {
    (first..first + 6).map(|slot| r.round(slot, 1)).collect()
}

const VALVE_HEADER: usize = 32;
const VALVE_CURVE: usize = 96;
pub(super) const VALVE_SCOPE: usize = VALVE_HEADER + 4 * VALVE_CURVE;

/// A response at eight octaves, between the points of a log curve.
fn response(r: &Reading, curve: usize) -> Value {
    let end = |slot, default: f32| if r.v(slot) > 0. { r.v(slot) } else { default };
    let [low, high] = [end(24, 30.), end(25, 16_000.)].map(f64::from);
    let last = VALVE_CURVE - 1;
    let points = r
        .scope
        .get(VALVE_HEADER..VALVE_SCOPE)
        .map(|curves| &curves[curve * VALVE_CURVE..][..VALVE_CURVE]);
    [60., 120., 250., 500., 1000., 2000., 4000., 8000.]
        .map(|hz: f64| {
            let at = ((hz / low).ln() / (high / low).ln() * last as f64).clamp(0., last as f64);
            let left = at.floor() as usize;
            let db = points.map_or(0., |points| {
                let slope = points[(left + 1).min(last)] - points[left];
                f64::from(points[left]) + f64::from(slope) * (at - left as f64)
            });
            json!({"hz":hz,"db":round(db, 1)})
        })
        .into_iter()
        .collect()
}

pub(super) const VALVE: &[Readout] = &[
    ("model", "string", |r| {
        r.state(
            17,
            &["Clean", "Boost", "Blues", "Rock", "Lead", "Heavy", "Bass"],
        )
    }),
    ("inputPeakDb", "number", |r| r.db(0)),
    ("outputPeakDb", "number", |r| r.db(1)),
    ("thdPercent", "number", |r| json!(round(r.v(4) * 100., 2))),
    ("testLevelDb", "number", |r| r.db(12)),
    ("harmonicsDb", "number[]", |r| harmonics(r, 6)),
    ("aliasingDb", "number", |r| r.round(15, 1)),
    ("oversampling", "integer", |r| {
        json!((r.v(18) as i32).max(1))
    }),
    ("drive", "number", |r| r.round(16, 2)),
    ("gateOpen", "boolean", |r| r.flag(14)),
    ("gateThresholdDb", "number", |r| r.round(23, 1)),
    ("autoCompDb", "number", |r| r.round(13, 1)),
    ("midHz", "number", |r| r.round(20, 0)),
    ("cabLossAt4kDb", "number", |r| r.round(19, 1)),
    ("micDistanceCm", "number", |r| r.round(27, 1)),
    ("toneStack", "object[]", |r| response(r, 0)),
    ("cabinet", "object[]", |r| response(r, 2)),
    ("sampleRate", "number", |r| r.rate(3)),
];

const VINTAGE_HISTORY: usize = 1024;
/// The header and the curve come before the wow and flutter history.
const VINTAGE_HEADER: usize = 32 + 48;
pub(super) const VINTAGE_SCOPE: usize = VINTAGE_HEADER + 2 * VINTAGE_HISTORY;

/// The pitch drift of the last 4 s, with 0 always inside the range.
fn drift(r: &Reading, pick: fn(f64, f64) -> f64) -> Value {
    let extreme = r
        .scope
        .get(VINTAGE_HEADER..VINTAGE_SCOPE)
        .map_or(0., |history| {
            let (wow, flutter) = history.split_at(VINTAGE_HISTORY);
            wow.iter().zip(flutter).fold(0., |extreme, (wow, flutter)| {
                pick(extreme, f64::from(wow + flutter))
            })
        });
    json!(round(extreme, 1))
}

pub(super) const VINTAGE: &[Readout] = &[
    ("character", "string", |r| {
        r.state(23, &["Vinyl", "Cassette", "Reel", "VHS", "Tube", "Analog"])
    }),
    ("inputPeakDb", "number", |r| r.db(0)),
    ("outputPeakDb", "number", |r| r.db(1)),
    ("thdPercent", "number", |r| json!(round(r.v(12) * 100., 2))),
    ("testLevelDb", "number", |r| r.db(20)),
    ("harmonicsDb", "number[]", |r| harmonics(r, 14)),
    ("asymmetry", "number", |r| r.round(21, 3)),
    ("wowCents", "number", |r| r.round(8, 1)),
    ("wowHz", "number", |r| r.round(6, 3)),
    ("flutterCents", "number", |r| r.round(9, 1)),
    ("flutterHz", "number", |r| r.round(7, 2)),
    ("pitchMinCentsLast4s", "number", |r| drift(r, f64::min)),
    ("pitchMaxCentsLast4s", "number", |r| drift(r, f64::max)),
    ("bandLimitHz", "number", |r| r.round(10, 0)),
    ("hissDbfs", "number", |r| r.round(11, 1)),
    ("autoCompDb", "number", |r| r.round(22, 1)),
    ("tapeDelayMs", "number", |r| {
        let rate = r.v(3);
        json!(if rate > 0. {
            round(r.v(5) / rate * 1000., 2)
        } else {
            0.
        })
    }),
    ("sampleRate", "number", |r| r.rate(3)),
];

const CRUSH_HEADER: usize = 32;
const CRUSH_BANDS: usize = 40;
pub(super) const CRUSH_SCOPE: usize = CRUSH_HEADER + 2 * CRUSH_BANDS;

pub(super) const CRUSH: &[Readout] = &[
    ("mode", "string", |r| {
        r.choice(2, &["Digital", "Analog", "Fold"])
    }),
    ("bits", "number", |r| r.round(8, 1)),
    ("levels", "number", |r| r.round(9, 0)),
    ("quantNoiseDb", "number", |r| r.round(10, 1)),
    ("rateHz", "number", |r| r.round(6, 0)),
    ("holdSamples", "number", |r| json!(r.v(7))),
    ("nyquistHz", "number", |r| r.round(20, 0)),
    ("driveDb", "number", |r| {
        json!(round(-12. + r.p(10) * 36., 1))
    }),
    ("wet", "number", |r| json!(round(r.p(7), 3))),
    ("postFilterHz", "number", |r| r.round(21, 0)),
    ("antiAlias", "boolean", |r| json!(r.on(8))),
    ("autoGain", "boolean", |r| json!(r.on(11))),
    ("dcFilter", "boolean", |r| json!(r.on(12))),
    ("inputPeakDb", "number", |r| r.level(0)),
    ("outputPeakDb", "number", |r| r.level(1)),
    ("inputRmsDb", "number", |r| r.level(2)),
    ("outputRmsDb", "number", |r| r.level(3)),
    ("crestDb", "number", |r| r.round(4, 1)),
    ("inputPeakHoldDb", "number", |r| r.level(25)),
    ("outputPeakHoldDb", "number", |r| r.level(24)),
    ("thdNPercent", "number", |r| json!(round(r.v(11) * 100., 1))),
    ("imagesDb", "number", |r| r.level(12)),
    ("drivenPeak", "number", |r| r.round(16, 3)),
    ("folds", "integer", |r| r.whole(17)),
    ("autoGainDb", "number", |r| r.round(13, 1)),
    ("signal", "boolean", |r| r.flag(23)),
    ("spectrumValid", "boolean", |r| r.flag(22)),
    ("sampleRate", "number", |r| r.rate(5)),
    ("spectrum", "object[]", |r| {
        let Some(bands) = r.scope.get(CRUSH_HEADER..CRUSH_SCOPE) else {
            return json!([]);
        };
        let (input, output) = bands.split_at(CRUSH_BANDS);
        input
            .chunks(2)
            .zip(output.chunks(2))
            .enumerate()
            .map(|(k, (input, output))| {
                let hz = 20. * 1000_f64.powf((k as f64 + 0.5) / 20.);
                json!({"hz":round(hz, 0),"inputDb":power_db(input),"outputDb":power_db(output)})
            })
            .collect()
    }),
];
