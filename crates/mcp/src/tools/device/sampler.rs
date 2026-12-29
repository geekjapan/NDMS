// SPDX-License-Identifier: AGPL-3.0-only
// Profile adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_media::Audio;
use ndms_project::PreparedAudio;
use ndms_session::{ProjectSession, SampleInstrumentKind};

use crate::host_request::HostPublications;
use crate::sample_load::SharedSample;

use super::{Command, DeviceKind, Resolved, Value, json};

const SLUG: &str = "nota-sampler";
const GUIDE: &str = "Sample readouts, positions in seconds, and waveform tools require owner-shared metadata for this prepared sample. The owner can share it on the desktop or approve an MCP sample load. live needs shared diagnostics and is null otherwise. Raw controls are normalized from 0 to 1.";
const SET_GUIDE: &str = "Numbers clamp to the supported range. Sustain and volume at or below -99 dB mute. Setting envOctaves enables envToCutoff unless explicitly set. detectRoot requires a note detected on the owner-approved sample and shared metadata. An explicit root wins.";

const LOOPS: [&str; 4] = ["Off", "Fwd", "Ping", "Rev"];
const FILTERS: [&str; 4] = ["Off", "LP", "HP", "BP"];
const VOICES: [&str; 3] = ["Poly 16", "Mono", "Choke"];
const NOTES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

const STAGES: [&str; 4] = ["attack", "decay", "sustain", "release"];
const MAX_VOICES: i32 = 16;
/// The first scope values. The peak after them clears on reading and belongs to the desktop meter.
const LIVE_VALUES: usize = 6;

#[derive(Clone, Copy)]
enum Scale {
    Position,
    Linear(f64, f64),
    Exponential(f64, f64),
    GainDb,
    GlideMs,
}

impl Scale {
    fn units(self, raw: f64, duration: f64) -> f64 {
        match self {
            Self::Position => raw * duration,
            Self::Linear(min, max) => min + raw * (max - min),
            Self::Exponential(min, max) => min * (max / min).powf(raw),
            Self::GainDb if raw <= 1e-5 => -100.,
            Self::GainDb => 20. * raw.log10(),
            Self::GlideMs if raw <= f64::from(0.001_f32) => 0.,
            Self::GlideMs => 2000_f64.powf(raw),
        }
    }

    fn normalized(self, value: f64, duration: f64) -> f64 {
        match self {
            Self::Position => value / duration,
            Self::Linear(min, max) => (value - min) / (max - min),
            Self::Exponential(min, max) => (value.max(min) / min).ln() / (max / min).ln(),
            Self::GainDb if value <= -99. => 0.,
            Self::GainDb => 10_f64.powf(value.min(0.) / 20.),
            Self::GlideMs if value <= 0.5 => 0.,
            Self::GlideMs => (value.ln() / 2000_f64.ln()).max(0.002),
        }
        .clamp(0., 1.)
    }
}

const PERCENT: Scale = Scale::Linear(0., 100.);
const MIDI_ROOT: &str = "MIDI note name or integer from 0 to 127";
#[rustfmt::skip]
const NUMBERS: &[(&str, &str, Scale, i32, &str)] = &[
    ("startSec", "start", Scale::Position, 3, "Sample start, seconds"),
    ("endSec", "end", Scale::Position, 3, "Sample end, seconds"),
    ("loopStartSec", "loopstart", Scale::Position, 3, "Loop start, seconds"),
    ("loopEndSec", "loopend", Scale::Position, 3, "Loop end, seconds"),
    ("crossfadeMs", "loopxfade", Scale::Linear(0., 200.), 1, "0 to 200 ms"),
    ("gainDb", "gain", Scale::Linear(-24., 24.), 1, "-24 to +24 dB"),
    ("transposeSt", "transpose", Scale::Linear(-24., 24.), 2, "-24 to +24 semitones"),
    ("detuneCents", "detune", Scale::Linear(-50., 50.), 1, "-50 to +50 cents"),
    ("pitchKeytrackPercent", "pitchtrack", PERCENT, 1, "0 to 100%"),
    ("attackMs", "attack", Scale::Exponential(0.5, 4000.), 1, "0.5 to 4000 ms"),
    ("decayMs", "decay", Scale::Exponential(2., 6000.), 1, "2 to 6000 ms"),
    ("sustainDb", "sustain", Scale::GainDb, 1, "-100 to 0 dB"),
    ("releaseMs", "release", Scale::Exponential(2., 6000.), 1, "2 to 6000 ms"),
    ("velocityPercent", "velamount", PERCENT, 1, "0 to 100%"),
    ("cutoffHz", "cutoff", Scale::Exponential(20., 20000.), 0, "20 to 20000 Hz"),
    ("resonancePercent", "resonance", PERCENT, 1, "0 to 100%"),
    ("filterKeytrackPercent", "keytrack", PERCENT, 1, "0 to 100%"),
    ("envOctaves", "envamount", Scale::Linear(-6., 6.), 2, "-6 to +6 octaves"),
    ("glideMs", "glide", Scale::GlideMs, 1, "Off at 0, up to 2000 ms"),
    ("volumeDb", "volume", Scale::GainDb, 1, "-100 to 0 dB"),
    ("panPercent", "pan", Scale::Linear(-100., 100.), 0, "-100 to +100%"),
    ("outputPercent", "output", PERCENT, 1, "0 to 100%"),
];
const OTHER_VALUES: &[(&str, &str, &str)] = &[
    ("loop", "string", "Off, Fwd, Ping or Rev"),
    ("reverse", "boolean", "Reverse sample playback"),
    (
        "trimSilence",
        "boolean",
        "Trim the sample at -48 dB relative to peak",
    ),
    (
        "snapToZero",
        "boolean",
        "Snap sample and loop positions to zero crossings",
    ),
    (
        "detectRoot",
        "boolean",
        "Read the root from the original file name if available",
    ),
    ("root", "string", MIDI_ROOT),
    ("filter", "string", "Off, LP, HP, BP or Notch"),
    ("envToCutoff", "boolean", "Enable the filter envelope"),
    ("voices", "string", "Poly, Mono or Choke"),
];

