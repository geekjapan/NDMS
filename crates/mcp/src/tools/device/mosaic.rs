// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MosaicTools and MosaicModel at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::BTreeMap;
use std::path::Path;

use ndms_instruments::MosaicLayout;

use crate::multisample::mapping::note_name;

use super::{Command, DeviceKind, ProjectDocument, ProjectSession, Resolved, Value, json, raw};

pub(super) const SLUG: &str = "nota-mosaic";
const VOICES: [&str; 3] = ["Poly", "Mono", "Choke"];
const POLYPHONY: [i32; 4] = [16, 32, 64, 128];
const MODES: [&str; 3] = ["Sequential", "Random", "No repeat"];
const LOOPS: [&str; 3] = ["Off", "Fwd", "Ping"];
const GUIDE: &str = "Each zone maps a sample to keys and velocities. Groups share gain, tuning and round-robin steps. Release zones sound on key or pedal release. Use options.includeZones for set_mosaic_zone indices. File labels are local to the program. Sample paths stay private. RAM counts resident project audio. Without a live scope the voice count and pedal state are idle.";
const SET_GUIDE: &str = "Choose voiceMode Poly, Mono or Choke, polyphony 16, 32, 64 or 128, and perKey 1 to 4. oldFadeMs spans 1 to 200. Set releaseVolumeDb from -36 to 6 and releaseDropDb up to 24 dB after two seconds. velocityCurve spans -100 to 100 and bendSemitones 0 to 24. Use attackMs 0.5 to 4000, decayMs and releaseMs 2 to 6000, and percentages 0 to 100. Choose filter Off, LP, HP or BP and cutoffHz 20 to 20000. Set transposeSemitones from -24 to 24, glideMs up to 2000 (0 disables it), volumeDb -60 to 0.";

#[derive(Clone, Copy)]
enum Unit {
    Choice(&'static [&'static str]),
    Polyphony,
    Integer(i32, i32),
    Toggle,
    Percent,
    VelocityCurve,
    Log(f64, f64),
    ReleaseVolume,
    ReleaseDrop,
    Transpose,
    Volume,
}

use Unit::*;

const CONTROLS: &[(&str, &str, Unit)] = &[
    ("voiceMode", "voicemode", Choice(&VOICES)),
    ("polyphony", "polyphony", Polyphony),
    ("perKey", "perkey", Integer(1, 4)),
    ("oldFadeMs", "oldfade", Log(1., 200.)),
    ("releaseTriggers", "relon", Toggle),
    ("releaseVolumeDb", "relvol", ReleaseVolume),
    ("releaseDropDb", "rellen", ReleaseDrop),
    ("velocityPercent", "velamount", Percent),
    ("velocityCurve", "velcurve", VelocityCurve),
    ("pedal", "pedal", Toggle),
    ("bendSemitones", "bendrange", Integer(0, 24)),
    ("attackMs", "attack", Log(0.5, 4000.)),
    ("decayMs", "decay", Log(2., 6000.)),
    ("sustainPercent", "sustain", Percent),
    ("releaseMs", "release", Log(2., 6000.)),
    ("filter", "filtertype", Choice(&["Off", "LP", "HP", "BP"])),
    ("cutoffHz", "cutoff", Log(20., 20000.)),
    ("resonancePercent", "resonance", Percent),
    ("transposeSemitones", "transpose", Transpose),
    ("glideMs", "glide", Log(1., 2000.)),
    ("volumeDb", "volume", Volume),
];

impl Unit {
    fn kind(self) -> &'static str {
        match self {
            Choice(_) => "string",
            Polyphony | Integer(..) => "integer",
            Toggle => "boolean",
            _ => "number",
        }
    }

    fn normalize(self, value: &Value) -> Result<f64, String> {
        let integer = || {
            value
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or("expected an integer")
        };
        let number = || {
            value
                .as_f64()
                .filter(|n| n.is_finite())
                .ok_or("expected a finite number")
        };
        let raw = match self {
            Choice(names) => {
                let choice = value.as_str().ok_or("expected a string")?.trim();
                let index = names
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(choice))
                    .ok_or_else(|| format!("expected one of {}", names.join(", ")))?;
                index as f64 / (names.len() - 1) as f64
            }
            Polyphony => {
                let count = integer()?;
                let index = POLYPHONY
                    .iter()
                    .position(|&n| n == count)
                    .ok_or("expected 16, 32, 64 or 128")?;
                index as f64 / 3.
            }
            Integer(min, max) => f64::from(integer()?.clamp(min, max) - min) / f64::from(max - min),
            Toggle => f64::from(value.as_bool().ok_or("expected a boolean")?),
            Percent => number()? / 100.,
            VelocityCurve => 0.5 + number()? / 200.,
            Log(min, max) => (number()?.clamp(min, max) / min).ln() / (max / min).ln(),
            ReleaseVolume => (number()? + 36.) / 42.,
            ReleaseDrop => number()?.abs() / 24.,
            Transpose => 0.5 + number()?.round_ties_even() / 48.,
            Volume => 10f64.powf(number()?.clamp(-60., 0.) / 20.),
        };
        Ok(raw.clamp(0., 1.))
    }
}

