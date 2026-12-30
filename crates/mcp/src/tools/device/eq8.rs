// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW DeviceTools, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::EqAnnotations;
use ndms_session::read_eq_annotation_state;

use super::{
    Command, DeviceKind, ProjectDocument, ProjectSession, Resolved, Value, dynamic_eq, json, raw,
    session_error, sidechain_source,
};

pub(super) const SLUG: &str = "nota-eq-8";
pub(super) const CHANNELS: &[&str] = &["Stereo", "Mid", "Side", "Left", "Right"];
pub(super) const TYPES: &[&str] = &[
    "Low cut",
    "Low shelf",
    "Bell",
    "Notch",
    "High shelf",
    "High cut",
    "Band pass",
    "Tilt shelf",
    "Flat tilt",
    "All pass",
];
const PHASE: &[&str] = &["Zero", "Natural", "Linear"];
const QUALITY: &[&str] = &["Low", "Med", "High", "Max"];
const CHARACTER: &[&str] = &["Clean", "Warm"];
pub(super) const SPEEDS: &[&str] = &["Slow", "Medium", "Fast"];
pub(super) const ANALYZER: &[&str] = &["Pre", "Post", "Off"];
pub(super) const RANGE: [i64; 3] = [60, 90, 120];
pub(super) const SLOPES: [i64; 8] = [12, 24, 48, 6, 18, 36, 72, 96];

pub(super) fn supports(device: &Resolved<'_>) -> bool {
    device.address.rack.is_none() && device.address.chain == DeviceKind::Audio && device.kind == 0
}

pub(super) enum Field {
    Number,
    Integer,
    Toggle,
    Choice(&'static [&'static str]),
    Label,
    Note,
    Slope,
    Brickwall,
    Range,
    Tilt,
    /// Whether a Dynamic EQ-8 band listens to itself or to the key track.
    BandKey,
}
use Field::*;

fn band_fields(b: usize) -> Vec<(&'static str, usize, Field)> {
    let offset = b * 5;
    vec![
        ("on", offset, Toggle),
        ("type", offset + 1, Choice(TYPES)),
        ("freqHz", offset + 2, Number),
        ("gainDb", offset + 3, Number),
        ("q", offset + 4, Number),
        ("slope", 40 + b, Slope),
        ("channel", 48 + b, Choice(CHANNELS)),
        ("label", 0, Label),
        ("note", 0, Note),
        ("brickwall", 40 + b, Brickwall),
    ]
}

const GLOBALS: &[(&str, usize, Field)] = &[
    ("scalePercent", 56, Number),
    ("outputDb", 57, Number),
    ("autoGain", 58, Toggle),
    ("analyzer", 59, Choice(ANALYZER)),
    ("analyzerRangeDb", 60, Range),
    ("analyzerPeak", 61, Toggle),
    ("phaseMode", 64, Choice(PHASE)),
    ("linearQuality", 65, Choice(QUALITY)),
    ("adaptiveQ", 73, Toggle),
    ("character", 74, Choice(CHARACTER)),
    ("soloBand", 72, Integer),
    ("collision", 70, Toggle),
    ("analyzerTiltDb", 67, Tilt),
    ("analyzerSpeed", 68, Choice(SPEEDS)),
    ("analyzerFreeze", 69, Toggle),
    ("pianoRuler", 71, Toggle),
    ("labels", 62, Toggle),
];

pub(super) fn specs(fields: &[(&str, usize, Field)]) -> Vec<Value> {
    fields
        .iter()
        .map(|(name, _, field)| {
            let kind = match field {
                Number | Tilt => "number",
                Integer | Slope | Range => "integer",
                Toggle | Brickwall => "boolean",
                _ => "string",
            };
            let description = match field {
                Choice(names) => Some(names.join(" | ")),
                Slope => Some("6, 12, 18, 24, 36, 48, 72 or 96 dB/oct".into()),
                Range => Some("60, 90 or 120 dB".into()),
                Tilt => Some("0, 1.5, 3, 4.5 or 6 dB".into()),
                BandKey => Some("Self | Ext".into()),
                Label => Some("One line, up to 24 characters".into()),
                Note => Some("Up to 2000 characters".into()),
                _ => None,
            };
            json!({"name":name,"type":kind,"description":description,"required":false})
        })
        .collect()
}

