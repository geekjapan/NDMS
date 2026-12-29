// SPDX-License-Identifier: AGPL-3.0-only
// Twin wire shapes follow Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_instruments::REGISTRATIONS;
use ndms_session::twin::{
    TWIN_ROUTE_DESTINATIONS, TWIN_ROUTE_SOURCES, TwinCopy, TwinEdit, TwinPart, TwinPattern,
    TwinRoute, TwinSide, TwinStep, twin_side_value_text,
};
use ndms_session::{Command, ProjectSession, Stamp};
use serde_json::{Value, json};

use super::{Toolsets, catalog, items, session_error, track_at};

pub(super) const NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];
const TIE: u8 = 101;

fn pattern_number(args: &Value) -> Result<u8, String> {
    if args["pattern"].is_null() {
        return Ok(1);
    }
    args["pattern"]
        .as_u64()
        .filter(|pattern| (1..=8).contains(pattern))
        .map(|pattern| pattern as u8)
        .ok_or_else(|| "Twin pattern must be 1..8".into())
}

fn note_number(text: &str) -> Option<u8> {
    let (first, rest) = text.split_at_checked(1)?;
    let pitch = NAMES
        .iter()
        .position(|name| name.eq_ignore_ascii_case(first))? as i32;
    let (accidental, octave) = if let Some(octave) = rest.strip_prefix('#') {
        (1, octave)
    } else if let Some(octave) = rest.strip_prefix('b') {
        (-1, octave)
    } else {
        (0, rest)
    };
    let octave: i32 = octave.parse().ok()?;
    if !(-2..=10).contains(&octave) {
        return None;
    }
    u8::try_from((octave + 1) * 12 + pitch + accidental)
        .ok()
        .filter(|pitch| *pitch < 128)
}

pub(super) fn note_name(note: u8) -> String {
    format!(
        "{}{}",
        NAMES[usize::from(note) % 12],
        i16::from(note) / 12 - 1
    )
}

fn step_text(step: &TwinStep) -> String {
    if step.notes.is_empty() {
        return ".".into();
    }
    let notes = step
        .notes
        .iter()
        .copied()
        .map(note_name)
        .collect::<Vec<_>>()
        .join(" ");
    let gate = if step.gate == TIE {
        "tie".into()
    } else {
        format!("{}%", step.gate)
    };
    format!("{notes}:{}:{gate}", step.velocity)
}

fn read_step(row: &str) -> Result<TwinStep, String> {
    let mut step = TwinStep {
        notes: Vec::new(),
        velocity: 100,
        gate: 50,
    };
    if row == "." {
        return Ok(step);
    }
    let mut fields = row.split(':').map(str::trim);
    for name in fields.next().unwrap_or_default().split_ascii_whitespace() {
        let note = note_number(name).ok_or_else(|| format!("invalid note '{name}'"))?;
        if !step.notes.contains(&note) && step.notes.len() < 6 {
            step.notes.push(note);
        }
    }
    if let Some(velocity) = fields.next().filter(|field| !field.is_empty()) {
        step.velocity = velocity
            .parse::<i32>()
            .map_err(|_| format!("invalid velocity '{velocity}'"))?
            .clamp(1, 127) as u8;
    }
    if let Some(gate) = fields.next().filter(|field| !field.is_empty()) {
        let value = gate.strip_suffix('%').unwrap_or(gate);
        step.gate = if value.eq_ignore_ascii_case("tie") {
            TIE
        } else {
            value
                .parse::<i32>()
                .map_err(|_| format!("invalid gate '{gate}'"))?
                .clamp(1, 100) as u8
        };
    }
    if fields.next().is_some() || step.notes.is_empty() {
        return Err("expected notes with optional velocity and gate, or '.' for a rest".into());
    }
    Ok(step)
}

