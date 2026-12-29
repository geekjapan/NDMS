// SPDX-License-Identifier: AGPL-3.0-only
// Valve, Vintage, Crush and Forge, adapted from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

use super::guides;
use super::reading::{Reading, Readout, power_db, round};
use super::units::{Law::*, Part, Setter, Unit};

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

const FORGE_HEADER: usize = 32;
const FORGE_HARMONICS: usize = 8;
const FORGE_CURVE: usize = FORGE_HEADER + 4 * FORGE_HARMONICS;
pub(super) const FORGE_SCOPE: usize = FORGE_CURVE + 129 * 8;
const FORGE_TYPES: &[&str] = &["Tube", "Diode", "Tape", "Fuzz", "Digital", "Fold"];
const FORGE_DIVISIONS: &[&str] = &["2/1", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];
const FLAVORS: &[&str] = &["clean", "odd-heavy", "even-heavy", "mixed"];

pub(super) const FORGE_SET: Setter = Setter {
    guide: guides::FORGE_SET,
    specs: guides::FORGE_SET_VALUES,
    units: |_| {
        vec![
            Unit(
                "routing",
                Choice {
                    index: 6,
                    ignored: &['/', '-', ' '],
                    options: &[
                        &["serial"],
                        &["parallel"],
                        &["midside", "ms"],
                        &["multiband", "multi"],
                    ],
                    error: "routing must be Serial, Parallel, MidSide or Multiband",
                },
            ),
            Unit("amountDb", Number(0, |db| db / 30.)),
            Unit("wetPercent", Number(2, |p| p / 100.)),
            Unit("outputDb", Number(3, |db| 0.5 + db / 48.)),
            Unit("lfoDrivePercent", Number(7, |p| p / 100.)),
            Unit("envTonePercent", Number(8, |p| p / 100.)),
            Unit(
                "lfoHz",
                Rate {
                    index: 9,
                    sync: 10,
                    low: 0.05,
                    ratio: 400.,
                },
            ),
            Unit("lfoSync", Toggle(10)),
            Unit(
                "lfoDivision",
                Division {
                    index: 9,
                    sync: 10,
                    names: FORGE_DIVISIONS,
                },
            ),
            Unit(
                "oversampling",
                Integer(
                    26,
                    |n| {
                        let index = [1, 2, 4, 8].iter().position(|&factor| factor == n)?;
                        Some(index as f64 / 3.)
                    },
                    "oversampling must be 1, 2, 4 or 8",
                ),
            ),
            Unit("masterTonePercent", Number(1, |p| 0.5 + p / 200.)),
            Unit("masterBiasPercent", Number(4, |p| 0.5 + p / 200.)),
            Unit("masterWidthPercent", Number(5, |p| p / 200.)),
        ]
    },
};

/// First parameters of a stage's main and shape blocks.
fn stage_blocks(stage: usize) -> [usize; 2] {
    [11 + stage * 5, 27 + stage * 3]
}

pub(super) const FORGE_STAGE: Part = Part {
    name: "stage",
    count: 3,
    index_description: "Stage 1..3",
    range_error: "stage must be 1, 2 or 3",
    setter: Setter {
        guide: guides::FORGE_PART,
        specs: guides::FORGE_PART_VALUES,
        units: |stage| {
            let [main, shape] = stage_blocks(stage);
            vec![
                Unit("type", Spread(main, FORGE_TYPES)),
                Unit("drivePercent", Number(main + 1, |p| p / 100.)),
                Unit("outDb", Number(main + 2, |db| 0.5 + db / 24.)),
                Unit("feedbackPercent", Number(main + 3, |p| p / 100.)),
                Unit("on", Toggle(main + 4)),
                Unit("biasPercent", Number(shape, |p| 0.5 + p / 200.)),
                Unit("toneDb", Number(shape + 1, |db| 0.5 + db / 24.)),
                Unit("widthPercent", Number(shape + 2, |p| p / 200.)),
            ]
        },
    },
};

/// A bipolar parameter around 0.5.
fn centered(r: &Reading, index: usize, span: f64) -> Value {
    json!(round((f64::from(r.p(index)) - 0.5) * span, 1))
}

