// SPDX-License-Identifier: AGPL-3.0-only
// Based on DeviceTools.ReadForge, SetForge and SetForgeStage at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::EffectObserver;
use ndms_project::ProjectDocument;

use super::{Command, DeviceKind, Resolved, Value, json, raw, text};

pub(super) const SLUG: &str = "nota-forge";
const TYPES: &[&str] = &["Tube", "Diode", "Tape", "Fuzz", "Digital", "Fold"];
const ROUTES: [&str; 4] = ["Serial", "Parallel", "Mid/Side", "Multiband"];
const DIVISIONS: &[&str] = &["2/1", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];
const FLAVORS: [&str; 4] = ["clean", "odd-heavy", "even-heavy", "mixed"];

const LFO_RATE: usize = 9;
const LFO_SYNC: usize = 10;
const OVERSAMPLING: usize = 26;

// The observer's layout, which is Nota's: 32 meters, then eight harmonics and a 129-point curve
// for the whole device and for each stage.
const METERS: usize = 32;
const HARMONICS: usize = 8;
const CURVE: usize = METERS + 4 * HARMONICS;
const SCOPE: usize = CURVE + 8 * 129;

pub(super) fn supports(device: &Resolved<'_>) -> bool {
    device.address.rack.is_none() && device.address.chain == DeviceKind::Audio && device.kind == 17
}

enum Field {
    /// Offset and span: raw = offset + value / span.
    Number(f64, f64),
    Toggle,
    Choice(&'static [&'static str]),
    Routing,
    Hertz,
    Division,
    Oversampling,
}
use Field::*;

// Both tables keep Nota's order, so a division wins over a rate and a sync switch.
const GLOBALS: &[(&str, usize, Field)] = &[
    ("routing", 6, Routing),
    ("amountDb", 0, Number(0., 30.)),
    ("wetPercent", 2, Number(0., 100.)),
    ("outputDb", 3, Number(0.5, 48.)),
    ("lfoDrivePercent", 7, Number(0., 100.)),
    ("envTonePercent", 8, Number(0., 100.)),
    ("lfoHz", LFO_RATE, Hertz),
    ("lfoSync", LFO_SYNC, Toggle),
    ("lfoDivision", LFO_RATE, Division),
    ("oversampling", OVERSAMPLING, Oversampling),
    ("masterTonePercent", 1, Number(0.5, 200.)),
    ("masterBiasPercent", 4, Number(0.5, 200.)),
    ("masterWidthPercent", 5, Number(0., 200.)),
];