pub(super) fn profile() -> Value {
    let readouts = [
        ("summary", "string"),
        ("live", "string"),
        ("scalePercent", "number"),
        ("outputDb", "number"),
        ("autoGain", "boolean"),
        ("autoGainNowDb", "number"),
        ("analyzer", "string"),
        ("analyzerRangeDb", "integer"),
        ("analyzerPeak", "boolean"),
        ("inputPeakDb", "number"),
        ("outputPeakDb", "number"),
        ("sampleRate", "number"),
        ("bands", "array"),
        ("spectrumValid", "boolean"),
        ("inputSpectrum", "array"),
        ("outputSpectrum", "array"),
        ("phaseMode", "string"),
        ("linearQuality", "string"),
        ("adaptiveQ", "boolean"),
        ("character", "string"),
        ("soloBand", "integer"),
        ("collision", "boolean"),
        ("sidechainSourceTrackId", "integer"),
        ("latencySamples", "integer"),
    ]
    .map(|(name, kind)| json!({"name":name,"type":kind}));
    json!({"slug":SLUG,"version":1,
        "guide":"Read eight bands and their effective gains. Live meters and spectra require an audio observer.",
        "setGuide":"Scale 0..200%, output ±24 dB, soloBand 0 (off) or 1..8.",
        "values":specs(GLOBALS),"readouts":readouts,"readOptions":[],"actions":[],
        "parts":[{"name":"band","count":8,"indexType":"integer","indexDescription":"Band 1..8",
            "guide":"Only supplied fields change. Pass on=true to enable. Frequency 20..20000 Hz, gain ±30 dB, Q 0.025..40. Brickwall overrides slope.",
            "values":specs(&band_fields(0))}]
    })
}

pub(super) fn changes(
    target: &Resolved<'_>,
    parameters: &[Value],
    args: &Value,
) -> Result<Vec<Command>, String> {
    let band = match &args["part"] {
        Value::Null if args["partIndex"].is_null() => None,
        Value::String(name) if name.eq_ignore_ascii_case("band") => {
            let index = args["partIndex"]
                .as_u64()
                .filter(|n| (1..=8).contains(n))
                .ok_or("partIndex: expected band 1..8")?;
            Some(index as usize - 1)
        }
        _ => return Err("Expected part 'band' and partIndex 1..8".into()),
    };
    let dynamic = dynamic_eq::supports(target);
    let (bands, globals) = if dynamic {
        (
            dynamic_eq::band_fields as fn(usize) -> _,
            dynamic_eq::GLOBALS,
        )
    } else {
        (band_fields as fn(usize) -> _, GLOBALS)
    };
    let fields: Option<Vec<_>> = band.map(bands);
    let fields = fields.as_deref().unwrap_or(globals);
    let device = target.id;
    let mut commands = Vec::new();
    let set = |index, value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    let values = &args["values"];
    if !values.is_null() {
        let object = values.as_object().ok_or("values: expected an object")?;
        for (key, value) in object {
            let &(_, index, ref field) = fields
                .iter()
                .find(|(name, _, _)| key == name)
                .ok_or_else(|| format!("values.{key}: unknown EQ field"))?;
            if value.is_null() {
                continue;
            }
            let invalid = || format!("values.{key}: invalid EQ value");
            let number = match field {
                Number => value.as_f64().ok_or_else(invalid)?,
                Integer => value.as_i64().ok_or_else(invalid)? as f64,
                Toggle => u8::from(value.as_bool().ok_or_else(invalid)?) as f64,
                Choice(names) => {
                    let text = value.as_str().ok_or_else(invalid)?.trim();
                    let phase;
                    let text = if key == "phaseMode" {
                        phase = text
                            .to_ascii_lowercase()
                            .replace(" latency", "")
                            .replace(" phase", "");
                        phase.trim()
                    } else {
                        text
                    };
                    names
                        .iter()
                        .position(|s| s.eq_ignore_ascii_case(text))
                        .ok_or_else(|| format!("values.{key}: expected {}", names.join(", ")))?
                        as f64
                }
                Slope => {
                    let slope = value.as_i64().ok_or_else(invalid)?;
                    if values["brickwall"] == true {
                        continue;
                    }
                    SLOPES
                        .iter()
                        .position(|s| *s == slope)
                        .ok_or_else(invalid)? as f64
                }
                Brickwall => {
                    if !value.as_bool().ok_or_else(invalid)? {
                        continue;
                    }
                    8.
                }
                Range => RANGE
                    .iter()
                    .position(|r| value.as_i64() == Some(*r))
                    .ok_or_else(invalid)? as f64,
                Tilt => {
                    let tilt = value.as_f64().ok_or_else(invalid)?;
                    (0..=4)
                        .find(|i| (f64::from(*i) * 1.5 - tilt).abs() < 0.05)
                        .ok_or_else(invalid)? as f64
                }
                BandKey => {
                    let text = value.as_str().ok_or_else(invalid)?.trim();
                    let external = text.eq_ignore_ascii_case("ext");
                    if !external && !text.eq_ignore_ascii_case("self") {
                        return Err(format!("values.{key}: expected Self, Ext"));
                    }
                    // One switch keys every band. A band can only leave it when the others keep
                    // the key on their own.
                    if !external && parameters[dynamic_eq::ALL_KEYS]["value"].as_f64() >= Some(0.5)
                    {
                        commands.push(set(dynamic_eq::ALL_KEYS, 0.));
                        commands.extend(
                            (dynamic_eq::BAND_KEYS..dynamic_eq::BAND_KEYS + 8)
                                .filter(|other| *other != index)
                                .map(|other| set(other, 1.)),
                        );
                    }
                    u8::from(external) as f64
                }
                Label | Note => {
                    value.as_str().ok_or_else(invalid)?;
                    continue;
                }
            };
            let parameter = &parameters[index];
            let number = number.clamp(
                parameter["min"].as_f64().unwrap(),
                parameter["max"].as_f64().unwrap(),
            );
            commands.push(set(index, f64::from(number as f32)));
        }
        if let Some(band) = band
            && (!values["label"].is_null() || !values["note"].is_null())
        {
            commands.push(Command::SetEqBandText {
                device,
                band,
                label: values["label"].as_str().map(str::to_owned),
                note: values["note"].as_str().map(str::to_owned),
            });
        }
    }
    if !args["raw"].is_null() || (values.is_null() && band.is_none()) {
        commands.extend(
            raw::parse(&args["raw"], parameters)?
                .into_iter()
                .map(|(index, value)| set(index, value)),
        );
    }
    Ok(commands)
}