fn read_rows(rows: &str) -> Result<Vec<TwinStep>, String> {
    if rows.len() > 8192 {
        return Err("Twin pattern text exceeds 8192 bytes".into());
    }
    let rows = rows
        .split(['\n', '|'])
        .map(str::trim)
        .filter(|row| !row.is_empty())
        .take(65)
        .enumerate()
        .map(|(index, row)| {
            read_step(row).map_err(|error| format!("Twin pattern row {}: {error}", index + 1))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !(1..=64).contains(&rows.len()) {
        return Err("A Twin pattern must have 1..64 rows".into());
    }
    Ok(rows)
}

pub(super) fn query(args: &Value, session: &ProjectSession) -> Result<Value, String> {
    let (track, node) = track_at(session, args)?;
    let Ok(pattern) = pattern_number(args) else {
        return Ok(Value::Null);
    };
    if node["instrument"]["kind"] != 18 {
        return Ok(Value::Null);
    }
    let reading = session
        .twin_pattern(track, pattern - 1)
        .map_err(session_error)?;
    Ok(pattern_response(
        pattern,
        &reading.steps,
        &twin_motion_summary(&reading),
        reading.sequencer_on,
        reading.arpeggiator,
    ))
}

/// Format the canonical Twin read-back without a project or host capability.
pub fn pattern_response(
    pattern: u8,
    steps: &[TwinStep],
    motion: &[String],
    sequencer_on: bool,
    arpeggiator: bool,
) -> Value {
    let rows = steps.iter().map(step_text).collect::<Vec<_>>();
    json!({"pattern":pattern,"length":rows.len(),"rows":rows,"motionLanes":motion,
        "sequencerOn":sequencer_on,"kind":if arpeggiator {"arpeggiator"} else {"sequencer"}})
}

fn twin_motion_summary(reading: &TwinPattern) -> Vec<String> {
    reading
        .motion
        .iter()
        .map(|lane| {
            format!(
                "{} ({} steps{})",
                lane.id,
                lane.occupied_steps,
                if lane.smooth { ", smooth" } else { "" }
            )
        })
        .collect()
}

pub(super) const READ_GUIDE: &str = concat!(
    "Read a Nota Twin track (built-in instrument kind 18 — a 12-voice analog poly whose every sound control has a side A and ",
    "a side B, and Morph sweeps between them; two parts, Lower and Upper, layered or split). part 'lo' or 'up' picks the ",
    "part to read. Returns a summary, the parts' layout (Single / Layer / Split, split key, voice share, the part the ",
    "sequencer plays), the morph position, voice mode and voice count, the main ",
    "sound controls with both sides' values (Differs = the morph moves it), every matrix route (slot, source, destination, ",
    "depth on A and on B in %), and an id guide for set_device_params raw id. Null if the track isn't a Twin.",
);

const GUIDE: &str = concat!(
    "Ids: '<part>.<side>.<name>' for the sound (part lo = Lower, side a / b; e.g. lo.b.ldcut), '<part>.<name>' for ",
    "side-less part params (lo.morph, lo.voicemode, lo.glide, lo.vol, lo.octave), bare names for the patch (voices, padx, ",
    "bendrange; mode 0 Single / 0.5 Layer / 1 Split, splitkey = first Upper key / 127, share 0 / .25 / .5 / .75 / 1 = Lower ",
    "2 / 4 / 6 / 8 / 10 voices). ",
    "Morph 0 = side A, 1 = side B. Matrix: up to 64 routes per part, each a source, a destination and a depth per side ",
    "(−100..100 %); use set_twin_route.",
);

pub(super) fn profile_part(options: &Value) -> Result<TwinPart, String> {
    if options.as_object().is_some_and(|options| {
        options.keys().any(|key| key != "part")
            || options.get("part").is_some_and(|part| !part.is_string())
    }) {
        return Err("Twin device options accept a part of lo or up".into());
    }
    part(options)
}

pub(super) fn readouts(
    part: TwinPart,
    values: &[f32],
    routes: &[TwinRoute],
    active_voices: Option<usize>,
) -> Result<Value, String> {
    const CONTROLS: [(&str, &str); 22] = [
        ("o1wave", "Osc1 Wave"),
        ("o1level", "Osc1 Level"),
        ("o2wave", "Osc2 Wave"),
        ("o2level", "Osc2 Level"),
        ("o2coarse", "Osc2 Coarse"),
        ("sync", "Sync"),
        ("noiselevel", "Noise Level"),
        ("mmcut", "Multimode Cutoff"),
        ("mmres", "Multimode Resonance"),
        ("mmmode", "Multimode Mode"),
        ("ldcut", "Ladder Cutoff"),
        ("ldres", "Ladder Resonance"),
        ("ldslope", "Ladder Slope"),
        ("route", "Filters Route"),
        ("brute", "Filters Brute"),
        ("drive", "Filters Drive"),
        ("fenva", "FilterEnv Attack"),
        ("fenvd", "FilterEnv Decay"),
        ("aenva", "AmpEnv Attack"),
        ("aenvd", "AmpEnv Decay"),
        ("aenvs", "AmpEnv Sustain"),
        ("aenvr", "AmpEnv Release"),
    ];
    let params = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 18)
        .ok_or("Twin parameter metadata unavailable")?
        .parameters;
    let get = |id: &str| {
        params
            .iter()
            .position(|parameter| parameter.id == id)
            .and_then(|index| values.get(index))
            .copied()
            .ok_or("Twin parameter is missing")
    };
    let (prefix, part_name) = match part {
        TwinPart::Lower => ("lo", "Lower"),
        TwinPart::Upper => ("up", "Upper"),
    };
    let pick =
        |value: f32, max: usize| (value.clamp(0., 1.) * max as f32).round_ties_even() as usize;
    let morph = get(&format!("{prefix}.morph"))? * 100.;
    let voice_mode =
        ["Poly", "Mono", "Legato", "Unison"][pick(get(&format!("{prefix}.voicemode"))?, 3)];
    let voices = 4 + pick(get("voices")?, 8);
    let layout = pick(get("mode")?, 2);
    let layout_name = ["Single", "Layer", "Split"][layout];
    let lower = if layout == 0 {
        voices
    } else {
        (2 + 2 * pick(get("share")?, 4)).clamp(2, voices - 2)
    };
    let split_key = (layout == 2)
        .then(|| get("splitkey").map(|value| note_name(pick(value, 127) as u8)))
        .transpose()?;
    let sequencer_plays = if layout == 0 {
        "Lower"
    } else {
        ["Lower", "Upper", "Both"][pick(get("seq.target")?, 2)]
    };
    let mut differing = 0;
    let mut sound = Vec::with_capacity(CONTROLS.len());
    for (id, label) in CONTROLS {
        let a = get(&format!("{prefix}.a.{id}"))?;
        let b = get(&format!("{prefix}.b.{id}"))?;
        let differs = (a - b).abs() > 1e-4;
        differing += usize::from(differs);
        sound.push(
            json!({"id":id,"name":label,"a":a.to_string(),"b":b.to_string(),"differs":differs}),
        );
    }
    let percent = |value: f32| (f64::from(value) * 1000.).round_ties_even() / 10.;
    let routes = routes
        .iter()
        .map(|route| {
            json!({
                "slot":route.slot, "source":TWIN_ROUTE_SOURCES[usize::from(route.source)],
                "destination":TWIN_ROUTE_DESTINATIONS[usize::from(route.destination)],
                "depthAPercent":percent(route.depth_a), "depthBPercent":percent(route.depth_b)
            })
        })
        .collect::<Vec<_>>();
    let summary = format!(
        "Nota Twin · {layout_name} · {part_name}: {voice_mode} · morph {morph:.0}% · {differing} of {} main controls differ between A and B · {} routes",
        sound.len(),
        routes.len()
    );
    Ok(
        json!({"summary":summary,"morphPercent":(morph * 10.).round_ties_even() / 10.,
        "voiceMode":voice_mode,"voices":voices,"activeVoices":active_voices.unwrap_or_default(),
        "parts":{"layout":layout_name,"splitKey":split_key,"lowerVoices":lower,"upperVoices":voices-lower,"sequencerPlays":sequencer_plays},
        "sound":sound,"routes":routes,
        "guide":GUIDE}),
    )
}

fn part(args: &Value) -> Result<TwinPart, String> {
    match args["part"].as_str().unwrap_or("lo") {
        "lo" => Ok(TwinPart::Lower),
        "up" => Ok(TwinPart::Upper),
        _ => Err("Twin part must be lo or up".into()),
    }
}

fn copy_edit(value: &str, first: &str, second: &str) -> Result<TwinCopy, String> {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized == first {
        Ok(TwinCopy::FirstToSecond)
    } else if normalized == second {
        Ok(TwinCopy::SecondToFirst)
    } else if normalized == "swap" {
        Ok(TwinCopy::Swap)
    } else {
        Err(format!("Twin edit must be {first}, {second} or swap"))
    }
}

fn count_params(prefix: &str, swapped: bool) -> Result<usize, String> {
    let parameters = REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 18)
        .ok_or("Twin parameter metadata is unavailable")?
        .parameters;
    let count = parameters
        .iter()
        .filter(|parameter| parameter.id.starts_with(prefix))
        .count();
    Ok(if swapped { count * 2 } else { count })
}

