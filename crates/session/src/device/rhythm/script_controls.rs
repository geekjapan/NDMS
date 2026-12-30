// SPDX-License-Identifier: AGPL-3.0-only
// Rhythm controls follow Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_effects::{ParameterInfo, builtin_parameters};
use ndms_project::ProjectDocument;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    BANK_PARAM, FX_LIMIT, Layout, MACRO_START, PARAM_COUNT, RhythmEdit, RhythmFx, RhythmMacro,
    RhythmMacroDestination, RhythmMacroTarget, Tail, VOICES, VoiceSample, check_instrument,
    check_state_reference, checked, defaults, initial_bytes, invalid_state, params,
    sample_parameter_resets, source_at, voice_samples,
};
use crate::SessionError;

const MAX_MAPPINGS: usize = 64;

/// Bounded state for script planning. Contains no device attachments or sample references.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptRhythmControls {
    parameters: Vec<f32>,
    /// The voices that have a sample, and those that play it.
    loaded_samples: [bool; VOICES],
    sample_sources: [bool; VOICES],
    fx: [Vec<RhythmFx>; VOICES],
    macros: Vec<RhythmMacro>,
}

impl ScriptRhythmControls {
    pub fn for_new_instrument() -> Self {
        let parameters = defaults().collect::<Vec<_>>();
        let macros = Tail::read(&[])
            .and_then(|tail| tail.macros(&parameters))
            .expect("valid Rhythm defaults");
        Self {
            parameters,
            loaded_samples: [false; VOICES],
            sample_sources: [false; VOICES],
            fx: Default::default(),
            macros,
        }
    }

    pub fn parameters(&self) -> &[f32] {
        &self.parameters
    }

    pub fn stage_raw_parameters(&mut self, changes: &[(usize, f64)]) -> Result<u8, SessionError> {
        if self.parameters.len() != PARAM_COUNT
            || changes
                .iter()
                .any(|&(index, value)| index >= PARAM_COUNT || !(0. ..=1.).contains(&value))
        {
            return Err(invalid_state());
        }
        for &(index, value) in changes {
            self.parameters[index] = value as f32;
        }
        Ok(super::bank(self.parameters[BANK_PARAM]) as u8)
    }

    pub fn is_sample(&self, voice: u8) -> bool {
        self.sample_sources[usize::from(voice)]
    }

    pub fn fx_count(&self, voice: u8) -> usize {
        self.fx[usize::from(voice)].len()
    }

    pub fn voice_fx(&self, voice: u8) -> Option<&[RhythmFx]> {
        let chain = self.fx.get(usize::from(voice))?;
        chain
            .iter()
            .all(|effect| {
                builtin_parameters(effect.kind)
                    .is_some_and(|metadata| metadata.len() == effect.parameters.len())
            })
            .then_some(chain)
    }

    pub fn macros(&self) -> &[RhythmMacro] {
        &self.macros
    }

    pub fn fx_kind(&self, voice: u8, index: usize) -> Option<u32> {
        Some(self.fx.get(usize::from(voice))?.get(index)?.kind)
    }

    fn total_mappings(&self) -> usize {
        self.macros.iter().map(|entry| entry.targets.len()).sum()
    }

    pub fn has_mapping(&self, mapping: usize) -> bool {
        mapping < self.total_mappings()
    }

    pub fn mapping_count(&self, index: u8) -> usize {
        self.macros[usize::from(index)].targets.len()
    }

    /// Reflect a host-authorized voice sample assignment in the script projection.
    pub fn stage_voice_sample(&mut self, voice: u8) -> Result<(), SessionError> {
        let voice = checked(voice, VOICES)?;
        if self.parameters.len() != PARAM_COUNT {
            return Err(invalid_state());
        }
        for (index, value) in sample_parameter_resets(voice) {
            self.parameters[index] = value;
        }
        self.loaded_samples[voice] = true;
        self.sample_sources[voice] = true;
        Ok(())
    }

