// SPDX-License-Identifier: AGPL-3.0-only
// Rack tool wire formats adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_racks::{
    RackKind, RackState,
    grouping::{DRUM_BASE, MIDI_BASE},
};
use ndms_session::{
    Command, DeviceId, DeviceKind, NOT_A_RACK, ProjectSession, RackEdit, RackMappingCurve,
    RackMappingTarget, RackMixParameter, SessionError, Stamp, TrackId,
};
use serde_json::{Value, json};

use super::{device::RackLayoutView, index, integer, optional_integer, session_error, track_id};

#[derive(Clone, Copy)]
pub(super) struct Target {
    pub root: DeviceId,
    pub outer_chain: Option<usize>,
}

impl Target {
    pub fn resolve(
        session: &ProjectSession,
        track: TrackId,
        kind: DeviceKind,
        args: &Value,
    ) -> Result<Option<Self>, String> {
        let (root_kind, slot, outer_chain) = match kind {
            DeviceKind::Audio => match integer(args, "deviceIndex")? {
                host if host <= DRUM_BASE => {
                    (DeviceKind::Instrument, 0, Some((DRUM_BASE - host) as usize))
                }
                host if host <= MIDI_BASE => (DeviceKind::Midi, (MIDI_BASE - host) as usize, None),
                -1 => (DeviceKind::Instrument, 0, None),
                slot @ 0.. => (kind, slot as usize, None),
                _ => return Err("Unknown rack device index".into()),
            },
            DeviceKind::Midi => (kind, index(args, "midiIndex")?, None),
            DeviceKind::Instrument => {
                let nested =
                    optional_integer(args, "nestedChain")?.and_then(|v| usize::try_from(v).ok());
                (kind, 0, nested)
            }
        };
        Ok(session
            .device_id(track, root_kind, slot)
            .map(|root| Self { root, outer_chain }))
    }

    pub fn select(self, root: &RackState) -> Result<&RackState, String> {
        let Some(outer) = self.outer_chain else {
            return Ok(root);
        };
        root.chains
            .get(outer)
            .filter(|chain| root.kind == RackKind::Instrument && chain.instrument.kind == 4)
            .and_then(|chain| chain.instrument.payload.rack())
            .filter(|rack| rack.kind == RackKind::Drum)
            .ok_or_else(|| "Unknown nested drum rack".into())
    }

    pub fn command(self, edit: RackEdit) -> Command {
        let rack = self.root;
        match self.outer_chain {
            Some(outer_chain) => Command::EditNestedDrumRack {
                rack,
                outer_chain,
                edit,
            },
            None => Command::EditRack { rack, edit },
        }
    }
}

/// What an effect rack tool answers when its rack, chain, macro or mapping does not exist
/// (EffectRackTools.cs:34-135, EngineRackControls.cpp:256-284). Nothing, if it does.
pub(super) fn without_target(
    name: &str,
    args: &Value,
    session: &ProjectSession,
) -> Result<Option<Value>, String> {
    if !name.contains("effect_rack") {
        return Ok(None);
    }
    integer(args, "deviceIndex")?;
    let track = track_id(args)?;
    let target = Target::resolve(session, track, DeviceKind::Audio, args)
        .ok()
        .flatten();
    let root = match target.map(|target| session.rack_state(target.root)) {
        None | Some(Err(SessionError::InvalidEdit(NOT_A_RACK))) => None,
        Some(root) => Some(root.map_err(session_error)?),
    };
    let rack = target
        .zip(root.as_ref())
        .and_then(|(target, root)| target.select(root).ok());
    // Anything but an integer is reported with the other arguments.
    let exists = |key: &str, count: usize| {
        args[key]
            .as_i64()
            .is_none_or(|index| (0..count as i64).contains(&index))
    };
    if rack.is_some_and(|rack| match name {
        "remove_effect_rack_mapping" => exists("index", rack.mappings.len()),
        "set_effect_rack_macro" => exists("macro", rack.macro_values.len()),
        "add_effect_rack_mapping" => {
            exists("macro", rack.macro_values.len())
                && (args["targetDevice"] == -3 || exists("chain", rack.chains.len()))
        }
        _ => exists("chain", rack.chains.len()),
    }) {
        return Ok(None);
    }
    Ok(Some(match name {
        "get_effect_rack" => RackLayoutView::Effect.format(None),
        "get_effect_rack_macros" => (0..8)
            .map(|index| json!({"index":index,"name":"","value":0.,"curve":"none","targets":0}))
            .collect(),
        "list_effect_rack_mappings" => json!([]),
        "add_effect_rack_chain" | "duplicate_effect_rack_chain" | "add_effect_rack_mapping" => {
            json!(-1)
        }
        "remove_effect_rack_chain"
        | "set_effect_rack_chain_instrument"
        | "remove_effect_rack_mapping" => json!(false),
        _ => Value::Null,
    }))
}

