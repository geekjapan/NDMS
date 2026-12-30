// SPDX-License-Identifier: AGPL-3.0-only
// Based on DeviceTools.ReadDynamicEq, SetDynamicEqBand and SetDynamicEq at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! The Dynamic EQ-8 profile. Its edits run through the EQ-8 table, whose bands it extends.

use ndms_effects::EqAnnotations;
use ndms_session::read_eq_annotation_state;

use super::effects::{round, tenth};
use super::eq8::{ANALYZER, CHANNELS, Field, RANGE, SLOPES, SPEEDS, TYPES, specs};
use super::text::Reader;
use super::{
    DeviceKind, ProjectDocument, ProjectSession, Resolved, Value, json, session_error,
    sidechain_source,
};

pub(super) const SLUG: &str = "nota-dynamic-eq";
pub(super) const ALL_KEYS: usize = 81;
pub(super) const BAND_KEYS: usize = 84;
const MODES: &[&str] = &["Static", "Duck", "Lift"];
const PHASE: &[&str] = &["Zero", "Natural"];
const SPECTRUM: usize = 32;
const SCOPE: usize = SPECTRUM + 96;

pub(super) fn supports(device: &Resolved<'_>) -> bool {
    device.address.rack.is_none() && device.address.chain == DeviceKind::Audio && device.kind == 13
}

use Field::*;

pub(super) fn band_fields(b: usize) -> Vec<(&'static str, usize, Field)> {
    let offset = b * 10;
    vec![
        ("on", offset, Toggle),
        ("type", offset + 1, Choice(TYPES)),
        ("freqHz", offset + 2, Number),
        ("gainDb", offset + 3, Number),
        ("q", offset + 4, Number),
        ("mode", offset + 5, Choice(MODES)),
        ("thresholdDb", offset + 6, Number),
        ("rangeDb", offset + 7, Number),
        ("attackMs", offset + 8, Number),
        ("releaseMs", offset + 9, Number),
        ("key", BAND_KEYS + b, BandKey),
        ("slope", 93 + b, Slope),
        ("channel", 101 + b, Choice(CHANNELS)),
        ("autoThresh", 109 + b, Toggle),
        ("kneeDb", 117 + b, Number),
        ("brickwall", 93 + b, Brickwall),
        ("label", 0, Label),
        ("note", 0, Note),
    ]
}

pub(super) const GLOBALS: &[(&str, usize, Field)] = &[
    ("dynamics", 83, Toggle),
    ("soloBand", 82, Integer),
    ("outputDb", 80, Number),
    ("phaseMode", 134, Choice(PHASE)),
    ("lookahead", 135, Toggle),
    ("analyzer", 125, Choice(ANALYZER)),
    ("analyzerRangeDb", 126, Range),
    ("analyzerPeak", 127, Toggle),
    ("analyzerSpeed", 136, Choice(SPEEDS)),
    ("analyzerTiltDb", 128, Tilt),
    ("analyzerFreeze", 129, Toggle),
    ("collision", 130, Toggle),
    ("pianoRuler", 132, Toggle),
    ("labels", 133, Toggle),
];

pub(super) fn profile() -> Value {
    let readouts = [
        ("summary", "string"),
        ("live", "string"),
        ("dynamics", "boolean"),
        ("soloBand", "integer"),
        ("outputDb", "number"),
        ("keyTrackId", "integer"),
        ("keyLive", "boolean"),
        ("inputPeakDb", "number"),
        ("outputPeakDb", "number"),
        ("sampleRate", "number"),
        ("bands", "array"),
        ("spectrumValid", "boolean"),
        ("spectrum", "array"),
        ("phaseMode", "string"),
        ("lookahead", "boolean"),
        ("latencySamples", "integer"),
        ("analyzer", "string"),
        ("analyzerRangeDb", "integer"),
        ("analyzerPeak", "boolean"),
        ("analyzerSpeed", "string"),
    ]
    .map(|(name, kind)| json!({"name":name,"type":kind}));
    json!({"slug":SLUG,"version":1,
        "guide":"Read eight bands with their detector level and the gain that each adds now, the key track, the levels, and the output spectrum in 24 bands. Levels read -120 while silent.",
        "setGuide":"dynamics switches every band's reaction. Output ±18 dB, soloBand 0 (off) or 1..8. lookahead adds 3 ms of latency.",
        "values":specs(GLOBALS),"readouts":readouts,"readOptions":[],"actions":[],
        "parts":[{"name":"band","count":8,"indexType":"integer","indexDescription":"Band 1..8",
            "guide":"Only supplied fields change. Duck acts above the threshold, Lift below it. Frequency 20..20000 Hz, gain and range ±30 dB (a negative range cuts), Q 0.025..40, threshold -60..+6 dBFS, attack 0.1..300 ms, release 5..2000 ms, knee 0..18 dB. key Ext listens to the track set with set_device_sidechain. Brickwall overrides slope.",
            "values":specs(&band_fields(0))}]
    })
}