fn stage_fields(stage: usize) -> [(&'static str, usize, Field); 8] {
    let (base, shape) = (11 + stage * 5, 27 + stage * 3);
    [
        ("type", base, Choice(TYPES)),
        ("drivePercent", base + 1, Number(0., 100.)),
        ("outDb", base + 2, Number(0.5, 24.)),
        ("feedbackPercent", base + 3, Number(0., 100.)),
        ("on", base + 4, Toggle),
        ("biasPercent", shape, Number(0.5, 200.)),
        ("toneDb", shape + 1, Number(0.5, 24.)),
        ("widthPercent", shape + 2, Number(0., 200.)),
    ]
}

fn specs(fields: &[(&str, usize, Field)]) -> Vec<Value> {
    fields
        .iter()
        .map(|(name, _, field)| {
            let (kind, description) = match field {
                Number(..) => ("number", None),
                Toggle => ("boolean", None),
                Choice(names) => ("string", Some(names.join(" | "))),
                Routing => (
                    "string",
                    Some("Serial | Parallel | MidSide | Multiband".into()),
                ),
                Hertz => ("number", Some("0.05..20 Hz, sets free run".into())),
                Division => (
                    "string",
                    Some(format!("{}, sets sync", DIVISIONS.join(" | "))),
                ),
                Oversampling => ("integer", Some("1, 2, 4 or 8".into())),
            };
            json!({"name":name,"type":kind,"description":description,"required":false})
        })
        .collect()
}

pub(super) fn profile() -> Value {
    let readouts = [
        ("summary", "string"),
        ("live", "string"),
        ("routing", "string"),
        ("amountDb", "number"),
        ("wet", "number"),
        ("outputDb", "number"),
        ("lfoDrivePercent", "number"),
        ("envTonePercent", "number"),
        ("lfoSync", "boolean"),
        ("lfoRate", "string"),
        ("lfoHz", "number"),
        ("oversampling", "string"),
        ("masterTonePercent", "number"),
        ("masterBiasPercent", "number"),
        ("masterWidthPercent", "number"),
        ("stages", "array"),
        ("thdPercent", "number"),
        ("flavor", "string"),
        ("harmonicsDb", "array"),
        ("transferCurve", "array"),
        ("inputPeakDb", "number"),
        ("outputPeakDb", "number"),
        ("inputRmsDb", "number"),
        ("outputRmsDb", "number"),
        ("lfo", "number"),
        ("driveModulation", "number"),
        ("envelope", "number"),
        ("aliasingWarning", "boolean"),
        ("latencySamples", "integer"),
        ("cpuPercent", "number"),
        ("signal", "boolean"),
        ("sampleRate", "number"),
    ]
    .map(|(name, kind)| json!({"name":name,"type":kind}));
    json!({"slug":SLUG,"version":1,
        "guide":"Read the routing, three stages with their THD and harmonics 2..9 (dB against the fundamental) of a -6 dB sine, the transfer curve at 17 inputs from -1 to +1, and the modulation. Live meters require an audio observer.",
        "setGuide":"Amount 0..30 dB into the stages, wet 0..100%, output ±24 dB, LFO to drive and envelope to tone 0..100%. The master tone and bias (±100%) and width (0..200%) are the offsets older projects carry; 0, 0 and 100 are neutral.",
        "values":specs(GLOBALS),"readouts":readouts,"readOptions":[],"actions":[],
        "parts":[{"name":"stage","count":3,"indexType":"integer","indexDescription":"Stage 1..3",
            "guide":"Only supplied fields change. Drive and feedback 0..100%, out ±12 dB, bias ±100% (asymmetry adds even harmonics), tone ±12 dB (a tilt around 800 Hz), width 0..200%.",
            "values":specs(&stage_fields(0))}]
    })
}

pub(super) fn changes(
    target: &Resolved<'_>,
    parameters: &[Value],
    args: &Value,
) -> Result<Vec<Command>, String> {
    let stage = match &args["part"] {
        Value::Null if args["partIndex"].is_null() => None,
        Value::String(name) if name.eq_ignore_ascii_case("stage") => {
            let index = args["partIndex"]
                .as_u64()
                .filter(|n| (1..=3).contains(n))
                .ok_or("partIndex: expected stage 1..3")?;
            Some(index as usize - 1)
        }
        _ => return Err("Expected part 'stage' and partIndex 1..3".into()),
    };
    let fields = stage.map(stage_fields);
    let fields = fields.as_ref().map_or(GLOBALS, |fields| fields.as_slice());
    let mut edits = Vec::new();
    let values = &args["values"];
    if !values.is_null() {
        let object = values.as_object().ok_or("values: expected an object")?;
        if let Some(key) = object
            .keys()
            .find(|key| !fields.iter().any(|(name, _, _)| key == name))
        {
            return Err(format!("values.{key}: unknown Forge field"));
        }
        for &(name, index, ref field) in fields {
            let value = &values[name];
            if value.is_null() {
                continue;
            }
            let invalid = || format!("values.{name}: invalid Forge value");
            let choice = |names: &[&str]| {
                let text = value.as_str().ok_or_else(invalid)?.trim();
                names
                    .iter()
                    .position(|option| option.eq_ignore_ascii_case(text))
                    .map(|chosen| chosen as f64 / (names.len() - 1) as f64)
                    .ok_or_else(|| format!("values.{name}: expected {}", names.join(", ")))
            };
            let raw = match field {
                Number(offset, span) => offset + value.as_f64().ok_or_else(invalid)? / span,
                Toggle => f64::from(u8::from(value.as_bool().ok_or_else(invalid)?)),
                Choice(names) => choice(names)?,
                Routing => {
                    let text = value.as_str().ok_or_else(invalid)?.to_ascii_lowercase();
                    let route = match text.replace(['/', '-', ' '], "").as_str() {
                        "serial" => 0.,
                        "parallel" => 1.,
                        "midside" | "ms" => 2.,
                        "multiband" | "multi" => 3.,
                        _ => {
                            return Err(format!(
                                "values.{name}: expected Serial, Parallel, MidSide or Multiband"
                            ));
                        }
                    };
                    route / 3.
                }
                Hertz => {
                    let hz = value.as_f64().ok_or_else(invalid)?.clamp(0.05, 20.);
                    edits.push((LFO_SYNC, 0.));
                    (hz / 0.05).ln() / 400_f64.ln()
                }
                Division => {
                    let division = choice(DIVISIONS)?;
                    edits.push((LFO_SYNC, 1.));
                    division
                }
                Oversampling => {
                    let factor = value.as_i64().ok_or_else(invalid)?;
                    let step = [1, 2, 4, 8].iter().position(|&option| option == factor);
                    step.ok_or_else(|| format!("values.{name}: expected 1, 2, 4 or 8"))? as f64 / 3.
                }
            };
            edits.push((index, f64::from(raw.clamp(0., 1.) as f32)));
        }
    }
    if !args["raw"].is_null() || (values.is_null() && stage.is_none()) {
        edits.extend(raw::parse(&args["raw"], parameters)?);
    }
    Ok(edits
        .into_iter()
        .map(|(index, value)| Command::SetDeviceParameter {
            device: target.id,
            index,
            value,
        })
        .collect())
}

pub(super) fn state(
    view: &mut Value,
    parameters: &[Value],
    node: &Value,
    document: &ProjectDocument,
    observed: Option<&(f64, EffectObserver)>,
) {
    let mut scope = [0.; SCOPE];
    let count = match observed {
        Some((_, observer)) => observer.read_scope(&mut scope),
        // The curve and harmonics follow from the saved controls. The meters stay at rest.
        None => text::authored_effect(node, document, 48_000.)
            .and_then(|mut effect| effect.enable_observation())
            .map_or(0, |observer| observer.read_scope(&mut scope)),
    };
    let meter = |index: usize| f64::from(scope[index]);
    let level = |index: usize| if count > index { meter(index) } else { -120. };
    let p = |index: usize| f64::from(parameters[index]["value"].as_f64().unwrap() as f32);
    let round = |value: f64, places: i32| {
        let scale = 10_f64.powi(places);
        (value * scale).round_ties_even() / scale
    };
    let tenth = |value| round(value, 1);
    // Nota multiplies these controls as `float` before it rounds.
    let scaled = |index: usize, factor: f32| f64::from(p(index) as f32 * factor);
    let choice = |index, last: usize| scaled(index, last as f32).round_ties_even() as usize;
    let flavor = |index| FLAVORS[(meter(index) as usize).min(3)];
    let harmonics = |set: usize| -> Vec<f64> {
        (0..HARMONICS)
            .map(|k| tenth(level(METERS + set * HARMONICS + k)))
            .collect()
    };
    let routing = choice(6, 3);
    let stages: Vec<_> = (0..3)
        .map(|stage| {
            let (base, shape) = (11 + stage * 5, 27 + stage * 3);
            let role = match routing {
                0 => "Serial",
                1 => "Parallel",
                2 => ["Mid", "Side", "M+S"][stage],
                _ => ["Low", "Mid", "High"][stage],
            };
            json!({
                "stage": stage + 1, "on": p(base + 4) >= 0.5, "type": TYPES[choice(base, 5)],
                "role": role, "drivePercent": tenth(scaled(base + 1, 100.)),
                "outDb": tenth((p(base + 2) - 0.5) * 24.),
                "feedbackPercent": tenth(scaled(base + 3, 100.)),
                "biasPercent": tenth((p(shape) - 0.5) * 200.),
                "toneDb": tenth((p(shape + 1) - 0.5) * 24.),
                "widthPercent": tenth(scaled(shape + 2, 200.)),
                "thdPercent": tenth(meter(14 + stage)), "flavor": flavor(18 + stage),
                "harmonicsDb": harmonics(stage + 1)
            })
        })
        .collect();
    let curve: Vec<_> = (0..17).map(|i| round(meter(CURVE + i * 8), 3)).collect();
    let sync = p(LFO_SYNC) >= 0.5;
    let rate = if sync {
        DIVISIONS[choice(LFO_RATE, 7)].to_owned()
    } else {
        format!("{:.2} Hz", 0.05 * 400_f64.powf(p(LFO_RATE)))
    };
    let oversampling = match choice(OVERSAMPLING, 3) {
        0 => "Off".to_owned(),
        step => format!("{}x", 1 << step),
    };
    view["readouts"] = json!({
        "summary": view["summary"], "live": view["reading"],
        "routing": ROUTES[routing], "amountDb": tenth(scaled(0, 30.)), "wet": round(p(2), 3),
        "outputDb": tenth((p(3) - 0.5) * 48.), "lfoDrivePercent": tenth(scaled(7, 100.)),
        "envTonePercent": tenth(scaled(8, 100.)), "lfoSync": sync, "lfoRate": rate,
        "lfoHz": round(meter(25), 3), "oversampling": oversampling,
        "masterTonePercent": tenth((p(1) - 0.5) * 200.),
        "masterBiasPercent": tenth((p(4) - 0.5) * 200.),
        "masterWidthPercent": tenth(scaled(5, 200.)), "stages": stages,
        "thdPercent": tenth(meter(13)), "flavor": flavor(17), "harmonicsDb": harmonics(0),
        "transferCurve": curve, "inputPeakDb": tenth(level(0)), "outputPeakDb": tenth(level(1)),
        "inputRmsDb": tenth(level(2)), "outputRmsDb": tenth(level(3)),
        "lfo": round(meter(8), 3), "driveModulation": round(meter(9), 3),
        "envelope": round(meter(10), 3), "aliasingWarning": scope[22] > 0.5,
        "latencySamples": meter(6) as i32, "cpuPercent": round(f64::from(scope[5] * 100.), 2),
        "signal": scope[21] > 0.5,
        "sampleRate": if observed.is_some() { meter(4) } else { 0. }
    });
}