pub(super) fn state(
    view: &mut Value,
    parameters: &[Value],
    node: &Value,
    document: &ProjectDocument,
    session: &ProjectSession,
) -> Result<(), String> {
    let bytes = read_eq_annotation_state(document, node).map_err(session_error)?;
    let text = EqAnnotations::parse(bytes.as_deref()).map_err(|_| "Invalid EQ-8 annotations")?;
    let p = |index: usize| f64::from(parameters[index]["value"].as_f64().unwrap() as f32);
    let choice = |index, max| (p(index).round_ties_even() as usize).min(max);
    let tenth = |v: f64| (v * 10.).round_ties_even() / 10.;
    let scale = f64::from((p(56) as f32).clamp(0., 200.) / 100.);
    let bands: Vec<_> = text
        .iter()
        .enumerate()
        .map(|(band, (label, note))| {
            let offset = band * 5;
            let ty = choice(offset + 1, TYPES.len() - 1);
            let gain = if matches!(ty, 1 | 2 | 4 | 7 | 8) {
                p(offset + 3)
            } else {
                0.
            };
            let slope = if matches!(ty, 0 | 1 | 2 | 4 | 5 | 7) {
                // Brickwall (8) and the steepest regular slope (7) both read back as 96.
                SLOPES[choice(40 + band, SLOPES.len() - 1)]
            } else {
                12
            };
            json!({
                "band": band + 1, "on": p(offset) > 0.5, "type": TYPES[ty],
                "freqHz": p(offset + 2).round_ties_even(),
                "gainDb": tenth(gain), "effectiveGainDb": tenth(gain * scale),
                "q": (p(offset + 4) * 100.).round_ties_even() / 100.,
                "slopeDbPerOct": slope, "channel": CHANNELS[choice(48 + band, CHANNELS.len() - 1)],
                "label": label, "note": note
            })
        })
        .collect();
    view["readouts"] = json!({
        "summary": view["summary"], "live": view["reading"],
        "scalePercent": tenth(p(56)), "outputDb": tenth(p(57)),
        "autoGain": p(58) >= 0.5, "autoGainNowDb": 0,
        "analyzer": ANALYZER[choice(59, 2)], "analyzerRangeDb": RANGE[choice(60, 2)],
        "analyzerPeak": p(61) >= 0.5, "inputPeakDb": -120, "outputPeakDb": -120,
        "sampleRate": 0, "bands": bands,
        "spectrumValid": false, "inputSpectrum": [], "outputSpectrum": [],
        "phaseMode": PHASE[choice(64, 2)], "linearQuality": QUALITY[choice(65, 3)],
        "adaptiveQ": p(73) >= 0.5, "character": CHARACTER[usize::from(p(74) >= 0.5)],
        "soloBand": choice(72, 8), "collision": p(70) >= 0.5,
        "sidechainSourceTrackId": sidechain_source(node, session).0, "latencySamples": 0
    });
    Ok(())
}
