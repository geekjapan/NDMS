// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ffi::{CString, c_char},
    path::Path,
    ptr,
    sync::atomic::{AtomicU64, Ordering},
};

use ndms_effects::{EFFECT_SCOPE_CAPACITY, Effect, ParameterInfo, builtin_parameters};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::{INVALID, copy_output, instrument_at, put_state, state, text};
use crate::{NotaEngine, NotaResult, access};

const VOICES: usize = 8;
const CHAIN_LIMIT: usize = 8;
const STEP_BYTES: usize = 4 * VOICES * 16 * 3;
const MACRO: usize = 85;
const BANK: usize = 93;
const COUNT: usize = 95;
const MAX_DEVICE_STATE: usize = 64 * 1024 * 1024;
const DEVICE_STATE_TAG: &[u8; 4] = b"RDS1";

const NAMES: [&str; 31] = [
    "Nota EQ-8",
    "Nota Compressor",
    "Nota Reverb",
    "Nota Delay",
    "Nota Utility",
    "Effect Rack",
    "Nota Valve",
    "Nota Auto Filter",
    "Nota Vintage",
    "Nota Orbit",
    "Nota Auto Shift",
    "Nota Beat Repeat",
    "Nota Crush",
    "Nota Dynamic EQ-8",
    "Nota Ceiling",
    "Nota Strata",
    "Nota EQ-3",
    "Nota Forge",
    "Nota Level",
    "Nota Shutter",
    "Nota Chamber",
    "Nota Prism",
    "Nota Lens",
    "Nota Flanger",
    "Nota Phaser",
    "Nota Chorus",
    "Nota Vocoder",
    "Nota Color",
    "Custom",
    "Nota Fusion",
    "Nota Shifter",
];

struct Device {
    id: u64,
    kind: u32,
    bypassed: bool,
    values: Vec<f32>,
    state: Vec<u8>,
}

impl Device {
    fn prepare(&self, state: &[u8], rate: f64) -> Result<Effect, NotaResult> {
        Effect::prepare_with_state(
            &json!({"builtinKind": self.kind, "params": self.values}),
            Some(state),
            rate,
            128,
        )
        .map_err(|_| NotaResult::Unknown)
    }

    fn save_state(&self, rate: f64) -> Cow<'_, [u8]> {
        if !self.state.is_empty() {
            return Cow::Borrowed(&self.state);
        }
        match self.kind {
            15 => Cow::Owned(
                [1, rate.round() as u32, 0, 1, 0]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect(),
            ),
            20 => Cow::Borrowed(b"CHMB\x01\x00\x00\x00\x00\x00\x00\x00"),
            _ => Cow::Borrowed(&[]),
        }
    }

    fn metadata(&self) -> &[ParameterInfo] {
        builtin_parameters(self.kind).unwrap_or_default()
    }

    fn parameter(&self, index: i32) -> Option<(&ParameterInfo, f32)> {
        let index = usize::try_from(index).ok()?;
        let parameter = self.metadata().get(index)?;
        let value = self
            .values
            .get(index)
            .copied()
            .filter(|value| value.is_finite())
            .unwrap_or(parameter.default);
        Some((parameter, value))
    }

    fn set(&mut self, index: i32, value: f32) -> Result<(), NotaResult> {
        let parameter = *self.parameter(index).ok_or(INVALID)?.0;
        let index = index as usize;
        let mut values = std::mem::take(&mut self.values);
        for default in self.metadata().iter().take(index + 1).skip(values.len()) {
            values.push(default.default);
        }
        values[index] = value.clamp(parameter.minimum, parameter.maximum);
        self.values = values;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Mapping {
    mac: i32,
    voice: i32,
    device: i32,
    parameter: i32,
    low: f32,
    high: f32,
    curve: i32,
}

struct RhythmState {
    params: Vec<f32>,
    pattern: Vec<u8>,
    sources: [u8; VOICES],
    devices: [Vec<Device>; VOICES],
    kit: String,
    names: [String; 8],
    mappings: Vec<Mapping>,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, len: usize) -> Result<&'a [u8], NotaResult> {
        let (head, tail) = self.0.split_at_checked(len).ok_or(INVALID)?;
        self.0 = tail;
        Ok(head)
    }
    fn byte(&mut self) -> Result<u8, NotaResult> {
        Ok(self.bytes(1)?[0])
    }
    fn word(&mut self) -> Result<u32, NotaResult> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn string(&mut self, limit: usize) -> Result<String, NotaResult> {
        let len = self.word()? as usize;
        if len > limit {
            return Err(INVALID);
        }
        std::str::from_utf8(self.bytes(len)?)
            .map(str::to_owned)
            .map_err(|_| INVALID)
    }
}

impl RhythmState {
    fn read(doc: &ProjectDocument, track: usize, id: i32) -> Result<Self, NotaResult> {
        let instrument = instrument_at(doc, track, 12)?;
        let bytes = state(doc, instrument)?;
        let mut result = Self {
            params: ndms_instruments::REGISTRATIONS
                .iter()
                .find(|r| r.kind == 12)
                .ok_or(INVALID)?
                .parameters
                .iter()
                .map(|p| p.default)
                .collect(),
            pattern: vec![0; 4 + STEP_BYTES],
            sources: [0; VOICES],
            devices: Default::default(),
            kit: String::new(),
            names: Default::default(),
            mappings: Vec::new(),
        };
        if bytes.is_empty() {
            for step in (0..16).step_by(4) {
                result.pattern[4 + step * 3..][..3].copy_from_slice(&[1, 200, 0]);
                result.pattern[4 + (4 * 16 + step + 2) * 3..][..3].copy_from_slice(&[1, 150, 0]);
            }
            return Ok(result);
        }
        let mut input = Reader(&bytes);
        let count = match input.bytes(4)? {
            b"RTH1" => 60,
            b"RTH2" => MACRO,
            b"RTH3" => BANK,
            b"RTH4" => COUNT,
            _ => return Err(INVALID),
        };
        for value in &mut result.params[..count] {
            let stored = f32::from_bits(input.word()?);
            if stored.is_finite() {
                *value = stored.clamp(0.0, 1.0);
            }
        }
        result.pattern.copy_from_slice(input.bytes(4 + STEP_BYTES)?);
        if count < COUNT {
            result.params[BANK] = f32::from(result.pattern[0].min(3)) / 3.0;
        }
        for source in &mut result.sources {
            if input.0.is_empty() || input.0.starts_with(b"RFX1") || input.0.starts_with(b"RMC1") {
                break;
            }
            *source = input.byte()?;
        }
        let identities = instrument["rhythmDeviceIds"].as_array();
        if input.0.starts_with(b"RFX1") {
            input.bytes(4)?;
            for (voice, chain) in result.devices.iter_mut().enumerate() {
                let count = input.byte()? as usize;
                if count > CHAIN_LIMIT {
                    return Err(INVALID);
                }
                for device in 0..count {
                    let kind = input.word()?;
                    let bypassed = input.byte()? != 0;
                    let len = input.word()? as usize;
                    if len > 4096 {
                        return Err(INVALID);
                    }
                    let mut values = Vec::with_capacity(len);
                    for _ in 0..len {
                        values.push(f32::from_bits(input.word()?));
                    }
                    let line = identities
                        .and_then(|ids| ids.get(voice))
                        .and_then(|chain| chain[device].as_u64())
                        .filter(|id| *id != 0)
                        .unwrap_or(
                            ((id as u32 as u64) << 16) | (voice * CHAIN_LIMIT + device + 1) as u64,
                        );
                    chain.push(Device {
                        id: line,
                        kind,
                        bypassed,
                        values,
                        state: Vec::new(),
                    });
                }
            }
            result.kit = input.string(64)?;
        }
        if input.0.starts_with(b"RMC1") {
            input.bytes(4)?;
            let count = input.word()? as usize;
            if count > 4096 {
                return Err(INVALID);
            }
            for _ in 0..count {
                result.mappings.push(Mapping {
                    mac: input.word()? as i32,
                    voice: input.word()? as i32,
                    device: input.word()? as i32,
                    parameter: input.word()? as i32,
                    low: f32::from_bits(input.word()?),
                    high: f32::from_bits(input.word()?),
                    curve: input.word()? as i32,
                });
            }
            for name in &mut result.names {
                *name = input.string(32)?;
            }
        }
        if input.0.starts_with(DEVICE_STATE_TAG) {
            input.bytes(4)?;
            for device in result.devices.iter_mut().flatten() {
                let size = input.word()? as usize;
                if size > MAX_DEVICE_STATE {
                    return Err(INVALID);
                }
                device.state = input.bytes(size)?.to_vec();
            }
        }
        if !input.0.is_empty() {
            return Err(INVALID);
        }
        Ok(result)
    }

