// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod file;

use std::{
    collections::HashMap,
    ffi::c_char,
    ptr,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use ndms_media::Audio;
use ndms_project::ProjectDocument;

use super::{INVALID, copy_output, instrument_at, put_state, state, text};
use crate::{NotaEngine, NotaResult, access, guarded};

const FRAME: usize = 2048;
const MAX_FRAMES: usize = 256;
const TAG: &[u8; 4] = b"AWT1";

#[repr(C)]
pub struct NotaAuroraTable {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct NotaAuroraTableInfo {
    frames: i32,
    origin: i32,
    truncated_length: i32,
    truncated_frames: i32,
    use_custom: i32,
    missing: i32,
    serial: u32,
    hash: [u8; 16],
    name: [c_char; 256],
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaAuroraTableInfo>() == 300 && align_of::<NotaAuroraTableInfo>() == 4);
    assert!(offset_of!(NotaAuroraTableInfo, frames) == 0);
    assert!(offset_of!(NotaAuroraTableInfo, origin) == 4);
    assert!(offset_of!(NotaAuroraTableInfo, truncated_length) == 8);
    assert!(offset_of!(NotaAuroraTableInfo, truncated_frames) == 12);
    assert!(offset_of!(NotaAuroraTableInfo, use_custom) == 16);
    assert!(offset_of!(NotaAuroraTableInfo, missing) == 20);
    assert!(offset_of!(NotaAuroraTableInfo, serial) == 24);
    assert!(offset_of!(NotaAuroraTableInfo, hash) == 28);
    assert!(offset_of!(NotaAuroraTableInfo, name) == 44);
};

#[derive(Clone)]
struct Table {
    samples: Vec<f32>,
    name: String,
    origin: i32,
    truncated_length: bool,
    truncated_frames: bool,
    serial: u32,
    hash: [u8; 16],
}

static SERIAL: AtomicU32 = AtomicU32::new(1);
static TABLES: LazyLock<Mutex<HashMap<u32, Arc<Table>>>> = LazyLock::new(Mutex::default);

fn serial() -> Option<u32> {
    SERIAL
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |serial| {
            serial.checked_add(1)
        })
        .ok()
}

impl Table {
    fn new(samples: Vec<f32>, name: &str, origin: i32) -> Result<Self, NotaResult> {
        if samples.is_empty()
            || samples.len() > FRAME * MAX_FRAMES
            || !samples.len().is_multiple_of(FRAME)
            || samples
                .iter()
                .any(|sample| !sample.is_finite() || sample.abs() > f32::MAX / 65536.0)
        {
            return Err(INVALID);
        }
        let hash = ndms_instruments::aurora_table_hash(&samples);
        Ok(Self {
            samples,
            name: truncate(name, u16::MAX.into()).to_owned(),
            origin: origin.clamp(0, 2),
            truncated_length: false,
            truncated_frames: false,
            serial: u32::from_le_bytes(hash[..4].try_into().unwrap()).max(1),
            hash,
        })
    }

    fn frames(&self) -> usize {
        self.samples.len() / FRAME
    }
}

