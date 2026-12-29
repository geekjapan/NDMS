// SPDX-License-Identifier: AGPL-3.0-only
// Rhythm wire shapes follow Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeSet;

use ndms_instruments::REGISTRATIONS;
use ndms_session::{
    Command, ProjectSession, RhythmEdit, RhythmRow, RhythmState, RhythmStep, Stamp,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{items, session_error, track_at};

pub(super) mod effects;
pub use effects::ScriptRhythmControlQuery;

pub(crate) const NAMES: [&str; 8] = [
    "Kick",
    "Snare",
    "Clap",
    "Rim",
    "Closed Hat",
    "Open Hat",
    "Tom",
    "Perc",
];
const ENGINES: [&str; 8] = [
    "analog", "noise", "clap", "rim", "metal", "metal", "analog", "ring",
];
const MIDI: [u8; 8] = [36, 38, 39, 37, 42, 46, 45, 41];
const BANK_LABELS: [&str; 4] = ["A", "B", "C", "D"];
const VOICE_CONTROLS: [&str; 9] = [
    "tune", "decay", "punch", "tone", "drive", "level", "pan", "start", "length",
];
const GROOVE_CONTROLS: [&str; 5] = ["swing", "humanize", "accent", "glue", "volume"];

fn parameter_index(id: &str) -> Result<usize, String> {
    REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 12)
        .and_then(|entry| {
            entry
                .parameters
                .iter()
                .position(|parameter| parameter.id == id)
        })
        .ok_or_else(|| format!("Unknown Rhythm parameter '{id}'"))
}

fn get(parameters: &[f32], id: &str) -> Result<f32, String> {
    parameters
        .get(parameter_index(id)?)
        .copied()
        .ok_or_else(|| "Incomplete Rhythm parameter state".into())
}

pub(crate) fn voice_name(name: &str) -> Result<u8, String> {
    let name = name.trim().to_ascii_lowercase();
    let invalid = || "Rhythm voice must be a number from 0 to 7 or a voice name".to_owned();
    match name.parse::<u8>() {
        Ok(index) if index < 8 => return Ok(index),
        Ok(_) => return Err(invalid()),
        _ => {}
    }
    Ok(match name.as_str() {
        "kick" | "bd" => 0,
        "snare" | "sd" => 1,
        "clap" | "cp" => 2,
        "rim" | "rimshot" | "rs" => 3,
        "ch" | "closed hat" | "closedhat" | "closed" | "hh" => 4,
        "oh" | "open hat" | "openhat" | "open" => 5,
        "tom" => 6,
        "perc" | "percussion" => 7,
        _ => return Err(invalid()),
    })
}

fn bounded(args: &Value, field: &str, max: u8) -> Result<u8, String> {
    args[field]
        .as_u64()
        .filter(|n| *n <= u64::from(max))
        .map(|n| n as u8)
        .ok_or_else(|| format!("{field} must be between 0 and {max}"))
}

fn unit(value: f64) -> Result<f32, String> {
    if value.is_finite() {
        Ok(value.clamp(0., 1.) as f32)
    } else {
        Err("Rhythm value must be finite".into())
    }
}

fn band(value: f32, low: f64, high: f64) -> f64 {
    low * (high / low).powf(f64::from(value))
}

