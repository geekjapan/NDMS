// SPDX-License-Identifier: AGPL-3.0-only
// Based on the audio profiles of DeviceTools at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Profiles of the effects whose readings follow one shape: a saved control or a meter per name.

use super::{Command, DeviceKind, ProjectSession, Resolved, TrackId, Value, json, raw};
use super::{actions, sidechain_source, text::Reader};

mod readings;
use readings::{Reading, read, scope_length};
pub(super) use readings::{round, tenth};

type Entry = (&'static str, Value);

const WAVES: &[&str] = &["Sine", "Triangle", "Saw"];
const LEVEL_SCALES: &[&str] = &["Momentary", "ShortTerm", "Integrated"];
const CHORUS_MODES: &[&str] = &["Classic", "Ensemble", "Vibrato"];
const PHASER_STAGES: [i64; 5] = [2, 4, 6, 8, 12];
const FLANGER_DIVISIONS: &[&str] = &[
    "2/1", "1/1", "1/2", "1/4D", "1/4", "1/4T", "1/8", "1/8T", "1/16",
];
const PHASER_DIVISIONS: &[&str] = &[
    "4/1", "2/1", "1/1", "1/2", "1/4D", "1/4", "1/4T", "1/8", "1/16",
];
const CHORUS_DIVISIONS: &[&str] = &[
    "4/1", "2/1", "1/1", "1/2", "1/4", "1/4T", "1/8", "1/8T", "1/16",
];

const LEVEL_AUTO: usize = 2;
const LEVEL_MANUAL_GAIN: usize = 9;
/// The meter with the gain that Auto applies now.
const LEVEL_CORRECTION: usize = 12;

/// How a value in units becomes the normalized control.
enum Field {
    /// The lowest and highest value, spread evenly.
    Linear(f64, f64),
    /// The lowest and highest value, spread evenly by ratio.
    Ratio(f64, f64),
    /// A free rate, which turns off the sync switch at this index.
    Rate(usize),
    /// A note length, which turns on the sync switch at this index.
    Division(&'static [&'static str], usize),
    Toggle,
    /// Names, and shorter spellings that Nota also takes.
    Choice(&'static [&'static str], &'static [&'static str]),
    Stages,
    /// Off below 20 Hz.
    HighPass,
    LevelMode,
    KeyTrack,
}
use Field::*;

// Each table keeps Nota's order: a division wins over a rate and a sync switch, and a Level takes
// over the gain that it rides when it changes to Manual.
const LEVEL: &[(&str, usize, Field)] = &[
    ("targetLufs", 0, Linear(-36., 0.)),
    ("scale", 1, Choice(LEVEL_SCALES, &["mom", "short", "integ"])),
    ("response", 4, Choice(&["Fast", "Slow"], &[])),
    ("windowSeconds", 5, Ratio(0.4, 10.)),
    ("maxGainDb", 6, Linear(0., 24.)),
    ("trimDb", 3, Linear(-12., 12.)),
    ("manualGainDb", LEVEL_MANUAL_GAIN, Linear(-24., 24.)),
    ("truePeakSafe", 7, Toggle),
    ("ceilingDbtp", 8, Linear(-6., 0.)),
    ("mode", LEVEL_AUTO, LevelMode),
    ("referenceTrackId", 0, KeyTrack),
];
const FLANGER: &[(&str, usize, Field)] = &[
    ("waveform", 5, Choice(WAVES, &["sin", "tri", "sawtooth"])),
    ("rateHz", 0, Rate(6)),
    ("sync", 6, Toggle),
    ("division", 7, Division(FLANGER_DIVISIONS, 6)),
    ("stereoDeg", 8, Linear(0., 180.)),
    ("delayMs", 1, Ratio(0.1, 8.)),
    ("depthPercent", 2, Linear(0., 100.)),
    ("feedbackPercent", 3, Linear(-95., 95.)),
    ("mixPercent", 4, Linear(0., 100.)),
];
const PHASER: &[(&str, usize, Field)] = &[
    ("stages", 9, Stages),
    ("waveform", 5, Choice(WAVES, &["sin", "tri", "sawtooth"])),
    ("rateHz", 0, Rate(6)),
    ("sync", 6, Toggle),
    ("division", 7, Division(PHASER_DIVISIONS, 6)),
    ("stereoDeg", 8, Linear(0., 180.)),
    ("centerHz", 1, Ratio(50., 5000.)),
    ("depthOctaves", 2, Linear(0., 3.)),
    ("feedbackPercent", 3, Linear(-95., 95.)),
    ("mixPercent", 4, Linear(0., 100.)),
];
const CHORUS: &[(&str, usize, Field)] = &[
    ("mode", 1, Choice(CHORUS_MODES, &[])),
    ("rateHz", 0, Rate(2)),
    ("sync", 2, Toggle),
    ("division", 3, Division(CHORUS_DIVISIONS, 2)),
    ("offsetDeg", 4, Linear(0., 180.)),
    ("hpfHz", 5, HighPass),
    ("amountPercent", 6, Linear(0., 100.)),
    ("feedbackPercent", 7, Linear(-90., 90.)),
    ("widthPercent", 8, Linear(0., 200.)),
    ("warmthPercent", 9, Linear(0., 100.)),
    ("mixPercent", 10, Linear(0., 100.)),
];