fn truncate(name: &str, limit: usize) -> &str {
    let mut end = name.len().min(limit);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn c_name(name: &str) -> [c_char; 256] {
    let mut bytes = [0; 256];
    for (out, byte) in bytes.iter_mut().zip(truncate(name, 255).bytes()) {
        *out = byte as c_char;
    }
    bytes
}

fn get_table(handle: *const NotaAuroraTable) -> Option<Arc<Table>> {
    TABLES
        .lock()
        .ok()?
        .get(&u32::try_from(handle.addr()).ok()?)
        .cloned()
}

#[derive(Default)]
struct Slot {
    active: bool,
    missing: String,
    table: Option<Arc<Table>>,
}

impl Slot {
    fn info(&self) -> NotaAuroraTableInfo {
        let table = self.table.as_deref();
        NotaAuroraTableInfo {
            frames: table.map_or(0, |table| table.frames() as i32),
            origin: table.map_or(0, |table| table.origin),
            truncated_length: i32::from(table.is_some_and(|table| table.truncated_length)),
            truncated_frames: i32::from(table.is_some_and(|table| table.truncated_frames)),
            use_custom: i32::from(self.active),
            missing: i32::from(!self.missing.is_empty()),
            serial: table.map_or(0, |table| table.serial),
            hash: table.map_or([0; 16], |table| table.hash),
            name: c_name(table.map_or(&self.missing, |table| &table.name)),
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], NotaResult> {
        let (head, tail) = self.0.split_at_checked(len).ok_or(INVALID)?;
        self.0 = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, NotaResult> {
        Ok(self.take(1)?[0])
    }
    fn flag(&mut self) -> Result<bool, NotaResult> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(INVALID),
        }
    }

    fn u32(&mut self) -> Result<u32, NotaResult> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn string(&mut self) -> Result<&'a str, NotaResult> {
        let len = u16::from_le_bytes(self.take(2)?.try_into().unwrap()).into();
        std::str::from_utf8(self.take(len)?).map_err(|_| INVALID)
    }
}

fn put_string(output: &mut Vec<u8>, name: &str) {
    let name = truncate(name, usize::from(u16::MAX));
    output.extend((name.len() as u16).to_le_bytes());
    output.extend(name.as_bytes());
}

fn split_state(bytes: &[u8]) -> Result<(&[u8], &[u8]), NotaResult> {
    if !bytes.ends_with(TAG) {
        return Ok((bytes, &[]));
    }
    let footer = bytes.len().checked_sub(8).ok_or(INVALID)?;
    let len = u32::from_le_bytes(bytes[footer..footer + 4].try_into().unwrap()) as usize;
    let start = footer.checked_sub(len).ok_or(INVALID)?;
    if !bytes[start..footer].starts_with(TAG) {
        return Err(INVALID);
    }
    Ok(bytes.split_at(start))
}

fn decode_slots(trailer: &[u8]) -> Result<Option<[Slot; 2]>, NotaResult> {
    let mut slots = <[Slot; 2]>::default();
    if trailer.is_empty() {
        return Ok(Some(slots));
    }
    let mut reader = Reader(&trailer[TAG.len()..trailer.len() - 8]);
    if reader.u32()? != 1 {
        return Ok(None);
    }
    for slot in &mut slots {
        slot.active = reader.flag()?;
    }
    for index in 0..2 {
        let present = reader.flag()?;
        slots[index].missing = reader.string()?.to_owned();
        if !present {
            continue;
        }
        if index == 1 && reader.flag()? {
            slots[index].table = Some(slots[0].table.clone().ok_or(INVALID)?);
            continue;
        }
        let name = reader.string()?;
        let origin = i32::from(reader.u8()?);
        let truncated_length = reader.flag()?;
        let truncated_frames = reader.flag()?;
        let count = reader.u32()? as usize;
        if !(1..=MAX_FRAMES).contains(&count) {
            return Err(INVALID);
        }
        let samples = reader
            .take(count * FRAME * 4)?
            .chunks_exact(4)
            .map(|frame| f32::from_le_bytes(frame.try_into().unwrap()))
            .collect();
        let mut table = Table::new(samples, name, origin)?;
        table.truncated_length = truncated_length;
        table.truncated_frames = truncated_frames;
        slots[index].table = Some(Arc::new(table));
    }
    if !reader.0.is_empty() {
        return Err(INVALID);
    }
    Ok(Some(slots))
}

fn parameter_bytes(prefix: &[u8]) -> Result<Vec<u8>, NotaResult> {
    let params = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == 5)
        .ok_or(INVALID)?
        .parameters;
    if !prefix.len().is_multiple_of(4) || prefix.len() / 4 > params.len() {
        return Err(INVALID);
    }
    let mut bytes = Vec::with_capacity(params.len() * 4);
    bytes.extend_from_slice(prefix);
    for parameter in &params[prefix.len() / 4..] {
        bytes.extend(parameter.default.to_le_bytes());
    }
    Ok(bytes)
}

