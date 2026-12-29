// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MosaicTools and MosaicModel at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::MosaicLayout;
use std::path::Path;

use crate::multisample::mapping::note_name;

use super::{DeviceKind, ProjectDocument, ProjectSession, Resolved, Value, json};

pub(super) const SLUG: &str = "nota-mosaic";
const VOICES: [&str; 3] = ["Poly", "Mono", "Choke"];
const POLYPHONY: [i32; 4] = [16, 32, 64, 128];
const MODES: [&str; 3] = ["Sequential", "Random", "No repeat"];
const LOOPS: [&str; 3] = ["Off", "Fwd", "Ping"];
const GUIDE: &str = "Each zone maps a sample to keys and velocities. Groups share gain, tuning and round-robin steps. Release zones sound on key or pedal release. Use options.includeZones for set_mosaic_zone indices. File labels are local to the program. Sample paths stay private. RAM counts resident project audio. Without a live scope the voice count and pedal state are idle.";

pub(super) fn supports(target: &Resolved<'_>) -> bool {
    target.address.rack.is_none()
        && target.address.chain == DeviceKind::Instrument
        && target.kind == 17
}

pub(super) fn profile() -> Value {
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
    json!({"slug":SLUG,"version":1,"guide":GUIDE,"setGuide":null,"values":[],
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