pub(super) struct Profile {
    kind: i32,
    slug: &'static str,
    guide: &'static str,
    set_guide: Option<&'static str>,
    fields: &'static [(&'static str, usize, Field)],
}

const fn reading_only(kind: i32, slug: &'static str, guide: &'static str) -> Profile {
    Profile {
        kind,
        slug,
        guide,
        set_guide: None,
        fields: &[],
    }
}

const PROFILES: &[Profile] = &[
    reading_only(
        1,
        "nota-compressor",
        "Read the gain reduction, the peak and 300 ms RMS levels, the detector's key after its filters and gain, the effective attack and release, and how often and how far the reduction rose in the last 2 s.",
    ),
    reading_only(
        4,
        "nota-utility",
        "Read the levels on the chosen meter (LUFS-S, Peak or RMS) before and after the device, true peak, correlation, width, balance, the auto match and limiter gains, and pan, width and correlation in eight bands.",
    ),
    reading_only(
        6,
        "nota-valve",
        "Read the model's distortion and harmonics 2..7 of a test tone, aliasing, gate, auto compensation, and the tone stack and cabinet responses at eight frequencies.",
    ),
    reading_only(
        7,
        "nota-auto-filter",
        "Read the moving cutoff with its note, the base cutoff, resonance, the envelope and whether Hold keeps it, the LFO, the onsets counted at -24 dBFS, and the cutoff's range over the last 2 s.",
    ),
    reading_only(
        8,
        "nota-vintage",
        "Read the character, distortion and harmonics of a test tone, wow and flutter with the pitch range of the last 4 s, the band limit, hiss, and the tape delay.",
    ),
    reading_only(
        9,
        "nota-orbit",
        "Read the LFO, the left and right gains and the pan that it makes, the lowest gain, the phase in a window of two cycles, and the levels.",
    ),
    reading_only(
        10,
        "nota-auto-shift",
        "Read the detected and target notes, the correction, the active scale, the sung pitch classes with the best and second key, the MIDI source with its held note, and the last 2 s of pitch in 16 steps.",
    ),
    reading_only(
        11,
        "nota-beat-repeat",
        "Read whether it captures or repeats, the pass, the slice and interval, the repeat's gain, pitch and filter, the levels, and a timeline of the last beats in 32 steps.",
    ),
    reading_only(
        12,
        "nota-crush",
        "Read the bit depth with its noise, the sample rate with its images, the levels, added content (THD+N), folds, auto gain, and the spectrum before and after in 20 bands.",
    ),
    reading_only(
        14,
        "nota-ceiling",
        "Read the gain reduction now, over the window and since the reset, the peaks and true peak, the release range, loudness against the target, and histories of level (4 s) and loudness (60 s).",
    ),
    Profile {
        kind: 18,
        slug: "nota-level",
        guide: "Read the mode and its state, the target or the reference track, the loudness before and after on each scale, the correction, what limits it, and the limiter. LUFS read -120 until measured.",
        set_guide: Some(
            "Target -36..0 LUFS, window 0.4..10 s, max gain 0..24 dB, trim ±12 dB, manual gain ±24 dB, ceiling -6..0 dBTP. Changing to Manual keeps the gain that Auto applied. referenceTrackId makes a track's loudness the target; -1 returns to the fixed target.",
        ),
        fields: LEVEL,
    },
    reading_only(
        19,
        "nota-shutter",
        "Read the gate's state, gain and reduction, the detector against its thresholds, how long and how often it opened, the key track, the last second in 16 steps, and the pattern's position.",
    ),
    reading_only(
        22,
        "nota-lens",
        "Read the loudest peaks with their notes, 31 third-octave levels, the scope's measurements and the cursors. The result follows the Lens's own size, window, averaging, tilt, source and Freeze.",
    ),
    Profile {
        kind: 23,
        slug: "nota-flanger",
        guide: "Read the LFO, the delay and its sweep in ms, the first notch and its range, how deep the notches and how high the peaks are, and the levels.",
        set_guide: Some(
            "rateHz 0.02..8 turns sync off, division turns it on. Stereo 0..180°, delay 0.1..8 ms, depth and mix 0..100%, feedback ±95%.",
        ),
        fields: FLANGER,
    },
    Profile {
        kind: 24,
        slug: "nota-phaser",
        guide: "Read the stages and notches, the LFO, the sweep of the center in Hz, the first notch and its range, how deep the notches and how high the peaks are, and the levels.",
        set_guide: Some(
            "rateHz 0.02..8 turns sync off, division turns it on. Stereo 0..180°, center 50..5000 Hz, depth 0..3 octaves, feedback ±95%, mix 0..100%.",
        ),
        fields: PHASER,
    },
    Profile {
        kind: 25,
        slug: "nota-chorus",
        guide: "Read the mode and its voices with their delay and detune now, the LFO, the high-pass, the sweep in ms, and the levels.",
        set_guide: Some(
            "rateHz 0.02..8 turns sync off, division turns it on. Offset 0..180°, high-pass 0 (off) or 20..2000 Hz, amount, warmth and mix 0..100%, feedback ±90%, width 0..200%.",
        ),
        fields: CHORUS,
    },
];