pub(super) fn supports(target: &Resolved<'_>) -> bool {
    target.address.rack.is_none()
        && target.address.chain == DeviceKind::Instrument
        && target.kind == 1
}

pub(super) fn identify(identity: &mut Value) {
    identity["profile"] = json!(SLUG);
    identity["profileVersion"] = json!(1);
}

pub(super) fn profile() -> Value {
    let values = NUMBERS
        .iter()
        .map(|&(name, _, _, _, description)| (name, "number", description))
        .chain(OTHER_VALUES.iter().copied())
        .map(|(name, kind, description)| {
            json!({"name":name,"type":kind,"description":description,"required":false})
        })
        .collect::<Vec<_>>();
    let readouts = [
        ("summary", "string"),
        ("guide", "string"),
        ("hasSample", "boolean"),
        ("sampleName", "string"),
        ("durationSec", "number"),
        ("channels", "integer"),
        ("sampleRate", "number"),
        ("detectedRoot", "string"),
        ("soundStartSec", "number"),
        ("soundEndSec", "number"),
        ("values", "object"),
        ("live", "object"),
    ]
    .map(|(name, kind)| json!({"name":name,"type":kind}));
    json!({"slug":SLUG,"version":1,"guide":GUIDE,"setGuide":SET_GUIDE,
        "values":values,"parts":[],"readouts":readouts,"readOptions":[],"actions":[]})
}

pub(super) fn sample<'a>(
    target: &Resolved<'_>,
    session: &'a ProjectSession,
    host: &'a HostPublications,
) -> Option<SharedSample<'a>> {
    if !supports(target) {
        return None;
    }
    let (sample, _) = crate::sample_load::approved_sample(
        session,
        host,
        target.address.track,
        SampleInstrumentKind::Sampler,
    )?;
    (sample.asset.audio().frames.len() <= PreparedAudio::MAX_VERIFIED_FRAMES).then_some(sample)
}

fn duration(asset: &PreparedAudio) -> f64 {
    let audio = asset.audio();
    audio.frames.len() as f64 / f64::from(audio.sample_rate)
}

fn index(parameters: &[Value], id: &str) -> usize {
    parameters
        .iter()
        .position(|param| param["id"] == id)
        .expect("Sampler profile control is registered")
}

fn note_name(note: u8) -> String {
    format!(
        "{}{}",
        NOTES[usize::from(note % 12)],
        i16::from(note / 12) - 1
    )
}

fn root_note(value: &Value) -> Option<u8> {
    let midi = |value: i64| u8::try_from(value).ok().filter(|&note| note <= 127);
    if let Some(note) = value.as_i64() {
        return midi(note);
    }
    let value = value.as_str()?.trim();
    if let Ok(note) = value.parse::<i64>() {
        return midi(note);
    }
    let mut chars = value.chars();
    let pitch = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let suffix = chars.as_str();
    let (accidental, octave) = if let Some(octave) = suffix.strip_prefix(['#', '♯']) {
        (1, octave)
    } else if let Some(octave) = suffix.strip_prefix(['b', '♭']) {
        (-1, octave)
    } else {
        (0, suffix)
    };
    let digits = octave.strip_prefix('-').unwrap_or(octave);
    if digits.len() != 1 || !digits.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    midi((octave.parse::<i64>().ok()? + 1) * 12 + pitch + accidental)
}

fn curve_choice(value: f64, count: usize) -> usize {
    (value as f32 * (count - 1) as f32).round() as usize
}

fn choice(value: &str, names: &[&str]) -> Option<usize> {
    (!value.is_empty()).then_some(())?;
    names
        .iter()
        .position(|name| name.to_ascii_lowercase().starts_with(value))
}

fn mono(frame: [f32; 2]) -> f32 {
    0.5 * frame[0] + 0.5 * frame[1]
}

fn trim(audio: &Audio) -> Option<(f64, f64)> {
    let frames = &audio.frames;
    let peak = frames
        .iter()
        .map(|frame| mono(*frame).abs())
        .fold(0., f32::max);
    if peak <= 1e-6 {
        return None;
    }
    let threshold = peak * 10_f32.powf(-48. / 20.);
    let audible = |frame: &[f32; 2]| mono(*frame).abs() >= threshold;
    let first = frames.iter().position(audible)?;
    let last = frames.iter().rposition(audible)?;
    (first < last).then(|| {
        let span = (frames.len() - 1) as f64;
        (first as f64 / span, ((last + 1) as f64 / span).min(1.))
    })
}

fn snap(audio: &Audio, position: f64) -> f64 {
    let frames = &audio.frames;
    let target = (position * (frames.len() - 1) as f64).round_ties_even() as usize;
    let crossing = |index: usize| {
        if index == 0 || index >= frames.len() {
            return false;
        }
        let (previous, next) = (mono(frames[index - 1]), mono(frames[index]));
        (previous <= 0. && next >= 0.) || (previous >= 0. && next <= 0.)
    };
    for distance in 0..frames.len() {
        if let Some(index) = target
            .checked_sub(distance)
            .filter(|&index| crossing(index))
        {
            return index as f64 / (frames.len() - 1) as f64;
        }
        if distance != 0 && crossing(target + distance) {
            return (target + distance) as f64 / (frames.len() - 1) as f64;
        }
    }
    position
}