struct State {
    params: Vec<u8>,
    slots: [Slot; 2],
}

impl State {
    fn read(document: &ProjectDocument, track: usize) -> Result<Self, NotaResult> {
        let instrument = instrument_at(document, track, 5)?;
        let bytes = state(document, instrument)?;
        let (prefix, trailer) = split_state(&bytes)?;
        let mut result = Self {
            slots: decode_slots(trailer)?.unwrap_or_default(),
            params: parameter_bytes(prefix)?,
        };

        if let Some(entries) = instrument["wavetables"].as_array() {
            for entry in entries {
                let index = entry["osc"]
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .ok_or(INVALID)?;
                let slot = result.slots.get_mut(index).ok_or(INVALID)?;
                let name = entry["name"].as_str().unwrap_or_default();
                slot.active = entry["useCustom"].as_bool().unwrap_or(false);
                if entry["missing"].as_bool().unwrap_or(false) {
                    slot.missing = name.to_owned();
                    slot.active = false;
                } else if let Some(path) = entry["sample"].as_str().filter(|path| !path.is_empty())
                {
                    let path = document.resolve_sample(path).map_err(|_| INVALID)?;
                    let audio = Audio::read(&path).map_err(|_| INVALID)?;
                    let samples = audio
                        .frames
                        .into_iter()
                        .map(|[left, right]| (left + right) * 0.5)
                        .collect::<Vec<_>>();
                    if entry["frames"].as_u64() != Some((samples.len() / FRAME) as u64) {
                        return Err(INVALID);
                    }
                    let origin = entry["origin"].as_i64().unwrap_or(0).clamp(0, 2) as i32;
                    slot.table = Some(Arc::new(Table::new(samples, name, origin)?));
                }
            }
        }
        if let Some(values) = instrument["auroraTableSerials"].as_array() {
            for (slot, serial) in result.slots.iter_mut().zip(values) {
                if let Some((table, serial)) = slot.table.as_mut().zip(serial.as_u64()) {
                    Arc::make_mut(table).serial = u32::try_from(serial).map_err(|_| INVALID)?;
                }
            }
        }
        Ok(result)
    }

    fn store(
        &self,
        document: &ProjectDocument,
        track: usize,
    ) -> Result<ProjectDocument, NotaResult> {
        let bytes = self.encode(true);
        let serials = self
            .slots
            .each_ref()
            .map(|slot| slot.table.as_ref().map_or(0, |table| table.serial));
        put_state(document, track, &bytes, |instrument| {
            instrument
                .as_object_mut()
                .expect("instrument kind validated")
                .remove("wavetables");
            instrument["auroraTableSerials"] = serde_json::json!(serials);
        })
    }

    fn encode(&self, tables: bool) -> Vec<u8> {
        let mut bytes = self.params.clone();
        if self
            .slots
            .iter()
            .all(|slot| !slot.active && slot.missing.is_empty() && slot.table.is_none())
        {
            return bytes;
        }
        let start = bytes.len();
        bytes.extend(TAG);
        bytes.extend(1_u32.to_le_bytes());
        bytes.extend(self.slots.iter().map(|slot| u8::from(slot.active)));
        for (index, slot) in self.slots.iter().enumerate() {
            let table = slot.table.as_deref().filter(|_| tables);
            bytes.push(u8::from(table.is_some()));
            put_string(&mut bytes, &slot.missing);
            if let Some(table) = table {
                if index == 1 {
                    let shared = self.slots[0]
                        .table
                        .as_ref()
                        .is_some_and(|first| first.hash == table.hash);
                    bytes.push(u8::from(shared));
                    if shared {
                        continue;
                    }
                }
                put_string(&mut bytes, &table.name);
                bytes.push(table.origin as u8);
                bytes.push(u8::from(table.truncated_length));
                bytes.push(u8::from(table.truncated_frames));
                bytes.extend((table.frames() as u32).to_le_bytes());
                bytes.extend(table.samples.iter().flat_map(|sample| sample.to_le_bytes()));
            }
        }
        bytes.extend(((bytes.len() - start) as u32).to_le_bytes());
        bytes.extend(TAG);
        bytes
    }
}

