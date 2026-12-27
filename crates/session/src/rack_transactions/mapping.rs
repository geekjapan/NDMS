// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_effects::ParameterInfo;
use ndms_midi_effects::MidiEffectKind;
use ndms_racks::{Chain, MacroMapping, RackKind, RackState};
use serde::{Deserialize, Serialize};

use super::{RackEdit, SessionError, set};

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

pub(super) fn apply(rack: &mut RackState, edit: &RackEdit) -> Result<bool, SessionError> {
    let (changed, macro_index) = match *edit {
        RackEdit::AddMapping {
            macro_index,
            target,
            min,
            max,
        } => {
            if macro_index >= rack.macro_values.len() {
                return Err(SessionError::InvalidEdit("rack macro index outside 0..8"));
            }
            let (min, max) = range(min, max)?;
            let (chain, device, parameter) = target.address(rack)?;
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
                    curve: RackMappingCurve::Linear as i32,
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
            return Ok(true);
        }
        RackEdit::SetMapping {
            index,
            min,
            max,
            curve,
        } => {
            let entry = rack.mappings.get_mut(index).ok_or_else(bad_mapping)?;
            let (min, max) = range(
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
    Ok(changed)
}

impl RackMappingTarget {
    fn address(self, rack: &RackState) -> Result<(i32, i32, i32), SessionError> {
        let (chain, device, parameter) = match self {
            Self::Selector => return Ok((-1, -3, 0)),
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
                let available = if let Some(nested) = child.payload.rack() {
                    nested.macro_values.len()
                } else {
                    ndms_instruments::REGISTRATIONS
                        .iter()
                        .find(|entry| entry.kind == child.kind)
                        .map_or(0, |part| part.parameters.len())
                };
                if !child.plugin_id.is_empty() || parameter >= available {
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
                if !child.plugin_id.is_empty()
                    || child.payload.rack().is_some()
                    || ndms_effects::builtin_parameters(child.kind as u32)
                        .and_then(|parameters| parameters.get(parameter))
                        .is_none_or(|info| info.flags & ParameterInfo::CONFIG != 0)
                {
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
                    || MidiEffectKind::ALL
                        .get(child.kind as usize)
                        .is_none_or(|kind| kind.param(parameter).is_none())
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

fn range(min: f64, max: f64) -> Result<(f32, f32), SessionError> {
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
