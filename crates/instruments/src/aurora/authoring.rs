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

fn edit_slot<'a>(slot: &mut StoredSlot<'a>, edit: &'a TableEdit) {
    match edit {
        TableEdit::UseCustom(value) if slot.table.is_some() => slot.active = *value,
        TableEdit::UseCustom(_) => {}
        TableEdit::Install(table) => {
            *slot = StoredSlot {
                active: true,
                table: Some(table.stored()),
                ..Default::default()
            };
        }
        TableEdit::Clear => *slot = StoredSlot::default(),
    }
}

/// Native rack payloads and portable presets have no bundle sample references.
pub fn edit_embedded_wavetable(
    state: &[u8],
    osc: usize,
    edit: &TableEdit,
) -> Result<Vec<u8>, InstrumentError> {
    let (params, mut slots) = decode_state(state)?;
    edit_slot(
        slots
            .get_mut(osc)
            .ok_or(InstrumentError::Invalid("Aurora oscillator"))?,
        edit,
    );
    Ok(encode(params, slots, false))
}

fn external_entries(instrument: &Value) -> Result<[Option<&Value>; 2], InstrumentError> {
    let mut entries = [None; 2];
    if let Some(rows) = crate::optional(instrument, "wavetables", Value::as_array)? {
        for row in rows {
            let osc = crate::optional(row, "osc", Value::as_u64)?.unwrap_or(0);
            if !row.is_object() || osc > 1 || entries[osc as usize].replace(row).is_some() {
                return Err(InstrumentError::Invalid("Aurora oscillator"));
            }
        }
    }
    Ok(entries)
}

/// Store a portable state, or edit one oscillator in a track's mixed legacy and external state.
/// The on-disk AWT1 trailer carries source flags and missing names, never the PCM.
pub fn store_track_state(
    document: &mut ProjectDocument,
    instrument: &mut Value,
    state: &[u8],
    change: Option<(usize, &TableEdit)>,
) -> Result<(), InstrumentError> {
    let (params, mut slots) = decode_state(state)?;
    let existing = external_entries(instrument)?;
    let mut retained = if change.is_some() {
        existing
    } else {
        [None; 2]
    };
    if let Some((osc, edit)) = change {
        let target = slots
            .get_mut(osc)
            .ok_or(InstrumentError::Invalid("Aurora oscillator"))?;
        if let TableEdit::UseCustom(active) = edit {
            let current = match existing[osc] {
                Some(entry) if !entry["missing"].as_bool().unwrap_or(false) => {
                    Some(entry["useCustom"].as_bool().unwrap_or(true))
                }
                Some(_) => None,
                None => target.table.map(|_| target.active),
            };
            if current.is_none_or(|current| current == *active) {
                return Ok(());
            }
        } else {
            if matches!(edit, TableEdit::Clear)
                && existing[osc].is_none()
                && target.table.is_none()
                && target.missing.is_empty()
                && !target.active
            {
                return Ok(());
            }
            retained[osc] = None;
        }
        edit_slot(target, edit);
    }
    let mut entries = Vec::new();
    for (osc, slot) in slots.iter_mut().enumerate() {
        let mut entry = existing[osc].cloned().unwrap_or_else(|| json!({}));
        if let Some(original) = retained[osc] {
            if let Some((index, TableEdit::UseCustom(active))) = change
                && index == osc
            {
                entry["useCustom"] = json!(active);
            }
            *slot = retain_external(document, original, &mut entry)?;
        } else if let Some(table) = slot.table.take() {
            entry["osc"] = json!(osc);
            entry["sample"] = json!(document.stage_wavetable(table.bytes)?);
            entry["frames"] = json!(table.bytes.len() / (SIZE * 4));
            entry["name"] = json!(table.name);
            entry["origin"] = json!(table.origin);
            entry["useCustom"] = json!(slot.active);
            entry["missing"] = json!(false);
            entry["truncatedLength"] = json!(table.truncated_length);
            entry["truncatedFrames"] = json!(table.truncated_frames);
        } else if !slot.missing.is_empty() {
            entry["osc"] = json!(osc);
            entry["sample"] = json!("");
            entry["name"] = json!(slot.missing);
            entry["missing"] = json!(true);
            entry["useCustom"] = json!(false);
            slot.active = false;
            for key in ["frames", "origin", "truncatedLength", "truncatedFrames"] {
                entry.as_object_mut().unwrap().remove(key);
            }
        } else {
            continue;
        }
        entries.push(entry);
    }

    let values = crate::parameter_values(KIND, Some(params))?;
    let mut prefix = params.to_vec();
    prefix.extend(
        values
            .into_iter()
            .skip(params.len() / 4)
            .flat_map(f32::to_le_bytes),
    );
    let bytes = encode(&prefix, slots, !entries.is_empty());
    let (staged, reference) = document.with_plugin_state(&bytes)?;
    *document = staged;
    let fields = instrument
        .as_object_mut()
        .ok_or(InstrumentError::Invalid("Aurora instrument"))?;
    fields.insert("state".into(), json!(reference));
    if entries.is_empty() {
        fields.remove("wavetables");
    } else {
        fields.insert("wavetables".into(), Value::Array(entries));
    }
    if let Some((osc, edit)) = change {
        if !matches!(edit, TableEdit::UseCustom(_))
            && let Some(serial) = fields
                .get_mut("auroraTableSerials")
                .and_then(Value::as_array_mut)
                .and_then(|values| values.get_mut(osc))
        {
            *serial = Value::Null;
        }
    } else {
        fields.remove("auroraTableSerials");
    }
    Ok(())
}