pub(crate) fn apply_state(
    document: &ProjectDocument,
    track: usize,
    bytes: &[u8],
) -> Result<ProjectDocument, NotaResult> {
    let (incoming, trailer) = split_state(bytes)?;
    let slots = decode_slots(trailer)?;
    let instrument = instrument_at(document, track, 5)?;
    let current = state(document, instrument)?;
    let (prefix, current_trailer) = split_state(&current)?;
    let mut params = parameter_bytes(prefix)?;
    for (current, incoming) in params.chunks_exact_mut(4).zip(incoming.chunks_exact(4)) {
        let value = f32::from_le_bytes(incoming.try_into().unwrap());
        if value.is_finite() {
            current.copy_from_slice(&value.clamp(0., 1.).to_le_bytes());
        }
    }
    if let Some(slots) = slots {
        State { params, slots }.store(document, track)
    } else {
        params.extend_from_slice(current_trailer);
        put_state(document, track, &params, |_| {})
    }
}

fn edit_slot(
    handle: *mut NotaEngine,
    id: i32,
    osc: i32,
    checkpoint: bool,
    edit: impl FnOnce(&mut Slot) -> bool,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(track) = engine.track_index(id) else {
            return 0;
        };
        let Ok(osc) = usize::try_from(osc) else {
            return 0;
        };
        let Ok(mut state) = State::read(engine.document(), track) else {
            return 0;
        };
        let Some(slot) = state.slots.get_mut(osc) else {
            return 0;
        };
        if !edit(slot) {
            return 1;
        }
        i32::from(
            engine
                .edit_document(checkpoint, |document| {
                    Ok((state.store(document, track)?, ()))
                })
                .is_ok(),
        )
    })
}

fn read_slot<T: Copy>(
    handle: *const NotaEngine,
    id: i32,
    osc: i32,
    fallback: T,
    read: impl FnOnce(&Slot) -> T,
) -> T {
    access(handle, fallback, fallback, |engine| {
        let Some(track) = engine.track_index(id) else {
            return fallback;
        };
        let Ok(osc) = usize::try_from(osc) else {
            return fallback;
        };
        State::read(engine.document(), track)
            .ok()
            .and_then(|state| state.slots.get(osc).map(read))
            .unwrap_or(fallback)
    })
}

/// # Safety
/// Frames must point at frame_count * 2048 readable floats, name is nullable UTF-8,
/// and out must be writable for one table handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_aurora_table_from_frames(
    frames: *const f32,
    frame_count: i32,
    name: *const c_char,
    origin: i32,
    out: *mut *mut NotaAuroraTable,
) -> i32 {
    guarded(-5, || {
        if out.is_null()
            || !out.is_aligned()
            || frames.is_null()
            || !frames.is_aligned()
            || !(1..=MAX_FRAMES as i32).contains(&frame_count)
        {
            return -5;
        }
        let Ok(name) = (unsafe { text(name) }) else {
            return -5;
        };
        let samples = unsafe { std::slice::from_raw_parts(frames, frame_count as usize * FRAME) };
        let Ok(table) = Table::new(samples.to_vec(), name, origin) else {
            return -5;
        };
        unsafe { register_table(table, out) }
    })
}