fn tune_and_decay(voice: usize, sound: &[f32; 9], sample: bool) -> (String, String) {
    let [tune, decay, punch, ..] = *sound;
    let (text, seconds) = if sample {
        let semitones = ((f64::from(tune) - 0.5) * 24.).round_ties_even();
        let label = if semitones == 0. {
            "0".into()
        } else {
            format!("{semitones:+.0}").replace('-', "−")
        };
        (format!("{label}\u{2009}st"), band(decay, 0.05, 2.0))
    } else {
        let (low, high) = [
            (30., 120.),
            (140., 330.),
            (700., 1800.),
            (900., 2600.),
            (320., 900.),
            (320., 900.),
            (80., 300.),
            (200., 1200.),
        ][voice];
        let (min, max) = [
            (0.06, 1.2),
            (0.05, 0.5),
            (0.05, 0.4),
            (0.02, 0.12),
            (0.02, 0.16),
            (0.08, 0.7),
            (0.06, 1.2),
            (0.05, 0.6),
        ][voice];
        let length = band(decay, min, max);
        let length = if voice == 1 {
            length * (0.4 + 0.6 * (1. - f64::from(punch)))
        } else {
            length
        };
        (format!("{:.0} Hz", band(tune, low, high)), length)
    };
    let decay = if seconds < 0.9995 {
        format!("{:.0}\u{2009}ms", seconds * 1000.)
    } else {
        format!("{seconds:.2}\u{2009}s")
    };
    (text, decay)
}

fn voice_sound(parameters: &[f32], voice: usize) -> Result<([f32; 9], bool), String> {
    let mut sound = [0.; 9];
    for (value, name) in sound.iter_mut().zip(VOICE_CONTROLS) {
        *value = get(parameters, &format!("v{voice}_{name}"))?;
    }
    Ok((sound, get(parameters, &format!("v{voice}_reverse"))? >= 0.5))
}

fn pattern_text(row: &[RhythmStep; 16]) -> String {
    row.iter()
        .map(|step| match (step.on, step.accent, step.velocity < 0.45) {
            (false, _, _) => '.',
            (true, true, _) => 'X',
            (true, false, true) => 'o',
            _ => 'x',
        })
        .collect()
}

fn sample_name(instrument: &Value, voice: usize) -> Option<&str> {
    items(&instrument["voiceSamples"])
        .iter()
        .find(|sample| sample["voice"] == voice)
        .and_then(|sample| sample["sample"].as_str())
        .and_then(|reference| reference.rsplit(['/', '\\']).next())
        .filter(|name| !name.is_empty() && !name.contains(char::is_control))
}

fn percent(value: f32) -> String {
    format!("{:.0}%", f64::from(value) * 100.)
}

fn groove(parameters: &[f32]) -> Result<([f32; 5], &'static str), String> {
    let mut values = [0.; 5];
    for (value, id) in values.iter_mut().zip(GROOVE_CONTROLS) {
        *value = get(parameters, id)?;
    }
    let switch = if get(parameters, "bank_switch")? >= 0.5 {
        "pattern"
    } else {
        "step"
    };
    Ok((values, switch))
}

fn session_summary(
    state: &RhythmState,
    instrument: &Value,
    voice: usize,
) -> Result<String, String> {
    summary(
        &state.parameters,
        state.sample_sources[voice],
        sample_name(instrument, voice),
        &state.banks[usize::from(state.current_bank)][voice],
        voice,
    )
}

fn summary(
    parameters: &[f32],
    sample: bool,
    name: Option<&str>,
    row: &[RhythmStep; 16],
    voice: usize,
) -> Result<String, String> {
    let (sound, reverse) = voice_sound(parameters, voice)?;
    let (tune, _) = tune_and_decay(voice, &sound, sample);
    let mut line = if sample {
        let name = name.unwrap_or("—");
        let start = percent(sound[7]);
        let end = percent((sound[7] + sound[8]).min(1.));
        let direction = if reverse { " reversed" } else { "" };
        format!(
            "{} · sample {name} · {start} → {end}{direction} · tune {tune}",
            NAMES[voice]
        )
    } else {
        format!(
            "{} · synth {} · tune {} · decay {}",
            NAMES[voice],
            ENGINES[voice],
            percent(sound[0]),
            percent(sound[1])
        )
    };
    line.push_str(&format!(" · level {}", percent(sound[5])));
    let (values, _) = groove(parameters)?;
    for (label, value) in ["swing", "human", "glue"]
        .into_iter()
        .zip([values[0], values[1], values[3]])
    {
        if value > 0.005 {
            line.push_str(&format!(" · {label} {}", percent(value)));
        }
    }
    let steps = row
        .iter()
        .enumerate()
        .filter(|(_, step)| step.on)
        .map(|(index, step)| {
            let mark = if step.accent {
                " accent"
            } else if step.velocity < 0.45 {
                " quiet"
            } else {
                ""
            };
            format!("{}{mark}", index + 1)
        })
        .collect::<Vec<_>>();
    if steps.is_empty() {
        line.push_str(" · no steps");
    } else {
        line.push_str(&format!(" · steps {}", steps.join(" · ")));
    }
    Ok(line)
}

