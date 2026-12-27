// SPDX-License-Identifier: AGPL-3.0-only
// Rhythm effect and macro wire shapes follow Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_effects::{ParameterInfo, builtin_parameters};
use ndms_session::{
    DeviceKind, ProjectSession, RhythmEdit, RhythmFx, RhythmMacro, RhythmMacroTarget,
    ScriptRhythmControls, TrackId,
};
use serde_json::{Value, json};

use super::{NAMES, bind_script_rhythm_args, voice_name};
use crate::tools::{device, session_error, track_at};

fn voice_fx(session: &ProjectSession, track: TrackId, voice: u8) -> Result<Vec<RhythmFx>, String> {
    session.rhythm_voice_fx(track, voice).map_err(session_error)
}

fn fx_metadata(kind: u32) -> Result<(&'static str, &'static [ParameterInfo]), String> {
    let name = i32::try_from(kind)
        .ok()
        .and_then(|kind| device::name_for(DeviceKind::Audio, kind))
        .ok_or("Unknown Rhythm effect kind")?;
    let metadata = builtin_parameters(kind).ok_or("Unknown Rhythm effect parameters")?;
    Ok((name, metadata))
}

fn fx_row(index: usize, fx: &RhythmFx) -> Result<Value, String> {
    let (name, metadata) = fx_metadata(fx.kind)?;
    let params = metadata
        .iter()
        .zip(&fx.parameters)
        .filter(|(parameter, _)| !parameter.name.is_empty())
        .map(|(parameter, value)| {
            json!({
                "name":parameter.name,"value":value,"min":parameter.minimum,"max":parameter.maximum
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"index":index,"name":name,"kind":fx.kind,"bypassed":fx.bypassed,"params":params}))
}

fn target_row(
    target: &RhythmMacroTarget,
    fx_kind: &mut impl FnMut(u8, usize) -> Result<Option<u32>, String>,
) -> Result<Value, String> {
    let parameter =
        usize::try_from(target.parameter).map_err(|_| "Invalid Rhythm macro parameter")?;
    let (voice, address) = if target.voice < 0 {
        ("kit", None)
    } else {
        let address = u8::try_from(target.voice)
            .ok()
            .filter(|voice| usize::from(*voice) < NAMES.len())
            .ok_or("Invalid Rhythm macro voice")?;
        (NAMES[usize::from(address)], Some(address))
    };
    let label = if target.device >= 0 {
        let address = address.ok_or("Rhythm effect mapping requires a voice")?;
        let kind =
            fx_kind(address, target.device as usize)?.ok_or("Unknown Rhythm macro effect")?;
        let (name, metadata) = fx_metadata(kind)?;
        let parameter = metadata
            .get(parameter)
            .ok_or("Unknown Rhythm macro effect parameter")?;
        format!("{name} › {}", parameter.name)
    } else {
        let parameter = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|registration| registration.kind == 12)
            .and_then(|item| item.parameters.get(parameter))
            .ok_or("Unknown Rhythm macro parameter")?;
        parameter.id.into()
    };
    Ok(
        json!({"mapping":target.mapping,"voice":voice,"target":label,"rangeMin":target.minimum,
        "rangeMax":target.maximum,"device":target.device,"param":target.parameter}),
    )
}

