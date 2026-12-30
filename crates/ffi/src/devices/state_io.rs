// SPDX-License-Identifier: AGPL-3.0-only
// Device state encoding follows Nota's pinned native device registry.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ffi::{CStr, c_char};
use std::fs::File;
use std::io::Read;
use std::ptr;

use ndms_project::ProjectDocument;
use serde_json::Value;

use super::{audio_code, device, device_mut, midi, node_index};
use crate::state::Engine;
use crate::{NotaEngine, NotaResult, access, change};

const LIMIT: usize = ndms_project::MAX_RACK_STATE_BYTES;

pub(super) fn load_bytes(doc: &ProjectDocument, row: &Value) -> Result<Vec<u8>, NotaResult> {
    let Some(reference) = row["state"].as_str() else {
        if audio_code(row) == Some(28) {
            return Ok(crate::custom::empty_state(ndms_custom::Kind::Audio));
        }
        if row["kind"].as_i64() == Some(7) {
            return Ok(crate::custom::empty_state(ndms_custom::Kind::Midi));
        }
        return Ok(Vec::new());
    };
    let path = doc
        .resolve_bundle_file(reference)
        .map_err(|_| NotaResult::InvalidArg)?;
    let file = File::open(path).map_err(|_| NotaResult::InvalidArg)?;
    let mut data = Vec::new();
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| NotaResult::InvalidArg)?;
    if data.len() > LIMIT {
        return Err(NotaResult::InvalidArg);
    }
    Ok(data)
}

fn bind_state(
    doc: &ProjectDocument,
    bytes: &[u8],
    maximum: usize,
) -> Result<(ProjectDocument, Value), NotaResult> {
    if bytes.is_empty() {
        return Ok((doc.clone(), Value::Null));
    }
    let (doc, reference) = doc
        .with_plugin_state_within(bytes, maximum)
        .map_err(|_| NotaResult::InvalidArg)?;
    Ok((doc, Value::String(reference)))
}

fn set_audio_state(
    engine: &mut Engine,
    track: i32,
    index: i32,
    bytes: &[u8],
    checkpoint: bool,
) -> Result<(), NotaResult> {
    let node = node_index(engine, track).ok_or(NotaResult::InvalidArg)?;
    if device(node.read(engine.document().manifest()), index).and_then(audio_code) == Some(28) {
        return crate::custom::restore_legacy(engine, track, 0, index, bytes, checkpoint);
    }
    let rate = engine.sample_rate();
    engine.edit_document(checkpoint, |doc| {
        let row = device(node.read(doc.manifest()), index).ok_or(NotaResult::InvalidArg)?;
        let mut spec = row.clone();
        spec["state"] = Value::Null;
        spec["bypassed"] = Value::Bool(false);
        if audio_code(row) == Some(5) {
            if bytes.is_empty() {
                return Err(NotaResult::InvalidArg);
            }
            ndms_racks::RackState::decode(ndms_racks::RackKind::Audio, bytes)
                .map_err(|_| NotaResult::InvalidArg)?;
        } else {
            ndms_effects::Effect::prepare_with_state(&spec, Some(bytes), rate, 128)
                .map_err(|_| NotaResult::InvalidArg)?;
        }
        let maximum = match audio_code(row) {
            Some(15) => ndms_project::MAX_STRATA_STATE_BYTES,
            Some(5) => ndms_project::MAX_RACK_STATE_BYTES,
            _ => ndms_project::MAX_STATE_BYTES,
        };
        let (doc, reference) = bind_state(doc, bytes, maximum)?;
        let mut manifest = doc.manifest().clone();
        device_mut(node.get_mut(&mut manifest), index).ok_or(NotaResult::InvalidArg)?["state"] =
            reference;
        Ok((
            doc.with_manifest(manifest)
                .map_err(|_| NotaResult::InvalidArg)?,
            (),
        ))
    })
}

/// # Safety
/// An output supplied with positive capacity must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_get_state(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    output: *mut u8,
    capacity: i32,
) -> i32 {
    if index < 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        crate::plugin_host::rack_editor::capture_rack(engine, track, index);
        let doc = engine.document();
        let bytes = node_index(engine, track)
            .and_then(|node| device(node.read(doc.manifest()), index))
            .and_then(|row| load_bytes(doc, row).ok())
            .unwrap_or_default();
        let size = bytes.len() as i32;
        if size > 0 && capacity >= size && !output.is_null() {
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
        }
        size
    })
}

unsafe fn input_bytes<'a>(data: *const u8, size: i32) -> Option<&'a [u8]> {
    let count = usize::try_from(size).ok()?;
    if count == 0 {
        return Some(&[]);
    }
    if count > LIMIT || data.is_null() {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(data, count) })
}

/// # Safety
/// For a positive size, data is readable for that many bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_device_set_state(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    data: *const u8,
    size: i32,
) {
    if index >= 0
        && let Some(bytes) = unsafe { input_bytes(data, size) }
    {
        let _ = change(handle, |engine| {
            set_audio_state(engine, track, index, bytes, false)
        });
    }
}

/// # Safety
/// An output supplied with positive capacity must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_effect_get_state(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    output: *mut u8,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        engine.keep_played_parameters();
        let bytes = midi::row(engine, track, index)
            .and_then(|row| load_bytes(engine.document(), row).ok())
            .unwrap_or_default();
        if !output.is_null() && capacity > 0 && !bytes.is_empty() {
            unsafe {
                ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len().min(capacity as usize))
            };
        }
        bytes.len() as i32
    })
}