pub(super) fn state(
    view: &mut Value,
    parameters: &[Value],
    node: &Value,
    document: &ProjectDocument,
    session: &ProjectSession,
    reader: &Reader,
) -> Result<(), String> {
    let bytes = read_eq_annotation_state(document, node).map_err(session_error)?;
    let text =
        EqAnnotations::parse(bytes.as_deref()).map_err(|_| "Invalid Dynamic EQ-8 annotations")?;
    let mut scope = [0.; SCOPE];
    let count = reader.scope(&mut scope);
    let meter = |index: usize| {
        if count > index {
            f64::from(scope[index])
        } else {
            0.
        }
    };
    let level = |index: usize| tenth(if count > index { meter(index) } else { -120. });
    let p = |index: usize| f64::from(parameters[index]["value"].as_f64().unwrap() as f32);
    let on = |index: usize| p(index) >= 0.5;
    let choice = |index, last: usize| (p(index).round_ties_even().max(0.) as usize).min(last);
    let dynamics = on(83);
    let bands: Vec<_> = text
        .iter()
        .enumerate()
        .map(|(band, (label, note))| {
            let offset = band * 10;
            let shape = choice(offset + 1, TYPES.len() - 1);
            let mode = choice(offset + 5, MODES.len() - 1);
            let enabled = p(offset) > 0.5;
            let gains = matches!(shape, 1 | 2 | 4 | 7 | 8);
            let dynamic = dynamics && enabled && gains && mode != 0;
            let moved = if dynamic { meter(band) } else { 0. };
            let slope = if matches!(shape, 0 | 1 | 2 | 4 | 5 | 7) {
                SLOPES[choice(93 + band, SLOPES.len() - 1)]
            } else {
                12
            };
            let external = on(ALL_KEYS) || on(BAND_KEYS + band);
            let gain = if gains { p(offset + 3) } else { 0. };
            json!({
                "band": band + 1, "on": enabled, "type": TYPES[shape],
                "freqHz": round(p(offset + 2), 0), "gainDb": tenth(gain),
                "q": round(p(offset + 4), 2), "mode": MODES[if gains { mode } else { 0 }],
                "thresholdDb": tenth(p(offset + 6)), "rangeDb": tenth(p(offset + 7)),
                "attackMs": tenth(p(offset + 8)), "releaseMs": round(p(offset + 9), 0),
                "key": if external { "Ext" } else { "Self" }, "dynamic": dynamic,
                "levelDb": level(8 + band), "gainNowDb": tenth(moved),
                "responseDb": tenth(gain as f32 + moved as f32), "autoThresh": on(109 + band),
                "kneeDb": tenth(p(117 + band)), "slopeDbPerOct": slope,
                "label": label, "note": note
            })
        })
        .collect();
    let valid = count == SCOPE && meter(18) > 0.5;
    let spectrum: Vec<_> = scope[SPECTRUM..]
        .chunks(4)
        .enumerate()
        .filter(|_| valid)
        .map(|(band, levels)| {
            let power: f64 = levels
                .iter()
                .map(|db| 10_f64.powf(f64::from(*db) / 10.))
                .sum();
            json!({
                "hz": round(20. * 1000_f64.powf((band as f64 + 0.5) / 24.), 0),
                "db": tenth((10. * power.max(1e-12).log10()).max(-120.))
            })
        })
        .collect();
    view["readouts"] = json!({
        "summary": view["summary"], "live": view["reading"], "dynamics": dynamics,
        "soloBand": choice(82, 8), "outputDb": tenth(p(80)),
        "keyTrackId": sidechain_source(node, session).0, "keyLive": meter(21) > 0.5,
        "inputPeakDb": level(19), "outputPeakDb": level(20),
        "sampleRate": if reader.plays() { meter(16) } else { 0. },
        "bands": bands, "spectrumValid": valid, "spectrum": spectrum,
        "phaseMode": PHASE[usize::from(on(134))], "lookahead": on(135),
        "latencySamples": meter(23).round_ties_even() as i32,
        "analyzer": ANALYZER[choice(125, 2)], "analyzerRangeDb": RANGE[choice(126, 2)],
        "analyzerPeak": on(127), "analyzerSpeed": SPEEDS[choice(136, 2)]
    });
    Ok(())
}