fn fx_rows(fx: &[RhythmFx]) -> Result<Value, String> {
    fx.iter()
        .enumerate()
        .map(|(index, fx)| fx_row(index, fx))
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn macro_rows(
    macros: &[RhythmMacro],
    mut fx_kind: impl FnMut(u8, usize) -> Result<Option<u32>, String>,
) -> Result<Value, String> {
    macros
        .iter()
        .map(|entry| {
            let targets = entry
                .targets
                .iter()
                .map(|target| target_row(target, &mut fx_kind))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(json!({"index":entry.index,"name":entry.name,"value":entry.value,"targets":targets}))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

pub enum ScriptRhythmControlQuery {
    Macros,
    VoiceFx(u8),
}

impl ScriptRhythmControlQuery {
    pub fn bind(name: &str, mut args: Value) -> Result<(u32, Self), String> {
        let track = bind_script_rhythm_args(name, &mut args)?;
        let query = match name {
            "get_rhythm_macros" => Self::Macros,
            "get_rhythm_voice_fx" => {
                Self::VoiceFx(voice_name(args["voice"].as_str().unwrap_or_default())?)
            }
            _ => return Err("Unknown Rhythm effect or macro query".into()),
        };
        Ok((track, query))
    }

    pub fn read(self, controls: &ScriptRhythmControls) -> Result<Value, String> {
        match self {
            Self::Macros => macro_rows(controls.macros(), |voice, index| {
                Ok(controls.fx_kind(voice, index))
            }),
            Self::VoiceFx(voice) => fx_rows(controls.voice_fx(voice).ok_or(
                "Rhythm voice FX values are unavailable within the script snapshot limit",
            )?),
        }
    }
}

pub(in crate::tools) fn query(
    name: &str,
    args: &Value,
    session: &ProjectSession,
) -> Result<Value, String> {
    let (track, _) = track_at(session, args)?;
    match name {
        "get_rhythm_voice_fx" => {
            let voice = voice_name(args["voice"].as_str().unwrap_or_default())?;
            fx_rows(&voice_fx(session, track, voice)?)
        }
        "get_rhythm_macros" => {
            let macros = session.rhythm_macros(track).map_err(session_error)?;
            let mut voices: [_; NAMES.len()] = std::array::from_fn(|_| None);
            macro_rows(&macros, |voice, index| {
                let cached = &mut voices[usize::from(voice)];
                if cached.is_none() {
                    *cached = Some(voice_fx(session, track, voice)?);
                }
                Ok(cached
                    .as_ref()
                    .and_then(|chain| chain.get(index))
                    .map(|fx| fx.kind))
            })
        }
        _ => Err("Unknown Rhythm effect or macro query".into()),
    }
}

pub(in crate::tools) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: ndms_session::Stamp,
) -> Result<Value, String> {
    let (track, _) = track_at(session, args)?;
    let voice = voice_name(args["voice"].as_str().unwrap_or_default())?;
    let fx = voice_fx(session, track, voice)?;
    let (edit, result) = parse_fx_edit(
        name,
        args,
        |_, index| fx.get(index).map(|fx| fx.kind),
        |_| fx.len(),
    )?;
    session
        .apply(stamp, &[ndms_session::Command::EditRhythm { track, edit }])
        .map_err(session_error)?;
    Ok(result)
}

pub(super) fn parse_fx_edit(
    name: &str,
    args: &Value,
    fx_kind: impl Fn(u8, usize) -> Option<u32>,
    fx_count: impl FnOnce(u8) -> usize,
) -> Result<(RhythmEdit, Value), String> {
    let voice = voice_name(args["voice"].as_str().unwrap_or_default())?;
    let index = || {
        args["index"]
            .as_u64()
            .and_then(|index| u8::try_from(index).ok())
            .filter(|index| fx_kind(voice, usize::from(*index)).is_some())
            .ok_or("Rhythm voice effect index does not exist")
    };
    Ok(match name {
        "add_rhythm_voice_fx" => {
            let kind = args["kind"]
                .as_u64()
                .and_then(|kind| u32::try_from(kind).ok())
                .ok_or("Rhythm voice effect kind must be a stock effect ID")?;
            fx_metadata(kind)?;
            (
                RhythmEdit::AddVoiceFx { voice, kind },
                json!(fx_count(voice)),
            )
        }
        "remove_rhythm_voice_fx" => (
            RhythmEdit::RemoveVoiceFx {
                voice,
                index: index()?,
            },
            json!(true),
        ),
        "set_rhythm_voice_fx" => {
            let index = index()?;
            let kind = fx_kind(voice, usize::from(index)).ok_or("Unknown Rhythm voice effect")?;
            let (name, metadata) = fx_metadata(kind)?;
            let mut summary = Vec::new();
            let mut values = Vec::new();
            if let Some(arguments) = args["values"].as_object() {
                if arguments.len() > 64 {
                    return Err("Too many Rhythm effect values".into());
                }
                for (parameter, argument) in arguments {
                    let position = metadata
                        .iter()
                        .position(|info| info.name.eq_ignore_ascii_case(parameter))
                        .ok_or_else(|| format!("Unknown Rhythm effect parameter '{parameter}'"))?;
                    if values.iter().any(|(existing, _)| *existing == position) {
                        return Err(format!("Duplicate Rhythm effect parameter '{parameter}'"));
                    }
                    let info = metadata[position];
                    let value = argument
                        .as_f64()
                        .filter(|value| value.is_finite())
                        .ok_or_else(|| {
                            format!("Rhythm effect parameter '{parameter}' needs a finite number")
                        })?
                        .clamp(f64::from(info.minimum), f64::from(info.maximum))
                        as f32;
                    values.push((position, value));
                    summary.push(format!("{parameter} = {value}"));
                }
            }
            let bypassed = args["bypassed"].as_bool();
            if let Some(bypassed) = bypassed {
                summary.push(if bypassed { "bypassed" } else { "active" }.into());
            }
            (
                RhythmEdit::SetVoiceFx {
                    voice,
                    index,
                    values,
                    bypassed,
                },
                json!(format!("{name}: {}", summary.join(" · "))),
            )
        }
        _ => return Err("Unknown Rhythm effect edit".into()),
    })
}

pub(in crate::tools) fn edit_macro(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: ndms_session::Stamp,
) -> Result<Value, String> {
    use ndms_session::Command;
    let (track, _) = track_at(session, args)?;
    let macro_index = || super::bounded(args, "macro", 7);
    let macros = if name == "unmap_rhythm_macro" {
        session.rhythm_macros(track).map_err(session_error)?
    } else {
        Vec::new()
    };
    let (edit, result) = parse_macro_edit(
        name,
        args,
        |voice, index| {
            Ok(voice_fx(session, track, voice)?
                .get(index)
                .map(|fx| fx.kind))
        },
        |mapping| {
            macros
                .iter()
                .flat_map(|entry| &entry.targets)
                .any(|target| target.mapping == mapping)
        },
        |index| macros[usize::from(index)].targets.len(),
    )?;
    let Some(edit) = edit else {
        return Ok(result);
    };
    let preview = session
        .preview(stamp, &[Command::EditRhythm { track, edit }])
        .map_err(session_error)?;
    let result = match name {
        "set_rhythm_macro" | "map_rhythm_macro" => {
            let index = macro_index()?;
            let macros = preview.rhythm_macros(track).map_err(session_error)?;
            let entry = macros
                .get(usize::from(index))
                .ok_or("Unknown Rhythm macro")?;
            if name == "set_rhythm_macro" {
                json!(entry.name)
            } else {
                let target = entry
                    .targets
                    .last()
                    .ok_or("Rhythm macro mapping was not added")?;
                json!(target.mapping.to_string())
            }
        }
        _ => result,
    };
    session.commit_preview(preview).map_err(session_error)?;
    Ok(result)
}

pub(super) fn parse_macro_edit(
    name: &str,
    args: &Value,
    fx_kind: impl FnOnce(u8, usize) -> Result<Option<u32>, String>,
    has_mapping: impl FnOnce(usize) -> bool,
    mapping_count: impl FnOnce(u8) -> usize,
) -> Result<(Option<RhythmEdit>, Value), String> {
    let macro_index = || super::bounded(args, "macro", 7);
    let (edit, result) = match name {
        "set_rhythm_macro" => {
            let index = macro_index()?;
            let name = args["name"].as_str().map(str::to_owned);
            let value = args["value"].as_f64().map(super::unit).transpose()?;
            (RhythmEdit::SetMacro { index, value, name }, Value::Null)
        }
        "map_rhythm_macro" => {
            let index = macro_index()?;
            let (target, minimum, maximum) = read_destination(args, fx_kind)?;
            (
                RhythmEdit::MapMacro {
                    index,
                    target,
                    minimum,
                    maximum,
                },
                Value::Null,
            )
        }
        "unmap_rhythm_macro" => {
            if let Some(mapping) = args["index"].as_u64() {
                let mapping =
                    usize::try_from(mapping).map_err(|_| "Rhythm mapping index does not fit")?;
                if !has_mapping(mapping) {
                    return Ok((None, json!(0)));
                }
                (RhythmEdit::UnmapMacro { mapping }, json!(1))
            } else {
                let index = macro_index()?;
                (
                    RhythmEdit::ClearMacroMappings { index },
                    json!(mapping_count(index)),
                )
            }
        }
        _ => return Err("Unknown Rhythm macro edit".into()),
    };
    Ok((Some(edit), result))
}

fn read_destination(
    args: &Value,
    fx_kind: impl FnOnce(u8, usize) -> Result<Option<u32>, String>,
) -> Result<(ndms_session::RhythmMacroDestination, f32, f32), String> {
    use ndms_session::RhythmMacroDestination;
    let voice = args["voice"].as_str().unwrap_or_default();
    let param = args["param"].as_str().unwrap_or_default();
    let (target, min, max) = if let Some(device) = args["device"].as_u64() {
        let device = u8::try_from(device).map_err(|_| "Rhythm voice effect index does not fit")?;
        let voice = voice_name(voice)?;
        let kind = fx_kind(voice, usize::from(device))?.ok_or("Unknown Rhythm voice effect")?;
        let (_, metadata) = fx_metadata(kind)?;
        let parameter = metadata
            .iter()
            .position(|info| info.name == param)
            .ok_or_else(|| format!("Unknown Rhythm effect parameter '{param}'"))?;
        let limits = &metadata[parameter];
        (
            RhythmMacroDestination::VoiceEffect {
                voice,
                device,
                parameter,
            },
            limits.minimum,
            limits.maximum,
        )
    } else {
        let id = if voice.trim().eq_ignore_ascii_case("kit") {
            param.to_owned()
        } else {
            format!("v{}_{param}", voice_name(voice)?)
        };
        let index = super::parameter_index(&id)?;
        (RhythmMacroDestination::Parameter { index }, 0., 1.)
    };
    let minimum = args["rangeMin"].as_f64().unwrap_or(f64::from(min)) as f32;
    let maximum = args["rangeMax"].as_f64().unwrap_or(f64::from(max)) as f32;
    if !minimum.is_finite() || !maximum.is_finite() {
        return Err("Rhythm macro range must be finite".into());
    }
    Ok((target, minimum, maximum))
}