pub(super) fn find(kind: DeviceKind, code: i32) -> Option<&'static Profile> {
    (kind == DeviceKind::Audio).then(|| PROFILES.iter().find(|profile| profile.kind == code))?
}

pub(super) fn profile(device: &Resolved<'_>) -> Option<&'static Profile> {
    device
        .address
        .rack
        .is_none()
        .then(|| find(device.address.chain, device.kind))?
}

impl Profile {
    pub(super) fn identify(&self, identity: &mut Value) {
        identity["profile"] = json!(self.slug);
        identity["profileVersion"] = json!(1);
    }

    /// Whether `values` may hold units. The other profiles only read.
    pub(super) fn sets_units(&self) -> bool {
        !self.fields.is_empty()
    }

    pub(super) fn describe(&self) -> Value {
        // The names and types come from a reading of the device at rest, so they cannot differ.
        let parameters: Vec<_> = u32::try_from(self.kind)
            .ok()
            .and_then(ndms_effects::builtin_parameters)
            .into_iter()
            .flatten()
            .map(|parameter| parameter.default)
            .collect();
        let rest = Reading {
            parameters: &parameters,
            scope: &[],
            text: &|_| String::new(),
            key_source: json!(-1),
            key_name: "none".into(),
            bypassed: false,
        };
        let readouts: Vec<_> = read(self.kind, &rest)
            .into_iter()
            .map(|(name, value)| {
                let kind = match value {
                    Value::String(_) => "string",
                    Value::Bool(_) => "boolean",
                    Value::Array(_) => "array",
                    Value::Number(number) if number.is_f64() => "number",
                    Value::Number(_) => "integer",
                    Value::Object(_) | Value::Null => "object",
                };
                json!({"name":name,"type":kind})
            })
            .collect();
        json!({
            "slug":self.slug, "version":1, "guide":self.guide, "setGuide":self.set_guide,
            "values":self.specs(), "parts":[], "readouts":readouts, "readOptions":[],
            "actions":actions::named(self.kind)
        })
    }

    fn specs(&self) -> Vec<Value> {
        self.fields
            .iter()
            .map(|(name, _, field)| {
                let (kind, description) = match field {
                    Linear(low, high) | Ratio(low, high) => ("number", format!("{low}..{high}")),
                    Rate(_) => ("number", "0.02..8 Hz, sets free run".into()),
                    Division(names, _) => ("string", format!("{}, sets sync", names.join(" | "))),
                    Toggle => ("boolean", String::new()),
                    Choice(names, _) => ("string", names.join(" | ")),
                    Stages => ("integer", "2, 4, 6, 8 or 12".into()),
                    HighPass => ("number", "0 (off) or 20..2000 Hz".into()),
                    LevelMode => ("string", "Auto | Manual".into()),
                    KeyTrack => ("integer", "Track id, or -1 for none".into()),
                };
                let description = Some(description).filter(|text| !text.is_empty());
                json!({"name":name,"type":kind,"description":description,"required":false})
            })
            .collect()
    }

    pub(super) fn changes(
        &self,
        target: &Resolved<'_>,
        parameters: &[Value],
        args: &Value,
        reader: &Reader,
    ) -> Result<Vec<Command>, String> {
        let parsed = self.parse_values(parameters, &args["values"], Some(reader))?;
        let mut commands: Vec<_> = parsed
            .writes
            .into_iter()
            .map(|(index, value)| Command::SetDeviceParameter {
                device: target.id,
                index,
                value,
            })
            .collect();
        if let Some(source) = parsed.key_track {
            commands.push(Command::SetTrackSidechain {
                track: target.address.track,
                device_index: usize::try_from(target.address.index).ok(),
                source,
                part: None,
                tap_pre: None,
                gain_db: None,
            });
        }
        if !args["raw"].is_null() {
            commands.extend(raw::parse(&args["raw"], parameters)?.into_iter().map(
                |(index, value)| Command::SetDeviceParameter {
                    device: target.id,
                    index,
                    value,
                },
            ));
        }
        Ok(commands)
    }

    /// Parameter writes for a detached script snapshot that has no live meters or routes.
    pub(super) fn parameter_changes(
        &self,
        parameters: &[Value],
        values: &Value,
        raw_edits: &Value,
    ) -> Result<Vec<(usize, f64)>, String> {
        if !self.sets_units() {
            return Err(format!(
                "values: {} has no values in units; use raw",
                self.slug
            ));
        }
        let mut parsed = self.parse_values(parameters, values, None)?;
        if parsed.key_track.is_some() {
            return Err("values.referenceTrackId: sidechain routes require a live track".into());
        }
        if !raw_edits.is_null() {
            parsed.writes.extend(raw::parse(raw_edits, parameters)?);
        }
        Ok(parsed.writes)
    }

    fn parse_values(
        &self,
        parameters: &[Value],
        values: &Value,
        reader: Option<&Reader>,
    ) -> Result<ParsedValues, String> {
        let values = values.as_object().ok_or("values: expected an object")?;
        if let Some(key) = values
            .keys()
            .find(|key| !self.fields.iter().any(|(name, ..)| key == name))
        {
            return Err(format!("values.{key}: unknown {} field", self.slug));
        }
        let clamp = |value: f64| f64::from(value.clamp(0., 1.) as f32);
        let mut writes = Vec::new();
        let mut key_track = None;
        for &(name, index, ref field) in self.fields {
            let Some(value) = values.get(name).filter(|value| !value.is_null()) else {
                continue;
            };
            let invalid = || format!("values.{name}: invalid value");
            let number = || value.as_f64().ok_or_else(invalid);
            let choice = |names: &[&str], short: &[&str]| {
                let mut plain = value.as_str().ok_or_else(invalid)?.trim().to_owned();
                if name == "scale" {
                    plain.retain(|c| !matches!(c, '-' | ' '));
                }
                let find = |names: &[&str]| {
                    names
                        .iter()
                        .position(|name| name.eq_ignore_ascii_case(&plain))
                };
                find(names)
                    .or_else(|| find(short))
                    .map(|chosen| chosen as f64 / (names.len() - 1) as f64)
                    .ok_or_else(|| format!("values.{name}: expected {}", names.join(", ")))
            };
            let ratio = |value: f64, low: f64, high: f64| {
                (value.clamp(low, high) / low).ln() / (high / low).ln()
            };
            let raw = match *field {
                Linear(low, high) => (number()?.clamp(low, high) - low) / (high - low),
                Ratio(low, high) => ratio(number()?, low, high),
                Rate(sync) => {
                    let raw = ratio(number()?, 0.02, 8.);
                    writes.push((sync, 0.));
                    raw
                }
                Division(names, sync) => {
                    let raw = choice(names, &[])?;
                    writes.push((sync, 1.));
                    raw
                }
                Toggle => f64::from(u8::from(value.as_bool().ok_or_else(invalid)?)),
                Choice(names, short) => choice(names, short)?,
                Stages => {
                    let stages = value.as_i64().ok_or_else(invalid)?;
                    PHASER_STAGES
                        .iter()
                        .position(|&count| count == stages)
                        .ok_or_else(|| format!("values.{name}: expected 2, 4, 6, 8 or 12"))?
                        as f64
                        / 4.
                }
                HighPass => match number()? {
                    hertz if hertz < 20. => 0.,
                    hertz => ratio(hertz, 20., 2000.),
                },
                LevelMode => {
                    let auto = choice(&["Manual", "Auto"], &[])?;
                    let was_auto = parameters[index]["value"].as_f64() >= Some(0.5);
                    if auto == 0.
                        && was_auto
                        && values.get("manualGainDb").is_none_or(Value::is_null)
                        && let Some(reader) = reader
                    {
                        let mut scope = [0.; scope_length(18)];
                        if reader.scope(&mut scope) > LEVEL_CORRECTION {
                            let gain = tenth(f64::from(scope[LEVEL_CORRECTION]));
                            writes.push((LEVEL_MANUAL_GAIN, clamp(0.5 + gain / 48.)));
                        }
                    }
                    auto
                }
                KeyTrack => {
                    let source = match value.as_i64().ok_or_else(invalid)? {
                        ..0 => None,
                        _ => Some(
                            serde_json::from_value::<TrackId>(value.clone())
                                .map_err(|_| invalid())?,
                        ),
                    };
                    key_track = Some(source);
                    continue;
                }
            };
            writes.push((index, clamp(raw)));
        }
        Ok(ParsedValues { writes, key_track })
    }
}

struct ParsedValues {
    writes: Vec<(usize, f64)>,
    key_track: Option<Option<TrackId>>,
}

pub(super) fn readouts(
    kind: i32,
    parameters: &[Value],
    node: &Value,
    session: &ProjectSession,
    reader: &Reader,
) -> Value {
    let mut scope = vec![0.; scope_length(kind)];
    let count = reader.scope(&mut scope);
    scope.truncate(count);
    let (key_source, _, _) = sidechain_source(node, session);
    let key_name = match key_source.as_i64() {
        Some(id) if id >= 0 => {
            let index = node["sidechainSource"].as_u64().unwrap_or_default() as usize;
            match session.document().manifest()["tracks"][index]["name"].as_str() {
                Some(name) if !name.is_empty() => format!("track {id} ({name})"),
                _ => format!("track {id}"),
            }
        }
        _ => "none".into(),
    };
    let parameters: Vec<_> = parameters
        .iter()
        .map(|parameter| parameter["value"].as_f64().unwrap_or_default() as f32)
        .collect();
    let reading = Reading {
        parameters: &parameters,
        scope: &scope,
        text: &|id| reader.text(id),
        key_source,
        key_name,
        bypassed: node["bypassed"] == true,
    };
    let mut readouts = serde_json::Map::new();
    readouts.extend(
        read(kind, &reading)
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value)),
    );
    if !reader.plays() && readouts.contains_key("sampleRate") {
        readouts.insert("sampleRate".into(), json!(0.));
    }
    Value::Object(readouts)
}