fn morph_values(text: &str) -> Result<Vec<(String, f32)>, String> {
    if text.len() > 8192 {
        return Err("Twin morph values exceed 8192 bytes".into());
    }
    let mut values = Vec::new();
    for input in text
        .split([',', ';'])
        .map(str::trim)
        .filter(|input| !input.is_empty())
    {
        let (id, raw) = input
            .split_once('=')
            .ok_or("Twin morph values must use id=value")?;
        let id = id.trim();
        if id.is_empty() || values.iter().any(|(existing, _)| existing == id) {
            return Err("Each Twin morph parameter must have one nonempty ID".into());
        }
        let value = raw
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| format!("Twin morph parameter '{id}' needs a finite number"))?;
        values.push((id.to_owned(), value.clamp(0., 1.)));
    }
    if values.is_empty() {
        return Err("Supply at least one Twin morph parameter".into());
    }
    Ok(values)
}

fn route_id(args: &Value, key: &str, choices: &[&str]) -> Result<u8, String> {
    let name = args[key].as_str().unwrap_or_default().trim();
    choices
        .iter()
        .position(|choice| choice.eq_ignore_ascii_case(name))
        .filter(|index| *index > 0)
        .and_then(|index| u8::try_from(index).ok())
        .ok_or_else(|| format!("Unknown Twin route {key} '{name}'"))
}