pub(super) fn changes(
    target: &Resolved<'_>,
    parameters: &[Value],
    input: &Value,
    raw: &Value,
    sample: Option<SharedSample<'_>>,
) -> Result<Vec<Command>, String> {
    let asset = sample.as_ref().map(|sample| sample.asset);
    let mut edits = Vec::new();
    let mut root = None;
    if !input.is_null() {
        let fields = input.as_object().ok_or("values: expected an object")?;
        let duration = asset.map_or(0., duration);
        let current = |id| {
            parameters[index(parameters, id)]["value"]
                .as_f64()
                .unwrap_or_default()
        };
        let mut changes = std::collections::BTreeMap::new();
        let mut reverse = None;
        let mut env_to_cutoff = None;
        let (mut trim_silence, mut snap_to_zero) = (false, false);
        let mut detect_root = false;
        let mut unusable = Vec::new();
        for (key, value) in fields {
            let error = |message: &str| format!("values.{key}: {message}");
            if let Some(&(_, id, scale, _, _)) = NUMBERS.iter().find(|entry| entry.0 == key) {
                if value.is_null() {
                    continue;
                }
                let value = value
                    .as_f64()
                    .filter(|number| number.is_finite())
                    .ok_or_else(|| error("expected a finite number"))?;
                if matches!(scale, Scale::Position) && duration <= 0. {
                    unusable.push(error(
                        "requires owner-shared sample metadata for this prepared sample",
                    ));
                    continue;
                }
                changes.insert(id, scale.normalized(value, duration));
                continue;
            }
            if value.is_null() && OTHER_VALUES.iter().any(|entry| entry.0 == key) {
                continue;
            }
            let boolean = || value.as_bool().ok_or_else(|| error("expected a boolean"));
            let label = || {
                value
                    .as_str()
                    .map(|text| text.trim().to_ascii_lowercase())
                    .ok_or_else(|| error("expected a string"))
            };
            match key.as_str() {
                "loop" => {
                    let value = label()?;
                    let name = match value.as_str() {
                        "forward" => "fwd",
                        "pingpong" | "ping-pong" => "ping",
                        "reverse" => "rev",
                        "none" | "one-shot" => "off",
                        other => other,
                    };
                    if let Some(idx) = choice(name, &LOOPS) {
                        changes.insert("loopmode", [0., 0.5, 1., 0.5][idx]);
                        changes.insert("reverse", f64::from(u8::from(idx == 3)));
                    } else {
                        unusable.push(error("expected Off, Fwd, Ping or Rev"));
                    }
                }
                "reverse" => reverse = Some(boolean()?),
                "trimSilence" => trim_silence = boolean()?,
                "snapToZero" => snap_to_zero = boolean()?,
                "detectRoot" => detect_root = boolean()?,
                "root" => {
                    root = root_note(value);
                    if root.is_none() {
                        unusable.push(error(MIDI_ROOT));
                    }
                }
                "filter" => {
                    let value = label()?;
                    let name = match value.as_str() {
                        "lowpass" | "low-pass" => "lp",
                        "highpass" | "high-pass" => "hp",
                        "bandpass" | "band-pass" => "bp",
                        other => other,
                    };
                    if name == "notch" {
                        changes.insert("filternotch", 1.);
                    } else if let Some(idx) = choice(name, &FILTERS) {
                        changes.insert("filternotch", 0.);
                        changes.insert("filtertype", idx as f64 / 3.);
                    } else {
                        unusable.push(error("expected Off, LP, HP, BP or Notch"));
                    }
                }
                "envToCutoff" => env_to_cutoff = Some(boolean()?),
                "voices" => {
                    let value = label()?;
                    if let Some(idx) = choice(&value, &VOICES) {
                        changes.insert("voicemode", idx as f64 / 2.);
                    } else {
                        unusable.push(error("expected Poly, Mono or Choke"));
                    }
                }
                _ => return Err(error("unknown field")),
            }
        }
        if let Some(value) = reverse {
            changes.insert("reverse", f64::from(u8::from(value)));
        }
        if let Some(value) =
            env_to_cutoff.or_else(|| changes.contains_key("envamount").then_some(true))
        {
            changes.insert("envcutoff", f64::from(u8::from(value)));
        }
        if detect_root && fields.get("root").is_none_or(Value::is_null) {
            root = sample.and_then(|sample| sample.detected_root);
            if root.is_none() {
                unusable.push(
                    "values.detectRoot: no owner-shared note detected in the original sample file name"
                        .into(),
                );
            }
        }
        let audio = asset
            .map(PreparedAudio::audio)
            .filter(|audio| audio.frames.len() >= 2);
        if (trim_silence || snap_to_zero) && audio.is_none() {
            unusable.push("values: trimSilence and snapToZero require an owner-approved prepared in-memory sample of at least two frames".into());
        }
        // Nota names every value it cannot use and puts the whole call back
        // (SampleTools.cs:232, DeviceInterfaceTools.cs:281-288).
        if !unusable.is_empty() {
            return Err(unusable.join("; "));
        }
        if let Some(audio) = audio.filter(|_| trim_silence || snap_to_zero) {
            if trim_silence && let Some((start, end)) = trim(audio) {
                changes.insert("start", start);
                changes.insert("end", end);
            }
            if snap_to_zero {
                for id in ["start", "end", "loopstart", "loopend"] {
                    let position = changes.get(id).copied().unwrap_or_else(|| current(id));
                    changes.insert(id, snap(audio, position));
                }
            }
        }
        edits.extend(
            changes
                .into_iter()
                .map(|(id, value)| (index(parameters, id), value)),
        );
    }
    if !raw.is_null() || input.is_null() {
        edits.extend(super::raw::parse(raw, parameters)?);
    }
    let geometry =
        ["start", "end", "loopstart", "loopend", "loopmode"].map(|id| index(parameters, id));
    if edits.iter().any(|(i, _)| geometry.contains(i)) {
        let controls = geometry.map(|i| {
            edits
                .iter()
                .rfind(|(index, _)| *index == i)
                .map(|(_, value)| *value)
                .or_else(|| parameters[i]["value"].as_f64())
                .expect("Sampler geometry controls are numeric") as f32
        });
        let has_sample = target.node["sampler"]["sample"]
            .as_str()
            .is_some_and(|reference| !reference.is_empty());
        let frames = asset
            .map(|asset| asset.audio().frames.len())
            .or_else(|| (!has_sample).then_some(0));
        ndms_instruments::validate_sampler_geometry(frames, controls)
            .map_err(|error| error.to_string())?;
    }
    let mut commands = edits
        .into_iter()
        .map(|(index, value)| Command::SetDeviceParameter {
            device: target.id,
            index,
            value,
        })
        .collect::<Vec<_>>();
    if let Some(root) = root {
        commands.push(Command::SetSampleRoot {
            track: target.address.track,
            kind: ndms_session::SampleInstrumentKind::Sampler,
            root,
        });
    }
    Ok(commands)
}

