// SPDX-License-Identifier: AGPL-3.0-only
// Dynamic EQ-8, adapted from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

use super::super::eq8::{ANALYZER, CHANNELS, RANGE, SLOPES, TYPES};
use super::guides;
use super::reading::{Reading, Readout, nearest, power_db, round};
use super::units::{Law::*, Part, Setter, Unit, position, whole};

const MODES: &[&str] = &["Static", "Duck", "Lift"];
const SPEEDS: &[&str] = &["Slow", "Medium", "Fast"];
const PHASES: &[&str] = &["Zero", "Natural"];

const OUTPUT: usize = 80;
/// The old switch that keys all bands from the sidechain.
const SIDECHAIN: usize = 81;
const SOLO: usize = 82;
const DYNAMICS: usize = 83;
// One parameter per band from here.
const KEY: usize = 84;
const SLOPE: usize = 93;
const CHANNEL: usize = 101;
const AUTO_THRESHOLD: usize = 109;
const KNEE: usize = 117;
const BRICKWALL: f64 = 8.;

pub(super) const SET: Setter = Setter {
    guide: guides::DYNAMIC_EQ_SET,
    specs: guides::DYNAMIC_EQ_SET_VALUES,
    units: |_| {
        vec![
            Unit("outputDb", Number(OUTPUT, |db| db)),
            Unit(
                "soloBand",
                Integer(SOLO, |band| Some(band.clamp(0, 8) as f64), ""),
            ),
            Unit("dynamics", Toggle(DYNAMICS)),
            Unit("analyzer", Named(125, ANALYZER)),
            Unit(
                "analyzerRangeDb",
                Integer(
                    126,
                    |db| Some(RANGE.iter().position(|&range| range == db)? as f64),
                    "analyzerRangeDb must be 60, 90 or 120",
                ),
            ),
            Unit("analyzerPeak", Toggle(127)),
            Unit(
                "analyzerTiltDb",
                Special(|edit, value| {
                    let tilt = value.as_f64().or_else(|| value.as_str()?.parse().ok());
                    let step = (0..5)
                        .map(f64::from)
                        .find(|step| tilt.is_some_and(|tilt| (step * 1.5 - tilt).abs() < 0.05))
                        .ok_or("analyzerTiltDb must be 0, 1.5, 3.0, 4.5 or 6.0")?;
                    edit.set(128, step);
                    Ok(())
                }),
            ),
            Unit("analyzerFreeze", Toggle(129)),
            Unit("collision", Toggle(130)),
            Unit("pianoRuler", Toggle(132)),
            Unit("labels", Toggle(133)),
            Unit(
                "phaseMode",
                Special(|edit, value| {
                    let name = value
                        .as_str()
                        .unwrap_or_default()
                        .to_lowercase()
                        .replace(" latency", "")
                        .replace(" phase", "");
                    let phase =
                        position(PHASES, &name).ok_or("phaseMode must be one of: Zero, Natural")?;
                    edit.set(134, phase as f64);
                    Ok(())
                }),
            ),
            Unit("lookahead", Toggle(135)),
            Unit("analyzerSpeed", Named(136, SPEEDS)),
        ]
    },
};

pub(super) const BAND: Part = Part {
    name: "band",
    count: 8,
    index_description: "Band 1..8",
    range_error: "band is 1..8",
    setter: Setter {
        guide: guides::DYNAMIC_EQ_PART,
        specs: guides::DYNAMIC_EQ_PART_VALUES,
        units: |band| {
            let first = band * 10;
            vec![
                Unit("type", Named(first + 1, TYPES)),
                Unit("freqHz", Number(first + 2, |hz| hz)),
                Unit("gainDb", Number(first + 3, |db| db)),
                Unit("q", Number(first + 4, |q| q)),
                Unit("thresholdDb", Number(first + 6, |db| db)),
                Unit("rangeDb", Number(first + 7, |db| db)),
                Unit("attackMs", Number(first + 8, |ms| ms)),
                Unit("releaseMs", Number(first + 9, |ms| ms)),
                Unit("mode", Named(first + 5, MODES)),
                Unit(
                    "brickwall",
                    Special(|edit, value| {
                        if value == true {
                            edit.set(SLOPE + edit.part, BRICKWALL);
                        }
                        Ok(())
                    }),
                ),
                Unit(
                    "slope",
                    Special(|edit, _| {
                        // Brickwall overrides the slope, even one that does not exist.
                        if edit.values.get("brickwall") == Some(&json!(true)) {
                            return Ok(());
                        }
                        let slope = whole(edit.values, "slope");
                        let index = SLOPES
                            .iter()
                            .position(|&known| slope == Some(known))
                            .ok_or("slope is 6, 12, 18, 24, 36, 48, 72 or 96")?;
                        edit.set(SLOPE + edit.part, index as f64);
                        Ok(())
                    }),
                ),
                Unit("channel", Named(CHANNEL + band, CHANNELS)),
                Unit("autoThresh", Toggle(AUTO_THRESHOLD + band)),
                Unit("kneeDb", Number(KNEE + band, |db| db)),
                Unit("key", Special(set_key)),
                Unit("on", Toggle(first)),
            ]
        },
    },
};