fn parse_edit(name: &str, args: &Value) -> Result<(TwinEdit, Value), String> {
    Ok(match name {
        "set_twin_pattern" => {
            let pattern = pattern_number(args)?;
            let steps = read_rows(args["rows"].as_str().unwrap_or_default())?;
            let result = json!(format!("pattern {pattern}: {} steps", steps.len()));
            (
                TwinEdit::ReplacePattern {
                    pattern: pattern - 1,
                    steps,
                    play: args["play"].as_bool().unwrap_or(true),
                },
                result,
            )
        }
        "twin_pattern_to_clip" => {
            let pattern = pattern_number(args)? - 1;
            let bar = if args["startBar"].is_null() {
                1
            } else {
                args["startBar"]
                    .as_i64()
                    .and_then(|value| i32::try_from(value).ok())
                    .ok_or("Twin startBar is outside the supported integer range")?
                    .max(1)
            };
            let start_beat = (bar - 1) as f64 * 4.;
            (
                TwinEdit::PatternToClip {
                    pattern,
                    start_beat,
                },
                Value::Null,
            )
        }
        "set_twin_morph_side" => {
            let part = part(args)?;
            let (side, label) = match args["side"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "a" => (TwinSide::A, "A"),
                "b" => (TwinSide::B, "B"),
                _ => return Err("Twin side must be a or b".into()),
            };
            let values = morph_values(args["values"].as_str().unwrap_or_default())?;
            let summary = values
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(", ");
            (
                TwinEdit::SetMorphSide { part, side, values },
                json!(format!("side {label}: {summary}")),
            )
        }
        "copy_twin_side" | "copy_twin_part" => {
            let text = args["edit"].as_str().unwrap_or_default();
            let swapped = text.trim().eq_ignore_ascii_case("swap");
            if name == "copy_twin_side" {
                let part = part(args)?;
                let operation = copy_edit(text, "a_to_b", "b_to_a")?;
                let prefix = match part {
                    TwinPart::Lower => "lo.a.",
                    TwinPart::Upper => "up.a.",
                };
                (
                    TwinEdit::CopySide { part, operation },
                    json!(format!("{text}: {} params", count_params(prefix, swapped)?)),
                )
            } else {
                let operation = copy_edit(text, "lower_to_upper", "upper_to_lower")?;
                (
                    TwinEdit::CopyPart { operation },
                    json!(format!("{text}: {} params", count_params("lo.", swapped)?)),
                )
            }
        }
        "set_twin_route" => {
            let part = part(args)?;
            let slot = match &args["slot"] {
                Value::Null => None,
                value => Some(
                    value
                        .as_u64()
                        .filter(|value| (1..=64).contains(value))
                        .map(|value| value as u8)
                        .ok_or("Twin route slot must be 1..64")?,
                ),
            };
            if args["remove"].as_bool().unwrap_or(false) {
                let slot = slot.ok_or("Removing a Twin route requires a slot (1..64)")?;
                (
                    TwinEdit::RemoveRoute { part, slot },
                    json!(format!("slot {slot}: removed")),
                )
            } else {
                let source = route_id(args, "source", TWIN_ROUTE_SOURCES)?;
                let destination = route_id(args, "destination", TWIN_ROUTE_DESTINATIONS)?;
                let a = args["depthA"].as_f64().unwrap_or(50.);
                let b = args["depthB"].as_f64().unwrap_or(a);
                let depth_a = (a / 100.).clamp(-1., 1.) as f32;
                let depth_b = (b / 100.).clamp(-1., 1.) as f32;
                (
                    TwinEdit::SetRoute {
                        part,
                        slot,
                        source,
                        destination,
                        depth_a,
                        depth_b,
                    },
                    Value::Null,
                )
            }
        }
        _ => return Err("Unknown Twin edit".into()),
    })
}