/// Harmonics 2 to 9 of the whole device (0) or of one stage (1..=3).
fn forge_harmonics(r: &Reading, set: usize) -> Value {
    let first = FORGE_HEADER + set * FORGE_HARMONICS;
    (first..first + FORGE_HARMONICS)
        .map(|slot| r.level(slot))
        .collect()
}

pub(super) const FORGE: &[Readout] = &[
    ("routing", "string", |r| {
        r.choice(6, &["Serial", "Parallel", "Mid/Side", "Multiband"])
    }),
    ("amountDb", "number", |r| json!(round(r.p(0) * 30., 1))),
    ("wet", "number", |r| json!(round(r.p(2), 3))),
    ("outputDb", "number", |r| centered(r, 3, 48.)),
    ("lfoDrivePercent", "number", |r| {
        json!(round(r.p(7) * 100., 1))
    }),
    ("envTonePercent", "number", |r| {
        json!(round(r.p(8) * 100., 1))
    }),
    ("lfoSync", "boolean", |r| json!(r.on(10))),
    ("lfoRate", "string", |r| {
        if r.on(10) {
            r.choice(9, FORGE_DIVISIONS)
        } else {
            json!(format!("{:.2} Hz", 0.05 * 400_f64.powf(r.p(9).into())))
        }
    }),
    ("lfoHz", "number", |r| r.round(25, 3)),
    ("oversampling", "string", |r| {
        r.choice(26, &["Off", "2x", "4x", "8x"])
    }),
    ("masterTonePercent", "number", |r| centered(r, 1, 200.)),
    ("masterBiasPercent", "number", |r| centered(r, 4, 200.)),
    ("masterWidthPercent", "number", |r| {
        json!(round(r.p(5) * 200., 1))
    }),
    ("stages", "object[]", |r| {
        let roles = match r.step(6, 3) {
            0 => ["Serial"; 3],
            1 => ["Parallel"; 3],
            2 => ["Mid", "Side", "M+S"],
            _ => ["Low", "Mid", "High"],
        };
        (0..3)
            .map(|stage| {
                let [main, shape] = stage_blocks(stage);
                json!({
                    "stage":stage + 1,"on":r.on(main + 4),"type":r.choice(main, FORGE_TYPES),
                    "role":roles[stage],"drivePercent":round(r.p(main + 1) * 100., 1),
                    "outDb":centered(r, main + 2, 24.),
                    "feedbackPercent":round(r.p(main + 3) * 100., 1),
                    "biasPercent":centered(r, shape, 200.),"toneDb":centered(r, shape + 1, 24.),
                    "widthPercent":round(r.p(shape + 2) * 200., 1),
                    "thdPercent":r.round(14 + stage, 1),"flavor":r.state(18 + stage, FLAVORS),
                    "harmonicsDb":forge_harmonics(r, stage + 1)
                })
            })
            .collect()
    }),
    ("thdPercent", "number", |r| r.round(13, 1)),
    ("flavor", "string", |r| r.state(17, FLAVORS)),
    ("harmonicsDb", "number[]", |r| forge_harmonics(r, 0)),
    // 17 inputs from -1 to +1.
    ("transferCurve", "number[]", |r| {
        (0..17).map(|i| r.round(FORGE_CURVE + i * 8, 3)).collect()
    }),
    ("inputPeakDb", "number", |r| r.level(0)),
    ("outputPeakDb", "number", |r| r.level(1)),
    ("inputRmsDb", "number", |r| r.level(2)),
    ("outputRmsDb", "number", |r| r.level(3)),
    ("lfo", "number", |r| r.round(8, 3)),
    ("driveModulation", "number", |r| r.round(9, 3)),
    ("envelope", "number", |r| r.round(10, 3)),
    ("aliasingWarning", "boolean", |r| r.flag(22)),
    ("latencySamples", "integer", |r| r.whole(6)),
    ("cpuPercent", "number", |r| json!(round(r.v(5) * 100., 2))),
    ("signal", "boolean", |r| r.flag(21)),
    ("sampleRate", "number", |r| r.rate(4)),
];
