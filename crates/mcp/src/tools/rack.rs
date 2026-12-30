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

use super::{device::RackLayoutView, integer, optional_integer, session_error, track_id};

/// The chains that a MIDI rack holds, and that take MIDI effects in an Instrument Rack
/// (MidiRack.h:24).
const MIDI_CHAINS: usize = 16;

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
                // EngineRack.cpp:160 takes any other negative index as the instrument.
                ..=-1 => (DeviceKind::Instrument, 0, None),
                slot => (kind, slot as usize, None),
            },
            DeviceKind::Midi => match usize::try_from(integer(args, "midiIndex")?) {
                Ok(slot) => (kind, slot, None),
                Err(_) => return Ok(None),
            },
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

    /// The rack that the arguments name, or `None` if there is no rack.
    pub fn find(
        session: &ProjectSession,
        track: TrackId,
        kind: DeviceKind,
        args: &Value,
    ) -> Result<Option<(Self, RackState)>, String> {
        let Some(target) = Self::resolve(session, track, kind, args)? else {
            return Ok(None);
        };
        let root = session.find_rack(target.root).map_err(session_error)?;
        Ok(root
            .as_ref()
            .and_then(|root| target.select(root).ok())
            .cloned()
            .map(|rack| (target, rack)))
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

/// Why a rack edit does not go ahead.
enum Refusal {
    /// The rack, chain, device, macro or mapping does not exist. The edit does nothing.
    Missing,
    Invalid(String),
}

impl From<String> for Refusal {
    fn from(reason: String) -> Self {
        Self::Invalid(reason)
    }
}

impl From<&str> for Refusal {
    fn from(reason: &str) -> Self {
        Self::Invalid(reason.into())
    }
}

/// What the tool answers when its rack, or the part of it, does not exist.
/// Nota's rack handles return these for a call that finds nothing.
fn nothing(name: &str) -> Value {
    match name {
        "set_macro_curve" => json!(0),
        "set_chain_name" => json!(true),
        "set_chain_instrument" | "set_mapping_range" => json!(false),
        _ if name.starts_with("add_") || name.starts_with("duplicate_") => json!(-1),
        _ if name.starts_with("remove_") || name.starts_with("move_") => json!(false),
        _ => Value::Null,
    }
}

/// The built-in instrument of `kind`, or `None` if there is no such kind.
fn instrument(rack: RackKind, kind: i32) -> Result<Option<i32>, Refusal> {
    // Racks nest one level: a Drum Rack in an Instrument Rack (EngineRack.cpp:254).
    match kind {
        3 => return Err(Refusal::Missing),
        4 if rack == RackKind::Instrument => return Ok(Some(kind)),
        4 => return Err(Refusal::Missing),
        _ => {}
    }
    Ok(ndms_instruments::REGISTRATIONS
        .iter()
        .any(|entry| entry.kind == kind)
        .then_some(kind))
}

/// An index into `length` rows.
fn row(args: &Value, field: &str, length: usize) -> Result<usize, Refusal> {
    usize::try_from(integer(args, field)?)
        .ok()
        .filter(|index| *index < length)
        .ok_or(Refusal::Missing)
}

fn zone_endpoint(args: &Value, field: &str) -> Result<Option<u8>, String> {
    Ok(optional_integer(args, field)?.map(|value| value.clamp(0, 127) as u8))
}

/// A key as a note number or a name with C4 = 60, kept inside 0..127 (MidiRackTools.cs:34).
fn note(text: &str) -> Option<u8> {
    let text = text.trim();
    let number = text.parse::<i32>().ok().or_else(|| {
        let mut letters = text.chars();
        let base = match letters.next()?.to_ascii_uppercase() {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        let rest = letters.as_str();
        let (accidental, octave) = if let Some(octave) = rest.strip_prefix('#') {
            (1, octave)
        } else if let Some(octave) = rest.strip_prefix(['b', '♭']) {
            (-1, octave)
        } else {
            (0, rest)
        };
        let octave: i32 = octave.replace('−', "-").trim().parse().ok()?;
        Some(
            octave
                .saturating_add(1)
                .saturating_mul(12)
                .saturating_add(base + accidental),
        )
    })?;
    Some(number.clamp(0, 127) as u8)
}

/// Any other name is linear (RackTools.cs:27).
fn mapping_curve(curve: &str) -> RackMappingCurve {
    match curve.trim().to_lowercase().as_str() {
        "exp" => RackMappingCurve::Exponential,
        "log" => RackMappingCurve::Logarithmic,
        "s" => RackMappingCurve::Smooth,
        _ => RackMappingCurve::Linear,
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
    match edit_found(name, args, session, stamp) {
        Ok(result) => Ok(result),
        Err(Refusal::Missing) => Ok(nothing(name)),
        Err(Refusal::Invalid(reason)) => Err(reason),
    }
}

fn edit_found(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, Refusal> {
    let track = track_id(args)?;
    let kind = if name.contains("midi_rack") {
        DeviceKind::Midi
    } else if name.contains("effect_rack") {
        DeviceKind::Audio
    } else if matches!(name, "set_macro_curve" | "set_mapping_range") {
        match optional_integer(args, "deviceIndex")? {
            None | Some(..=-1) => DeviceKind::Instrument,
            Some(_) => DeviceKind::Audio,
        }
    } else {
        DeviceKind::Instrument
    };
    let (rack, before) = Target::find(session, track, kind, args)?.ok_or(Refusal::Missing)?;
    let wrap = |edit| rack.command(edit);

    if name == "set_macro_curve" {
        let macro_index = integer(args, "macro")?;
        let curve = mapping_curve(args["curve"].as_str().unwrap_or_default());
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
    let chain = || row(args, "chain", before.chains.len());
    let macro_index = || row(args, "macro", before.macro_values.len());
    let mapping_index = || row(args, "index", before.mappings.len());
    // The chain, and one of its MIDI effects.
    let midi_child = |field| {
        let chain = chain()?;
        Ok::<_, Refusal>((chain, row(args, field, before.chains[chain].midi.len())?))
    };
    let child_field = if kind == DeviceKind::Midi {
        "device"
    } else {
        "index"
    };
    let mut commands = Vec::with_capacity(2);
    let mut result = Value::Null;
    let edit = match name {
        "set_macro" | "set_macro_name" | "set_effect_rack_macro" | "set_midi_rack_macro" => {
            RackEdit::SetMacro {
                index: macro_index()?,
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
                "select" => 2,
                _ => 0,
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
            choke: optional_integer(args, "group")?.map(|group| group.clamp(0, 8) as u8),
            tune: optional_integer(args, "semitones")?
                .map(|semitones| semitones.clamp(-48, 48) as i16),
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
                    .map(|key| note(key).ok_or_else(|| format!("Not a note: {key}")))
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
                _ => return Err(Refusal::Missing),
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
            volume: number("velScale").map(|scale| scale.clamp(0., 2.)),
            pan: None,
            mute: flag("mute"),
            solo: flag("solo"),
            transpose: optional_integer(args, "transpose")?
                .map(|transpose| transpose.clamp(-48, 48) as i16),
        },
        "add_rack_chain" | "add_effect_rack_chain" | "add_midi_rack_chain" => {
            result = json!(before.chains.len());
            if before.kind == RackKind::Midi && before.chains.len() >= MIDI_CHAINS {
                return Err(Refusal::Missing);
            }
            // Effect and MIDI chains hold no instrument, whatever kind is asked for. An unknown
            // kind makes a chain without one (RackCore.cpp:197).
            let instrument_kind = match optional_integer(args, "instrumentKind")? {
                Some(kind) if matches!(before.kind, RackKind::Instrument | RackKind::Drum) => {
                    instrument(before.kind, kind)?
                }
                _ => None,
            };
            let add = RackEdit::AddChain { instrument_kind };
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
            let builtin_kind = integer(args, "kind")?;
            // Only the first chains of an Instrument Rack and a MIDI rack's take MIDI effects.
            if before.kind == RackKind::Drum
                || chain >= MIDI_CHAINS
                || !(0..ndms_midi_effects::MidiEffectKind::ALL.len() as i32).contains(&builtin_kind)
            {
                return Err(Refusal::Missing);
            }
            result = json!(before.chains[chain].midi.len());
            RackEdit::AddChild {
                chain,
                kind: DeviceKind::Midi,
                builtin_kind,
            }
        }
        "remove_midi_rack_chain_device" | "remove_rack_chain_midi_fx" => {
            result = json!(true);
            let (chain, slot) = midi_child(child_field)?;
            RackEdit::RemoveChild {
                chain,
                kind: DeviceKind::Midi,
                slot,
            }
        }
        "duplicate_rack_chain" | "duplicate_effect_rack_chain" | "duplicate_midi_rack_chain" => {
            let chain = chain()?;
            if before.kind == RackKind::Midi && before.chains.len() >= MIDI_CHAINS {
                return Err(Refusal::Missing);
            }
            result = json!(chain + 1);
            RackEdit::DuplicateChain {
                chain,
                index: chain + 1,
            }
        }
        "move_midi_rack_chain_device" | "move_rack_chain_midi_fx" => {
            let (chain, slot) = midi_child("from")?;
            // RackCore.cpp:536 keeps the destination inside the list.
            let last = before.chains[chain].midi.len() - 1;
            result = json!(true);
            RackEdit::MoveChild {
                chain,
                kind: DeviceKind::Midi,
                slot,
                index: usize::try_from(integer(args, "to")?).unwrap_or(0).min(last),
            }
        }
        "set_midi_rack_chain_bypass" | "set_rack_chain_midi_fx_bypass" => {
            let (chain, slot) = midi_child(child_field)?;
            RackEdit::SetChildBypass {
                chain,
                kind: DeviceKind::Midi,
                bypassed: args["bypassed"] == true,
                slot,
            }
        }
        "set_chain_instrument" => {
            let instrument_kind = instrument(before.kind, integer(args, "instrumentKind")?)?
                .filter(|_| before.kind != RackKind::Midi)
                .ok_or(Refusal::Missing)?;
            result = json!(true);
            RackEdit::SetChainInstrument {
                chain: chain()?,
                instrument_kind,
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
            curve: args["curve"].as_str().map(mapping_curve),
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
            // RackCore.cpp:655. A selector target (-3) has no chain.
            let exists = if device == -3 {
                parameter == 0
            } else {
                usize::try_from(chain).is_ok_and(|chain| chain < before.chains.len())
            };
            let macro_index = macro_index()?;
            if !exists {
                return Err(Refusal::Missing);
            }
            let target = mapping_target(chain, device, parameter, kind)?;
            let command = wrap(RackEdit::AddMapping {
                macro_index,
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
            return Ok(commit_mapping(
                session,
                stamp,
                rack,
                command,
                chain,
                stored_device,
                parameter,
            )?);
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