unsafe fn register_table(mut table: Table, out: *mut *mut NotaAuroraTable) -> i32 {
    let (Some(id), Ok(mut handles)) = (serial(), TABLES.lock()) else {
        return -5;
    };
    table.serial = id;
    handles.insert(id, Arc::new(table));
    unsafe { ptr::write(out, id as usize as *mut NotaAuroraTable) };
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_aurora_table_free(handle: *mut NotaAuroraTable) {
    guarded((), || {
        if let (Ok(id), Ok(mut handles)) = (u32::try_from(handle.addr()), TABLES.lock()) {
            handles.remove(&id);
        }
    });
}

/// # Safety
/// A non-null output must be writable for one table info record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_aurora_table_info(
    handle: *const NotaAuroraTable,
    out: *mut NotaAuroraTableInfo,
) -> i32 {
    guarded(0, || {
        let Some(table) = get_table(handle) else {
            return 0;
        };
        if out.is_null() || !out.is_aligned() {
            return 0;
        }
        unsafe {
            ptr::write(
                out,
                Slot {
                    table: Some(table),
                    ..Slot::default()
                }
                .info(),
            )
        };
        1
    })
}

/// # Safety
/// A non-null output must be writable for cap floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_aurora_table_frames(
    handle: *const NotaAuroraTable,
    out: *mut f32,
    cap: i64,
) -> i64 {
    guarded(0, || {
        get_table(handle).map_or(0, |table| unsafe { copy_frames(&table, out, cap) })
    })
}