pub(super) fn changes(
    target: &Resolved<'_>,
    parameters: &[Value],
    args: &Value,
) -> Result<Vec<Command>, String> {
    let mut writes = BTreeMap::new();
    let mut errors = Vec::new();
    if let Some(fields) = args["values"].as_object() {
        for (name, value) in fields {
            let Some(&(_, id, unit)) = CONTROLS.iter().find(|entry| entry.0 == name) else {
                errors.push(format!("values.{name}: unknown Mosaic control"));
                continue;
            };
            if value.is_null() {
                continue;
            }
            match unit.normalize(value) {
                Ok(value) => {
                    let index = parameters
                        .iter()
                        .position(|p| p["id"] == id)
                        .expect("registered Mosaic control");
                    writes.insert(index, value);
                }
                Err(message) => errors.push(format!("values.{name}: {message}")),
            }
        }
    }
    if !args["raw"].is_null() || args["values"].is_null() {
        match raw::parse(&args["raw"], parameters) {
            Ok(edits) => writes.extend(edits),
            Err(message) => errors.push(message),
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(writes
        .into_iter()
        .map(|(index, value)| Command::SetDeviceParameter {
            device: target.id,
            index,
            value,
        })
        .collect())
}

pub(super) fn supports(target: &Resolved<'_>) -> bool {
    target.address.rack.is_none()
        && target.address.chain == DeviceKind::Instrument
        && target.kind == 17
}

pub(super) fn profile() -> Value {
    let values = CONTROLS
        .iter()
        .map(|(name, _, unit)| {
            json!({"name":name,"type":unit.kind(),"description":null,"required":false})
        })
        .collect::<Vec<_>>();
    let readouts = [
        ("summary", "string"),
        ("guide", "string"),
        ("name", "string"),
        ("source", "string"),
        ("pack", "string"),
        ("loading", "string"),
        ("files", "integer"),
        ("missingFiles", "integer"),
        ("ramMb", "number"),
        ("zones", "integer"),
        ("roots", "integer"),
        ("velocityLayers", "integer"),
        ("releaseZones", "integer"),
        ("activeVoices", "integer"),
        ("voiceLimit", "integer"),
        ("perKey", "integer"),
        ("pedalDown", "boolean"),
        ("groups", "object[]"),
        ("zoneList", "object[]"),
        ("preset", "string"),
    ]
    .map(|(name, kind)| json!({"name":name,"type":kind}));
    json!({"slug":SLUG,"version":1,"guide":GUIDE,"setGuide":SET_GUIDE,"values":values,
        "parts":[],"readouts":readouts,"actions":[],
        "readOptions":[{"name":"includeZones","type":"boolean","description":null,"required":false}]})
}

pub(super) fn include_zones(options: &Value) -> Result<bool, String> {
    match options {
        Value::Null => Ok(false),
        Value::Object(fields) if fields.is_empty() => Ok(false),
        Value::Object(fields) if fields.len() == 1 && fields.contains_key("includeZones") => {
            options["includeZones"]
                .as_bool()
                .ok_or_else(|| "options.includeZones: expected boolean".into())
        }
        _ => Err("Mosaic accepts only options.includeZones".into()),
    }
}

fn groups(layout: &MosaicLayout) -> Vec<Value> {
    let mut counts = vec![(0usize, 0usize); layout.groups.len()];
    for zone in &layout.zones {
        let (total, release) = &mut counts[zone.group];
        *total += 1;
        *release += usize::from(zone.release);
    }
    layout.groups.iter().enumerate().map(|(index, group)| {
        let (zones, release) = counts[index];
        json!({"index":index,"name":label(&group.name),"zones":zones,"gainDb":group.gain_db,
            "tuneCents":group.tune_cents,"roundRobin":group.steps,"roundRobinMode":MODES[group.round_robin],
            "release":zones>0 && release == zones})
    }).collect()
}

fn zones(layout: &MosaicLayout) -> Vec<Value> {
    layout.zones.iter().enumerate().map(|(index, zone)| {
        let [low, high] = zone.keys.map(|note| note_name(note.into()));
        let [soft, loud] = zone.velocities;
        json!({"index":index,"file":format!("Sample {}",zone.file+1),
            "root":note_name(zone.root.into()),"keys":format!("{low}-{high}"),"velocity":format!("{soft}-{loud}"),
            "group":zone.group,"step":zone.step,"release":zone.release,
            "tuneCents":zone.tune_cents,"gainDb":zone.gain_db,"pan":zone.pan,
            "loop":LOOPS[usize::from(zone.loop_mode)]})
    }).collect()
}

fn label(value: &str) -> &str {
    if crate::valid_mosaic_label(value) {
        value
    } else {
        ""
    }
}

pub(super) fn state(
    target: &Resolved<'_>,
    session: &ProjectSession,
    document: &ProjectDocument,
    raw: bool,
    live: bool,
    include_zones: bool,
) -> Result<Value, String> {
    let layout = session
        .mosaic_layout(target.address.track)
        .map_err(|_| "Cannot read the Mosaic program")?;
    let parameters = target.parameters(document)?;
    let choice = |id: &str, count: usize| {
        let value = parameters
            .iter()
            .find(|p| p["id"] == id)
            .and_then(|p| p["value"].as_f64())
            .expect("registered Mosaic control");
        (value as f32 * (count - 1) as f32).round_ties_even() as usize
    };
    let voice_limit = POLYPHONY[choice("polyphony", 4)];
    let per_key = 1 + choice("perkey", 4);
    let mode = VOICES[choice("voicemode", 3)];
    let name = label(&layout.name);
    let summary = if layout.zones.is_empty() {
        "Empty · drop samples, a folder or an SFZ, or pick a preset".into()
    } else {
        let prefix = if name.is_empty() {
            String::new()
        } else {
            format!("{name} · ")
        };
        let voice = if mode == "Poly" {
            format!("Poly {voice_limit}")
        } else {
            mode.into()
        };
        format!("{prefix}{} · {voice}", layout.summary)
    };
    let source = match layout.source_kind.as_str() {
        kind @ ("sfz" | "sf2" | "folder" | "files" | "factory" | "sample") => kind,
        _ => "",
    };
    let preset = match (source, layout.source_preset) {
        ("sf2", Some((bank, program))) => format!("{bank:03}:{program:03}"),
        _ => String::new(),
    };
    let mut missing = 0;
    let mut bytes = 0u64;
    for &slot in layout.file_slots.iter().flatten() {
        let Some(file) = target.node["mosaicSamples"][slot]["sample"].as_str() else {
            missing += 1;
            continue;
        };
        if let Some((audio, channels)) = document.resident_sample(Path::new(file)) {
            bytes += audio.frames.len() as u64 * u64::from(channels) * 4;
        }
    }
    let mut view = super::state(target.identity(), raw.then_some(parameters), live);
    view["readouts"] = json!({
        "summary":summary,"guide":GUIDE,"name":name,"source":source,"pack":label(&layout.pack_id),
        "loading":if layout.file_slots.is_empty() {"empty"} else {"ready"},
        "files":layout.file_slots.len(),"missingFiles":missing,
        "ramMb":(bytes as f64 * 10.0 / 1048576.0).round_ties_even()/10.0,
        "zones":layout.zones.len(),"roots":layout.summary.roots,"velocityLayers":layout.summary.velocity_layers,
        "releaseZones":layout.summary.release_zones,"activeVoices":0,"voiceLimit":voice_limit,
        "perKey":per_key,"pedalDown":false,"zoneList":null,"preset":preset
    });
    view["readouts"]["groups"] = Value::Array(groups(&layout));
    if include_zones {
        view["readouts"]["zoneList"] = Value::Array(zones(&layout));
    }
    Ok(view)
}
