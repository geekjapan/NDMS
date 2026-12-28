// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{fs::File, sync::Arc};

use ndms_media::WavReader;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::table::{
    BUILTIN_FRAMES, MAX_FRAMES, SIZE, StoredSlot, StoredTable, TAG, builtins, decode_state,
};
use crate::{InstrumentError, load_state};

pub const KIND: i32 = 5;
pub const BANK_NAMES: [&str; 4] = ["Analog", "Pulse", "Formant", "Chroma"];
const POINTS: usize = 96;

#[derive(Clone, Debug, PartialEq)]
pub enum TableEdit {
    Install(Arc<ImportedTable>),
    UseCustom(bool),
    Clear,
}

#[derive(PartialEq)]
pub struct ImportedTable {
    name: String,
    origin: u8,
    truncated_length: bool,
    truncated_frames: bool,
    bytes: Vec<u8>,
}

impl std::fmt::Debug for ImportedTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportedTable")
            .field("frames", &(self.bytes.len() / (SIZE * 4)))
            .finish_non_exhaustive()
    }
}

impl ImportedTable {
    pub fn new(
        name: String,
        samples: Vec<f32>,
        origin: u8,
        truncated_length: bool,
        truncated_frames: bool,
    ) -> Result<Self, InstrumentError> {
        if samples.is_empty()
            || samples.len() > MAX_FRAMES * SIZE
            || !samples.len().is_multiple_of(SIZE)
            || samples
                .iter()
                .any(|sample| !sample.is_finite() || sample.abs() > f32::MAX / 65_536.0)
            || name.len() > usize::from(u16::MAX)
            || origin > 2
        {
            return Err(InstrumentError::Invalid("Aurora wavetable import"));
        }
        Ok(Self {
            name,
            origin,
            truncated_length,
            truncated_frames,
            bytes: samples.into_iter().flat_map(f32::to_le_bytes).collect(),
        })
    }

    fn stored(&self) -> StoredTable<'_> {
        StoredTable {
            name: &self.name,
            origin: self.origin,
            truncated_length: self.truncated_length,
            truncated_frames: self.truncated_frames,
            bytes: &self.bytes,
        }
    }
}

/// Apply a table edit while preserving the entire parameter prefix and the other oscillator.
pub fn edit_wavetable(
    state: &[u8],
    instrument: &mut Value,
    osc: usize,
    edit: &TableEdit,
) -> Result<Option<Vec<u8>>, InstrumentError> {
    let (params, mut slots) = decode_state(state)?;
    let target = slots
        .get_mut(osc)
        .ok_or(InstrumentError::Invalid("Aurora oscillator"))?;
    let external = instrument["wavetables"].as_array_mut().and_then(|entries| {
        entries
            .iter_mut()
            .find(|entry| entry["osc"].as_u64().unwrap_or(0) == osc as u64)
    });

    match edit {
        TableEdit::UseCustom(value) => {
            if let Some(entry) = external {
                if !entry["missing"].as_bool().unwrap_or(false) {
                    entry["useCustom"] = json!(value);
                }
                return Ok(None);
            }
            if target.table.is_none() || target.active == *value {
                return Ok(None);
            }
            target.active = *value;
        }
        TableEdit::Install(table) => {
            *target = StoredSlot {
                active: true,
                missing: "",
                table: Some(table.stored()),
            };
        }
        TableEdit::Clear => *target = StoredSlot::default(),
    }
    if !matches!(edit, TableEdit::UseCustom(_)) {
        if let Some(entries) = instrument["wavetables"].as_array_mut() {
            entries.retain(|entry| entry["osc"].as_u64().unwrap_or(0) != osc as u64);
        }
        if let Some(serial) = instrument["auroraTableSerials"]
            .as_array_mut()
            .and_then(|serials| serials.get_mut(osc))
        {
            *serial = Value::Null;
        }
    }
    Ok(Some(encode(params, slots)))
}