pub(super) fn encode(params: &[u8], slots: [StoredSlot<'_>; 2], force_trailer: bool) -> Vec<u8> {
    let mut bytes = params.to_vec();
    if !force_trailer
        && slots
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
                // A shared AWT1 slot also inherits the first slot's name and import metadata.
                let shared = slots[0].table.is_some_and(|first| {
                    first.name == table.name
                        && first.origin == table.origin
                        && first.truncated_length == table.truncated_length
                        && first.truncated_frames == table.truncated_frames
                        && first.bytes == table.bytes
                });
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

    for (preview, entry) in previews.iter_mut().zip(external_entries(instrument)?) {
        let Some(entry) = entry else { continue };
        let name = entry["name"].as_str().unwrap_or_default().to_owned();
        if entry["missing"].as_bool().unwrap_or(false) {
            *preview = WavetablePreview {
                name,
                ..Default::default()
            };
            continue;
        }
        let samples = read_mono(open_external(doc, entry)?)?;
        let frames = samples.len() / SIZE;
        *preview = WavetablePreview {
            name,
            active: entry["useCustom"].as_bool().unwrap_or(true),
            frames,
            truncated: entry["truncatedLength"].as_bool().unwrap_or(false)
                || entry["truncatedFrames"].as_bool().unwrap_or(false),
            plots: self::previews(frames, |index| samples[index]),
        };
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

fn retain_external<'a>(
    doc: &mut ProjectDocument,
    original: &'a Value,
    entry: &mut Value,
) -> Result<StoredSlot<'a>, InstrumentError> {
    if original["missing"].as_bool().unwrap_or(false) {
        let missing = original["name"].as_str().unwrap_or_default();
        if missing.len() > u16::MAX as usize {
            return Err(InstrumentError::Invalid("Aurora table name"));
        }
        return Ok(StoredSlot {
            missing,
            ..Default::default()
        });
    }

    // Older projects can refer to stereo WAVs. On edit, store the exact mix Aurora plays.
    let reader = open_external(doc, original)?;
    if reader.channels() == 2 {
        let pcm: Vec<_> = read_mono(reader)?
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        entry["sample"] = json!(doc.stage_wavetable(&pcm)?);
    }
    Ok(StoredSlot {
        active: entry["useCustom"].as_bool().unwrap_or(true),
        ..Default::default()
    })
}

fn open_external(doc: &ProjectDocument, entry: &Value) -> Result<WavReader, InstrumentError> {
    let frames = usize::try_from(entry["frames"].as_u64().unwrap_or(0)).unwrap_or(0);
    if !(1..=MAX_FRAMES).contains(&frames) {
        return Err(InstrumentError::Invalid("Aurora table frame count"));
    }
    let reference = entry["sample"]
        .as_str()
        .ok_or(InstrumentError::Invalid("Aurora table sample path"))?;
    let reader = WavReader::open(File::open(doc.resolve_sample(reference)?)?)?;
    if !matches!(reader.channels(), 1 | 2) || reader.len() != frames * SIZE {
        return Err(InstrumentError::Invalid("Aurora table frame layout"));
    }
    Ok(reader)
}

fn read_mono(mut reader: WavReader) -> Result<Vec<f32>, InstrumentError> {
    let mut samples = vec![[0.0, 0.0]; reader.len()];
    if reader.read_frames(0, &mut samples)? != samples.len() {
        return Err(InstrumentError::Invalid("truncated Aurora wavetable"));
    }
    Ok(samples
        .into_iter()
        .map(|[left, right]| 0.5 * (left + right))
        .collect())
}

pub const MAX_PRESET_BYTES: usize = 2 * MAX_FRAMES * SIZE * 4 + 4 * u16::MAX as usize + 64;

#[derive(Clone, PartialEq)]
pub struct PresetTables(Arc<StoredTables>);

#[derive(Clone, PartialEq)]
struct StoredTables {
    bytes: Vec<u8>,
    /// The names of the tables that the preset file holds but that could not be read.
    unreadable: [Option<String>; 2],
}

impl std::fmt::Debug for PresetTables {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PresetTables")
            .field("bytes", &self.0.bytes.len())
            .field("unreadable", &self.0.unreadable)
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
        Ok(Self(Arc::new(StoredTables {
            bytes,
            unreadable: [None, None],
        })))
    }

    /// Build the tables of both oscillators. Each entry also says whether the table plays.
    pub fn from_tables(
        tables: [Option<(ImportedTable, bool)>; 2],
    ) -> Result<Self, InstrumentError> {
        let slots = tables.each_ref().map(|entry| {
            entry
                .as_ref()
                .map_or_else(StoredSlot::default, |(table, active)| StoredSlot {
                    active: *active,
                    missing: "",
                    table: Some(table.stored()),
                })
        });
        Self::from_bytes(encode(&[], slots, false))
    }

    /// Name the tables that could not be read. Their oscillators keep the table that they have.
    pub fn with_unreadable(mut self, names: [Option<String>; 2]) -> Self {
        Arc::make_mut(&mut self.0).unreadable = names;
        self
    }

    pub fn unreadable(&self) -> &[Option<String>; 2] {
        &self.0.unreadable
    }

    /// The table trailer for a device that already has `state`.
    pub fn for_device(
        &self,
        doc: &ProjectDocument,
        instrument: &Value,
        state: &[u8],
    ) -> Result<Vec<u8>, InstrumentError> {
        let unreadable = self.unreadable();
        if unreadable.iter().all(Option::is_none) {
            return Ok(self.bytes().to_vec());
        }
        let current = portable_state(doc, instrument, state)?;
        let (_, current) = decode_state(&current)?;
        let (_, mut slots) = decode_state(self.bytes())?;
        for (slot, (current, unreadable)) in slots.iter_mut().zip(current.iter().zip(unreadable)) {
            if unreadable.is_some() {
                *slot = *current;
            }
        }
        Ok(encode(&[], slots, false))
    }

    /// The table of each oscillator, with whether it plays. Preset files list them separately.
    pub fn tables(&self) -> [Option<PresetTable>; 2] {
        let Ok((_, slots)) = decode_state(self.bytes()) else {
            return [None, None];
        };
        slots.map(|slot| {
            slot.table.map(|table| PresetTable {
                name: table.name.to_owned(),
                origin: table.origin,
                active: slot.active,
                bytes: table.bytes.to_vec(),
            })
        })
    }

    /// The portable table trailer has no references to source files.
    pub fn bytes(&self) -> &[u8] {
        &self.0.bytes
    }
}