    pub fn stage(&mut self, edit: &RhythmEdit) -> Result<Value, SessionError> {
        use RhythmEdit::*;
        let invalid = |reason| SessionError::InvalidEdit(reason);
        Ok(match edit {
            SetParameters { values } => {
                let mut seen = [false; PARAM_COUNT];
                for &(index, value) in values {
                    if !(index < MACRO_START || index == BANK_PARAM + 1)
                        || std::mem::replace(&mut seen[index], true)
                        || !(0. ..=1.).contains(&value)
                    {
                        return Err(invalid("invalid Rhythm control parameter"));
                    }
                }
                for &(index, value) in values {
                    self.parameters[index] = value;
                }
                Value::Null
            }
            SetVoiceSource { voice, sample } => {
                let voice = checked(*voice, VOICES)?;
                if *sample && !self.loaded_samples[voice] {
                    return Err(invalid("Rhythm voice has no sample"));
                }
                self.sample_sources[voice] = *sample;
                Value::Null
            }
            AddVoiceFx { voice, kind } => {
                let chain = &mut self.fx[checked(*voice, VOICES)?];
                let index = chain.len();
                let metadata = builtin_parameters(*kind)
                    .filter(|_| index < FX_LIMIT)
                    .ok_or_else(|| invalid("unknown Rhythm insert or chain is full"))?;
                chain.push(RhythmFx {
                    kind: *kind,
                    bypassed: false,
                    parameters: metadata.iter().map(|parameter| parameter.default).collect(),
                });
                json!(index)
            }
            RemoveVoiceFx { voice, index } => {
                let chain = &mut self.fx[checked(*voice, VOICES)?];
                let index = usize::from(*index);
                if index >= chain.len() {
                    return Err(invalid("unknown Rhythm insert"));
                }
                let targets = self.macros.iter().flat_map(|entry| &entry.targets);
                if targets.into_iter().any(|target| {
                    target.voice == i32::from(*voice) && target.device == index as i32
                }) {
                    return Err(invalid("Rhythm insert is a macro target"));
                }
                for target in self.macros.iter_mut().flat_map(|entry| &mut entry.targets) {
                    if target.voice == i32::from(*voice) && target.device > index as i32 {
                        target.device -= 1;
                    }
                }
                chain.remove(index);
                json!(true)
            }
            SetVoiceFx {
                voice,
                index,
                values,
                bypassed,
            } => {
                let voice = checked(*voice, VOICES)?;
                let effect = self.fx[voice]
                    .get_mut(usize::from(*index))
                    .ok_or_else(|| invalid("unknown Rhythm insert"))?;
                let mut seen = std::collections::BTreeSet::new();
                if values.len() > 64
                    || values.iter().any(|&(parameter, value)| {
                        !seen.insert(parameter)
                            || tail_parameter(effect.kind, parameter, false)
                                .is_none_or(|info| !(info.minimum..=info.maximum).contains(&value))
                    })
                {
                    return Err(invalid("invalid Rhythm insert parameter edit"));
                }
                for &(parameter, value) in values {
                    if let Some(staged) = effect.parameters.get_mut(parameter) {
                        *staged = value;
                    }
                }
                if let Some(bypassed) = bypassed {
                    effect.bypassed = *bypassed;
                }
                Value::Null
            }
            SetMacro { index, value, name } => {
                let index = checked(*index, VOICES)?;
                if let Some(name) = name {
                    super::tail::validate_macro_name(name)?;
                    self.macros[index].name = if name.is_empty() {
                        format!("Macro {}", index + 1)
                    } else {
                        name.clone()
                    };
                }
                if let Some(value) = value {
                    if !(0. ..=1.).contains(value) {
                        return Err(invalid("Rhythm macro value must be between zero and one"));
                    }
                    self.apply_macro(index, *value)?;
                    self.macros[index].value = *value;
                }
                json!(self.macros[index].name)
            }
            MapMacro {
                index,
                target,
                minimum,
                maximum,
            } => {
                let index = checked(*index, VOICES)?;
                let mapping = self.total_mappings();
                if mapping >= MAX_MAPPINGS {
                    return Err(invalid("Rhythm script macro mapping limit"));
                }
                let (voice, device, parameter, min, max) = match *target {
                    RhythmMacroDestination::Parameter { index } if index < MACRO_START => {
                        (super::tail::parameter_voice(index), -1, index, 0., 1.)
                    }
                    RhythmMacroDestination::Parameter { .. } => {
                        return Err(invalid("unknown Rhythm macro target"));
                    }
                    RhythmMacroDestination::VoiceEffect {
                        voice,
                        device,
                        parameter,
                    } => {
                        let kind = self
                            .fx_kind(voice, usize::from(device))
                            .ok_or_else(|| invalid("unknown Rhythm macro effect"))?;
                        let info = tail_parameter(kind, parameter, true).ok_or_else(|| {
                            invalid("unknown or unsafe Rhythm macro effect parameter")
                        })?;
                        (
                            i32::from(voice),
                            i32::from(device),
                            parameter,
                            info.minimum,
                            info.maximum,
                        )
                    }
                };
                super::tail::validate_macro_range(*minimum, *maximum, min, max)?;
                self.macros[index].targets.push(RhythmMacroTarget {
                    mapping,
                    voice,
                    device,
                    parameter: parameter as i32,
                    minimum: *minimum,
                    maximum: *maximum,
                    curve: 0,
                });
                self.apply_macro(index, self.macros[index].value)?;
                json!(mapping.to_string())
            }
            UnmapMacro { mapping } => {
                if !self.has_mapping(*mapping) {
                    return Err(invalid("unknown Rhythm macro mapping"));
                }
                self.remove_mappings(|_, target| target.mapping == *mapping);
                json!(1)
            }
            ClearMacroMappings { index } => {
                let index = checked(*index, VOICES)?;
                let count = self.macros[index].targets.len();
                self.remove_mappings(|owner, _| owner == index);
                json!(count)
            }
            _ => return Err(invalid("unsupported Rhythm script control")),
        })
    }

