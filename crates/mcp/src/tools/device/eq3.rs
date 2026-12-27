// SPDX-License-Identifier: AGPL-3.0-only
// Profile adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{DeviceKind, Value, json};
use serde::Deserialize;

const SLUG: &str = "nota-eq-3";

pub(super) fn supports(family: DeviceKind, kind: i32) -> bool {
    (family, kind) == (DeviceKind::Audio, 16)
}

pub(super) fn identify(identity: &mut Value) {
    identity["profile"] = json!(SLUG);
    identity["profileVersion"] = json!(1);
}

pub(super) fn profile() -> Value {
    let values = [
        ("lowDb", "number", Some("Low band gain, dB")),
        ("midDb", "number", Some("Mid band gain, dB")),
        ("highDb", "number", Some("High band gain, dB")),
        ("lowKill", "boolean", None),
        ("midKill", "boolean", None),
        ("highKill", "boolean", None),
        ("lowMidHz", "number", Some("Low/mid crossover, 50..2000 Hz")),
        ("midHighHz", "number", Some("Mid/high crossover, 500..18000 Hz")),
        ("slope", "integer", Some("24 or 48 dB/oct")),
        ("outputDb", "number", Some("Output, −24..+24 dB")),
        ("range", "string", Some("Isolator or Classic")),
    ]
    .map(|(name, kind, description)| {
        json!({"name":name,"type":kind,"description":description,"required":false})
    });
    let readouts = [
        ("summary", "string"),
        ("live", "string"),
        ("range", "string"),
        ("minGainDb", "number"),
        ("maxGainDb", "number"),
        ("lowMidHz", "number"),
        ("midHighHz", "number"),
        ("slopeDbPerOct", "integer"),
        ("outputDb", "number"),
        ("inputPeakDb", "number"),
        ("outputPeakDb", "number"),
        ("sampleRate", "number"),
        ("bands", "array"),
        ("spectrumValid", "boolean"),
        ("spectrum", "array"),
    ]
    .map(|(name, kind)| json!({"name":name,"type":kind}));
    json!({
        "slug":SLUG,"version":1,
        "guide":"Read the band gains and kills, crossover frequencies, slope and output. Live meters and spectrum require an audio observer.",
        "setGuide":"Gains are clamped to the selected range. Switching range preserves band gains where possible. The low/mid crossover is kept at most half the mid/high crossover.",
        "values":values,"parts":[],"readouts":readouts,"readOptions":[],"actions":[]
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Eq3Values {
    low_db: Option<f64>,
    mid_db: Option<f64>,
    high_db: Option<f64>,
    low_kill: Option<bool>,
    mid_kill: Option<bool>,
    high_kill: Option<bool>,
    low_mid_hz: Option<f64>,
    mid_high_hz: Option<f64>,
    slope: Option<i32>,
    output_db: Option<f64>,
    range: Option<String>,
}

fn controls(parameters: &[Value]) -> [f32; 12] {
    std::array::from_fn(|index| {
        (parameters[index]["value"].as_f64().unwrap_or_default() as f32).clamp(0., 1.)
    })
}

fn gain_db(value: f32, isolator: bool) -> f64 {
    let offset = if isolator { 24. } else { 15. };
    30. * f64::from(value) - offset
}

fn gain_norm(db: f64, isolator: bool) -> f64 {
    let offset = if isolator { 24. } else { 15. };
    (db + offset) / 30.
}

fn low_mid(value: f32) -> f64 {
    50. * 40_f64.powf(f64::from(value))
}

fn mid_high(value: f32) -> f64 {
    500. * 36_f64.powf(f64::from(value))
}

pub(super) fn changes(input: &Value, parameters: &[Value]) -> Result<Vec<(usize, f64)>, String> {
    if !input.is_object() {
        return Err("values: expected an object".into());
    }
    let values: Eq3Values =
        serde_json::from_value(input.clone()).map_err(|error| format!("values: {error}"))?;
    let slope = match values.slope {
        Some(24) => Some(0.),
        Some(48) => Some(1.),
        Some(_) => return Err("values.slope: expected 24 or 48".into()),
        None => None,
    };
    let p = controls(parameters);
    let was_isolator = p[10] >= 0.5;
    let isolator = match values.range.as_deref().map(str::trim) {
        Some(range) if range.eq_ignore_ascii_case("Isolator") => true,
        Some(range) if range.eq_ignore_ascii_case("Classic") => false,
        Some(_) => return Err("values.range: expected Isolator or Classic".into()),
        None => was_isolator,
    };
    let changed_range = isolator != was_isolator;

    let mut changes = Vec::new();
    let mut set = |index, value: f64| {
        changes.push((index, f64::from(value.clamp(0., 1.) as f32)));
    };
    if changed_range {
        set(10, u8::from(isolator).into());
    }
    for (band, (gain, kill)) in [values.low_db, values.mid_db, values.high_db]
        .into_iter()
        .zip([values.low_kill, values.mid_kill, values.high_kill])
        .enumerate()
    {
        if let Some(db) = gain.or_else(|| changed_range.then(|| gain_db(p[band], was_isolator))) {
            set(band, gain_norm(db, isolator));
        }
        if let Some(kill) = kill {
            set(3 + band, u8::from(kill).into());
        }
    }
    let upper = values
        .mid_high_hz
        .map_or_else(|| mid_high(p[7]), |hz| hz.clamp(500., 18000.));
    let lower = values
        .low_mid_hz
        .map_or_else(|| low_mid(p[6]), |hz| hz.clamp(50., 2000.));
    if values.mid_high_hz.is_some() {
        set(7, (upper / 500.).ln() / 36_f64.ln());
    }
    if values.low_mid_hz.is_some() || (values.mid_high_hz.is_some() && lower > upper / 2.) {
        set(6, (lower.min(upper / 2.) / 50.).ln() / 40_f64.ln());
    }
    if let Some(slope) = slope {
        set(8, slope);
    }
    if let Some(db) = values.output_db {
        set(9, 0.5 + db.clamp(-24., 24.) / 48.);
    }
    Ok(changes)
}

pub(super) fn state(view: &mut Value, parameters: &[Value]) {
    let p = controls(parameters);
    let isolator = p[10] >= 0.5;
    let (range, min, max) = if isolator {
        ("Isolator", -24, 6)
    } else {
        ("Classic", -15, 15)
    };
    let round_tenth = |value: f64| (value * 10.).round_ties_even() / 10.;
    let bands = std::array::from_fn::<_, 3, _>(|band| {
        let name = ["Low", "Mid", "High"][band];
        json!({
            "band":name,"gainDb":round_tenth(gain_db(p[band], isolator)),
            "killed":p[3 + band] >= 0.5,"levelDb":-120,"gainNowDb":-120
        })
    });
    let summary = ndms_effects::eq3_summary(&p);
    view["summary"] = json!(summary);
    view["readouts"] = json!({
        "summary":summary,"live":view["reading"],"range":range,"minGainDb":min,"maxGainDb":max,
        "lowMidHz":low_mid(p[6]).round_ties_even(),"midHighHz":mid_high(p[7]).round_ties_even(),
        "slopeDbPerOct":if p[8] >= 0.5 { 48 } else { 24 },
        "outputDb":round_tenth((f64::from(p[9]) - 0.5) * 48.),
        "inputPeakDb":-120,"outputPeakDb":-120,"sampleRate":0,
        "bands":bands,"spectrumValid":false,"spectrum":[]
    });
}
