// SPDX-License-Identifier: AGPL-3.0-only
// RhythmMachine::applyMacro, Nota ea4778c2.

use ndms_effects::{ParameterInfo, builtin_parameters};

use super::{InstrumentError, MACRO, PADS, State, VoiceInsert, word};

pub(super) type Macros = [Vec<Mapping>; 8];

#[derive(Clone, Copy)]
pub(super) struct Mapping {
    pub target: Target,
    low: f32,
    high: f32,
    curve: i32,
    bounds: [f32; 2],
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Parameter(usize),
    Effect {
        pad: usize,
        insert: usize,
        parameter: u32,
    },
}

impl Mapping {
    pub fn value(self, value: f32) -> f32 {
        let t = match self.curve {
            1 => value * value,
            2 => value.sqrt(),
            3 => value * value * (3. - 2. * value),
            _ => value,
        };
        (self.low + t * (self.high - self.low)).clamp(self.bounds[0], self.bounds[1])
    }
}

pub(super) fn decode(
    bytes: &[u8],
    effects: &[Vec<VoiceInsert>; PADS],
) -> Result<Macros, InstrumentError> {
    let mut macros = Macros::default();
    for mut record in bytes.chunks_exact(28) {
        let index = word(&mut record)? as usize;
        let pad = word(&mut record)? as usize;
        let slot = word(&mut record)? as i32;
        let parameter = word(&mut record)?;
        let low = f32::from_bits(word(&mut record)?);
        let high = f32::from_bits(word(&mut record)?);
        let curve = (word(&mut record)? as i32).clamp(0, 3);
        let Some(routes) = macros.get_mut(index) else {
            continue;
        };
        if !(high - low).is_finite() {
            continue;
        }
        // Resolve native slot numbers once. Unsupported bypassed inserts may
        // leave gaps in the prepared chain.
        let (target, bounds) = if slot < 0 {
            if parameter as usize >= MACRO {
                continue;
            }
            (Target::Parameter(parameter as usize), [0., 1.])
        } else {
            let Some((insert, fx)) = effects.get(pad).and_then(|chain| {
                chain
                    .iter()
                    .enumerate()
                    .find(|(_, fx)| fx.slot == slot as usize)
            }) else {
                continue;
            };
            let Some(info) = builtin_parameters(fx.kind).and_then(|p| p.get(parameter as usize))
            else {
                continue;
            };
            if info.flags
                & (ParameterInfo::CONFIG
                    | ParameterInfo::EDITOR_VIEW
                    | ParameterInfo::DISPLAY_STATE)
                != 0
                || !fx.effect.supports_parameter(parameter)
            {
                continue;
            }
            (
                Target::Effect {
                    pad,
                    insert,
                    parameter,
                },
                [info.minimum, info.maximum],
            )
        };
        routes.push(Mapping {
            target,
            low,
            high,
            curve,
            bounds,
        });
    }
    Ok(macros)
}

impl State {
    // Rack initialization and direct parameter edits both write native state.
    // Only a macro write moves its targets. Loading a kit preserves later edits.
    pub(super) fn write_macro(
        &self,
        output: &mut Vec<u8>,
        index: usize,
        value: f32,
        header_growth: usize,
    ) -> Result<(), InstrumentError> {
        let mut edits = Vec::new();
        for &mapping in &self.macros[index] {
            let value = mapping.value(value);
            match mapping.target {
                Target::Parameter(parameter) => {
                    let offset = 4 + parameter * 4;
                    output[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                }
                Target::Effect {
                    pad,
                    insert,
                    parameter,
                } => {
                    let fx = &self.effects[pad][insert];
                    if fx.opaque {
                        return Err(InstrumentError::Unsupported(
                            "Rhythm insert has opaque device state",
                        ));
                    }
                    edits.push((fx, parameter as usize, value));
                }
            }
        }
        // Extend legacy records from the end so offsets stay valid and equal
        // destinations keep the original mapping order.
        edits.sort_by_key(|(fx, _, _)| std::cmp::Reverse(fx.offset));
        for (fx, parameter, value) in edits {
            let start = fx.offset + header_growth;
            let count = u32::from_le_bytes(output[start - 4..start].try_into().unwrap()) as usize;
            if parameter >= count {
                let defaults = builtin_parameters(fx.kind).unwrap();
                let end = start + count * 4;
                output.splice(
                    end..end,
                    defaults[count..=parameter]
                        .iter()
                        .flat_map(|info| info.default.to_le_bytes()),
                );
                output[start - 4..start].copy_from_slice(&((parameter + 1) as u32).to_le_bytes());
            }
            let offset = start + parameter * 4;
            output[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        Ok(())
    }
}
