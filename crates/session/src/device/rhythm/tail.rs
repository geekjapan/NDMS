// SPDX-License-Identifier: AGPL-3.0-only
// Rhythm insert and mapping records follow Nota RhythmMachine at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::borrow::Cow;
use std::collections::BTreeMap;

use ndms_effects::{Effect, builtin_parameters};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::SessionError;

use super::{MACRO_START, RhythmMacroDestination, VOICES, invalid_state};

pub(super) const FX_LIMIT: usize = 8;
const MAP_RECORD: usize = 28;
const MAX_SCRIPT_FX_VALUES: usize = 2048;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RhythmFx {
    pub kind: u32,
    pub bypassed: bool,
    pub parameters: Vec<f32>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RhythmMacro {
    pub index: u8,
    pub name: String,
    pub value: f32,
    pub targets: Vec<RhythmMacroTarget>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RhythmMacroTarget {
    pub mapping: usize,
    pub voice: i32,
    pub device: i32,
    pub parameter: i32,
    pub minimum: f32,
    pub maximum: f32,
    pub curve: i32,
}

impl RhythmMacroTarget {
    fn read(mapping: usize, raw: &[u8]) -> Result<Self, SessionError> {
        let minimum = f32::from_bits(number(raw, 16));
        let maximum = f32::from_bits(number(raw, 20));
        if !minimum.is_finite() || !maximum.is_finite() {
            return Err(invalid_state());
        }
        Ok(Self {
            mapping,
            voice: number(raw, 4) as i32,
            device: number(raw, 8) as i32,
            parameter: number(raw, 12) as i32,
            minimum,
            maximum,
            curve: number(raw, 24) as i32,
        })
    }

    pub fn destination(self) -> Option<RhythmMacroDestination> {
        let parameter = usize::try_from(self.parameter).ok()?;
        if self.device < 0 {
            return (parameter < MACRO_START)
                .then_some(RhythmMacroDestination::Parameter { index: parameter });
        }
        Some(RhythmMacroDestination::VoiceEffect {
            voice: u8::try_from(self.voice).ok()?,
            device: u8::try_from(self.device).ok()?,
            parameter,
        })
    }
}

struct Fx<'a> {
    record: Cow<'a, [u8]>,
    state: &'a [u8],
}

impl Fx<'_> {
    fn kind(&self) -> u32 {
        number(&self.record, 0)
    }

    fn bypassed(&self) -> bool {
        self.record[4] != 0
    }

    fn values(&self) -> Vec<f32> {
        let kind = self.kind();
        let stored = self.record[9..].chunks_exact(4);
        let Some(metadata) = builtin_parameters(kind) else {
            return stored
                .map(|bytes| f32::from_bits(number(bytes, 0)))
                .filter(|value| value.is_finite())
                .collect();
        };
        let mut values = metadata
            .iter()
            .map(|parameter| parameter.default)
            .collect::<Vec<_>>();
        if kind == 16 && stored.len() <= 10 {
            values[10] = 0.;
        }
        for (value, (raw, info)) in values.iter_mut().zip(stored.zip(metadata)) {
            let raw = f32::from_bits(number(raw, 0));
            if raw.is_finite() {
                *value = raw.clamp(info.minimum, info.maximum);
            }
        }
        values
    }

    fn projection(&self) -> RhythmFx {
        RhythmFx {
            kind: self.kind(),
            bypassed: self.bypassed(),
            parameters: self.values(),
        }
    }

    fn verify_rendering(&self) -> Result<(), SessionError> {
        if self.bypassed() {
            return Ok(());
        }
        let kind = self.kind();
        let parameters = self.record[9..]
            .chunks_exact(4)
            .map(|bytes| f32::from_bits(number(bytes, 0)))
            .collect::<Vec<_>>();
        Effect::prepare_with_state(
            &json!({"builtinKind":kind,"params":parameters}),
            Some(self.state),
            48_000,
            128,
        )
        .map(|_| ())
        .map_err(|_| SessionError::InvalidEdit("Rhythm insert is unsupported by the renderer"))
    }

    fn set(&mut self, values: &[(usize, f32)], bypassed: Option<bool>) -> Result<(), SessionError> {
        if !values.is_empty() && !self.state.is_empty() {
            return Err(SessionError::InvalidEdit(
                "Rhythm insert has opaque device state",
            ));
        }
        if !values.is_empty() {
            let parameters = self.values();
            let metadata = builtin_parameters(self.kind())
                .ok_or(SessionError::InvalidEdit("unknown Rhythm insert kind"))?;
            let mut written = [false; 4096];
            let mut changed = Vec::new();
            for &(index, value) in values {
                let parameter = metadata
                    .get(index)
                    .ok_or(SessionError::InvalidEdit("unknown Rhythm insert parameter"))?;
                if std::mem::replace(&mut written[index], true)
                    || !(parameter.minimum..=parameter.maximum).contains(&value)
                    || parameter.flags
                        & (ndms_effects::ParameterInfo::EDITOR_VIEW
                            | ndms_effects::ParameterInfo::DISPLAY_STATE)
                        != 0
                {
                    return Err(SessionError::InvalidEdit(
                        "invalid Rhythm insert parameter edit",
                    ));
                }
                if parameters[index] != value {
                    changed.push((index, value));
                }
            }
            if changed.is_empty() && bypassed.is_none() {
                return Ok(());
            }
            if let Some(last) = changed.iter().map(|(index, _)| *index).max() {
                let record = self.record.to_mut();
                let count = (record.len() - 9) / 4;
                if last >= count {
                    record.extend(
                        parameters[count..=last]
                            .iter()
                            .flat_map(|value| value.to_le_bytes()),
                    );
                    record[5..9].copy_from_slice(&((last + 1) as u32).to_le_bytes());
                }
                for (index, value) in changed {
                    let offset = 9 + index * 4;
                    record[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        if let Some(value) = bypassed
            && self.bypassed() != value
        {
            self.record.to_mut()[4] = u8::from(value);
        }
        self.verify_rendering()
    }
}

struct MacroBlock<'a> {
    records: Cow<'a, [u8]>,
    names: [Cow<'a, [u8]>; VOICES],
}

impl MacroBlock<'_> {
    fn mappings(&self) -> impl Iterator<Item = (usize, &[u8])> {
        self.records.chunks_exact(MAP_RECORD).enumerate()
    }

    /// A mapping follows its device: the removed one's go, later ones shift
    /// (RhythmMachine.cpp:314).
    fn remove_device(&mut self, voice: usize, index: usize) {
        let device = |raw: &[u8]| {
            (number(raw, 4) == voice as u32).then_some(i64::from(number(raw, 8) as i32))
        };
        let index = index as i64;
        if !self.mappings().any(|(_, raw)| device(raw) >= Some(index)) {
            return;
        }
        let mut kept = Vec::with_capacity(self.records.len());
        for (_, raw) in self.mappings() {
            let at = kept.len() + 8;
            match device(raw) {
                Some(target) if target == index => continue,
                Some(target) if target > index => {
                    kept.extend_from_slice(raw);
                    kept[at..at + 4].copy_from_slice(&(target as i32 - 1).to_le_bytes());
                }
                _ => kept.extend_from_slice(raw),
            }
        }
        self.records = Cow::Owned(kept);
    }
}

pub(super) struct Tail<'a> {
    effects: [Vec<Fx<'a>>; VOICES],
    kit: Option<&'a [u8]>,
    macros: Option<MacroBlock<'a>>,
    has_states: bool,
}

impl<'a> Tail<'a> {
    pub(super) fn kit_id(&self) -> Option<&str> {
        std::str::from_utf8(self.kit?.get(4..)?)
            .ok()
            .filter(|id| !id.is_empty())
    }

    pub(super) fn read(mut bytes: &'a [u8]) -> Result<Self, SessionError> {
        let mut tail = Self {
            effects: Default::default(),
            kit: None,
            macros: None,
            has_states: false,
        };
        if let Some(rest) = bytes.strip_prefix(b"RFX1") {
            bytes = rest;
            for voice in &mut tail.effects {
                let count = usize::from(take(&mut bytes, 1)?[0]);
                if count > FX_LIMIT {
                    return Err(invalid_state());
                }
                for _ in 0..count {
                    let start = bytes;
                    let header = take(&mut bytes, 9)?;
                    let count = number(header, 5) as usize;
                    if count > 4096 {
                        return Err(invalid_state());
                    }
                    take(&mut bytes, count * 4)?;
                    voice.push(Fx {
                        record: Cow::Borrowed(&start[..9 + count * 4]),
                        state: &[],
                    });
                }
            }
            let start = bytes;
            take_text(&mut bytes, 64)?;
            tail.kit = Some(&start[..start.len() - bytes.len()]);
        }
        if let Some(rest) = bytes.strip_prefix(b"RMC1") {
            bytes = rest;
            let count = number(take(&mut bytes, 4)?, 0) as usize;
            if count > 4096 {
                return Err(invalid_state());
            }
            let records = Cow::Borrowed(take(&mut bytes, count * MAP_RECORD)?);
            let mut names: [Cow<'_, [u8]>; VOICES] = Default::default();
            for name in &mut names {
                *name = Cow::Borrowed(take_text(&mut bytes, 32)?);
            }
            tail.macros = Some(MacroBlock { records, names });
        }
        if let Some(rest) = bytes.strip_prefix(b"RDS1") {
            bytes = rest;
            tail.has_states = true;
            for effect in tail.effects.iter_mut().flatten() {
                let count = number(take(&mut bytes, 4)?, 0) as usize;
                if count > 64 * 1024 * 1024 {
                    return Err(invalid_state());
                }
                effect.state = take(&mut bytes, count)?;
            }
        }
        if !bytes.is_empty() {
            return Err(invalid_state());
        }
        Ok(tail)
    }

    pub(super) fn slot_count(&self, voice: usize) -> usize {
        self.effects[voice].len()
    }

    pub(super) fn voice(&self, voice: usize) -> Vec<RhythmFx> {
        self.effects[voice].iter().map(Fx::projection).collect()
    }

    pub(super) fn macro_effects(&self) -> [Vec<Option<RhythmFx>>; VOICES] {
        self.effects.each_ref().map(|chain| {
            chain
                .iter()
                .map(|fx| fx.state.is_empty().then(|| fx.projection()))
                .collect()
        })
    }

    pub(super) fn script_fx(&self) -> Result<[Vec<RhythmFx>; VOICES], SessionError> {
        let mut voices = std::array::from_fn(|_| Vec::new());
        for (voice, chain) in voices.iter_mut().zip(&self.effects) {
            for effect in chain {
                if !effect.state.is_empty() || builtin_parameters(effect.kind()).is_none() {
                    return Err(SessionError::InvalidEdit(
                        "Rhythm has an unsupported insert for scripts",
                    ));
                }
                voice.push(effect.projection());
            }
        }
        if voices
            .iter()
            .flatten()
            .map(|fx| fx.parameters.len())
            .sum::<usize>()
            > MAX_SCRIPT_FX_VALUES
        {
            // Keep kinds for planning edits when the saved values exceed the worker snapshot budget.
            for effect in voices.iter_mut().flatten() {
                effect.parameters = Vec::new();
            }
        }
        Ok(voices)
    }

    pub(super) fn macros(&self, parameters: &[f32]) -> Result<Vec<RhythmMacro>, SessionError> {
        let mut macros = Vec::with_capacity(VOICES);
        for index in 0..VOICES {
            let name = self
                .macros
                .as_ref()
                .map_or(&[][..], |block| block.names[index].as_ref());
            let name = if name.is_empty() {
                format!("Macro {}", index + 1)
            } else {
                str::from_utf8(name)
                    .map_err(|_| invalid_state())?
                    .to_owned()
            };
            macros.push(RhythmMacro {
                index: index as u8,
                name,
                value: parameters[MACRO_START + index],
                targets: Vec::new(),
            });
        }
        if let Some(block) = &self.macros {
            for (mapping, raw) in block.mappings() {
                let slot = number(raw, 0) as usize;
                let Some(entry) = macros.get_mut(slot) else {
                    return Err(invalid_state());
                };
                entry.targets.push(RhythmMacroTarget::read(mapping, raw)?);
            }
        }
        Ok(macros)
    }

    fn macro_block(&mut self) -> &mut MacroBlock<'a> {
        self.macros.get_or_insert_with(|| MacroBlock {
            records: Cow::Borrowed(&[]),
            names: Default::default(),
        })
    }

    pub(super) fn rename_macro(&mut self, index: usize, name: &str) -> Result<(), SessionError> {
        validate_macro_name(name)?;
        if self
            .macros
            .as_ref()
            .map_or(&[][..], |block| block.names[index].as_ref())
            != name.as_bytes()
        {
            self.macro_block().names[index] = Cow::Owned(name.as_bytes().to_vec());
        }
        Ok(())
    }

    fn macro_address(
        &self,
        target: RhythmMacroDestination,
        minimum: f32,
        maximum: f32,
    ) -> Result<(i32, i32, usize), SessionError> {
        let (voice, device, param, min, max) = match target {
            RhythmMacroDestination::Parameter { index } if index < MACRO_START => {
                (parameter_voice(index), -1, index, 0., 1.)
            }
            RhythmMacroDestination::Parameter { .. } => {
                return Err(SessionError::InvalidEdit("unknown Rhythm macro target"));
            }
            RhythmMacroDestination::VoiceEffect {
                voice,
                device,
                parameter,
            } => {
                let effect = self
                    .effects
                    .get(usize::from(voice))
                    .and_then(|voice| voice.get(usize::from(device)))
                    .ok_or(SessionError::InvalidEdit("unknown Rhythm macro effect"))?;
                let info = builtin_parameters(effect.kind())
                    .and_then(|meta| meta.get(parameter))
                    .filter(|info| {
                        info.flags
                            & (ndms_effects::ParameterInfo::CONFIG
                                | ndms_effects::ParameterInfo::EDITOR_VIEW
                                | ndms_effects::ParameterInfo::DISPLAY_STATE)
                            == 0
                    })
                    .ok_or(SessionError::InvalidEdit(
                        "unknown or unsafe Rhythm macro effect parameter",
                    ))?;
                (
                    i32::from(voice),
                    i32::from(device),
                    parameter,
                    info.minimum,
                    info.maximum,
                )
            }
        };
        validate_macro_range(minimum, maximum, min, max)?;
        Ok((voice, device, param))
    }

    pub(super) fn set_macro_range(
        &mut self,
        mapping: usize,
        minimum: f32,
        maximum: f32,
    ) -> Result<usize, SessionError> {
        let (_, raw) = self
            .macros
            .as_ref()
            .and_then(|block| block.mappings().nth(mapping))
            .ok_or(SessionError::InvalidEdit("unknown Rhythm macro mapping"))?;
        let index = number(raw, 0) as usize;
        if index >= VOICES {
            return Err(invalid_state());
        }
        let target = RhythmMacroTarget::read(mapping, raw)?
            .destination()
            .ok_or_else(invalid_state)?;
        self.macro_address(target, minimum, maximum)?;
        let offset = mapping * MAP_RECORD + 16;
        let records = self.macro_block().records.to_mut();
        records[offset..offset + 4].copy_from_slice(&minimum.to_le_bytes());
        records[offset + 4..offset + 8].copy_from_slice(&maximum.to_le_bytes());
        Ok(index)
    }

    pub(super) fn map_macro(
        &mut self,
        index: usize,
        target: RhythmMacroDestination,
        minimum: f32,
        maximum: f32,
    ) -> Result<(), SessionError> {
        let (voice, device, param) = self.macro_address(target, minimum, maximum)?;
        let records = self.macro_block().records.to_mut();
        if records.len() / MAP_RECORD >= 4096 {
            return Err(SessionError::InvalidEdit("Rhythm macro mapping limit"));
        }
        for word in [
            index as u32,
            voice as u32,
            device as u32,
            param as u32,
            minimum.to_bits(),
            maximum.to_bits(),
            0,
        ] {
            records.extend(word.to_le_bytes());
        }
        Ok(())
    }

    pub(super) fn unmap_macro(&mut self, mapping: usize) -> Result<(), SessionError> {
        let block = self
            .macros
            .as_mut()
            .ok_or(SessionError::InvalidEdit("unknown Rhythm macro mapping"))?;
        if mapping >= block.records.len() / MAP_RECORD {
            return Err(SessionError::InvalidEdit("unknown Rhythm macro mapping"));
        }
        block
            .records
            .to_mut()
            .drain(mapping * MAP_RECORD..(mapping + 1) * MAP_RECORD);
        Ok(())
    }

    pub(super) fn clear_mappings(&mut self, index: usize) {
        if let Some(block) = &mut self.macros {
            let retained = block
                .records
                .chunks_exact(MAP_RECORD)
                .filter(|record| number(record, 0) != index as u32)
                .flatten()
                .copied()
                .collect::<Vec<_>>();
            if retained.len() != block.records.len() {
                block.records = Cow::Owned(retained);
            }
        }
    }

    pub(super) fn apply_macro(
        &mut self,
        index: usize,
        value: f32,
        parameters: &mut BTreeMap<usize, f32>,
    ) -> Result<(), SessionError> {
        let Some(block) = &self.macros else {
            return Ok(());
        };
        // Resolve the last assignment before extending a legacy insert record.
        let mut inserts = BTreeMap::new();
        for (_, raw) in block
            .mappings()
            .filter(|(_, raw)| number(raw, 0) == index as u32)
        {
            let parameter = number(raw, 12) as usize;
            let minimum = f32::from_bits(number(raw, 16));
            let maximum = f32::from_bits(number(raw, 20));
            let target = macro_value(minimum, maximum, number(raw, 24), value)?;
            let device = number(raw, 8) as i32;
            if device < 0 {
                if parameter >= MACRO_START {
                    return Err(invalid_state());
                }
                parameters.insert(parameter, target.clamp(0., 1.));
            } else {
                let voice = number(raw, 4) as usize;
                inserts.insert((voice, device as usize, parameter), target);
            }
        }
        for ((voice, device, parameter), target) in inserts {
            let effect = self
                .effects
                .get_mut(voice)
                .and_then(|voice| voice.get_mut(device))
                .ok_or_else(invalid_state)?;
            let info = builtin_parameters(effect.kind())
                .and_then(|meta| meta.get(parameter))
                .filter(|info| info.flags & ndms_effects::ParameterInfo::CONFIG == 0)
                .ok_or_else(invalid_state)?;
            effect.set(
                &[(parameter, target.clamp(info.minimum, info.maximum))],
                None,
            )?;
        }
        Ok(())
    }

    pub(super) fn add(&mut self, voice: usize, kind: u32) -> Result<(), SessionError> {
        let effects = &mut self.effects[voice];
        if effects.len() == FX_LIMIT {
            return Err(SessionError::InvalidEdit(
                "Rhythm voice already has eight inserts",
            ));
        }
        let metadata = builtin_parameters(kind)
            .ok_or(SessionError::InvalidEdit("unknown Rhythm insert kind"))?;
        let mut record = kind.to_le_bytes().to_vec();
        record.push(0);
        record.extend((metadata.len() as u32).to_le_bytes());
        record.extend(
            metadata
                .iter()
                .flat_map(|parameter| parameter.default.to_le_bytes()),
        );
        let effect = Fx {
            record: Cow::Owned(record),
            state: &[],
        };
        effect.verify_rendering()?;
        effects.push(effect);
        self.kit.get_or_insert(&[0; 4]);
        Ok(())
    }

    pub(super) fn remove(&mut self, voice: usize, index: usize) -> Result<(), SessionError> {
        let effects = &mut self.effects[voice];
        if index >= effects.len() {
            return Err(SessionError::InvalidEdit("unknown Rhythm insert"));
        }
        if let Some(macros) = &mut self.macros {
            macros.remove_device(voice, index);
        }
        effects.remove(index);
        Ok(())
    }

    pub(super) fn set(
        &mut self,
        voice: usize,
        index: usize,
        values: &[(usize, f32)],
        bypassed: Option<bool>,
    ) -> Result<(), SessionError> {
        self.effects[voice]
            .get_mut(index)
            .ok_or(SessionError::InvalidEdit("unknown Rhythm insert"))?
            .set(values, bypassed)
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut result = Vec::new();
        if let Some(kit) = self.kit {
            result.extend(b"RFX1");
            for voice in &self.effects {
                result.push(voice.len() as u8);
                for effect in voice {
                    result.extend_from_slice(&effect.record);
                }
            }
            result.extend_from_slice(kit);
        }
        if let Some(macros) = &self.macros {
            result.extend(b"RMC1");
            result.extend(((macros.records.len() / MAP_RECORD) as u32).to_le_bytes());
            result.extend_from_slice(&macros.records);
            for name in &macros.names {
                result.extend((name.len() as u32).to_le_bytes());
                result.extend_from_slice(name);
            }
        }
        if self.has_states {
            result.extend(b"RDS1");
            for effect in self.effects.iter().flatten() {
                result.extend((effect.state.len() as u32).to_le_bytes());
                result.extend_from_slice(effect.state);
            }
        }
        result
    }
}

pub(super) fn validate_macro_name(name: &str) -> Result<(), SessionError> {
    if name.len() > 32 || name.contains('\0') {
        return Err(SessionError::InvalidEdit(
            "Rhythm macro name must be up to 32 UTF-8 bytes",
        ));
    }
    Ok(())
}

pub(super) fn parameter_voice(index: usize) -> i32 {
    match index {
        0..56 => (index / 7) as i32,
        60..84 => ((index - 60) / 3) as i32,
        _ => -1,
    }
}

pub(super) fn validate_macro_range(
    minimum: f32,
    maximum: f32,
    min: f32,
    max: f32,
) -> Result<(), SessionError> {
    if !(min..=max).contains(&minimum) || !(min..=max).contains(&maximum) {
        return Err(SessionError::InvalidEdit(
            "Rhythm macro range exceeds target parameter bounds",
        ));
    }
    Ok(())
}

pub(super) fn macro_value(
    minimum: f32,
    maximum: f32,
    curve: u32,
    value: f32,
) -> Result<f32, SessionError> {
    let amount = match curve {
        1 => value * value,
        2 => value.sqrt(),
        3 => value * value * (3. - 2. * value),
        _ => value,
    };
    let target = minimum + amount * (maximum - minimum);
    target
        .is_finite()
        .then_some(target)
        .ok_or_else(invalid_state)
}

fn take<'a>(bytes: &mut &'a [u8], size: usize) -> Result<&'a [u8], SessionError> {
    let (head, rest) = bytes.split_at_checked(size).ok_or_else(invalid_state)?;
    *bytes = rest;
    Ok(head)
}

fn take_text<'a>(bytes: &mut &'a [u8], maximum: usize) -> Result<&'a [u8], SessionError> {
    let size = number(take(bytes, 4)?, 0) as usize;
    if size > maximum {
        return Err(invalid_state());
    }
    take(bytes, size)
}

fn number(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("validated record"),
    )
}