    fn encode(&self) -> Vec<u8> {
        let mut bytes = b"RTH4".to_vec();
        bytes.extend(self.params.iter().flat_map(|value| value.to_le_bytes()));
        bytes.extend(&self.pattern);
        bytes.extend(self.sources);
        bytes.extend(b"RFX1");
        for chain in &self.devices {
            bytes.push(chain.len() as u8);
            for device in chain {
                bytes.extend(device.kind.to_le_bytes());
                bytes.push(u8::from(device.bypassed));
                bytes.extend((device.values.len() as u32).to_le_bytes());
                bytes.extend(device.values.iter().flat_map(|value| value.to_le_bytes()));
            }
        }
        push_text(&mut bytes, &self.kit);
        bytes.extend(b"RMC1");
        bytes.extend((self.mappings.len() as u32).to_le_bytes());
        for map in &self.mappings {
            for value in [
                map.mac as u32,
                map.voice as u32,
                map.device as u32,
                map.parameter as u32,
                map.low.to_bits(),
                map.high.to_bits(),
                map.curve as u32,
            ] {
                bytes.extend(value.to_le_bytes());
            }
        }
        for name in &self.names {
            push_text(&mut bytes, name);
        }
        if self
            .devices
            .iter()
            .flatten()
            .any(|device| !device.state.is_empty())
        {
            bytes.extend(DEVICE_STATE_TAG);
            for device in self.devices.iter().flatten() {
                bytes.extend((device.state.len() as u32).to_le_bytes());
                bytes.extend(&device.state);
            }
        }
        bytes
    }
}

fn push_text(bytes: &mut Vec<u8>, text: &str) {
    bytes.extend((text.len() as u32).to_le_bytes());
    bytes.extend(text.as_bytes());
}

fn bounded(text: &str, bytes: usize) -> String {
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1_u64 << 63);

thread_local! {
    static RETURN_STRING: RefCell<CString> = RefCell::new(CString::default());
}

fn keep_text(text: &str) -> *const c_char {
    RETURN_STRING.with(|buffer| {
        let text = text.split('\0').next().unwrap_or_default();
        *buffer.borrow_mut() = CString::new(text).unwrap_or_default();
        buffer.borrow().as_ptr()
    })
}

fn inspect<T: Copy>(
    handle: *const NotaEngine,
    id: i32,
    fallback: T,
    read: impl FnOnce(&RhythmState) -> T,
) -> T {
    access(handle, fallback, fallback, |engine| {
        let Some(index) = engine.track_index(id) else {
            return fallback;
        };
        RhythmState::read(engine.document(), index, id)
            .as_ref()
            .map_or(fallback, read)
    })
}

fn read_device<T: Copy>(
    handle: *const NotaEngine,
    id: i32,
    voice: i32,
    offset: i32,
    fallback: T,
    read: impl FnOnce(&Device) -> T,
) -> T {
    inspect(handle, id, fallback, |state| {
        state
            .devices
            .get(voice as usize)
            .and_then(|chain| chain.get(offset as usize))
            .map_or(fallback, read)
    })
}

pub(crate) fn read_params(
    document: &ProjectDocument,
    track_index: usize,
    track_id: i32,
) -> Option<Vec<f32>> {
    Some(
        RhythmState::read(document, track_index, track_id)
            .ok()?
            .params,
    )
}