/// A band leaving the old all-band key keeps the other bands on it (DeviceTools.cs:1451-1460).
fn set_key(edit: &mut super::units::Edit<'_>, value: &Value) -> Result<(), String> {
    let external = position(&["Self", "Ext"], value.as_str().unwrap_or_default())
        .ok_or("key must be one of: Self, Ext")?
        == 1;
    if !external && edit.parameter(SIDECHAIN) >= 0.5 {
        for band in 0..8 {
            edit.set(KEY + band, 1.);
        }
        edit.set(SIDECHAIN, 0.);
    }
    edit.set(KEY + edit.part, f64::from(u8::from(external)));
    Ok(())
}

const HEADER: usize = 32;
/// Exactly this many: a longer request reads the editor's finer spectrum instead.
pub(super) const SCOPE: usize = HEADER + 96;

fn spectrum_valid(r: &Reading) -> bool {
    r.scope.len() == SCOPE && r.v(18) > 0.5
}

fn band(r: &Reading, band: usize) -> Value {
    let first = band * 10;
    let kind = nearest(r.p(first + 1), TYPES.len() - 1);
    let mode = nearest(r.p(first + 5), 2);
    let on = r.p(first) > 0.5;
    let gains = matches!(kind, 1 | 2 | 4 | 7 | 8);
    let dynamic = r.on(DYNAMICS) && on && gains && mode != 0;
    let now = if dynamic { r.v(band) } else { 0. };
    let gain = if gains { r.p(first + 3) } else { 0. };
    let slope = if matches!(kind, 0 | 1 | 2 | 4 | 5 | 7) {
        // Brickwall and the steepest regular slope both read back as 96.
        SLOPES[nearest(r.p(SLOPE + band), SLOPES.len() - 1)]
    } else {
        12
    };
    let (label, note) = r.bands.get(band).cloned().unwrap_or_default();
    json!({
        "band":band + 1,"on":on,"type":TYPES[kind],"freqHz":round(r.p(first + 2), 0),
        "gainDb":round(gain, 1),"q":round(r.p(first + 4), 2),
        "mode":if gains { MODES[mode] } else { "Static" },
        "thresholdDb":round(r.p(first + 6), 1),"rangeDb":round(r.p(first + 7), 1),
        "attackMs":round(r.p(first + 8), 1),"releaseMs":round(r.p(first + 9), 0),
        "key":if r.on(SIDECHAIN) || r.on(KEY + band) { "Ext" } else { "Self" },
        "dynamic":dynamic,"levelDb":r.level(8 + band),"gainNowDb":round(now, 1),
        "responseDb":round(gain + now, 1),"autoThresh":r.on(AUTO_THRESHOLD + band),
        "kneeDb":round(r.p(KNEE + band), 1),"slopeDbPerOct":slope,"label":label,"note":note
    })
}

pub(super) const READOUTS: &[Readout] = &[
    ("dynamics", "boolean", |r| json!(r.on(DYNAMICS))),
    ("soloBand", "integer", |r| json!(nearest(r.p(SOLO), 8))),
    ("outputDb", "number", |r| json!(round(r.p(OUTPUT), 1))),
    ("keyTrackId", "integer", |r| r.source.clone()),
    ("keyLive", "boolean", |r| r.flag(21)),
    ("inputPeakDb", "number", |r| r.level(19)),
    ("outputPeakDb", "number", |r| r.level(20)),
    ("sampleRate", "number", |r| r.rate(16)),
    ("bands", "object[]", |r| {
        (0..8).map(|b| band(r, b)).collect()
    }),
    ("spectrumValid", "boolean", |r| json!(spectrum_valid(r))),
    ("spectrum", "object[]", |r| {
        if !spectrum_valid(r) {
            return json!([]);
        }
        r.scope[HEADER..]
            .chunks(4)
            .enumerate()
            .map(|(k, bands)| {
                let hz = 20. * 1000_f64.powf((k as f64 + 0.5) / 24.);
                json!({"hz":round(hz, 0),"db":power_db(bands)})
            })
            .collect()
    }),
    ("phaseMode", "string", |r| {
        json!(PHASES[usize::from(r.on(134))])
    }),
    ("lookahead", "boolean", |r| json!(r.on(135))),
    ("latencySamples", "integer", |r| {
        json!(r.v(23).round_ties_even() as i32)
    }),
    ("analyzer", "string", |r| {
        json!(ANALYZER[nearest(r.p(125), 2)])
    }),
    ("analyzerRangeDb", "integer", |r| {
        json!(RANGE[nearest(r.p(126), 2)])
    }),
    ("analyzerPeak", "boolean", |r| json!(r.on(127))),
    ("analyzerSpeed", "string", |r| {
        json!(SPEEDS[nearest(r.p(136), 2)])
    }),
];