pub(super) fn query(
    args: &Value,
    session: &ProjectSession,
    transport: crate::TransportView,
) -> Result<Value, String> {
    let (track, node) = track_at(session, args)?;
    let state = session.rhythm_state(track).map_err(session_error)?;
    let instrument = &node["instrument"];
    let requested = args["bank"].as_u64().filter(|bank| *bank < 4);
    let bank = requested.map_or(usize::from(state.current_bank), |bank| bank as usize);
    let mut voices = Vec::with_capacity(8);
    for (voice, name) in NAMES.into_iter().enumerate() {
        let row = &state.banks[bank][voice];
        let steps = active_steps(row);
        let sample = sample_name(instrument, voice);
        let (sound, reverse) = voice_sound(&state.parameters, voice)?;
        let source = if state.sample_sources[voice] {
            "sample"
        } else {
            "synth"
        };
        let (tune, decay) = tune_and_decay(voice, &sound, state.sample_sources[voice]);
        voices.push(json!({"index":voice,"name":name,"source":source,"hasSample":sample.is_some(),
            "steps":steps,"engine":ENGINES[voice],"midiNote":MIDI[voice],"sampleName":sample.unwrap_or(""),
            "pattern":pattern_text(row),
            "sound":{"tune":sound[0],"decay":sound[1],"punch":sound[2],"tone":sound[3],"drive":sound[4],
                     "level":sound[5],"pan":sound[6],"start":sound[7],"length":sound[8],"reverse":reverse,
                     "tuneText":tune,"decayText":decay}}));
    }
    let ([swing, humanize, accent, glue, volume], bank_switch) = groove(&state.parameters)?;
    let current = session_summary(&state, instrument, usize::from(state.selected_voice))?;
    Ok(
        json!({"currentBank":state.current_bank,"selectedVoice":state.selected_voice,"bank":bank,"voices":voices,
        "summary":current,"guide":"Voice controls use v{voice}_{parameter}. Normalized bank values select A–D. Each bank has sixteen steps.",
        "swing":swing,"humanize":humanize,"accent":accent,"glue":glue,"volume":volume,
        "playingStep":(!transport.playing).then_some(-1),"soundingVoices":(!transport.playing).then_some(0),
        "playingBank":(!transport.playing).then_some(state.current_bank),"bankSwitch":bank_switch}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireStep {
    index: u8,
    velocity: f64,
    accent: bool,
}

fn empty_step() -> RhythmStep {
    RhythmStep {
        on: false,
        velocity: 0.,
        accent: false,
    }
}

fn read_row(args: &Value, voice: u8) -> Result<RhythmRow, String> {
    let wire: Vec<WireStep> = serde_json::from_value(args["onSteps"].clone())
        .map_err(|_| "Each active step needs index, velocity and accent")?;
    let mut row = RhythmRow {
        voice,
        steps: [empty_step(); 16],
    };
    let mut indices = BTreeSet::new();
    for step in wire {
        let cell = row
            .steps
            .get_mut(usize::from(step.index))
            .ok_or("Step indices must be 0..15")?;
        if !indices.insert(step.index) {
            return Err("Rhythm step indices must be unique".into());
        }
        *cell = RhythmStep {
            on: true,
            velocity: unit(step.velocity)?,
            accent: step.accent,
        };
    }
    Ok(row)
}

fn read_pattern(args: &Value) -> Result<Vec<RhythmRow>, String> {
    let values = args["rows"].as_object().ok_or("rows must be an object")?;
    if values.is_empty() || values.len() > 8 {
        return Err("Pass one to eight voice rows".into());
    }
    let mut seen = BTreeSet::new();
    values
        .iter()
        .map(|(name, value)| {
            let voice = voice_name(name)?;
            if !seen.insert(voice) {
                return Err("A voice can appear only once".into());
            }
            let mut row = RhythmRow {
                voice,
                steps: [empty_step(); 16],
            };
            let text = value
                .as_str()
                .filter(|text| text.len() <= 64)
                .ok_or("Each voice needs one bounded text row")?;
            let cells: Vec<_> = text
                .chars()
                .filter(|cell| !matches!(cell, ' ' | '|'))
                .collect();
            if cells.len() != 16 {
                return Err(format!("A Rhythm row needs sixteen steps for '{name}'"));
            }
            for (out, cell) in row.steps.iter_mut().zip(cells) {
                let (velocity, accent) = match cell {
                    '.' | '-' => continue,
                    'x' => (0.7, false),
                    'X' => (0.9, true),
                    'o' => (0.3, false),
                    _ => return Err(format!("Unknown '{cell}' in the row for '{name}'")),
                };
                *out = RhythmStep {
                    on: true,
                    velocity,
                    accent,
                };
            }
            Ok(row)
        })
        .collect()
}

fn optional_parameters(
    args: &Value,
    fields: &[&str],
    prefix: &str,
) -> Result<Vec<(usize, f32)>, String> {
    fields
        .iter()
        .filter_map(|name| args[*name].as_f64().map(|value| (*name, value)))
        .map(|(name, value)| Ok((parameter_index(&format!("{prefix}{name}"))?, unit(value)?)))
        .collect()
}

fn pattern_edit(name: &str, args: &Value) -> Result<Option<(RhythmEdit, Value)>, String> {
    let voice_index = || bounded(args, "voice", 7);
    let mut result = Value::Null;
    let edit = match name {
        "select_rhythm_bank" => RhythmEdit::SelectBank {
            bank: bounded(args, "bank", 3)?,
        },
        "select_rhythm_voice" => RhythmEdit::SelectVoice {
            voice: voice_index()?,
        },
        "clear_rhythm_bank" => RhythmEdit::ClearBank {
            bank: bounded(args, "bank", 3)?,
        },
        "clear_rhythm_voice" => RhythmEdit::ClearVoice {
            voice: voice_index()?,
        },
        "copy_rhythm_bank" => {
            let (from, to) = (bounded(args, "from", 3)?, bounded(args, "to", 3)?);
            result = json!(format!(
                "copied bank {} to {}",
                BANK_LABELS[usize::from(from)],
                BANK_LABELS[usize::from(to)]
            ));
            RhythmEdit::CopyBank { from, to }
        }
        "set_rhythm_step" => RhythmEdit::SetStep {
            voice: voice_index()?,
            index: bounded(args, "step", 15)?,
            step: RhythmStep {
                on: args["on"] == true,
                velocity: unit(args["velocity"].as_f64().unwrap_or(0.7))?,
                accent: args["accent"] == true,
            },
        },
        "set_rhythm_row" => RhythmEdit::ReplacePattern {
            rows: vec![read_row(args, voice_index()?)?],
        },
        "set_rhythm_pattern" => {
            let rows = read_pattern(args)?;
            result = json!(
                rows.iter()
                    .map(|row| format!(
                        "{} {}",
                        NAMES[usize::from(row.voice)],
                        pattern_text(&row.steps)
                    ))
                    .collect::<Vec<_>>()
                    .join(" · ")
            );
            RhythmEdit::ReplacePattern { rows }
        }
        _ => return Ok(None),
    };
    Ok(Some((edit, result)))
}

fn bind_script_rhythm_args(name: &str, args: &mut Value) -> Result<u32, String> {
    super::catalog(&crate::Toolsets::default())
        .find(|tool| tool.name == name)
        .ok_or("Unknown Rhythm script operation")?
        .bind(args)?;
    args["trackId"]
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .filter(|&id| id != 0)
        .ok_or_else(|| "Invalid Rhythm trackId".into())
}

pub fn parse_script_rhythm_audition(mut args: Value) -> Result<crate::RhythmAudition, String> {
    bind_script_rhythm_args("audition_rhythm_voice", &mut args)?;
    crate::RhythmAudition::parse(&args)
}

pub fn bind_script_rhythm_pattern(mut args: Value) -> Result<(u32, Option<u8>), String> {
    let track = bind_script_rhythm_args("get_rhythm", &mut args)?;
    let bank = if args["bank"] == -1 {
        None
    } else {
        Some(bounded(&args, "bank", 3)?)
    };
    Ok((track, bank))
}

pub fn parse_script_rhythm_edit(
    name: &str,
    mut args: Value,
) -> Result<(u32, RhythmEdit, Value), String> {
    let track = bind_script_rhythm_args(name, &mut args)?;
    let (edit, result) = pattern_edit(name, &args)?.ok_or("Unknown Rhythm script edit")?;
    Ok((track, edit, result))
}

pub fn parse_script_rhythm_control<'a>(
    name: &str,
    mut args: Value,
    controls: impl FnOnce(u32) -> Option<&'a ndms_session::ScriptRhythmControls>,
) -> Result<(u32, Option<RhythmEdit>, Value, Option<u8>), String> {
    let track = bind_script_rhythm_args(name, &mut args)?;
    if ["device", "index", "macro"]
        .iter()
        .any(|field| args[*field].as_i64().is_some_and(|index| index < -1))
    {
        return Err("Invalid Rhythm control index".into());
    }
    let controls = controls(track)
        .ok_or("Rhythm controls are unavailable within the script snapshot limit")?;
    let fx_kind = |voice, index| controls.fx_kind(voice, index);
    let mut result = Value::Null;
    let mut voice = None;
    let edit = match name {
        "set_rhythm_voice" | "set_rhythm_perform" | "set_rhythm_voice_source" => {
            if name == "set_rhythm_voice" {
                voice = Some(voice_name(args["voice"].as_str().unwrap_or_default())?);
            }
            Some(control_edit(name, &args)?)
        }
        "add_rhythm_voice_fx" | "remove_rhythm_voice_fx" | "set_rhythm_voice_fx" => {
            let parsed =
                effects::parse_fx_edit(name, &args, fx_kind, |voice| controls.fx_count(voice))?;
            result = parsed.1;
            Some(parsed.0)
        }
        "set_rhythm_macro" | "map_rhythm_macro" | "unmap_rhythm_macro" => {
            let parsed = effects::parse_macro_edit(
                name,
                &args,
                |voice, index| Ok(fx_kind(voice, index)),
                |mapping| controls.has_mapping(mapping),
                |index| controls.mapping_count(index),
            )?;
            result = parsed.1;
            parsed.0
        }
        _ => return Err("Unknown Rhythm script control".into()),
    };
    Ok((track, edit, result, voice))
}

pub fn script_rhythm_pattern_voice(voice: usize, row: &[RhythmStep; 16]) -> Value {
    json!({
        "index": voice,
        "name": NAMES[voice],
        "steps": active_steps(row),
        "pattern": pattern_text(row),
    })
}

fn active_steps(row: &[RhythmStep; 16]) -> Vec<Value> {
    row.iter()
        .enumerate()
        .filter(|(_, step)| step.on)
        .map(|(index, step)| {
            json!({
                "index": index,
                "velocity": (f64::from(step.velocity) * 1000.).round_ties_even() / 1000.,
                "accent": step.accent
            })
        })
        .collect()
}

fn control_edit(name: &str, args: &Value) -> Result<RhythmEdit, String> {
    Ok(match name {
        "set_rhythm_voice_source" => {
            let sample = match args["source"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "sample" => true,
                "synth" => false,
                _ => return Err("Rhythm voice source must be synth or sample".into()),
            };
            RhythmEdit::SetVoiceSource {
                voice: bounded(args, "voice", 7)?,
                sample,
            }
        }
        "set_rhythm_voice" => {
            let voice = voice_name(args["voice"].as_str().unwrap_or_default())?;
            let prefix = format!("v{voice}_");
            let mut values = optional_parameters(args, &VOICE_CONTROLS, &prefix)?;
            if let Some(semitones) = args["semitones"].as_f64() {
                let tune = parameter_index(&format!("{prefix}tune"))?;
                values.retain(|(index, _)| *index != tune);
                values.push((tune, unit(0.5 + semitones / 24.)?));
            }
            if let Some(reverse) = args["reverse"].as_bool() {
                values.push((
                    parameter_index(&format!("{prefix}reverse"))?,
                    f32::from(u8::from(reverse)),
                ));
            }
            RhythmEdit::SetParameters { values }
        }
        "set_rhythm_perform" => {
            let mut values = optional_parameters(args, &GROOVE_CONTROLS, "")?;
            if let Some(bank_switch) = args["bankSwitch"].as_str() {
                let switch = match bank_switch.to_ascii_lowercase().as_str() {
                    "step" => 0.,
                    "pattern" => 1.,
                    _ => return Err("Rhythm bankSwitch must be step or pattern".into()),
                };
                values.push((parameter_index("bank_switch")?, switch));
            }
            RhythmEdit::SetParameters { values }
        }
        _ => return Err("Unknown Rhythm edit".into()),
    })
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let (track, _) = track_at(session, args)?;
    let text_voice = || voice_name(args["voice"].as_str().unwrap_or_default());
    let (edit, mut result) = if let Some(parsed) = pattern_edit(name, args)? {
        parsed
    } else {
        (control_edit(name, args)?, Value::Null)
    };
    let preview = session
        .preview(stamp, &[Command::EditRhythm { track, edit }])
        .map_err(session_error)?;
    if matches!(name, "set_rhythm_voice" | "set_rhythm_perform") {
        let state = preview.rhythm_state(track).map_err(session_error)?;
        if name == "set_rhythm_voice" {
            let index = session.track_index(track).ok_or("Unknown track")?;
            let instrument = &preview.document().manifest()["tracks"][index]["instrument"];
            result = json!(session_summary(
                &state,
                instrument,
                usize::from(text_voice()?)
            )?);
        } else {
            result = json!(perform_summary(&state.parameters)?);
        }
    }
    session.commit_preview(preview).map_err(session_error)?;
    Ok(result)
}

fn perform_summary(parameters: &[f32]) -> Result<String, String> {
    let (values, switch) = groove(parameters)?;
    let mut descriptions = GROOVE_CONTROLS
        .into_iter()
        .zip(values)
        .map(|(field, value)| format!("{field} {}", percent(value)))
        .collect::<Vec<_>>();
    descriptions.push(format!("bank switch {switch}"));
    Ok(descriptions.join(" · "))
}

pub fn script_rhythm_control_summary(
    controls: &ndms_session::ScriptRhythmControls,
    voice: Option<(u8, &[RhythmStep; 16])>,
) -> Result<Value, String> {
    let parameters = controls.parameters();
    if let Some((voice, row)) = voice {
        return summary(
            parameters,
            controls.is_sample(voice),
            None,
            row,
            usize::from(voice),
        )
        .map(Value::String);
    }
    perform_summary(parameters).map(Value::String)
}