pub(crate) fn read_param(
    document: &ProjectDocument,
    track_index: usize,
    track_id: i32,
    parameter: usize,
) -> Option<f32> {
    read_params(document, track_index, track_id)?
        .get(parameter)
        .copied()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Receiver {
    Parameter(usize),
    Insert { id: u64, parameter: i32 },
}

// A gesture can change only the receivers. Store their actual values, since
// a manual edit may have moved them independently of the macro position.
#[derive(Clone, PartialEq)]
pub(crate) struct MacroSnapshot {
    position: f32,
    pub(crate) receivers: BTreeMap<Receiver, f32>,
}

impl MacroSnapshot {
    pub(crate) fn read(
        document: &ProjectDocument,
        track: usize,
        id: i32,
        parameter: usize,
    ) -> Option<Self> {
        if !(MACRO..BANK).contains(&parameter) {
            return None;
        }
        let state = RhythmState::read(document, track, id).ok()?;
        let mut receivers = BTreeMap::new();
        for mapping in &state.mappings {
            if mapping.mac != (parameter - MACRO) as i32 {
                continue;
            }
            if mapping.device < 0 {
                let index = mapping.parameter as usize;
                receivers.insert(
                    Receiver::Parameter(index),
                    *state.params[..MACRO].get(index)?,
                );
            } else {
                let effect = state
                    .devices
                    .get(mapping.voice as usize)?
                    .get(mapping.device as usize)?;
                receivers.insert(
                    Receiver::Insert {
                        id: effect.id,
                        parameter: mapping.parameter,
                    },
                    effect.parameter(mapping.parameter)?.1,
                );
            }
        }
        Some(Self {
            position: state.params[parameter],
            receivers,
        })
    }

    pub(crate) fn restore(
        self,
        document: &ProjectDocument,
        track: usize,
        id: i32,
        parameter: usize,
    ) -> Result<ProjectDocument, NotaResult> {
        let mut state = RhythmState::read(document, track, id)?;
        *state.params.get_mut(parameter).ok_or(INVALID)? = self.position;
        for (receiver, value) in self.receivers {
            match receiver {
                Receiver::Parameter(index) => state.params[index] = value,
                Receiver::Insert { id, parameter } => {
                    if let Some(effect) = state.devices.iter_mut().flatten().find(|fx| fx.id == id)
                    {
                        effect.set(parameter, value)?;
                    }
                }
            }
        }
        put_state(document, track, &state.encode(), |_| {})
    }
}

pub(crate) fn write_param(
    document: &ProjectDocument,
    track_index: usize,
    track_id: i32,
    parameter: usize,
    value: f32,
) -> Result<ProjectDocument, NotaResult> {
    if !value.is_finite() {
        return Err(INVALID);
    }
    let mut state = RhythmState::read(document, track_index, track_id)?;
    let value = value.clamp(0.0, 1.0);
    let previous = std::mem::replace(state.params.get_mut(parameter).ok_or(INVALID)?, value);
    let targets_changed = (MACRO..BANK).contains(&parameter)
        && state.apply_macro((parameter - MACRO) as i32, None)?;
    if previous == value && !targets_changed {
        return Ok(document.clone());
    }
    if parameter == BANK {
        state.pattern[0] = (value * 3.0).round() as u8;
    }
    put_state(document, track_index, &state.encode(), |_| {})
}

pub(crate) fn effect_preview(
    engine: &crate::state::Engine,
    track: i32,
    voice: i32,
    slot: i32,
) -> Option<(i32, Vec<f32>)> {
    let index = engine.track_index(track)?;
    let state = RhythmState::read(engine.document(), index, track).ok()?;
    let effect = state.devices.get(voice as usize)?.get(slot as usize)?;
    Some((effect.kind as i32, effect.values.clone()))
}

fn mutate<T: Copy>(
    handle: *mut NotaEngine,
    id: i32,
    checkpoint: bool,
    fallback: T,
    edit: impl FnOnce(&mut RhythmState, f64) -> Result<T, NotaResult>,
) -> T {
    access(handle, fallback, fallback, |engine| {
        let Some(index) = engine.track_index(id) else {
            return fallback;
        };
        edit_state(engine, index, id, checkpoint, edit).unwrap_or(fallback)
    })
}

fn edit_state<T>(
    engine: &mut crate::state::Engine,
    index: usize,
    id: i32,
    checkpoint: bool,
    edit: impl FnOnce(&mut RhythmState, f64) -> Result<T, NotaResult>,
) -> Result<T, NotaResult> {
    let rate = engine.sample_rate();
    engine.edit_document(checkpoint, |doc| {
        let mut state = RhythmState::read(doc, index, id)?;
        let value = edit(&mut state, rate)?;
        let ids = state
            .devices
            .each_ref()
            .map(|list| list.iter().map(|effect| effect.id).collect::<Vec<_>>());
        let doc = put_state(doc, index, &state.encode(), |instrument: &mut Value| {
            instrument["rhythmDeviceIds"] = json!(ids);
        })?;
        Ok((doc, value))
    })
}

pub(crate) fn pattern_action(
    engine: &mut crate::state::Engine,
    track: i32,
    track_index: usize,
    action: i32,
    index: i32,
    value: f32,
) {
    if action == 3 {
        if (0..4).contains(&index) {
            let _ = crate::plugin_host::device::set_parameter(
                engine,
                track,
                -1,
                BANK as i32,
                index as f32 / 3.0,
            );
        }
    } else {
        let _ = edit_state(engine, track_index, track, false, |state, _| {
            state.edit_pattern(action, index, value)
        });
    }
}

impl RhythmState {
    fn edit_pattern(&mut self, action: i32, index: i32, value: f32) -> Result<(), NotaResult> {
        const BANK_BYTES: usize = STEP_BYTES / 4;
        const VOICE_BYTES: usize = BANK_BYTES / VOICES;
        let bank = (self.params[BANK] * 3.0).round() as usize;
        let start = |b: usize| 4 + b * BANK_BYTES;
        let clear = |steps: &mut [u8]| {
            for step in steps.chunks_exact_mut(3) {
                step[0] = 0;
                step[2] = 0;
            }
        };
        match action {
            0..=2 if (0..(VOICES * 16) as i32).contains(&index) => {
                let step = &mut self.pattern[start(bank) + index as usize * 3..][..3];
                match action {
                    0 => {
                        step[0] = u8::from(step[0] == 0);
                        if step[0] != 0 && step[1] == 0 {
                            step[1] = 180;
                        }
                    }
                    1 => step[1] = (value.clamp(0.0, 1.0) * 255.0).round() as u8,
                    _ => step[2] = u8::from(step[2] == 0),
                }
            }
            4 => {
                let bank = if (0..4).contains(&index) {
                    index as usize
                } else {
                    bank
                };
                clear(&mut self.pattern[start(bank)..start(bank + 1)]);
            }
            5 if (0..VOICES as i32).contains(&index) => self.pattern[1] = index as u8,
            7 if (0..16).contains(&index) => {
                let src = index as usize / 4;
                let dst = index as usize % 4;
                self.pattern
                    .copy_within(start(src)..start(src + 1), start(dst));
            }
            9 if (0..VOICES as i32).contains(&index) => {
                let offset = start(bank) + index as usize * VOICE_BYTES;
                clear(&mut self.pattern[offset..offset + VOICE_BYTES]);
            }
            _ => return Err(INVALID),
        }
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_count(
    handle: *const NotaEngine,
    id: i32,
    voice: i32,
) -> i32 {
    inspect(handle, id, 0, |state| {
        state
            .devices
            .get(voice as usize)
            .map_or(0, |chain| chain.len() as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_id(
    handle: *const NotaEngine,
    id: i32,
    voice: i32,
    offset: i32,
) -> u64 {
    read_device(handle, id, voice, offset, 0, |device| device.id)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_add_voice_device(
    handle: *mut NotaEngine,
    id: i32,
    voice: i32,
    kind: i32,
) -> i32 {
    mutate(handle, id, true, -1, |state, rate| {
        let chain = state.devices.get_mut(voice as usize).ok_or(INVALID)?;
        if chain.len() >= CHAIN_LIMIT || kind < 0 {
            return Err(INVALID);
        }
        Effect::prepare(&json!({"builtinKind": kind}), rate, 128).map_err(|_| INVALID)?;
        let kind = kind as u32;
        let params = builtin_parameters(kind).ok_or(INVALID)?;
        let id = NEXT_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| INVALID)?;
        let index = chain.len() as i32;
        chain.push(Device {
            id,
            kind,
            bypassed: false,
            values: params.iter().map(|p| p.default).collect(),
            state: Vec::new(),
        });
        Ok(index)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_remove_voice_device(
    handle: *mut NotaEngine,
    id: i32,
    voice: i32,
    device: i32,
) -> i32 {
    mutate(handle, id, true, 0, |state, _| {
        let chain = state.devices.get_mut(voice as usize).ok_or(INVALID)?;
        if device < 0 || device as usize >= chain.len() {
            return Err(INVALID);
        }
        chain.remove(device as usize);
        state
            .mappings
            .retain(|mapping| mapping.voice != voice || mapping.device != device);
        for mapping in &mut state.mappings {
            if mapping.voice == voice && mapping.device > device {
                mapping.device -= 1;
            }
        }
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_move_voice_device(
    handle: *mut NotaEngine,
    id: i32,
    voice: i32,
    from: i32,
    to: i32,
) -> i32 {
    mutate(handle, id, true, 0, |state, _| {
        let chain = state.devices.get_mut(voice as usize).ok_or(INVALID)?;
        if from < 0 || from as usize >= chain.len() {
            return Err(INVALID);
        }
        let to = to.clamp(0, chain.len() as i32 - 1);
        if from != to {
            let effect = chain.remove(from as usize);
            chain.insert(to as usize, effect);
            for mapping in &mut state.mappings {
                if mapping.voice != voice || mapping.device < 0 {
                    continue;
                }
                mapping.device = match mapping.device {
                    d if d == from => to,
                    d if from < d && d <= to => d - 1,
                    d if to <= d && d < from => d + 1,
                    d => d,
                };
            }
        }
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_name(
    handle: *const NotaEngine,
    id: i32,
    voice: i32,
    device: i32,
) -> *const c_char {
    let fallback = keep_text("");
    read_device(handle, id, voice, device, fallback, |device| {
        keep_text(NAMES.get(device.kind as usize).copied().unwrap_or_default())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_builtin_kind(
    handle: *const NotaEngine,
    id: i32,
    voice: i32,
    device: i32,
) -> i32 {
    read_device(handle, id, voice, device, -1, |device| device.kind as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_param_count(
    handle: *const NotaEngine,
    id: i32,
    voice: i32,
    device: i32,
) -> i32 {
    read_device(handle, id, voice, device, 0, |device| {
        device.metadata().len() as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_param_name(
    handle: *const NotaEngine,
    id: i32,
    voice: i32,
    device: i32,
    param: i32,
) -> *const c_char {
    let fallback = keep_text("");
    read_device(handle, id, voice, device, fallback, |device| {
        keep_text(
            device
                .parameter(param)
                .map_or("", |(metadata, _)| metadata.name),
        )
    })
}

macro_rules! query_param {
    ($function:ident, $default:expr, $read:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $function(
            handle: *const NotaEngine,
            id: i32,
            voice: i32,
            device: i32,
            param: i32,
        ) -> f32 {
            read_device(handle, id, voice, device, $default, |device| {
                device.parameter(param).map_or($default, $read)
            })
        }
    };
}
query_param!(nota_rhythm_voice_device_param_min, 0.0, |(metadata, _)| {
    metadata.minimum
});
query_param!(nota_rhythm_voice_device_param_max, 1.0, |(metadata, _)| {
    metadata.maximum
});
query_param!(nota_rhythm_voice_device_param_get, 0.0, |(_, value)| value);

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_param_set(
    handle: *mut NotaEngine,
    id: i32,
    voice: i32,
    device: i32,
    param: i32,
    value: f32,
) {
    if !value.is_finite() {
        return;
    }
    mutate(handle, id, false, (), |state, rate| {
        let effect = state
            .devices
            .get_mut(voice as usize)
            .and_then(|chain| chain.get_mut(device as usize))
            .ok_or(INVALID)?;
        effect.set(param, value)?;
        if !effect.bypassed {
            effect.prepare(&effect.state, rate)?;
        }
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_bypassed(
    handle: *const NotaEngine,
    id: i32,
    voice: i32,
    device: i32,
) -> i32 {
    read_device(handle, id, voice, device, 0, |device| {
        i32::from(device.bypassed)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_set_voice_device_bypassed(
    handle: *mut NotaEngine,
    id: i32,
    voice: i32,
    device: i32,
    bypassed: i32,
) {
    mutate(handle, id, false, (), |state, rate| {
        let effect = state
            .devices
            .get_mut(voice as usize)
            .and_then(|chain| chain.get_mut(device as usize))
            .ok_or(INVALID)?;
        if bypassed == 0 {
            effect.prepare(&effect.state, rate)?;
        }
        effect.bypassed = bypassed != 0;
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_kit_name(handle: *const NotaEngine, id: i32) -> *const c_char {
    inspect(handle, id, keep_text(""), |state| keep_text(&state.kit))
}

/// # Safety
/// A non-null name must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_set_kit_name(
    handle: *mut NotaEngine,
    id: i32,
    name: *const c_char,
) {
    mutate(handle, id, false, (), |state, _| {
        state.kit = bounded(unsafe { text(name) }?, 64);
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_macro_name(
    handle: *const NotaEngine,
    id: i32,
    index: i32,
) -> *const c_char {
    let fallback = keep_text("");
    inspect(handle, id, fallback, |state| {
        let Some(name) = state.names.get(index as usize) else {
            return fallback;
        };
        if name.is_empty() {
            keep_text(&format!("Macro {}", index + 1))
        } else {
            keep_text(name)
        }
    })
}

/// # Safety
/// A non-null name must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_set_macro_name(
    handle: *mut NotaEngine,
    id: i32,
    index: i32,
    name: *const c_char,
) {
    mutate(handle, id, false, (), |state, _| {
        *state.names.get_mut(index as usize).ok_or(INVALID)? = bounded(unsafe { text(name) }?, 32);
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_macro_mapping_count(handle: *const NotaEngine, id: i32) -> i32 {
    inspect(handle, id, 0, |state| state.mappings.len() as i32)
}

/// # Safety
/// Each non-null output must be aligned and writable for one value. Outputs must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_macro_mapping_info(
    handle: *const NotaEngine,
    id: i32,
    index: i32,
    mac: *mut i32,
    voice: *mut i32,
    device: *mut i32,
    parameter: *mut i32,
    low: *mut f32,
    high: *mut f32,
    curve: *mut i32,
) -> i32 {
    inspect(handle, id, 0, |state| {
        let Some(map) = state.mappings.get(index as usize) else {
            return 0;
        };
        for (output, value) in [
            (mac, map.mac),
            (voice, map.voice),
            (device, map.device),
            (parameter, map.parameter),
            (curve, map.curve),
        ] {
            if !output.is_null() && output.is_aligned() {
                unsafe { ptr::write(output, value) };
            }
        }
        for (output, value) in [(low, map.low), (high, map.high)] {
            if !output.is_null() && output.is_aligned() {
                unsafe { ptr::write(output, value) };
            }
        }
        1
    })
}

impl RhythmState {
    fn apply_macro(&mut self, mac: i32, validate_at: Option<f64>) -> Result<bool, NotaResult> {
        let value = self.params[MACRO + mac as usize];
        let mut changed = false;
        // The last mapping wins. Earlier writes to the same destination must
        // not turn an unchanged gesture into a new state.
        let mut seen = BTreeSet::new();
        for mapping in self
            .mappings
            .iter()
            .rev()
            .filter(|mapping| mapping.mac == mac)
        {
            let slot = (mapping.device >= 0).then_some((mapping.voice, mapping.device));
            if !seen.insert((slot, mapping.parameter)) {
                continue;
            }
            let curve = match mapping.curve {
                1 => value * value,
                2 => value.sqrt(),
                3 => value * value * (3.0 - 2.0 * value),
                _ => value,
            };
            let target = mapping.low + curve * (mapping.high - mapping.low);
            if !target.is_finite() {
                return Err(INVALID);
            }
            if mapping.device < 0 {
                let parameter = self.params[..MACRO]
                    .get_mut(mapping.parameter as usize)
                    .ok_or(INVALID)?;
                let target = target.clamp(0.0, 1.0);
                changed |= *parameter != target;
                *parameter = target;
            } else {
                let effect = self
                    .devices
                    .get_mut(mapping.voice as usize)
                    .and_then(|chain| chain.get_mut(mapping.device as usize))
                    .ok_or(INVALID)?;
                let (info, current) = effect.parameter(mapping.parameter).ok_or(INVALID)?;
                if info.flags & ParameterInfo::CONFIG != 0 {
                    return Err(INVALID);
                }
                if target.clamp(info.minimum, info.maximum) == current {
                    continue;
                }
                effect.set(mapping.parameter, target)?;
                changed = true;
                if !effect.bypassed
                    && let Some(rate) = validate_at
                {
                    effect.prepare(&effect.state, rate).map_err(|_| INVALID)?;
                }
            }
        }
        Ok(changed)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_add_macro_mapping(
    handle: *mut NotaEngine,
    id: i32,
    mac: i32,
    voice: i32,
    device: i32,
    parameter: i32,
    low: f32,
    high: f32,
) -> i32 {
    mutate(handle, id, true, -1, |state, rate| {
        if !(0..8).contains(&mac)
            || !low.is_finite()
            || !high.is_finite()
            || state.mappings.len() >= 4096
        {
            return Err(INVALID);
        }
        let voice = if device < 0 {
            if !(0..MACRO as i32).contains(&parameter) {
                return Err(INVALID);
            }
            match parameter {
                0..56 => parameter / 7,
                60..84 => (parameter - 60) / 3,
                _ => -1,
            }
        } else {
            let metadata = state
                .devices
                .get(voice as usize)
                .and_then(|chain| chain.get(device as usize))
                .and_then(|effect| effect.parameter(parameter))
                .ok_or(INVALID)?
                .0;
            if metadata.flags & ParameterInfo::CONFIG != 0 {
                return Err(INVALID);
            }
            voice
        };
        let index = state.mappings.len() as i32;
        state.mappings.push(Mapping {
            mac,
            voice,
            device,
            parameter,
            low,
            high,
            curve: 0,
        });
        state.apply_macro(mac, Some(rate))?;
        Ok(index)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_remove_macro_mapping(
    handle: *mut NotaEngine,
    id: i32,
    index: i32,
) -> i32 {
    mutate(handle, id, true, 0, |state, _| {
        if index < 0 || index as usize >= state.mappings.len() {
            return Err(INVALID);
        }
        state.mappings.remove(index as usize);
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_set_macro_mapping_range(
    handle: *mut NotaEngine,
    id: i32,
    index: i32,
    low: f32,
    high: f32,
) -> i32 {
    mutate(handle, id, false, 0, |state, rate| {
        if !low.is_finite() || !high.is_finite() {
            return Err(INVALID);
        }
        let mapping = state.mappings.get_mut(index as usize).ok_or(INVALID)?;
        mapping.low = low;
        mapping.high = high;
        let mac = mapping.mac;
        if !(0..8).contains(&mac) {
            return Err(INVALID);
        }
        state.apply_macro(mac, Some(rate))?;
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_set_macro_mapping_curve(
    handle: *mut NotaEngine,
    id: i32,
    index: i32,
    curve: i32,
) -> i32 {
    mutate(handle, id, false, 0, |state, rate| {
        let mapping = state.mappings.get_mut(index as usize).ok_or(INVALID)?;
        mapping.curve = curve.clamp(0, 3);
        let mac = mapping.mac;
        if !(0..8).contains(&mac) {
            return Err(INVALID);
        }
        state.apply_macro(mac, Some(rate))?;
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_clear_macros(handle: *mut NotaEngine, id: i32) {
    mutate(handle, id, true, (), |state, _| {
        state.mappings.clear();
        state.names.fill(String::new());
        Ok(())
    });
}

/// # Safety
/// An output with positive capacity must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_voice_device_get_state(
    handle: *const NotaEngine,
    track: i32,
    voice: i32,
    device: i32,
    output: *mut u8,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(index) = engine.track_index(track) else {
            return 0;
        };
        let Ok(state) = RhythmState::read(engine.document(), index, track) else {
            return 0;
        };
        let Some(device) = state
            .devices
            .get(voice as usize)
            .and_then(|chain| chain.get(device as usize))
        else {
            return 0;
        };
        let bytes = device.save_state(engine.sample_rate());
        unsafe { copy_output(&bytes, output, capacity.max(0) as usize) };
        bytes.len() as i32
    })
}

/// # Safety
/// A positive size requires data to be readable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_voice_device_set_state(
    handle: *mut NotaEngine,
    track: i32,
    voice: i32,
    device: i32,
    data: *const u8,
    size: i32,
) -> NotaResult {
    if handle.is_null()
        || size < 0
        || size as usize > MAX_DEVICE_STATE
        || (size > 0 && data.is_null())
    {
        return INVALID;
    }
    let bytes = if size == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data, size as usize) }
    };
    mutate(handle, track, false, NotaResult::Unknown, |state, rate| {
        let effect = state
            .devices
            .get_mut(voice as usize)
            .and_then(|chain| chain.get_mut(device as usize))
            .ok_or(INVALID)?;
        if !bytes.is_empty() || matches!(effect.kind, 0 | 13) {
            effect.prepare(bytes, rate)?;
            effect.state = bytes.to_vec();
        }
        Ok(NotaResult::Ok)
    })
}

const CHAMBER_IRS: [(&str, &str, f32); 16] = [
    ("Concert Hall · Wide", "HALL", 2.6),
    ("Stone Vault", "HALL", 4.4),
    ("Cathedral", "HALL", 7.5),
    ("Scoring Stage", "HALL", 2.3),
    ("Wood Chamber", "ROOM", 1.6),
    ("Live Room", "ROOM", 1.0),
    ("Drum Room", "ROOM", 0.8),
    ("Tiled Bathroom", "ROOM", 1.3),
    ("Vocal Plate", "PLATE", 2.8),
    ("Bright Plate", "PLATE", 2.0),
    ("Spring Tank", "SPRING", 2.6),
    ("Car Park", "SPACE", 3.6),
    ("Stairwell", "SPACE", 3.2),
    ("Forest Clearing", "OUTDOOR", 2.0),
    ("Gated Room", "FX", 0.7),
    ("Metal Tank", "FX", 3.4),
];

struct ChamberIr<'a> {
    name: &'a str,
    channels: usize,
    frames: usize,
    pcm: &'a [u8],
}

impl<'a> ChamberIr<'a> {
    fn read(bytes: &'a [u8]) -> Result<Self, NotaResult> {
        let mut input = Reader(bytes);
        if input.bytes(4)? != b"CHMB" || input.word()? != 1 || input.word()? != 1 {
            return Err(INVALID);
        }
        let name = input.word()? as usize;
        let name = std::str::from_utf8(input.bytes(name)?).map_err(|_| INVALID)?;
        let rate = f32::from_bits(input.word()?);
        let channels = input.word()? as usize;
        let frames = input.word()? as usize;
        if !rate.is_finite()
            || rate <= 0.0
            || !(1..=4).contains(&channels)
            || frames == 0
            || frames.checked_mul(channels).and_then(|n| n.checked_mul(4)) != Some(input.0.len())
        {
            return Err(INVALID);
        }
        Ok(Self {
            name,
            channels,
            frames,
            pcm: input.0,
        })
    }
}

pub(crate) fn source_chamber_ir(path: &Path) -> Result<Vec<u8>, NotaResult> {
    let file = std::fs::File::open(path).map_err(|_| INVALID)?;
    if file.metadata().map_err(|_| INVALID)?.len() > MAX_DEVICE_STATE as u64 {
        return Err(INVALID);
    }
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or(INVALID)?;
    // Match the largest decoded frame count of the previously accepted PCM16 mono WAVs.
    let input = ndms_import::decode_chamber_ir(file, MAX_DEVICE_STATE / 2, || false)
        .map_err(|_| INVALID)?;
    if input.metadata.format == ndms_import::InputFormat::Aiff {
        return Err(INVALID);
    }
    let audio = input.audio;
    let bytes = if let Some(right) = input.right_input {
        let frames = audio
            .frames
            .iter()
            .zip(&right.frames)
            .map(|(&[ll, lr], &[rl, rr])| [ll, lr, rl, rr])
            .collect::<Vec<_>>();
        ndms_effects::encode_chamber_ir(name, &frames, audio.sample_rate, 4)
    } else {
        ndms_effects::encode_chamber_ir(
            name,
            &audio.frames,
            audio.sample_rate,
            input.metadata.channels,
        )
    }
    .map_err(|_| INVALID)?;
    (bytes.len() <= MAX_DEVICE_STATE)
        .then_some(bytes)
        .ok_or(INVALID)
}

/// # Safety
/// A non-null path must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_voice_device_load_file(
    handle: *mut NotaEngine,
    track: i32,
    voice: i32,
    device: i32,
    path: *const c_char,
) -> NotaResult {
    if path.is_null() || handle.is_null() {
        return INVALID;
    }
    let Ok(path) = (unsafe { text(path) }) else {
        return INVALID;
    };
    mutate(handle, track, false, NotaResult::Unknown, |state, rate| {
        let effect = state
            .devices
            .get_mut(voice as usize)
            .and_then(|chain| chain.get_mut(device as usize))
            .filter(|effect| effect.kind == 20)
            .ok_or(INVALID)?;
        let bytes = source_chamber_ir(Path::new(path))?;
        effect.set(6, 1.0)?;
        effect.prepare(&bytes, rate)?;
        effect.state = bytes;
        Ok(NotaResult::Ok)
    })
}

/// # Safety
/// An output with positive capacity must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_voice_device_text(
    handle: *const NotaEngine,
    track: i32,
    voice: i32,
    device: i32,
    id: i32,
    output: *mut c_char,
    capacity: i32,
) -> i32 {
    if handle.is_null() {
        return 0;
    }
    if capacity > 0 && !output.is_null() {
        unsafe { output.write(0) };
    }
    read_device(handle, track, voice, device, 0, |effect| {
        if effect.kind != 20 {
            return 0;
        }
        let choice = effect
            .parameter(6)
            .map_or(0, |(_, value)| (16.0 * value).round() as usize);
        let ir = ChamberIr::read(&effect.state).ok();
        let list;
        let label = match id {
            0 => CHAMBER_IRS.get(choice).map_or_else(
                || ir.as_ref().map_or("User IR — none loaded", |ir| ir.name),
                |record| record.0,
            ),
            1 => CHAMBER_IRS.get(choice).map_or("USER", |record| record.1),
            2 => ir.as_ref().map_or("", |ir| ir.name),
            10 => {
                use std::fmt::Write;
                let mut catalog = String::new();
                for (name, category, seconds) in CHAMBER_IRS {
                    let _ = writeln!(catalog, "{name}\t{category}\t{seconds:.1}");
                }
                list = catalog;
                &list
            }
            _ => "",
        };
        if !output.is_null() && capacity > 0 {
            let copied =
                unsafe { copy_output(label.as_bytes(), output.cast(), capacity as usize - 1) };
            unsafe { output.add(copied).write(0) };
        }
        label.len() as i32
    })
}

struct StrataLayers<'a> {
    frames: usize,
    count: usize,
    pcm: &'a [u8],
}

impl<'a> StrataLayers<'a> {
    fn read(bytes: &'a [u8]) -> Result<Self, NotaResult> {
        let mut input = Reader(bytes);
        if input.word()? != 1 {
            return Err(INVALID);
        }
        input.word()?;
        let frames = input.word()? as usize;
        input.word()?;
        let count = input.word()? as usize;
        if count > 8 {
            return Err(INVALID);
        }
        input.bytes(count * 12)?;
        if count.checked_mul(frames).and_then(|n| n.checked_mul(8)) != Some(input.0.len()) {
            return Err(INVALID);
        }
        Ok(Self {
            frames,
            count,
            pcm: input.0,
        })
    }
}

fn write_peaks(
    count: usize,
    frames: usize,
    sample: impl Fn(usize) -> f32,
    scale: f32,
    mut write: impl FnMut(usize, f32),
) {
    for bin in 0..count {
        let start = (frames as u64 * bin as u64 / count as u64) as usize;
        let end = (frames as u64 * (bin + 1) as u64 / count as u64) as usize;
        let peak = (start..end.max(start + 1)).map(&sample).fold(0.0, f32::max);
        write(bin, peak * scale);
    }
}

fn pcm_float(pcm: &[u8], index: usize) -> f32 {
    f32::from_le_bytes(pcm[index * 4..][..4].try_into().unwrap())
}

/// # Safety
/// An aligned output with positive capacity must be writable for that many floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_voice_device_layer_wave(
    handle: *const NotaEngine,
    track: i32,
    voice: i32,
    device: i32,
    layer: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if capacity <= 0 || output.is_null() || !output.is_aligned() {
        return 0;
    }
    read_device(handle, track, voice, device, 0, |effect| {
        match effect.kind {
            20 if matches!(layer, 0 | 1)
                && effect
                    .parameter(6)
                    .is_some_and(|(_, value)| value * 16.0 >= 15.5) =>
            {
                let Ok(ir) = ChamberIr::read(&effect.state) else {
                    return 0;
                };
                let channel = if layer == 0 || ir.channels == 1 {
                    0
                } else if ir.channels == 4 {
                    3
                } else {
                    1
                };
                let sample = |frame| pcm_float(ir.pcm, frame * ir.channels + channel).abs();
                let peak = (0..ir.frames).map(sample).fold(1e-9, f32::max);
                write_peaks(
                    capacity as usize,
                    ir.frames,
                    sample,
                    peak.recip(),
                    |index, peak| unsafe { output.add(index).write(peak) },
                );
            }
            15 => {
                let Ok(strata) = StrataLayers::read(&effect.state) else {
                    return 0;
                };
                let index = layer as usize;
                if index >= strata.count || strata.frames == 0 {
                    return 0;
                }
                let pcm = &strata.pcm[index * strata.frames * 8..];
                let sample =
                    |frame| pcm_float(pcm, frame * 2).abs() + pcm_float(pcm, frame * 2 + 1).abs();
                write_peaks(
                    capacity as usize,
                    strata.frames,
                    sample,
                    0.5,
                    |index, peak| unsafe { output.add(index).write(peak) },
                );
            }
            _ => return 0,
        }
        capacity
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_action(
    handle: *mut NotaEngine,
    track: i32,
    voice: i32,
    device: i32,
    id: i32,
    index: i32,
    value: f32,
) {
    if !matches!(id, 6 | 7) || !value.is_finite() {
        return;
    }
    mutate(handle, track, false, (), |state, _| {
        let effect = state
            .devices
            .get_mut(voice as usize)
            .and_then(|chain| chain.get_mut(device as usize))
            .filter(|effect| effect.kind == 15)
            .ok_or(INVALID)?;
        let layers = StrataLayers::read(&effect.state)?;
        let index = index as usize;
        if index >= layers.count {
            return Err(INVALID);
        }
        let offset = 20 + index * 12;
        if id == 6 {
            effect.state[offset + 4..offset + 8]
                .copy_from_slice(&u32::from(value > 0.5).to_le_bytes());
        } else {
            effect.state[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rhythm_voice_device_gain_reduction(
    handle: *const NotaEngine,
    track: i32,
    voice: i32,
    device: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        engine
            .rhythm_effect_observer(track, voice, device)
            .map_or(0.0, ndms_effects::EffectObserver::gain_reduction_db)
    })
}

/// # Safety
/// An aligned output with positive capacity must be writable for that many floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rhythm_voice_device_scope(
    handle: *const NotaEngine,
    track: i32,
    voice: i32,
    device: i32,
    output: *mut f32,
    capacity: i32,
) -> i32 {
    if capacity <= 0 || output.is_null() || !output.is_aligned() {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(observer) = engine.rhythm_effect_observer(track, voice, device) else {
            return 0;
        };
        let mut samples = [0.0; EFFECT_SCOPE_CAPACITY];
        let capacity = (capacity as usize).min(samples.len());
        let count = observer.read_scope(&mut samples[..capacity]);
        unsafe { copy_output(&samples[..count], output, count) as i32 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        nota_engine_create, nota_engine_destroy, nota_engine_render_offline_at,
        plugin_host::device::{nota_plugin_param_get, nota_plugin_param_set},
        track_instrument::nota_engine_add_rhythm_track,
    };

    struct Engine(*mut NotaEngine);
    impl Drop for Engine {
        fn drop(&mut self) {
            nota_engine_destroy(self.0);
        }
    }

    #[test]
    fn rhythm_macro_recall_updates_pad_and_insert_without_replacing_an_identical_state() {
        let handle = Engine(nota_engine_create());
        let e = handle.0;
        let t = nota_engine_add_rhythm_track(e);
        let set = |index, value| {
            assert_eq!(
                nota_plugin_param_set(e, t, -1, index, value),
                NotaResult::Ok
            )
        };
        let get = |index| nota_plugin_param_get(e, t, -1, index);
        let document = || {
            let mut doc = None;
            access(e, (), (), |engine| doc = Some(engine.document().clone()));
            doc.unwrap()
        };
        let empty = document();
        set(85, 0.);
        assert!(ptr::eq(empty.manifest(), document().manifest()));
        assert_eq!(nota_rhythm_add_voice_device(e, t, 0, 4), 0);
        let id = nota_rhythm_voice_device_id(e, t, 0, 0);
        assert_eq!(nota_rhythm_add_macro_mapping(e, t, 0, 0, -1, 5, 1., 0.), 0);
        assert_eq!(nota_rhythm_add_macro_mapping(e, t, 0, 0, -1, 5, 0., 1.), 1);
        assert_eq!(nota_rhythm_add_macro_mapping(e, t, 0, 0, 0, 0, 0., -12.), 2);
        assert_eq!(nota_rhythm_set_macro_mapping_curve(e, t, 2, 1), 1);
        let gain = || nota_rhythm_voice_device_param_get(e, t, 0, 0, 0);
        set(85, 0.75);
        assert_eq!((get(85), get(5), gain()), (0.75, 0.75, -6.75));
        set(5, 0.25);
        set(85, 0.75);
        assert_eq!(get(5), 0.75);
        nota_rhythm_voice_device_param_set(e, t, 0, 0, 0, -3.);
        assert_eq!(gain(), -3.);
        set(85, 0.75);
        assert_eq!(gain(), -6.75);
        let saved = document();
        set(85, 0.75);
        assert_eq!(nota_plugin_param_set(e, t, -1, 85, f32::NAN), INVALID);
        assert!(ptr::eq(saved.manifest(), document().manifest()));
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("macro.nota");
        ndms_storage::save_as(&saved, &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let kit = RhythmState::read(&reopened, 0, t).unwrap();
        assert_eq!((kit.params[85], kit.params[5]), (0.75, 0.75));
        assert_eq!(kit.devices[0][0].id, id);
        assert_eq!(kit.devices[0][0].values[0], -6.75);
        assert_eq!(kit.mappings.len(), 3);
    }

    #[test]
    fn rhythm_macro_gesture_restores_manual_targets_even_if_only_the_targets_moved() {
        use crate::{
            automation::write::{
                nota_track_begin_automation_write, nota_track_end_automation_write,
            },
            history::{
                nota_engine_can_redo, nota_engine_can_undo, nota_engine_clear_undo_history,
                nota_engine_redo, nota_engine_undo, nota_engine_undo_group_begin,
                nota_engine_undo_group_end,
            },
        };

        let handle = Engine(nota_engine_create());
        let e = handle.0;
        let t = nota_engine_add_rhythm_track(e);
        let set = |index, value| {
            assert_eq!(
                nota_plugin_param_set(e, t, -1, index, value),
                NotaResult::Ok
            )
        };
        let gesture = |index: usize, value| {
            let id = [c"macro1", c"macro2"][index].as_ptr();
            unsafe { nota_track_begin_automation_write(e, t, 3, -1, -1, id, 0) };
            set(85 + index as i32, value);
            unsafe { nota_track_end_automation_write(e, t, 3, -1, -1, id) };
        };
        let values = || {
            (
                nota_plugin_param_get(e, t, -1, 85),
                nota_plugin_param_get(e, t, -1, 5),
                nota_rhythm_voice_device_param_get(e, t, 0, 0, 0),
            )
        };
        assert_eq!(nota_rhythm_add_voice_device(e, t, 0, 4), 0);
        assert_eq!(nota_rhythm_add_macro_mapping(e, t, 0, 0, -1, 5, 0., 1.), 0);
        assert_eq!(nota_rhythm_add_macro_mapping(e, t, 0, 0, 0, 0, 0., -12.), 1);
        set(85, 0.75);
        for value in [0.75, 0.5] {
            set(5, 0.25);
            nota_rhythm_voice_device_param_set(e, t, 0, 0, 0, -3.);
            nota_engine_clear_undo_history(e);
            gesture(0, value);
            let recalled = (value, value, -12. * value);
            assert_eq!(values(), recalled);
            assert_eq!(nota_engine_can_undo(e), 1);
            gesture(0, value);
            set(6, 0.625);
            assert_eq!(nota_engine_undo(e), NotaResult::Ok);
            assert_eq!(values(), (0.75, 0.25, -3.));
            assert_eq!(nota_plugin_param_get(e, t, -1, 6), 0.625);
            assert_eq!(nota_engine_can_undo(e), 0);
            assert_eq!(nota_engine_can_redo(e), 1);
            assert_eq!(nota_engine_redo(e), NotaResult::Ok);
            assert_eq!(values(), recalled);
        }
        assert_eq!(nota_rhythm_add_macro_mapping(e, t, 1, 0, -1, 5, 0., 1.), 2);
        assert_eq!(nota_rhythm_add_macro_mapping(e, t, 1, 0, 0, 0, 0., -12.), 3);
        set(5, 0.25);
        let manual = values();
        nota_engine_undo_group_begin(e);
        gesture(0, 0.625);
        gesture(1, 0.75);
        nota_engine_undo_group_end(e);
        assert_eq!(values(), (0.625, 0.75, -9.));
        assert_eq!(nota_engine_undo(e), NotaResult::Ok);
        assert_eq!(values(), manual);
        assert_eq!(nota_engine_redo(e), NotaResult::Ok);
        assert_eq!(values(), (0.625, 0.75, -9.));
    }

    #[test]
    fn rhythm_macro_recall_changes_a_sounding_kick_without_restarting_it() {
        fn hit(mute: bool) -> [f32; 512] {
            let handle = Engine(nota_engine_create());
            let e = handle.0;
            let t = nota_engine_add_rhythm_track(e);
            assert_eq!(nota_rhythm_add_macro_mapping(e, t, 0, 0, -1, 5, 0., 1.), 0);
            let set = |index, value| {
                assert_eq!(
                    nota_plugin_param_set(e, t, -1, index, value),
                    NotaResult::Ok
                )
            };
            let block = || {
                let mut data = [0.; 512];
                assert_eq!(
                    unsafe { nota_engine_render_offline_at(e, data.as_mut_ptr(), 256, 48000.) },
                    NotaResult::Ok
                );
                data
            };
            set(85, 1.);
            assert_eq!(
                crate::live_midi::nota_track_note_on(e, t, 36, 0.8),
                NotaResult::Ok
            );
            assert!(block().iter().any(|v| v.abs() > 0.001));
            if mute {
                set(5, 0.);
            }
            let middle = block();
            assert_eq!(middle.iter().all(|v| *v == 0.), mute);
            set(85, 1.);
            block()
        }
        let reference = hit(false);
        assert!(reference.iter().any(|v| v.abs() > 0.001));
        assert_eq!(hit(true), reference);
    }

    #[test]
    fn rhythm_color_updates_latency_during_playback_and_restores_from_state() {
        use crate::{
            devices::nota_track_set_builtin_instrument,
            nota_transport_is_playing, nota_transport_play,
            track_instrument::{
                nota_engine_add_empty_instrument_track, nota_track_instrument_set_state_undoable,
            },
        };

        let engine = Engine(nota_engine_create());
        let track = nota_engine_add_empty_instrument_track(engine.0);
        assert_eq!(
            nota_track_set_builtin_instrument(engine.0, track, 12),
            NotaResult::Ok
        );
        let color = nota_rhythm_add_voice_device(engine.0, track, 0, 27);
        assert_eq!(
            color, 0,
            "Color has nonzero latency at its default settings"
        );
        assert_eq!(nota_transport_play(engine.0), NotaResult::Ok);
        let mut block = [0.0; 512];
        assert_eq!(
            unsafe { nota_engine_render_offline_at(engine.0, block.as_mut_ptr(), 256, 48000.0) },
            NotaResult::Ok
        );

        let read = |engine, track, capacity| {
            let mut header = [-1.0; 2];
            let count = unsafe {
                nota_rhythm_voice_device_scope(
                    engine,
                    track,
                    0,
                    color,
                    header.as_mut_ptr(),
                    capacity,
                )
            };
            (count, header)
        };
        assert_eq!(read(engine.0, track, 1), (0, [-1.0; 2]));
        assert_eq!(read(engine.0, track, 2), (2, [48000.0, 1024.0]));
        for parameter in [28, 22, 31] {
            nota_rhythm_voice_device_param_set(engine.0, track, 0, color, parameter, 1.0);
            assert_eq!(
                nota_rhythm_voice_device_param_get(engine.0, track, 0, color, parameter),
                1.0
            );
        }
        assert_eq!(nota_transport_is_playing(engine.0), 1);
        assert_eq!(read(engine.0, track, 2), (2, [48000.0, 6144.0]));
        nota_rhythm_set_voice_device_bypassed(engine.0, track, 0, color, 1);
        assert_eq!(
            nota_rhythm_voice_device_bypassed(engine.0, track, 0, color),
            1
        );
        assert_eq!(read(engine.0, track, 2), (2, [48000.0, 6144.0]));
        nota_rhythm_set_voice_device_bypassed(engine.0, track, 0, color, 0);
        assert_eq!(
            nota_rhythm_voice_device_bypassed(engine.0, track, 0, color),
            0
        );

        let mut bytes = Vec::new();
        access(engine.0, (), (), |engine| {
            let document = engine.document();
            let instrument =
                instrument_at(document, engine.track_index(track).unwrap(), 12).unwrap();
            bytes = state(document, instrument).unwrap();
        });
        let restored = Engine(nota_engine_create());
        let target = nota_engine_add_empty_instrument_track(restored.0);
        assert_eq!(
            nota_track_set_builtin_instrument(restored.0, target, 12),
            NotaResult::Ok
        );
        assert_eq!(
            unsafe {
                nota_track_instrument_set_state_undoable(
                    restored.0,
                    target,
                    bytes.as_ptr(),
                    bytes.len() as i32,
                )
            },
            1
        );
        assert_eq!(
            unsafe { nota_engine_render_offline_at(restored.0, block.as_mut_ptr(), 256, 48000.0) },
            NotaResult::Ok
        );
        assert_eq!(read(restored.0, target, 2), (2, [48000.0, 6144.0]));
    }

    #[test]
    fn rhythm_actions_copy_and_clear_only_the_requested_cells() {
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = json!([{"type": 1, "instrument":{"kind":12}}]);
        let mut state = RhythmState::read(&doc.with_manifest(manifest).unwrap(), 0, 7).unwrap();
        state.params[BANK] = 1.0 / 3.0;
        state.edit_pattern(0, 127, 0.0).unwrap();
        state.edit_pattern(2, 127, 0.0).unwrap();
        state.edit_pattern(7, 6, 0.0).unwrap();
        state.edit_pattern(1, 127, 0.5).unwrap();
        state.edit_pattern(9, 7, 0.0).unwrap();
        let last = |bank: usize| 4 + (bank + 1) * STEP_BYTES / 4 - 3;
        assert_eq!(&state.pattern[last(1)..][..3], &[0, 128, 0]);
        assert_eq!(&state.pattern[last(2)..][..3], &[1, 180, 1]);
        assert!(state.edit_pattern(0, 128, 0.0).is_err());
        assert!(state.edit_pattern(7, -1, 0.0).is_err());
    }

    #[test]
    fn bank_edits_preserve_patterns_and_voice_effect_state() {
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = json!([{"type": 0, "instrument": {"kind": 12}}]);
        let doc = doc.with_manifest(manifest).unwrap();
        let mut original = RhythmState::read(&doc, 0, 7).unwrap();
        let pcm = [0.5f32, -0.25];
        let effect_blob: Vec<_> = [1_u32, 48000, 1, 1, 1, 0, 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .chain(pcm.into_iter().flat_map(f32::to_le_bytes))
            .collect();
        original.devices[2].push(Device {
            id: 91,
            kind: 15,
            bypassed: false,
            values: Vec::new(),
            state: effect_blob.clone(),
        });
        original.kit = "Kit 木".to_owned();
        let doc = put_state(&doc, 0, &original.encode(), |instrument| {
            instrument["rhythmDeviceIds"] = json!([[], [], [91]]);
        })
        .unwrap();

        assert_eq!(read_param(&doc, 0, 7, BANK), Some(0.0));
        assert!(write_param(&doc, 0, 7, BANK, f32::NAN).is_err());
        assert!(write_param(&doc, 0, 7, COUNT, 0.5).is_err());

        let edited = write_param(&doc, 0, 7, BANK, 2.0 / 3.0).unwrap();
        assert_eq!(read_param(&edited, 0, 7, BANK), Some(2.0 / 3.0));
        let updated = RhythmState::read(&edited, 0, 7).unwrap();
        assert_eq!(updated.pattern[0], 2);
        assert_eq!(updated.pattern[1..], original.pattern[1..]);
        assert_eq!(updated.kit, original.kit);
        assert_eq!(updated.devices[2][0].state, effect_blob);
        assert_eq!(updated.devices[2][0].id, 91);
        assert_eq!(read_param(&doc, 0, 7, BANK), Some(0.0));
    }
}