fn rounded(value: f64, digits: i32) -> f64 {
    let scale = 10_f64.powi(digits);
    (value * scale).round_ties_even() / scale
}

/// The loudest voice as the instrument last reported it (SampleTools.cs:107-114).
fn live(scope: &[f32; LIVE_VALUES]) -> Value {
    let [voices, position, envelope, stage, note, cutoff] = scope.map(f64::from);
    let stage = (stage >= 0.).then_some(stage as usize);
    let note = (note >= 0.).then(|| note.round_ties_even() as u8);
    json!({
        "activeVoices":voices as i32, "maxVoices":MAX_VOICES,
        "playPosition":rounded(position, 3),
        "stage":stage.and_then(|stage| STAGES.get(stage)).unwrap_or(&"idle"),
        "envelope":rounded(envelope, 3),
        "note":note.map_or_else(|| "—".into(), note_name),
        "cutoffHz":rounded(cutoff, 0),
    })
}

pub(super) fn state(
    view: &mut Value,
    target: &Resolved<'_>,
    parameters: &[Value],
    sample: Option<SharedSample<'_>>,
) {
    let scope = target.read_instrument_scope::<LIVE_VALUES>();
    let asset = sample.as_ref().map(|sample| sample.asset);
    let detected = sample
        .as_ref()
        .and_then(|sample| sample.detected_root)
        .map(note_name);
    let duration = asset.map_or(0., duration);
    let get = |id| {
        parameters[index(parameters, id)]["value"]
            .as_f64()
            .unwrap_or_default()
    };
    let root = target.node["sampler"]["rootNote"]
        .as_i64()
        .unwrap_or(60)
        .clamp(0, 127) as u8;
    let mut values = serde_json::Map::new();
    for &(name, id, scale, digits, _) in NUMBERS {
        values.insert(
            name.into(),
            json!(rounded(scale.units(get(id), duration), digits)),
        );
    }
    let reverse = get("reverse") > 0.5;
    let loop_index = match curve_choice(get("loopmode"), 3) {
        1 if reverse => 3,
        mode => mode,
    };
    let filter = if get("filternotch") >= 0.5 {
        "Notch"
    } else {
        FILTERS[curve_choice(get("filtertype"), FILTERS.len())]
    };
    let voices = VOICES[curve_choice(get("voicemode"), VOICES.len())];
    values.insert("loop".into(), json!(LOOPS[loop_index]));
    values.insert("reverse".into(), json!(reverse));
    values.insert("root".into(), json!(note_name(root)));
    values.insert("rootMidi".into(), json!(root));
    values.insert("filter".into(), json!(filter));
    values.insert("envToCutoff".into(), json!(get("envcutoff") > 0.5));
    values.insert("voices".into(), json!(voices));

    let playback = match loop_index {
        0 if reverse => "one-shot reversed",
        0 => "one-shot",
        1 => "loop fwd",
        2 => "loop ping",
        _ => "loop rev",
    };
    let summary = format!(
        "{playback} · root {} · {voices} · filter {filter} · gain {:.1} dB",
        note_name(root),
        values["gainDb"].as_f64().unwrap_or_default()
    );
    let (sound_start, sound_end) = asset
        .and_then(|asset| trim(asset.audio()))
        .unwrap_or((0., 1.));
    view["summary"] = json!(summary);
    view["readouts"] = json!({
        "summary":summary,"guide":GUIDE,"hasSample":asset.is_some(),"sampleName":sample.as_ref().map_or("",|sample| &sample.name),
        "durationSec":rounded(duration,3),"channels":asset.map_or(0,PreparedAudio::channels),
        "sampleRate":asset.map_or(0,|asset| asset.audio().sample_rate),"detectedRoot":detected.as_deref().unwrap_or("—"),
        "soundStartSec":rounded(sound_start*duration,3),"soundEndSec":rounded(sound_end*duration,3),
        "values":values,"live":scope.as_ref().map(live)
    });
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        sync::{Arc, Mutex},
    };

    use ndms_project::ProjectDocument;
    use ndms_session::{PreparedSampleTarget, TrackId};

    use super::*;
    use crate::{
        HostAction, HostRequest, ProjectOwnerCommand, SampleDestination, SampleLoadRequest,
        Toolsets, TransportView,
        local_catalog::LocalCatalogs,
        protocol::{self, Dispatch},
    };

    fn session() -> (ProjectSession, TrackId) {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([
            {"type":1,"instrument":{"kind":1,"sampler":{"rootNote":57}}},
            {"type":1,"instrument":{"kind":10}}
        ]);
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        (session, track)
    }

    fn read(session: &ProjectSession, device: &Value, raw: bool) -> Value {
        super::super::query(
            "get_device_state",
            &json!({"device":device,"raw":raw}),
            session,
            TransportView::default(),
            &HostPublications::default(),
        )
        .unwrap()
    }

    fn edit(session: &mut ProjectSession, args: Value) -> Result<Value, String> {
        super::super::edit_parameters(
            &args,
            session,
            session.stamp(),
            TransportView::default(),
            &HostPublications::default(),
            |session, edit| edit.commit(session, None, |_| false),
        )
    }

    #[test]
    fn sampler_profile_explicit_root_wins_even_without_detected_metadata() {
        let (mut session, track) = session();
        let device = json!({"track":track,"chain":"instrument"});
        let original = read(&session, &device, true);
        let changed = edit(
            &mut session,
            json!({"device":device,"values":{"detectRoot":true,"root":47}}),
        )
        .unwrap();
        assert_eq!(changed["readouts"]["values"]["rootMidi"], 47);
        session.undo(session.stamp()).unwrap();
        assert_eq!(read(&session, &device, true), original);
    }

    #[test]
    fn sampler_profile_names_every_unusable_value_and_changes_nothing() {
        let (mut session, track) = session();
        let device = json!({"track":track,"chain":"instrument"});
        let original = read(&session, &device, true);
        let stamp = session.stamp();
        let error = edit(
            &mut session,
            json!({"device":device,"values":{
                "gainDb":6,"startSec":0.5,"loop":"spiral","root":"H2","filter":"comb",
                "voices":"Duo","trimSilence":true,"detectRoot":true
            }}),
        )
        .unwrap_err();
        for name in [
            "startSec",
            "loop",
            "root",
            "filter",
            "voices",
            "trimSilence",
        ] {
            assert!(error.contains(name), "{name}: {error}");
        }
        assert!(!error.contains("gainDb"), "{error}");
        assert_eq!(session.stamp(), stamp);
        assert_eq!(read(&session, &device, true), original);
    }

    #[test]
    fn sampler_profile_reads_the_loudest_voice_while_diagnostics_are_shared() {
        use ndms_instruments::Instrument;

        let (session, track) = session();
        let device = json!({"track":track,"chain":"instrument"});
        let row = &session.document().manifest()["tracks"][0];
        let mut instrument = Instrument::prepare(session.document(), row, 48_000).unwrap();
        let scope = instrument.observe_synth_scope().unwrap();
        let host = |playing| HostPublications {
            instruments: Some(crate::host_request::InstrumentView {
                stamp: session.stamp(),
                playing,
                sample_rate: 48_000,
                read: Arc::new({
                    let scope = scope.clone();
                    move |_: &ProjectSession, _| Some(scope.clone())
                }),
            }),
            ..Default::default()
        };
        let live = |host: &HostPublications| {
            let args = json!({"device":device});
            let view = super::super::query(
                "get_device_state",
                &args,
                &session,
                TransportView::default(),
                host,
            );
            view.unwrap()["readouts"]["live"].clone()
        };
        assert_eq!(live(&HostPublications::default()), Value::Null);
        assert_eq!(
            live(&host(true)),
            Value::Null,
            "from another transport state"
        );
        let idle = json!({"activeVoices":0,"maxVoices":16,"playPosition":-1.,"stage":"idle",
            "envelope":0.,"note":"—","cutoffHz":-1.});
        instrument.process(&mut [[0.; 2]; 64], &[]);
        assert_eq!(live(&host(false)), idle);
        assert_eq!(
            super::live(&[3., 0.123_46, 0.75, 1., 61.4, 1234.4]),
            json!({"activeVoices":3,"maxVoices":16,"playPosition":0.123,"stage":"decay",
                "envelope":0.75,"note":"C#4","cutoffHz":1234.})
        );
    }

    #[test]
    fn sampler_profile_reads_current_units_and_undoes_a_mixed_batch() {
        let (mut session, track) = session();
        let device = json!({"track":track,"chain":"instrument"});
        let original = read(&session, &device, true);
        assert_eq!(original["identity"]["profile"], "nota-sampler");
        assert_eq!(original["readouts"]["values"]["rootMidi"], 57);
        assert_eq!(original["readouts"]["values"]["root"], "A3");
        assert_eq!(original["readouts"]["values"]["cutoffHz"], 20000.);
        assert_eq!(original["readouts"]["values"]["attackMs"], 0.5);
        assert_eq!(original["readouts"]["values"]["panPercent"], 0.);
        assert_eq!(original["readouts"]["values"]["glideMs"], 0.);
        assert_eq!(original["readouts"]["hasSample"], false);
        let desc = super::super::query(
            "describe_device",
            &json!({"device":device,"limit":2}),
            &session,
            TransportView::default(),
            &HostPublications::default(),
        )
        .unwrap();
        assert_eq!(desc["profile"]["slug"], "nota-sampler");
        assert_eq!(desc["profile"]["values"].as_array().unwrap().len(), 31);
        assert_eq!(desc["parameterCount"], 62);
        assert_eq!(desc["parameters"][0]["id"], "volume");

        let edited = edit(
            &mut session,
            json!({"device":device,"values":{
            "loop":" reverse ", "crossfadeMs":50, "gainDb":12, "root":"E♭2",
            "transposeSt":-12, "detuneCents":25, "pitchKeytrackPercent":75,
            "attackMs":44.7, "decayMs":109.5, "sustainDb":-6, "releaseMs":100,
            "velocityPercent":50, "filter":"Notch", "cutoffHz":2000,
            "resonancePercent":35, "filterKeytrackPercent":60,"envOctaves":-3,
            "voices":"choke", "glideMs":500, "volumeDb":-100, "panPercent":-50,
            "outputPercent":25
        },"raw":[{"id":"output","value":0.5}]}),
        )
        .unwrap();
        assert!(edited["parameters"].is_null());
        let expected = json!({
            "startSec":0.,"endSec":0.,"loopStartSec":0.,"loopEndSec":0.,
            "loop":"Rev","reverse":true,"crossfadeMs":50.,"gainDb":12.,"root":"D#2","rootMidi":39,
            "transposeSt":-12.,"detuneCents":25.,"pitchKeytrackPercent":75.,
            "attackMs":44.7,"decayMs":109.5,"sustainDb":-6.,"releaseMs":100.,"velocityPercent":50.,
            "filter":"Notch","cutoffHz":2000.,"resonancePercent":35.,"filterKeytrackPercent":60.,
            "envToCutoff":true,"envOctaves":-3.,"voices":"Choke","glideMs":500.,
            "volumeDb":-100.,"panPercent":-50.,"outputPercent":50.
        });
        assert_eq!(edited["readouts"]["values"], expected);
        let current = read(&session, &device, true);
        assert_eq!(current["readouts"], edited["readouts"]);
        for (id, expected) in [
            ("gain", 0.75),
            ("loopmode", 0.5),
            ("reverse", 1.),
            ("filternotch", 1.),
            ("volume", 0.),
            ("pan", 0.25),
            ("output", 0.5),
        ] {
            assert_eq!(
                current["parameters"][index(current["parameters"].as_array().unwrap(), id)]["value"],
                expected
            );
        }
        assert!((current["parameters"][10]["value"].as_f64().unwrap() - 0.5).abs() < 0.0001);
        assert!((current["parameters"][15]["value"].as_f64().unwrap() - 2. / 3.).abs() < 0.000001);
        session.undo(session.stamp()).unwrap();
        assert_eq!(read(&session, &device, true), original);

        let raw = edit(
            &mut session,
            json!({"device":device,"raw":[{"id":"pan","value":1}]}),
        )
        .unwrap();
        assert_eq!(raw["parameters"][1]["value"], 1.);
        assert_eq!(raw["readouts"]["values"]["panPercent"], 100.);
    }

    #[test]
    fn sampler_profile_rejects_bad_values_without_writing_or_advancing_history() {
        let (mut session, track) = session();
        let device = json!({"track":track,"chain":"instrument"});
        let original = read(&session, &device, true);
        let stamp = session.stamp();
        for (values, raw, error) in [
            (json!({"gainDb":12,"root":"H4"}), Value::Null, "values.root"),
            (json!({"gainDb":12,"root":128}), Value::Null, "values.root"),
            (
                json!({"gainDb":12,"startSec":0.1}),
                Value::Null,
                "values.startSec",
            ),
            (
                json!({"gainDb":12,"loop":"unknown"}),
                Value::Null,
                "values.loop",
            ),
            (
                json!({"gainDb":12,"filter":"unknown"}),
                Value::Null,
                "values.filter",
            ),
            (
                json!({"gainDb":12,"envToCutoff":"false"}),
                Value::Null,
                "values.envToCutoff",
            ),
            (
                json!({"gainDb":12,"detuneCents":"3"}),
                Value::Null,
                "values.detuneCents",
            ),
            (
                json!({"gainDb":12,"damping":2}),
                Value::Null,
                "values.damping",
            ),
            (
                json!({"gainDb":12,"trimSilence":true}),
                Value::Null,
                "prepared in-memory sample",
            ),
            (
                json!({"gainDb":12,"detectRoot":true}),
                Value::Null,
                "original sample file name",
            ),
            (
                json!({"gainDb":12,"root":"F1"}),
                json!([{"id":"cutoff","value":2}]),
                "raw[0].value",
            ),
        ] {
            let rejected = edit(
                &mut session,
                json!({"device":device,"values":values,"raw":raw}),
            )
            .unwrap_err();
            assert!(rejected.contains(error), "{rejected}");
            assert_eq!(session.stamp(), stamp);
            assert_eq!(read(&session, &device, true), original);
        }
        let grain = json!({"track":session.track_id(1).unwrap(),"chain":"instrument"});
        assert!(edit(&mut session, json!({"device":grain,"values":{"gainDb":3}})).is_err());
        assert_eq!(session.stamp(), stamp);
    }

    fn approve_sample(
        session: &mut ProjectSession,
        track: TrackId,
        asset: PreparedAudio,
    ) -> LocalCatalogs {
        let stamp = session.stamp();
        let sample = SampleLoadRequest {
            reference: "ndms-sample:fixture".into(),
            display_name: "Sample 1".into(),
            stored_name: "Sample 1".into(),
            destination: SampleDestination::Instrument {
                track,
                kind: SampleInstrumentKind::Sampler,
            },
            root: 60,
            detect_root: false,
        };
        let catalogs = Arc::new(Mutex::new(LocalCatalogs {
            host: HostPublications {
                sample_info: true,
                sample_generation: Some(stamp.generation),
                sample_loads: [(sample.reference.clone(), sample.display_name.clone())].into(),
                ..Default::default()
            },
            ..Default::default()
        }));
        let (reply, mut result) = tokio::sync::oneshot::channel();
        HostRequest {
            analysis: Default::default(),
            rpc_id: json!(1),
            tool: "load_sampler_sample",
            action: HostAction::SampleLoad(sample),
            stamp,
            version: 0,
            publications: Arc::clone(&catalogs),
            owner_stamp: Arc::new(Mutex::new(Some(stamp))),
            progress: Default::default(),
            reply,
        }
        .commit_sample_load(session, asset, Some(63))
        .unwrap();
        assert_eq!(result.try_recv().unwrap()["result"]["isError"], false);
        Arc::into_inner(catalogs).unwrap().into_inner().unwrap()
    }

    fn call(
        session: &mut ProjectSession,
        catalogs: &LocalCatalogs,
        tool: &str,
        args: Value,
    ) -> Result<Value, String> {
        let request = json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":tool,"arguments":args,
                      "_meta":{"ndms.dev/expectedStamp":session.stamp()}}
        });
        let Dispatch::Project(call) = protocol::dispatch(
            request.to_string().as_bytes(),
            &Toolsets::parse("devices,instruments").unwrap(),
            &Default::default(),
            false,
            catalogs,
        ) else {
            panic!("expected a project tool");
        };
        let result = call.run(
            session,
            &mut TransportView::default(),
            None,
            catalogs,
            48_000,
            |session, _, command| match command {
                ProjectOwnerCommand::DeviceParameters(edit) => {
                    edit.commit(session, None, |_| false)
                }
                _ => unreachable!(),
            },
        );
        let text = result["result"]["content"][0]["text"].as_str().unwrap();
        if result["result"]["isError"] == true {
            Err(text.to_owned())
        } else {
            Ok(serde_json::from_str(text).unwrap())
        }
    }

    #[test]
    fn sampler_profile_validates_loop_edits_on_reopened_unshared_audio() {
        let asset = PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: 8_000,
                frames: vec![[0.25; 2]; 2],
            }),
            1,
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Synthetic.nota");
        fs::create_dir_all(bundle.join("samples")).unwrap();
        let reference = ndms_project::sample_reference(&asset.info().digest);
        fs::copy(asset.path(), bundle.join(&reference)).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":1,"instrument":{"kind":1,"sampler":{
            "sample":reference,"loop":false,"params":[1,0.5,0.5,0.5,1,1,0,0]
        }}}]);
        fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();

        let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let device = json!({"track":session.track_id(0).unwrap(),"chain":"instrument"});
        let original = read(&session, &device, true);
        let stamp = session.stamp();
        assert_eq!(original["readouts"]["hasSample"], false);
        assert_eq!(original["readouts"]["values"]["loop"], "Off");
        assert!(!session.can_undo());

        for (args, error) in [
            (
                json!({"device":device,"values":{"loop":"Fwd","gainDb":12}}),
                "empty sampler loop",
            ),
            (
                json!({"device":device,"raw":[{"id":"loopmode","value":0.5}]}),
                "empty sampler loop",
            ),
            (
                // Valid on two frames but invalid on a longer sample.
                json!({"device":device,"values":{"loop":"Fwd"},"raw":[
                    {"id":"start","value":0.25},{"id":"end","value":0.5},
                    {"id":"loopstart","value":0.625}
                ]}),
                "requires owner-shared sample metadata",
            ),
        ] {
            let rejected = edit(&mut session, args).unwrap_err();
            assert!(rejected.contains(error), "{rejected}");
            assert_eq!(session.stamp(), stamp);
            assert!(!session.can_undo());
            assert_eq!(read(&session, &device, true), original);
        }

        let changed = edit(
            &mut session,
            json!({"device":device,"values":{"loop":"Fwd"},"raw":[{"id":"start","value":0.25}]}),
        )
        .unwrap();
        assert_eq!(changed["readouts"]["values"]["loop"], "Fwd");
        assert_eq!(changed["readouts"]["hasSample"], false);
        assert_eq!(changed["readouts"]["durationSec"], 0.);
        session.undo(session.stamp()).unwrap();
        assert_eq!(read(&session, &device, true), original);

        let changed = edit(
            &mut session,
            json!({"device":device,"values":{"loop":"Fwd","gainDb":12},
                   "raw":[{"id":"loopmode","value":0}]}),
        )
        .unwrap();
        assert_eq!(changed["readouts"]["values"]["loop"], "Off");
        assert_eq!(changed["readouts"]["values"]["gainDb"], 12.);
        session.undo(session.stamp()).unwrap();
        assert_eq!(read(&session, &device, true), original);
    }

    #[test]
    fn sampler_profile_edits_prepared_audio_positions_and_staged_native_state() {
        let (mut session, track) = session();
        let device = json!({"track":track,"chain":"instrument"});
        let asset = PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: 8_000,
                frames: (0..8_000)
                    .map(|frame| {
                        let signal = match frame {
                            2_000..4_000 => 0.5,
                            4_000..6_000 => -0.5,
                            _ => 0.,
                        };
                        [signal; 2]
                    })
                    .collect(),
            }),
            1,
        )
        .unwrap();
        let (preview, _) = session
            .preview_assign_prepared_sample(
                session.stamp(),
                PreparedSampleTarget::Instrument {
                    track,
                    kind: SampleInstrumentKind::Sampler,
                },
                asset.clone(),
                60,
                "Sample 1",
            )
            .unwrap();
        session.commit_preview(preview).unwrap();
        let mut catalogs = LocalCatalogs::default();
        catalogs.host.sample_info = true;
        catalogs.host.sample_generation = Some(session.stamp().generation);
        catalogs
            .host
            .sample_loads
            .insert("ndms-sample:fixture".into(), "Sample 1".into());
        let read_private =
            |session: &mut ProjectSession, catalogs: &LocalCatalogs, device: &Value| {
                let hidden = call(
                    session,
                    catalogs,
                    "get_device_state",
                    json!({"device":device}),
                )
                .unwrap();
                let snapshot = session.stamp();
                let readback = call(
                    session,
                    catalogs,
                    "set_device_params",
                    json!({
                        "device":device,"values":{"gainDb":hidden["readouts"]["values"]["gainDb"]}
                    }),
                )
                .unwrap();
                for result in [hidden, readback] {
                    let readout = &result["readouts"];
                    assert_eq!(readout["hasSample"], false);
                    assert_eq!(readout["sampleName"], "");
                    assert_eq!(readout["channels"], 0);
                    assert_eq!(readout["detectedRoot"], "—");
                    assert_eq!(readout["sampleRate"], 0);
                    assert_eq!(readout["durationSec"], 0.);
                    assert_eq!(readout["soundStartSec"], 0.);
                    assert_eq!(readout["soundEndSec"], 0.);
                    assert_eq!(readout["values"]["endSec"], 0.);
                }
                for values in [
                    json!({"startSec":0.1,"gainDb":12}),
                    json!({"trimSilence":true}),
                    json!({"endSec":0.8}),
                    json!({"snapToZero":true}),
                    json!({"detectRoot":true}),
                ] {
                    let denied = call(
                        session,
                        catalogs,
                        "set_device_params",
                        json!({
                            "device":device,"values":values
                        }),
                    )
                    .unwrap_err();
                    assert!(denied.contains("owner"), "{denied}");
                }
                assert_eq!(session.stamp(), snapshot);
            };
        read_private(&mut session, &catalogs, &device);
        let catalogs = approve_sample(&mut session, track, asset.clone());
        let read = |session: &mut ProjectSession, device: &Value, raw: bool| {
            call(
                session,
                &catalogs,
                "get_device_state",
                json!({"device":device,"raw":raw}),
            )
            .unwrap()
        };
        let edit = |session: &mut ProjectSession, args: Value| {
            call(session, &catalogs, "set_device_params", args)
        };
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Synthetic.nota");
        fs::create_dir_all(bundle.join("samples")).unwrap();
        let reference = ndms_project::sample_reference(&asset.info().digest);
        fs::copy(asset.path(), bundle.join(&reference)).unwrap();
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"][0]["instrument"]["sampler"]["sample"] = json!(reference);
        fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
        let mut reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let reopened_track = reopened.track_id(0).unwrap();
        assert_ne!(reopened.stamp().generation, session.stamp().generation);
        let reopened_device = json!({"track":reopened_track,"chain":"instrument"});
        read_private(&mut reopened, &catalogs, &reopened_device);
        let mut current_without_receipt = catalogs.clone();
        current_without_receipt.host.sample_receipts = Arc::default();
        current_without_receipt.host.sample_generation = Some(reopened.stamp().generation);
        read_private(&mut reopened, &current_without_receipt, &reopened_device);
        let reapproved = approve_sample(&mut reopened, reopened_track, asset.clone());
        let reopened_edit = call(
            &mut reopened,
            &reapproved,
            "set_device_params",
            json!({
                "device":reopened_device,"values":{"startSec":0.125,"endSec":0.8}
            }),
        )
        .unwrap();
        assert_eq!(reopened_edit["readouts"]["hasSample"], true);
        assert_eq!(reopened_edit["readouts"]["durationSec"], 1.);
        assert_eq!(reopened_edit["readouts"]["values"]["startSec"], 0.125);
        assert_eq!(reopened_edit["readouts"]["values"]["endSec"], 0.8);

        let (mut program, _) = session.sampler_editor_program(track).unwrap();
        program.voice_limit = 8;
        session
            .apply(
                session.stamp(),
                &[Command::SetSamplerProgram {
                    device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
                    program: program.clone(),
                }],
            )
            .unwrap();
        let original = read(&mut session, &device, true);
        assert_eq!(original["readouts"]["durationSec"], 1.);
        assert_eq!(original["readouts"]["channels"], 1);
        assert_eq!(original["readouts"]["sampleRate"], 8000);
        // SampleTools.cs:111 returns the loaded sample's name. get_sampler_info shares the same one.
        assert_eq!(original["readouts"]["sampleName"], "Sample 1");
        assert!(
            !original
                .to_string()
                .contains(asset.path().to_str().unwrap())
        );
        let info = call(
            &mut session,
            &catalogs,
            "get_sampler_info",
            json!({"trackId":track}),
        );
        assert_eq!(info.unwrap()["name"], original["readouts"]["sampleName"]);
        assert_eq!(original["readouts"]["detectedRoot"], "D#4");
        assert_eq!(original["readouts"]["values"]["rootMidi"], 60);
        for (values, expected) in [
            (json!({"detectRoot":true}), 63),
            (json!({"detectRoot":true,"root":47}), 47),
        ] {
            let changed = edit(&mut session, json!({"device":device,"values":values})).unwrap();
            assert_eq!(changed["readouts"]["values"]["rootMidi"], expected);
            session.undo(session.stamp()).unwrap();
            assert_eq!(read(&mut session, &device, true), original);
        }
        assert_eq!(original["readouts"]["soundStartSec"], 0.25);
        assert_eq!(original["readouts"]["soundEndSec"], 0.75);

        let stamp = session.stamp();
        for args in [
            json!({"device":device,"values":{"startSec":1,"loop":"Fwd","gainDb":12}}),
            json!({"device":device,"values":{"startSec":0.25,"loop":"Fwd"},
                   "raw":[{"id":"start","value":1}]}),
        ] {
            assert!(
                edit(&mut session, args)
                    .unwrap_err()
                    .contains("empty sampler loop")
            );
            assert_eq!(session.stamp(), stamp);
            assert_eq!(read(&mut session, &device, true), original);
        }
        let valid = edit(
            &mut session,
            json!({
                "device":device,"values":{"startSec":1,"loop":"Fwd"},
                "raw":[{"id":"start","value":0.125}]
            }),
        )
        .unwrap();
        assert_eq!(valid["readouts"]["values"]["startSec"], 0.125);
        assert_eq!(valid["readouts"]["values"]["loop"], "Fwd");
        session.undo(session.stamp()).unwrap();

        let changed = edit(
            &mut session,
            json!({"device":device,"values":{
                "startSec":0.1,"endSec":0.9,"loopStartSec":0.45,"loopEndSec":0.72,
                "trimSilence":true,"snapToZero":true,"gainDb":6.0,
                "envToCutoff":false,"envOctaves":1.5,"root":64
            }}),
        )
        .unwrap();
        assert_eq!(changed["readouts"]["values"]["startSec"], 0.25);
        assert_eq!(changed["readouts"]["values"]["endSec"], 0.75);
        assert_eq!(changed["readouts"]["values"]["loopStartSec"], 0.5);
        assert_eq!(changed["readouts"]["values"]["loopEndSec"], 0.75);
        assert_eq!(changed["readouts"]["values"]["gainDb"], 6.);
        assert_eq!(changed["readouts"]["values"]["envToCutoff"], false);
        assert_eq!(changed["readouts"]["values"]["rootMidi"], 64);
        assert_eq!(session.sampler_editor_program(track).unwrap().0, program);
        assert_eq!(read(&mut session, &device, false), changed);
        session.undo(session.stamp()).unwrap();
        assert_eq!(read(&mut session, &device, true), original);

        let positions = edit(
            &mut session,
            json!({"device":device,"values":{
                "startSec":0.125,"endSec":0.8,"loopStartSec":0.2,"loopEndSec":0.6
            }}),
        )
        .unwrap();
        assert_eq!(positions["readouts"]["values"]["startSec"], 0.125);
        assert_eq!(positions["readouts"]["values"]["endSec"], 0.8);
        assert_eq!(positions["readouts"]["values"]["loopStartSec"], 0.2);
        assert_eq!(positions["readouts"]["values"]["loopEndSec"], 0.6);

        let mut withdrawn = catalogs.clone();
        withdrawn.host.sample_info = false;
        read_private(&mut session, &withdrawn, &device);
        withdrawn.host.sample_info = true;
        withdrawn.host.sample_loads.clear();
        read_private(&mut session, &withdrawn, &device);
        fs::write(asset.path(), b"not a WAV").unwrap();
        read_private(&mut session, &catalogs, &device);
        fs::remove_file(asset.path()).unwrap();
        read_private(&mut session, &catalogs, &device);
    }
}
