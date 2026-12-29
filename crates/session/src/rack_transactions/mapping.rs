// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_effects::ParameterInfo;
use ndms_midi_effects::MidiEffectKind;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
use serde::{Deserialize, Serialize};

use super::{RackEdit, SessionError, set};
use crate::{DeviceKind, program_authoring::CustomControls};

const CUSTOM_EFFECT: i32 = 28;

#[repr(i32)]
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RackMappingCurve {
    Linear = 0,
    Exponential = 1,
    Logarithmic = 2,
    Smooth = 3,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RackMixParameter {
    Gain = 0,
    Pan = 1,
    Tune = 2,
    Decay = 3,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RackMappingTarget {
    Selector,
    /// Ordinal checked against the parameter list of an approved worker.
    #[serde(skip)]
    Hosted {
        chain: usize,
        slot: Option<usize>,
        plugin_id: crate::PluginId,
        parameter: usize,
        parameter_count: usize,
    },
    ChainMix {
        chain: usize,
        parameter: RackMixParameter,
    },
    Instrument {
        chain: usize,
        parameter: usize,
    },
    Audio {
        chain: usize,
        slot: usize,
        parameter: usize,
    },
    Midi {
        chain: usize,
        slot: usize,
        parameter: usize,
    },
}

/// Apply a mapping edit. `custom` gives the knobs that the source of a Custom effect declares, one
/// bit for each slot.
pub(super) fn apply(
    rack: &mut RackState,
    edit: &RackEdit,
    custom: impl Fn(&Child) -> u64,
) -> Result<(bool, Option<usize>), SessionError> {
    let (changed, macro_index) = match *edit {
        RackEdit::SetMacroCurve { index, curve } => {
            if index >= rack.macro_values.len() {
                return Err(SessionError::InvalidEdit("rack macro index outside 0..8"));
            }
            let mut changed = false;
            for mapping in &mut rack.mappings {
                if mapping.macro_index == index as i32 {
                    changed |= set(&mut mapping.curve, curve as i32);
                }
            }
            (changed, index)
        }
        RackEdit::AddMapping {
            macro_index,
            target,
            min,
            max,
        } => {
            if macro_index >= rack.macro_values.len() {
                return Err(SessionError::InvalidEdit("rack macro index outside 0..8"));
            }
            let (min, max) = rack_mapping_range(min, max)?;
            let (chain, device, parameter) = target.address(rack, custom)?;
            let changed = if let Some(existing) = rack.mappings.iter_mut().find(|entry| {
                (entry.chain, entry.device, entry.parameter) == (chain, device, parameter)
            }) {
                // A duplicate destination reassigns the knob and keeps its range and curve.
                set(&mut existing.macro_index, macro_index as i32)
            } else {
                if rack.mappings.len() >= 8192 {
                    return Err(SessionError::InvalidEdit(
                        "rack macro mapping capacity reached",
                    ));
                }
                rack.mappings.push(MacroMapping {
                    macro_index: macro_index as i32,
                    chain,
                    device,
                    parameter,
                    min,
                    max,
                    curve: new_mapping_curve(rack, macro_index),
                });
                true
            };
            (changed, macro_index)
        }
        RackEdit::RemoveMapping { index } => {
            if index >= rack.mappings.len() {
                return Err(bad_mapping());
            }
            rack.mappings.remove(index);
            return Ok((true, None));
        }
        RackEdit::SetMapping {
            index,
            min,
            max,
            curve,
        } => {
            let entry = rack.mappings.get_mut(index).ok_or_else(bad_mapping)?;
            let (min, max) = rack_mapping_range(
                min.unwrap_or(f64::from(entry.min)),
                max.unwrap_or(f64::from(entry.max)),
            )?;
            let mut changed = set(&mut entry.min, min) | set(&mut entry.max, max);
            if let Some(curve) = curve {
                changed |= set(&mut entry.curve, curve as i32);
            }
            (changed, entry.macro_index as usize)
        }
        _ => unreachable!(),
    };
    if changed {
        let value = *rack.macro_values.get(macro_index).ok_or_else(bad_mapping)?;
        rack.apply_macro(macro_index, value)?;
    }
    Ok((changed, changed.then_some(macro_index)))
}

/// Keep what a macro sends to Custom effects in their saved knobs, as Nota's applyMapping does.
/// `RackState::apply_macro` leaves them out, because only the source of an effect names its knobs.
pub(super) fn follow_custom(
    document: &ndms_project::ProjectDocument,
    manifest: &serde_json::Value,
    rack: &mut RackState,
    index: usize,
) -> Result<bool, SessionError> {
    let value = *rack.macro_values.get(index).ok_or_else(bad_mapping)?;
    let mut changed = false;
    let mut knobs: Vec<((usize, usize), Vec<(u8, f32)>)> = Vec::new();
    for mapping in &rack.mappings {
        let (Ok(chain), Ok(parameter)) = (
            usize::try_from(mapping.chain),
            u8::try_from(mapping.parameter),
        ) else {
            continue;
        };
        if mapping.macro_index != index as i32 || chain >= rack.chains.len() {
            continue;
        }
        if mapping.device == -1 {
            if let Payload::Rack(nested) = &mut rack.chains[chain].instrument.payload
                && usize::from(parameter) < nested.macro_values.len()
            {
                changed |= follow_custom(document, manifest, nested, usize::from(parameter))?;
            }
        } else if let Ok(slot) = usize::try_from(mapping.device)
            && let Some(child) = rack.chains[chain].effects.get(slot)
            && child.kind == CUSTOM_EFFECT
            && child.plugin_id.is_empty()
        {
            let edit = (parameter, mapping.value(value).clamp(0.0, 1.0));
            match knobs.iter_mut().find(|(at, _)| *at == (chain, slot)) {
                Some((_, edits)) => edits.push(edit),
                None => knobs.push(((chain, slot), vec![edit])),
            }
        }
    }
    for ((chain, slot), edits) in knobs {
        let child = &mut rack.chains[chain].effects[slot];
        // An effect whose source cannot be read keeps its knobs. The macro still moves the rest.
        if let Ok(controls) = CustomControls::rack(document, manifest, child) {
            let known: Vec<_> = edits
                .into_iter()
                .filter(|(slot, _)| controls.parameters.iter().any(|p| p.slot == *slot))
                .collect();
            changed |= controls.set_rack_values(child, &known)?;
        }
    }
    Ok(changed)
}

fn new_mapping_curve(rack: &RackState, macro_index: usize) -> i32 {
    if matches!(rack.kind, RackKind::Instrument | RackKind::Drum) {
        let mut curves = rack
            .mappings
            .iter()
            .filter(|entry| entry.macro_index == macro_index as i32)
            .map(|entry| entry.curve);
        if let Some(first @ 1..=3) = curves.next()
            && curves.all(|curve| curve == first)
        {
            return first;
        }
    }
    RackMappingCurve::Linear as i32
}

impl RackMappingTarget {
    fn address(
        self,
        rack: &RackState,
        custom: impl Fn(&Child) -> u64,
    ) -> Result<(i32, i32, i32), SessionError> {
        let (chain, device, parameter) = match self {
            Self::Selector => return Ok((-1, -3, 0)),
            Self::Hosted {
                chain,
                slot,
                plugin_id,
                parameter,
                parameter_count,
            } => {
                let address = crate::RackHostedAddress {
                    drum: None,
                    chain,
                    slot,
                };
                let child = address.child(rack).ok_or_else(bad_mapping)?;
                if !child.is_hosted_effect()
                    || child.plugin_id != plugin_id.to_string()
                    || parameter >= parameter_count
                {
                    return Err(bad_mapping());
                }
                let device = slot
                    .map(i32::try_from)
                    .transpose()
                    .map_err(|_| bad_mapping())?
                    .unwrap_or(-1);
                (chain, device, parameter)
            }
            Self::ChainMix { chain, parameter } => {
                chain_at(rack, chain)?;
                if rack.kind == RackKind::Midi
                    || (rack.kind == RackKind::Audio
                        && matches!(parameter, RackMixParameter::Tune | RackMixParameter::Decay))
                {
                    return Err(bad_mapping());
                }
                (chain, -2, parameter as usize)
            }
            Self::Instrument { chain, parameter } => {
                let child = &chain_at(rack, chain)?.instrument;
                let supported = if let Some(nested) = child.payload.rack() {
                    parameter < nested.macro_values.len()
                } else {
                    DeviceKind::Instrument.supports_rack_mapping_parameter(child.kind, parameter)
                };
                if !child.plugin_id.is_empty() || !supported {
                    return Err(bad_mapping());
                }
                (chain, -1, parameter)
            }
            Self::Audio {
                chain,
                slot,
                parameter,
            } => {
                let child = chain_at(rack, chain)?
                    .effects
                    .get(slot)
                    .ok_or_else(bad_mapping)?;
                let supported = if child.kind == CUSTOM_EFFECT {
                    parameter < 64 && custom(child) >> parameter & 1 == 1
                } else {
                    DeviceKind::Audio.supports_rack_mapping_parameter(child.kind, parameter)
                };
                if !child.plugin_id.is_empty() || child.payload.rack().is_some() || !supported {
                    return Err(bad_mapping());
                }
                (
                    chain,
                    i32::try_from(slot).map_err(|_| bad_mapping())?,
                    parameter,
                )
            }
            Self::Midi {
                chain,
                slot,
                parameter,
            } => {
                let child = chain_at(rack, chain)?
                    .midi
                    .get(slot)
                    .ok_or_else(bad_mapping)?;
                if !child.plugin_id.is_empty()
                    || !DeviceKind::Midi.supports_rack_mapping_parameter(child.kind, parameter)
                {
                    return Err(bad_mapping());
                }
                let slot = i32::try_from(slot).map_err(|_| bad_mapping())?;
                (
                    chain,
                    (-1000_i32).checked_sub(slot).ok_or_else(bad_mapping)?,
                    parameter,
                )
            }
        };
        Ok((
            i32::try_from(chain).map_err(|_| bad_mapping())?,
            device,
            i32::try_from(parameter).map_err(|_| bad_mapping())?,
        ))
    }
}

fn chain_at(rack: &RackState, chain: usize) -> Result<&Chain, SessionError> {
    rack.chains.get(chain).ok_or_else(bad_mapping)
}

impl DeviceKind {
    /// Whether an ordinary built-in child exposes a mappable raw parameter.
    pub fn supports_rack_mapping_parameter(self, kind: i32, parameter: usize) -> bool {
        match self {
            Self::Audio => ndms_effects::builtin_parameters(kind as u32)
                .and_then(|parameters| parameters.get(parameter))
                .is_some_and(|info| info.flags & ParameterInfo::CONFIG == 0),
            Self::Midi => MidiEffectKind::ALL
                .get(kind as usize)
                .is_some_and(|kind| kind.param(parameter).is_some()),
            Self::Instrument => ndms_instruments::REGISTRATIONS
                .iter()
                .find(|entry| entry.kind == kind)
                .is_some_and(|entry| parameter < entry.parameters.len()),
        }
    }
}

pub fn rack_mapping_range(min: f64, max: f64) -> Result<(f32, f32), SessionError> {
    let (min, max) = (min as f32, max as f32);
    if !(max - min).is_finite() {
        return Err(SessionError::InvalidEdit(
            "macro mapping range exceeds finite values",
        ));
    }
    Ok((min, max))
}

fn bad_mapping() -> SessionError {
    SessionError::InvalidEdit("unknown or unsupported rack macro mapping")
}