unsafe fn copy_frames(table: &Table, out: *mut f32, cap: i64) -> i64 {
    if out.is_null() {
        return table.samples.len() as i64;
    }
    unsafe { copy_output(&table.samples, out, usize::try_from(cap).unwrap_or(0)) as i64 }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_aurora_set_table(
    handle: *mut NotaEngine,
    id: i32,
    osc: i32,
    table: *const NotaAuroraTable,
    checkpoint: i32,
) -> i32 {
    guarded(0, || {
        let Some(table) = get_table(table) else {
            return 0;
        };
        edit_slot(handle, id, osc, checkpoint != 0, |slot| {
            *slot = Slot {
                active: true,
                missing: String::new(),
                table: Some(table),
            };
            true
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_aurora_clear_table(handle: *mut NotaEngine, id: i32, osc: i32) -> i32 {
    edit_slot(handle, id, osc, true, |slot| {
        let changed = slot.active || slot.table.is_some() || !slot.missing.is_empty();
        *slot = Slot::default();
        changed
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_aurora_set_source(
    handle: *mut NotaEngine,
    id: i32,
    osc: i32,
    custom: i32,
    checkpoint: i32,
) -> i32 {
    edit_slot(handle, id, osc, checkpoint != 0, |slot| {
        let changed = slot.active != (custom != 0);
        slot.active = custom != 0;
        changed
    })
}

/// # Safety
/// A non-null name must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_aurora_set_missing(
    handle: *mut NotaEngine,
    id: i32,
    osc: i32,
    name: *const c_char,
) -> i32 {
    guarded(0, || {
        let Ok(name) = (unsafe { text(name) }) else {
            return 0;
        };
        edit_slot(handle, id, osc, false, |slot| {
            let missing = truncate(name, usize::from(u16::MAX));
            let changed = slot.missing != missing;
            slot.missing = missing.to_owned();
            changed
        })
    })
}

/// # Safety
/// A non-null output must be writable for one table info.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_aurora_table_info(
    handle: *const NotaEngine,
    id: i32,
    osc: i32,
    out: *mut NotaAuroraTableInfo,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return 0;
    }
    read_slot(handle, id, osc, 0, |slot| {
        unsafe { ptr::write(out, slot.info()) };
        1
    })
}

/// # Safety
/// A non-null output must be writable for cap floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_aurora_table_read(
    handle: *const NotaEngine,
    id: i32,
    osc: i32,
    out: *mut f32,
    cap: i64,
) -> i64 {
    read_slot(handle, id, osc, 0, |slot| {
        slot.table
            .as_deref()
            .map_or(0, |table| unsafe { copy_frames(table, out, cap) })
    })
}

/// # Safety
/// A non-null output must be writable for cap floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_aurora_table_preview(
    handle: *const NotaEngine,
    id: i32,
    osc: i32,
    rep: i32,
    grid: i32,
    points: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    read_slot(handle, id, osc, 0, |slot| {
        let Some(table) = slot.table.as_deref() else {
            return 0;
        };
        let points = points.clamp(2, 256) as usize;
        let counts = [rep.clamp(0, 16) as usize, grid.clamp(0, 64) as usize];
        let len = counts.iter().sum::<usize>() * points;
        if out.is_null() {
            return len as i32;
        }
        if !out.is_aligned() || cap < len as i32 {
            return 0;
        }
        let windows = points / 2;
        let mut target = out;
        for count in counts {
            for index in 0..count {
                let frame = if count > 1 {
                    (index as f64 * (table.frames() - 1) as f64 / (count - 1) as f64).round()
                        as usize
                } else {
                    0
                };
                let samples = &table.samples[frame * FRAME..(frame + 1) * FRAME];
                for window in 0..windows {
                    let start = window * FRAME / windows;
                    let end = (window + 1) * FRAME / windows;
                    let (mut low, mut high) = (start, start);
                    for index in start + 1..end {
                        if samples[index] < samples[low] {
                            low = index;
                        }
                        if samples[index] > samples[high] {
                            high = index;
                        }
                    }
                    unsafe {
                        target.write(samples[low.min(high)]);
                        target.add(1).write(samples[low.max(high)]);
                        target = target.add(2);
                    }
                }
                if !points.is_multiple_of(2) {
                    unsafe {
                        target.write(samples[FRAME - 1]);
                        target = target.add(1);
                    }
                }
            }
        }
        len as i32
    })
}

/// # Safety
/// A non-null output must be writable for cap bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_aurora_state(
    handle: *const NotaEngine,
    id: i32,
    tables: i32,
    out: *mut u8,
    cap: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(track) = engine.track_index(id) else {
            return 0;
        };
        let Ok(state) = State::read(engine.document(), track) else {
            return 0;
        };
        let bytes = state.encode(tables != 0);
        if !out.is_null() && cap >= bytes.len() as i32 {
            unsafe { copy_output(&bytes, out, cap as usize) };
        }
        bytes.len() as i32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_audio_table_survives_save_and_reopen() {
        use crate::{
            live_midi::nota_track_note_on, nota_engine_create, nota_engine_destroy,
            nota_engine_render_offline_at, track_instrument::nota_engine_add_wavetable_synth_track,
        };
        use std::{ffi::CString, mem::MaybeUninit};

        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("two-cycles.wav");
        let bundle = scratch.path().join("Aurora.nota");
        Audio {
            sample_rate: 48_000,
            frames: (0..2 * FRAME)
                .map(|i| {
                    let cycles = (i / FRAME + 1) as f32;
                    let phase = std::f32::consts::TAU * cycles * (i % FRAME) as f32 / FRAME as f32;
                    [phase.sin() * 0.5; 2]
                })
                .collect(),
        }
        .write_wav_with_channels(&source, 1)
        .unwrap();
        let path = CString::new(source.to_str().unwrap()).unwrap();
        let mut handle = ptr::null_mut();
        assert_eq!(
            unsafe { file::nota_aurora_table_build(path.as_ptr(), &mut handle) },
            0
        );
        assert!(!handle.is_null());
        let mut expected_data = vec![0.0; 2 * FRAME];
        let capacity = expected_data.len() as i64;
        assert_eq!(
            unsafe { nota_aurora_table_frames(handle, expected_data.as_mut_ptr(), capacity) },
            capacity
        );
        assert_ne!(expected_data[..FRAME], expected_data[FRAME..]);

        let read = |engine, track| {
            let mut info = MaybeUninit::uninit();
            assert_eq!(
                unsafe { nota_track_aurora_table_info(engine, track, 0, info.as_mut_ptr()) },
                1
            );
            let info = unsafe { info.assume_init() };
            assert_eq!(
                (info.frames, info.origin, info.use_custom, info.missing),
                (2, 0, 1, 0)
            );
            assert_eq!(info.name, c_name("two-cycles.wav"));
            assert_eq!(
                info.hash,
                ndms_instruments::aurora_table_hash(&expected_data)
            );
            let mut data = vec![0.0; expected_data.len()];
            assert_eq!(
                unsafe {
                    nota_track_aurora_table_read(engine, track, 0, data.as_mut_ptr(), capacity)
                },
                capacity
            );
            assert_eq!(data, expected_data);
        };
        let play = |engine, track| {
            let mut pcm = [0.0_f32; 4096];
            assert_eq!(nota_track_note_on(engine, track, 60, 0.8), NotaResult::Ok);
            assert_eq!(
                unsafe { nota_engine_render_offline_at(engine, pcm.as_mut_ptr(), 2048, 48_000.0) },
                NotaResult::Ok
            );
            assert!(pcm.iter().all(|sample| sample.is_finite()));
            assert!(pcm.iter().any(|sample| sample.abs() > 1e-4));
            pcm
        };

        let engine = nota_engine_create();
        let track = nota_engine_add_wavetable_synth_track(engine);
        assert_eq!(nota_track_aurora_set_table(engine, track, 0, handle, 1), 1);
        nota_aurora_table_free(handle);
        read(engine, track);
        assert!(access(engine, false, false, |engine| {
            ndms_storage::save_as(engine.document(), &bundle).is_ok()
        }));
        let expected_audio = play(engine, track);
        nota_engine_destroy(engine);
        std::fs::remove_file(source).unwrap();

        let reopened = ProjectDocument::open(&bundle).unwrap();
        let engine = nota_engine_create();
        let track = nota_engine_add_wavetable_synth_track(engine);
        assert!(access(engine, false, false, |engine| {
            engine.edit_document(false, |_| Ok((reopened, ()))).is_ok()
        }));
        read(engine, track);
        assert_eq!(play(engine, track), expected_audio);
        nota_engine_destroy(engine);
    }

    #[test]
    fn future_table_state_updates_only_its_parameter_prefix() {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = serde_json::json!([{"type": 1, "instrument": {"kind": 5}}]);
        let document = document.with_manifest(manifest).unwrap();

        let mut current = State::read(&document, 0).unwrap();
        current.params[..4].copy_from_slice(&0.5_f32.to_le_bytes());
        current.params[4..8].copy_from_slice(&0.25_f32.to_le_bytes());
        let table = Arc::new(Table::new(vec![0.5; FRAME], "held table", 1).unwrap());
        current.slots[0].active = true;
        current.slots[0].table = Some(table.clone());
        current.slots[1].table = Some(table);
        let document = current.store(&document, 0).unwrap();
        let saved = current.encode(true);
        let prefix_len = current.params.len();

        let mut incoming = Vec::new();
        incoming.extend(1.5_f32.to_le_bytes());
        incoming.extend(f32::NAN.to_le_bytes());
        incoming.extend([0, 0]);
        let version = incoming.len() + TAG.len();
        incoming.extend(&saved[prefix_len..]);
        incoming[version..version + 4].copy_from_slice(&2_u32.to_le_bytes());

        let imported = apply_state(&document, 0, &incoming).unwrap();
        let after = State::read(&imported, 0).unwrap();
        assert_eq!(&after.params[..4], &1.0_f32.to_le_bytes());
        assert_eq!(&after.params[4..], &current.params[4..]);
        assert_eq!(&after.encode(true)[prefix_len..], &saved[prefix_len..]);
        assert_eq!(after.slots[0].info().serial, current.slots[0].info().serial);

        let imported = apply_state(&imported, 0, &0.125_f32.to_le_bytes()).unwrap();
        let after = State::read(&imported, 0).unwrap();
        assert_eq!(&after.params[..4], &0.125_f32.to_le_bytes());
        assert_eq!(&after.params[4..], &current.params[4..]);
        assert_eq!(after.encode(true), after.params);
    }
}