fn encode(params: &[u8], slots: [StoredSlot<'_>; 2]) -> Vec<u8> {
    let mut bytes = params.to_vec();
    if slots
        .iter()
        .all(|slot| slot.table.is_none() && slot.missing.is_empty() && !slot.active)
    {
        return bytes;
    }
    let start = bytes.len();
    bytes.extend(TAG);
    bytes.extend(1_u32.to_le_bytes());
    bytes.extend(slots.iter().map(|slot| u8::from(slot.active)));
    for (index, slot) in slots.iter().enumerate() {
        bytes.push(u8::from(slot.table.is_some()));
        write_name(&mut bytes, slot.missing);
        if let Some(table) = slot.table {
            if index == 1 {
                let shared = slots[0]
                    .table
                    .is_some_and(|first| std::ptr::eq(first.bytes, table.bytes));
                bytes.push(u8::from(shared));
                if shared {
                    continue;
                }
            }
            write_name(&mut bytes, table.name);
            bytes.extend([
                table.origin,
                u8::from(table.truncated_length),
                u8::from(table.truncated_frames),
            ]);
            bytes.extend(((table.bytes.len() / (SIZE * 4)) as u32).to_le_bytes());
            bytes.extend(table.bytes);
        }
    }
    bytes.extend(((bytes.len() - start) as u32).to_le_bytes());
    bytes.extend(TAG);
    bytes
}

fn write_name(bytes: &mut Vec<u8>, name: &str) {
    bytes.extend((name.len() as u16).to_le_bytes());
    bytes.extend(name.as_bytes());
}

#[derive(Default)]
pub struct WavetablePreview {
    pub name: String,
    pub active: bool,
    pub truncated: bool,
    pub frames: usize,
    plots: Vec<[f32; POINTS]>,
}

impl WavetablePreview {
    pub fn plots(&self, bank: usize) -> &[[f32; POINTS]] {
        if self.active && !self.plots.is_empty() {
            return &self.plots;
        }
        use std::sync::OnceLock;
        static PREVIEWS: OnceLock<[Vec<[f32; POINTS]>; 4]> = OnceLock::new();
        &PREVIEWS.get_or_init(|| {
            let factory = builtins();
            std::array::from_fn(|bank| {
                let start = bank * BUILTIN_FRAMES * SIZE;
                previews(BUILTIN_FRAMES, |index| factory[start + index])
            })
        })[bank.min(3)]
    }
}

pub fn read_previews(
    doc: &ProjectDocument,
    instrument: &Value,
) -> Result<[WavetablePreview; 2], InstrumentError> {
    let loaded = load_state(doc, instrument)?;
    let mut previews = read_embedded_previews(loaded.as_deref().unwrap_or_default())?;

    if let Some(entries) = instrument["wavetables"].as_array() {
        for entry in entries {
            let osc = entry["osc"].as_u64().unwrap_or(0);
            let preview = previews
                .get_mut(osc as usize)
                .ok_or(InstrumentError::Invalid("Aurora oscillator"))?;
            let name = entry["name"].as_str().unwrap_or_default().to_owned();
            if entry["missing"].as_bool().unwrap_or(false) {
                *preview = WavetablePreview {
                    name,
                    ..Default::default()
                };
                continue;
            }
            let samples = read_external(doc, entry)?;
            let frames = samples.len() / SIZE;
            *preview = WavetablePreview {
                name,
                active: entry["useCustom"].as_bool().unwrap_or(true),
                frames,
                truncated: false,
                plots: self::previews(frames, |index| samples[index]),
            };
        }
    }
    Ok(previews)
}
/// Read the wavetables stored in a native Aurora state, such as a rack child.
pub fn read_embedded_previews(state: &[u8]) -> Result<[WavetablePreview; 2], InstrumentError> {
    let (_, stored) = decode_state(state)?;
    Ok(stored.map(|slot| {
        let Some(table) = slot.table else {
            return WavetablePreview {
                name: slot.missing.into(),
                ..Default::default()
            };
        };
        let frames = table.bytes.len() / (SIZE * 4);
        WavetablePreview {
            name: table.name.into(),
            active: slot.active,
            truncated: table.truncated_length || table.truncated_frames,
            frames,
            plots: self::previews(frames, |index| {
                f32::from_le_bytes(table.bytes[index * 4..index * 4 + 4].try_into().unwrap())
            }),
        }
    }))
}

fn previews(frames: usize, sample: impl Fn(usize) -> f32) -> Vec<[f32; POINTS]> {
    let count = frames.min(64);
    (0..count)
        .map(|index| {
            let frame = (index * (frames - 1) + (count - 1) / 2) / (count - 1).max(1);
            std::array::from_fn(|point| {
                let value = sample(frame * SIZE + point * SIZE / (POINTS - 1) % SIZE);
                if value.is_finite() {
                    value.clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            })
        })
        .collect()
}

fn read_external(doc: &ProjectDocument, entry: &Value) -> Result<Vec<f32>, InstrumentError> {
    let frames = usize::try_from(entry["frames"].as_u64().unwrap_or(0)).unwrap_or(0);
    if !(1..=MAX_FRAMES).contains(&frames) {
        return Err(InstrumentError::Invalid("Aurora table frame count"));
    }
    let reference = entry["sample"]
        .as_str()
        .ok_or(InstrumentError::Invalid("Aurora table sample path"))?;
    let mut reader = WavReader::open(File::open(doc.resolve_sample(reference)?)?)?;
    if !matches!(reader.channels(), 1 | 2) || reader.len() != frames * SIZE {
        return Err(InstrumentError::Invalid("Aurora table frame layout"));
    }
    let mut samples = vec![[0.0, 0.0]; frames * SIZE];
    reader.read_frames(0, &mut samples)?;
    Ok(samples
        .into_iter()
        .map(|[left, right]| 0.5 * (left + right))
        .collect())
}

pub const MAX_PRESET_BYTES: usize = 2 * MAX_FRAMES * SIZE * 4 + 4 * u16::MAX as usize + 64;

#[derive(Clone, PartialEq)]
pub struct PresetTables(Arc<[u8]>);

impl std::fmt::Debug for PresetTables {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PresetTables")
            .field("bytes", &self.0.len())
            .finish()
    }
}

impl PresetTables {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, InstrumentError> {
        if bytes.len() > MAX_PRESET_BYTES {
            return Err(InstrumentError::Invalid("Aurora preset table size"));
        }
        let (prefix, slots) = decode_state(&bytes)?;
        if !prefix.is_empty()
            || slots.iter().filter_map(|slot| slot.table).any(|table| {
                table
                    .samples()
                    .any(|sample| !sample.is_finite() || sample.abs() > f32::MAX / 65_536.0)
            })
        {
            return Err(InstrumentError::Invalid("Aurora preset tables"));
        }
        Ok(Self(bytes.into()))
    }

    /// The portable table trailer has no references to source files.
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

pub fn capture_tables(
    doc: &ProjectDocument,
    instrument: &Value,
) -> Result<PresetTables, InstrumentError> {
    let state = load_state(doc, instrument)?;
    let (_, mut slots) = decode_state(state.as_deref().unwrap_or_default())?;
    let mut external: [Option<ImportedTable>; 2] = [None, None];
    if let Some(entries) = instrument["wavetables"].as_array() {
        let mut seen = [false; 2];
        for entry in entries {
            let index = entry["osc"].as_u64().unwrap_or(0);
            if index > 1 || seen[index as usize] {
                return Err(InstrumentError::Invalid("Aurora oscillator"));
            }
            let index = index as usize;
            seen[index] = true;
            let name = entry["name"].as_str().unwrap_or_default();
            if name.len() > usize::from(u16::MAX) {
                return Err(InstrumentError::Invalid("Aurora table name"));
            }
            if entry["missing"].as_bool().unwrap_or(false) {
                slots[index] = StoredSlot {
                    missing: name,
                    ..Default::default()
                };
            } else {
                external[index] = Some(ImportedTable::new(
                    name.to_owned(),
                    read_external(doc, entry)?,
                    entry["origin"].as_u64().unwrap_or(0).min(2) as u8,
                    false,
                    false,
                )?);
                slots[index] = StoredSlot {
                    active: entry["useCustom"].as_bool().unwrap_or(true),
                    ..Default::default()
                };
            }
        }
    }
    for (slot, external) in slots.iter_mut().zip(&external) {
        if let Some(table) = external {
            slot.table = Some(table.stored());
        }
    }
    PresetTables::from_bytes(encode(&[], slots))
}