pub fn bind_script_twin_pattern(mut args: Value) -> Result<(u32, Option<u8>), String> {
    let id = bind_script_twin_args("get_twin_pattern", &mut args)?;
    Ok((id, pattern_number(&args).ok()))
}

pub fn parse_script_twin_edit(
    name: &str,
    mut args: Value,
) -> Result<Option<(u32, TwinEdit, Value)>, String> {
    if !matches!(
        name,
        "set_twin_pattern"
            | "twin_pattern_to_clip"
            | "set_twin_route"
            | "copy_twin_side"
            | "copy_twin_part"
            | "set_twin_morph_side"
    ) {
        return Err("Unknown Twin script edit".into());
    }
    let id = bind_script_twin_args(name, &mut args)?;
    if name == "twin_pattern_to_clip" && pattern_number(&args).is_err() {
        return Ok(None);
    }
    let (edit, mut result) = parse_edit(name, &args)?;
    if let TwinEdit::SetMorphSide { part, side, values } = &edit {
        let summary = values
            .iter()
            .map(|(id, value)| {
                let text = twin_side_value_text(*part, *side, id, *value)
                    .ok_or_else(|| format!("Unknown Twin side parameter '{id}'"))?;
                Ok(format!("{id}={text}"))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let label = if *side == TwinSide::A { "A" } else { "B" };
        result = json!(format!("side {label}: {}", summary.join(", ")));
    }
    Ok(Some((id, edit, result)))
}

fn bind_script_twin_args(name: &str, args: &mut Value) -> Result<u32, String> {
    catalog(&Toolsets::default())
        .find(|tool| tool.name == name)
        .ok_or("Unknown Twin script operation")?
        .bind(args)?;
    args["trackId"]
        .as_i64()
        .and_then(|id| u32::try_from(id.max(0)).ok())
        .ok_or_else(|| "Invalid trackId".into())
}

pub fn route_response(edit: &TwinEdit, slot: u8) -> Option<Value> {
    let TwinEdit::SetRoute {
        source,
        destination,
        depth_a,
        depth_b,
        ..
    } = *edit
    else {
        return None;
    };
    let source = TWIN_ROUTE_SOURCES.get(usize::from(source))?;
    let destination = TWIN_ROUTE_DESTINATIONS.get(usize::from(destination))?;
    Some(json!(format!(
        "slot {slot}: {source} → {destination} (A {:.0}%, B {:.0}%)",
        depth_a * 100.,
        depth_b * 100.
    )))
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    expected: Stamp,
) -> Result<Value, String> {
    let (track, node) = track_at(session, args)?;
    let (edit, result) = parse_edit(name, args)?;
    let command = Command::EditTwin { track, edit };
    let preview = session
        .preview(expected, std::slice::from_ref(&command))
        .map_err(session_error)?;
    let Command::EditTwin { edit, .. } = command else {
        unreachable!()
    };
    let result = match edit {
        TwinEdit::SetRoute { part, slot, .. } => {
            let slot = match slot {
                Some(slot) => slot,
                None => {
                    let current = session.twin_routes(track, part).map_err(session_error)?;
                    let revised = preview.twin_routes(track, part).map_err(session_error)?;
                    revised
                        .iter()
                        .find(|route| current.iter().all(|old| old.slot != route.slot))
                        .ok_or("The Twin edit did not add a route")?
                        .slot
                }
            };
            route_response(&edit, slot).ok_or("Unknown Twin route")?
        }
        TwinEdit::PatternToClip { .. } => json!(items(&node["midiClips"]).len()),
        _ => result,
    };
    session.commit_preview(preview).map_err(session_error)?;
    Ok(result)
}

#[test]
fn f2204_twin_uses_the_instrument_voice_count_for_either_part() {
    use ndms_engine::{LiveMidiKind, MidiWireEvent};
    let mut synth = ndms_instruments::Instrument::prepare(
        &ndms_project::ProjectDocument::new(),
        &json!({"type":1, "instrument":{"kind":18}}),
        48000,
    )
    .unwrap();
    let notes = [48, 55, 60, 64, 67].map(|pitch| MidiWireEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: LiveMidiKind::NoteOn {
            note_id: u64::from(pitch),
            pitch,
            velocity: 0.75,
        },
    });
    synth.process(&mut [[0.; 2]; 256], &notes);
    assert_eq!(synth.active_voices(), Some(5));
    let values = ndms_instruments::parameter_values(18, None).unwrap();
    for part in [TwinPart::Lower, TwinPart::Upper] {
        let idle = readouts(part, &values, &[], None).unwrap();
        let sounding = readouts(part, &values, &[], synth.active_voices()).unwrap();
        assert_eq!(idle["activeVoices"], 0);
        assert_eq!(sounding["activeVoices"], 5);
        assert_eq!(sounding["voices"], 12);
        assert_eq!(sounding["parts"], idle["parts"]);
    }
}