    fn apply_macro(&mut self, index: usize, value: f32) -> Result<(), SessionError> {
        for target in &self.macros[index].targets {
            let parameter = usize::try_from(target.parameter).map_err(|_| invalid_state())?;
            let value = super::tail::macro_value(
                target.minimum,
                target.maximum,
                target.curve as u32,
                value,
            )?;
            if target.device < 0 {
                if parameter >= MACRO_START {
                    return Err(invalid_state());
                }
                self.parameters[parameter] = value.clamp(0., 1.);
            } else {
                let effect = usize::try_from(target.voice)
                    .ok()
                    .and_then(|voice| self.fx.get_mut(voice))
                    .and_then(|chain| chain.get_mut(target.device as usize))
                    .ok_or_else(invalid_state)?;
                let info =
                    tail_parameter(effect.kind, parameter, true).ok_or_else(invalid_state)?;
                if let Some(staged) = effect.parameters.get_mut(parameter) {
                    *staged = value.clamp(info.minimum, info.maximum);
                }
            }
        }
        Ok(())
    }

    fn remove_mappings(&mut self, remove: impl Fn(usize, &RhythmMacroTarget) -> bool) {
        let mut removed = Vec::new();
        for (index, entry) in self.macros.iter_mut().enumerate() {
            entry.targets.retain(|target| {
                if remove(index, target) {
                    removed.push(target.mapping);
                    false
                } else {
                    true
                }
            });
        }
        removed.sort_unstable();
        for target in self.macros.iter_mut().flat_map(|entry| &mut entry.targets) {
            target.mapping -= removed.partition_point(|index| *index < target.mapping);
        }
    }
}

fn tail_parameter(kind: u32, index: usize, mapping: bool) -> Option<&'static ParameterInfo> {
    let mut flags = ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE;
    if mapping {
        flags |= ParameterInfo::CONFIG;
    }
    builtin_parameters(kind)?
        .get(index)
        .filter(|info| info.flags & flags == 0)
}

pub(crate) fn capture(
    document: &ProjectDocument,
    instrument: &Value,
) -> Result<ScriptRhythmControls, SessionError> {
    check_instrument(instrument)?;
    check_state_reference(instrument)?;
    let bytes = super::super::read_native_state_with_limit(document, instrument, 256 * 1024)?
        .unwrap_or_else(initial_bytes);
    let samples = voice_samples(instrument)?;
    let mut controls = capture_bytes(&bytes, samples)?;
    // A voice can only play a sample whose file is there.
    controls.loaded_samples = samples.each_ref().map(|sample| {
        sample.as_ref().is_some_and(|sample| {
            let path = std::path::Path::new(sample.reference);
            document.resident_sample(path).is_some()
                || document.resolve_sample(sample.reference).is_ok()
        })
    });
    Ok(controls)
}

pub(super) fn capture_bytes(
    bytes: &[u8],
    samples: [Option<VoiceSample<'_>>; VOICES],
) -> Result<ScriptRhythmControls, SessionError> {
    let layout = Layout::parse(bytes)?;
    let parameters = params(bytes, layout);
    let tail = Tail::read(&bytes[layout.sources + layout.source_len..])?;
    let macros = tail.macros(&parameters)?;
    let result = ScriptRhythmControls {
        loaded_samples: samples.each_ref().map(Option::is_some),
        sample_sources: std::array::from_fn(|voice| {
            source_at(bytes, layout, voice, samples[voice])
        }),
        fx: tail.script_fx()?,
        macros,
        parameters,
    };
    if result.total_mappings() > MAX_MAPPINGS {
        return Err(SessionError::InvalidEdit(
            "Rhythm script macro mapping limit",
        ));
    }
    Ok(result)
}