/// One oscillator's table: little-endian f32 samples, `FRAME_BYTES` for each frame.
pub struct PresetTable {
    pub name: String,
    pub origin: u8,
    pub active: bool,
    pub bytes: Vec<u8>,
}

impl PresetTable {
    pub const FRAME_BYTES: usize = SIZE * 4;
    pub const MAX_FRAMES: usize = MAX_FRAMES;
}

pub fn capture_tables(
    doc: &ProjectDocument,
    instrument: &Value,
) -> Result<PresetTables, InstrumentError> {
    let state = load_state(doc, instrument)?;
    let (_, trailer) = super::table::split_parameter_state(state.as_deref().unwrap_or_default())?;
    PresetTables::from_bytes(portable_state(doc, instrument, trailer)?)
}

/// Resolve external tables into a self-contained native state for racks and device copies.
pub fn portable_state(
    doc: &ProjectDocument,
    instrument: &Value,
    state: &[u8],
) -> Result<Vec<u8>, InstrumentError> {
    let (params, mut slots) = decode_state(state)?;
    let mut external: [Option<ImportedTable>; 2] = [None, None];
    for (index, entry) in external_entries(instrument)?.into_iter().enumerate() {
        let Some(entry) = entry else { continue };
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
                read_mono(open_external(doc, entry)?)?,
                entry["origin"].as_u64().unwrap_or(0).min(2) as u8,
                entry["truncatedLength"].as_bool().unwrap_or(false),
                entry["truncatedFrames"].as_bool().unwrap_or(false),
            )?);
            slots[index] = StoredSlot {
                active: entry["useCustom"].as_bool().unwrap_or(true),
                ..Default::default()
            };
        }
    }
    for (slot, external) in slots.iter_mut().zip(&external) {
        if let Some(table) = external {
            slot.table = Some(table.stored());
        }
    }
    Ok(encode(params, slots, false))
}