fn zone_endpoint(args: &Value, field: &str) -> Result<Option<u8>, String> {
    let Some(value) = optional_integer(args, field)? else {
        return Ok(None);
    };
    if !(0..=127).contains(&value) {
        return Err(format!("{field} must be between 0 and 127"));
    }
    Ok(Some(value as u8))
}

fn mapping_curve(curve: &str) -> Result<RackMappingCurve, String> {
    match curve.trim().to_lowercase().as_str() {
        "lin" => Ok(RackMappingCurve::Linear),
        "exp" => Ok(RackMappingCurve::Exponential),
        "log" => Ok(RackMappingCurve::Logarithmic),
        "s" => Ok(RackMappingCurve::Smooth),
        _ => Err("Curve must be lin, exp, log, or s".into()),
    }
}

fn mapping_target(
    chain: i32,
    device: i32,
    parameter: i32,
    kind: DeviceKind,
) -> Result<RackMappingTarget, String> {
    if device == -3 && parameter == 0 && kind != DeviceKind::Instrument {
        return Ok(RackMappingTarget::Selector);
    }
    let chain = usize::try_from(chain).map_err(|_| "Invalid chain index")?;
    let parameter = usize::try_from(parameter).map_err(|_| "Invalid parameter index")?;
    match (kind, device) {
        (DeviceKind::Audio | DeviceKind::Instrument, -2) => {
            let parameter = [
                RackMixParameter::Gain,
                RackMixParameter::Pan,
                RackMixParameter::Tune,
                RackMixParameter::Decay,
            ]
            .get(parameter)
            .copied()
            .ok_or("Unknown chain mix parameter")?;
            Ok(RackMappingTarget::ChainMix { chain, parameter })
        }
        (DeviceKind::Audio | DeviceKind::Instrument, -1) => {
            Ok(RackMappingTarget::Instrument { chain, parameter })
        }
        (DeviceKind::Instrument, ..=-1000) => {
            let slot = usize::try_from(-1000_i64 - i64::from(device))
                .map_err(|_| "Invalid rack MIDI slot")?;
            Ok(RackMappingTarget::Midi {
                chain,
                slot,
                parameter,
            })
        }
        (DeviceKind::Midi, 0..) => Ok(RackMappingTarget::Midi {
            chain,
            slot: device as usize,
            parameter,
        }),
        (DeviceKind::Audio | DeviceKind::Instrument, 0..) => Ok(RackMappingTarget::Audio {
            chain,
            slot: device as usize,
            parameter,
        }),
        _ => Err("Unsupported rack macro target".into()),
    }
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let track = track_id(args)?;
    let kind = if name.contains("midi_rack") {
        DeviceKind::Midi
    } else if name.contains("effect_rack") {
        DeviceKind::Audio
    } else if matches!(name, "set_macro_curve" | "set_mapping_range") {
        match optional_integer(args, "deviceIndex")? {
            None | Some(-1) => DeviceKind::Instrument,
            Some(0..) => DeviceKind::Audio,
            _ => return Err("Unknown rack device index".into()),
        }
    } else {
        DeviceKind::Instrument
    };
    let rack = Target::resolve(session, track, kind, args)?.ok_or("Unknown rack")?;
    let root = session.rack_state(rack.root).map_err(session_error)?;
    let before = rack.select(&root)?;
    let wrap = |edit| rack.command(edit);

    if name == "set_macro_curve" {
        let macro_index = integer(args, "macro")?;
        if !(0..=7).contains(&macro_index) {
            return Err("Invalid macro index".into());
        }
        let curve = mapping_curve(args["curve"].as_str().unwrap_or_default())?;
        let commands: Vec<_> = before
            .mappings
            .iter()
            .enumerate()
            .filter(|(_, mapping)| mapping.macro_index == macro_index)
            .map(|(index, _)| {
                wrap(RackEdit::SetMapping {
                    index,
                    min: None,
                    max: None,
                    curve: Some(curve),
                })
            })
            .collect();
        session.apply(stamp, &commands).map_err(session_error)?;
        return Ok(json!(commands.len()));
    }

    let number = |key: &str| args[key].as_f64();
    let unit = |key| number(key).map(|value| value.clamp(0., 1.));
    let value = || unit("value").ok_or("Missing rack value");
    let text = |key: &str| args[key].as_str().map(str::to_owned);
    let flag = |key: &str| args[key].as_bool();
    let chain = || index(args, "chain");
    let mapping_index = || index(args, "index");
    let mut commands = Vec::with_capacity(2);
    let mut result = Value::Null;
    let edit = match name {
        "set_macro" | "set_macro_name" | "set_effect_rack_macro" | "set_midi_rack_macro" => {
            RackEdit::SetMacro {
                index: index(args, "macro")?,
                value: unit("value"),
                name: text("name"),
            }
        }
        "set_rack_volume" | "set_effect_rack_volume" => RackEdit::SetRackGain { volume: value()? },
        "set_effect_rack_drywet" => RackEdit::SetDryWet { value: value()? },
        "set_effect_rack_chain_select" => RackEdit::SetSelector { selector: value()? },
        "set_midi_rack_selector" => RackEdit::SetSelector {
            selector: f64::from(integer(args, "value")?.clamp(0, 127)) / 127.,
        },
        "set_effect_rack_mode" => RackEdit::SetRackMode {
            mode: integer(args, "mode")?.clamp(0, 2) as u8,
        },
        "set_midi_rack_mode" => RackEdit::SetRackMode {
            mode: match text("mode")
                .unwrap_or_default()
                .trim()
                .to_lowercase()
                .as_str()
            {
                "parallel" => 0,
                "select" => 2,
                _ => return Err("Mode must be parallel or select".into()),
            },
        },
        "set_midi_rack_output" => RackEdit::SetMidiOutput {
            merge: flag("merge"),
            thru: flag("thru"),
        },
        "set_chain_name" | "set_midi_rack_chain_name" => {
            if name == "set_chain_name" {
                result = json!(true);
            }
            RackEdit::SetChainName {
                chain: chain()?,
                name: text("name").unwrap_or_default(),
            }
        }
        "set_kit_swing" | "set_kit_humanize" => RackEdit::SetKitTiming {
            swing: if name == "set_kit_swing" {
                unit("value")
            } else {
                None
            },
            humanize: if name == "set_kit_humanize" {
                unit("value")
            } else {
                None
            },
        },
        "set_rack_mono" | "set_rack_glide" => RackEdit::SetInstrumentBehavior {
            mono: flag("on"),
            glide: unit("value"),
        },
        "set_pad_tune" | "set_pad_choke" | "set_pad_decay" => RackEdit::SetChainPad {
            chain: chain()?,
            choke: optional_integer(args, "group")?
                .map(u8::try_from)
                .transpose()
                .map_err(|_| "Invalid choke group")?,
            tune: optional_integer(args, "semitones")?
                .map(i16::try_from)
                .transpose()
                .map_err(|_| "Invalid pad tuning")?,
            decay: unit("value"),
        },
        "set_chain_trigger_note" => RackEdit::SetChainTrigger {
            chain: chain()?,
            note: zone_endpoint(args, "note")?.ok_or("Missing note")?,
        },
        "set_chain_zone" | "set_midi_rack_chain_zone" => {
            let key = |field: &str| {
                if kind != DeviceKind::Midi {
                    return zone_endpoint(args, field);
                }
                args[field]
                    .as_str()
                    .map(|note| {
                        ndms_session::parse_rack_midi_note(note).ok_or("Invalid MIDI note".into())
                    })
                    .transpose()
            };
            RackEdit::SetChainZone {
                chain: chain()?,
                key: [key("keyLo")?, key("keyHi")?],
                velocity: [zone_endpoint(args, "velLo")?, zone_endpoint(args, "velHi")?],
                select: [zone_endpoint(args, "selLo")?, zone_endpoint(args, "selHi")?],
            }
        }
        "set_chain_mix" | "set_effect_rack_chain_mix" => {
            let raw = number("value").ok_or("Missing chain mixer value")?;
            let (mut volume, mut pan, mut mute, mut solo) = (None, None, None, None);
            match text("field")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "gain" => volume = Some(raw),
                "pan" => pan = Some(raw.clamp(-1., 1.)),
                "mute" => mute = Some(raw != 0.),
                "solo" => solo = Some(raw != 0.),
                _ => return Err("Chain mix field must be gain, pan, mute, or solo".into()),
            }
            RackEdit::SetChainMix {
                chain: chain()?,
                volume,
                pan,
                mute,
                solo,
                transpose: None,
            }
        }
        "set_midi_rack_chain_mix" => RackEdit::SetChainMix {
            chain: chain()?,
            volume: number("velScale"),
            pan: None,
            mute: flag("mute"),
            solo: flag("solo"),
            transpose: optional_integer(args, "transpose")?
                .map(|transpose| transpose.clamp(-48, 48) as i16),
        },
        "add_rack_chain" | "add_effect_rack_chain" | "add_midi_rack_chain" => {
            result = json!(before.chains.len());
            let add = RackEdit::AddChain {
                instrument_kind: if kind == DeviceKind::Instrument {
                    Some(integer(args, "instrumentKind")?)
                } else if matches!(before.kind, RackKind::Instrument | RackKind::Drum) {
                    optional_integer(args, "instrumentKind")?
                } else {
                    None
                },
            };
            if let Some(name) = text("name").filter(|name| !name.is_empty()) {
                commands.push(wrap(add));
                RackEdit::SetChainName {
                    chain: before.chains.len(),
                    name,
                }
            } else {
                add
            }
        }
        "remove_midi_rack_chain" if before.chains.len() <= 1 => return Ok(json!(false)),
        "remove_rack_chain" | "remove_effect_rack_chain" | "remove_midi_rack_chain" => {
            result = json!(true);
            RackEdit::RemoveChain { chain: chain()? }
        }
        "add_midi_rack_chain_device" | "add_rack_chain_midi_fx" => {
            let chain = chain()?;
            let state = before.chains.get(chain).ok_or("Unknown rack chain")?;
            result = json!(state.midi.len());
            RackEdit::AddChild {
                chain,
                kind: DeviceKind::Midi,
                builtin_kind: integer(args, "kind")?,
            }
        }
        "remove_midi_rack_chain_device" | "remove_rack_chain_midi_fx" => {
            result = json!(true);
            RackEdit::RemoveChild {
                chain: chain()?,
                kind: DeviceKind::Midi,
                slot: index(
                    args,
                    if kind == DeviceKind::Midi {
                        "device"
                    } else {
                        "index"
                    },
                )?,
            }
        }
        "set_midi_rack_chain_bypass" | "set_rack_chain_midi_fx_bypass" => {
            RackEdit::SetChildBypass {
                chain: chain()?,
                kind: DeviceKind::Midi,
                bypassed: args["bypassed"] == true,
                slot: index(
                    args,
                    if kind == DeviceKind::Midi {
                        "device"
                    } else {
                        "index"
                    },
                )?,
            }
        }
        "set_chain_instrument" => {
            result = json!(true);
            RackEdit::SetChainInstrument {
                chain: chain()?,
                instrument_kind: integer(args, "instrumentKind")?,
            }
        }
        "remove_macro_mapping" | "remove_effect_rack_mapping" | "remove_midi_rack_mapping" => {
            result = json!(true);
            RackEdit::RemoveMapping {
                index: mapping_index()?,
            }
        }
        "set_mapping_range" => {
            result = json!(true);
            RackEdit::SetMapping {
                index: mapping_index()?,
                min: number("rangeMin"),
                max: number("rangeMax"),
                curve: None,
            }
        }
        "set_midi_rack_mapping" => RackEdit::SetMapping {
            index: mapping_index()?,
            min: number("min"),
            max: number("max"),
            curve: args["curve"].as_str().map(mapping_curve).transpose()?,
        },
        "add_macro_mapping" | "add_effect_rack_mapping" | "add_midi_rack_mapping" => {
            let (device, parameter, min, max) = match kind {
                DeviceKind::Instrument => ("deviceIndex", "paramIndex", "rangeMin", "rangeMax"),
                DeviceKind::Audio => ("targetDevice", "paramIndex", "rangeMin", "rangeMax"),
                DeviceKind::Midi => ("device", "param", "min", "max"),
            };
            let (chain, device, parameter) = (
                integer(args, "chain")?,
                integer(args, device)?,
                integer(args, parameter)?,
            );
            let target = mapping_target(chain, device, parameter, kind)?;
            let command = wrap(RackEdit::AddMapping {
                macro_index: index(args, "macro")?,
                target,
                min: number(min).unwrap_or(0.),
                max: number(max).unwrap_or(1.),
            });
            let stored_device = if kind == DeviceKind::Midi && device >= 0 {
                (-1000_i32)
                    .checked_sub(device)
                    .ok_or("Invalid MIDI rack slot")?
            } else {
                device
            };
            return commit_mapping(
                session,
                stamp,
                rack,
                command,
                chain,
                stored_device,
                parameter,
            );
        }
        _ => return Err("Unknown rack edit".into()),
    };
    commands.push(wrap(edit));
    session.apply(stamp, &commands).map_err(session_error)?;
    Ok(result)
}

pub(super) fn commit_mapping(
    session: &mut ProjectSession,
    stamp: Stamp,
    rack: Target,
    command: Command,
    chain: i32,
    device: i32,
    parameter: i32,
) -> Result<Value, String> {
    let preview = session.preview(stamp, &[command]).map_err(session_error)?;
    let root = preview.rack_state(rack.root).map_err(session_error)?;
    let after = rack.select(&root)?;
    let mapping_index = after
        .mappings
        .iter()
        .position(|mapping| {
            mapping.device == device
                && mapping.parameter == parameter
                && (device == -3 || mapping.chain == chain)
        })
        .ok_or("Rack mapping was not inserted")?;
    session.commit_preview(preview).map_err(session_error)?;
    Ok(json!(mapping_index))
}