/// # Safety
/// For a positive size, data is readable for that many bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_effect_set_state(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    data: *const u8,
    size: i32,
    checkpoint: i32,
) -> NotaResult {
    let Some(bytes) = (unsafe { input_bytes(data, size) }) else {
        return NotaResult::InvalidArg;
    };
    change(handle, |engine| {
        let row = midi::row(engine, track, index).ok_or(NotaResult::InvalidArg)?;
        if row["kind"].as_i64() == Some(7) {
            return crate::custom::restore_legacy(engine, track, 1, index, bytes, checkpoint != 0);
        }
        if row["kind"].as_i64() != Some(6) {
            return if bytes.is_empty() {
                Ok(())
            } else {
                Err(NotaResult::InvalidArg)
            };
        }
        crate::midi_rack::validate_midi_rack_state(bytes)?;
        let node = node_index(engine, track).ok_or(NotaResult::InvalidArg)?;
        engine.edit_document(checkpoint != 0, |doc| {
            let (doc, reference) = bind_state(doc, bytes, ndms_project::MAX_STATE_BYTES)?;
            let mut manifest = doc.manifest().clone();
            node.get_mut(&mut manifest)["midiEffects"][index as usize]["state"] = reference;
            Ok((
                doc.with_manifest(manifest)
                    .map_err(|_| NotaResult::InvalidArg)?,
                (),
            ))
        })
    })
}

const ANNOTATIONS: usize = 16;

fn annotations(bytes: &[u8]) -> Option<[String; ANNOTATIONS]> {
    let mut notes: [String; ANNOTATIONS] = Default::default();
    if !bytes.is_empty() {
        let mut bytes = bytes.strip_prefix(b"NEQ1")?;
        for text in &mut notes {
            let (length, rest) = bytes.split_first_chunk::<2>()?;
            let (field, rest) = rest.split_at_checked(u16::from_le_bytes(*length) as usize)?;
            *text = std::str::from_utf8(field).ok()?.into();
            bytes = rest;
        }
        if !bytes.is_empty() {
            return None;
        }
    }
    Some(notes)
}

fn encode_annotations(notes: &[String; ANNOTATIONS]) -> Vec<u8> {
    if notes.iter().all(String::is_empty) {
        return Vec::new();
    }
    let mut bytes = b"NEQ1".to_vec();
    for note in notes {
        bytes.extend_from_slice(&(note.len() as u16).to_le_bytes());
        bytes.extend_from_slice(note.as_bytes());
    }
    bytes
}

fn clean(text: &str, length: usize, multiline: bool) -> String {
    let output: String = text
        .chars()
        .filter_map(|ch| match ch {
            '\n' if multiline => Some('\n'),
            '\t' | '\n' => Some(' '),
            '\0'..='\u{001f}' | '\u{007f}' => None,
            _ => Some(ch),
        })
        .take(length)
        .collect();
    if output.trim_matches([' ', '\n']).is_empty() {
        String::new()
    } else if multiline {
        output
    } else {
        output.trim_matches(' ').into()
    }
}

/// # Safety
/// Non-null label and note pointers refer to valid NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_eq_set_band_text(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    band: i32,
    label: *const c_char,
    note: *const c_char,
) -> i32 {
    if !(0..8).contains(&band) {
        return 0;
    }
    let read = |input: *const c_char| {
        if input.is_null() {
            Some("")
        } else {
            unsafe { CStr::from_ptr(input) }.to_str().ok()
        }
    };
    let (Some(label), Some(note)) = (read(label), read(note)) else {
        return 0;
    };
    access(handle, 0, 0, |engine| {
        let doc = engine.document();
        let Some(row) =
            node_index(engine, track).and_then(|node| device(node.read(doc.manifest()), index))
        else {
            return 0;
        };
        if !matches!(audio_code(row), Some(0 | 13)) {
            return 0;
        }
        let Ok(before) = load_bytes(doc, row) else {
            return 0;
        };
        let Some(mut notes) = annotations(&before) else {
            return 0;
        };
        notes[2 * band as usize] = clean(label, 24, false);
        notes[2 * band as usize + 1] = clean(note, 2000, true);
        let after = encode_annotations(&notes);
        i32::from(after != before && set_audio_state(engine, track, index, &after, true).is_ok())
    })
}

/// # Safety
/// An output supplied with positive capacity must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_eq_band_text(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    band: i32,
    which: i32,
    output: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let doc = engine.document();
        let bytes = node_index(engine, track)
            .and_then(|node| device(node.read(doc.manifest()), index))
            .filter(|row| matches!(audio_code(row), Some(0 | 13)))
            .and_then(|row| load_bytes(doc, row).ok());
        let note = bytes
            .and_then(|bytes| annotations(&bytes))
            .map_or_else(String::new, |notes| {
                notes[2 * band.clamp(0, 7) as usize + usize::from(which != 0)].clone()
            });
        let full = note.len();
        if !output.is_null() && capacity > 0 {
            let n = full.min(capacity as usize - 1);
            unsafe {
                ptr::copy_nonoverlapping(note.as_ptr(), output.cast(), n);
                ptr::write(output.add(n), 0);
            }
        }
        full as i32
    })
}
