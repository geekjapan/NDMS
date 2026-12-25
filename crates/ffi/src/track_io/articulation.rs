// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{edit_track, kind, read_array, row};
use crate::{NotaEngine, NotaResult, access, change};
use serde_json::{Value, json};
use std::{
    ffi::c_char,
    mem::{align_of, offset_of, size_of},
    ptr,
};

const MAX_JSON: usize = 16 * 1024 * 1024;
const ORIGINAL_JSON: &str = "abiArticulationMapJson";

#[repr(C)]
pub struct NotaArticulationEntry {
    id: i32,
    trigger_mode: i32,
    offset_ms: f64,
    lead_ms: f64,
    action_start: i32,
    action_count: i32,
}

#[repr(C)]
pub struct NotaArticulationAction {
    kind: i32,
    channel: i32,
    data1: i32,
    data2: i32,
}

const _: () = {
    assert!(size_of::<NotaArticulationEntry>() == 32);
    assert!(align_of::<NotaArticulationEntry>() == 8);
    assert!(offset_of!(NotaArticulationEntry, id) == 0);
    assert!(offset_of!(NotaArticulationEntry, trigger_mode) == 4);
    assert!(offset_of!(NotaArticulationEntry, offset_ms) == 8);
    assert!(offset_of!(NotaArticulationEntry, lead_ms) == 16);
    assert!(offset_of!(NotaArticulationEntry, action_start) == 24);
    assert!(offset_of!(NotaArticulationEntry, action_count) == 28);
    assert!(size_of::<NotaArticulationAction>() == 16);
    assert!(align_of::<NotaArticulationAction>() == 4);
    assert!(offset_of!(NotaArticulationAction, kind) == 0);
    assert!(offset_of!(NotaArticulationAction, channel) == 4);
    assert!(offset_of!(NotaArticulationAction, data1) == 8);
    assert!(offset_of!(NotaArticulationAction, data2) == 12);
};

fn compile(
    default: i32,
    entries: &[NotaArticulationEntry],
    actions: &[NotaArticulationAction],
) -> Option<Value> {
    let actions = actions.iter().map(|action| {
        let kind = match action.kind {
            0 => "keyswitch",
            1 => "controlChange",
            2 => "programChange",
            3 => "bankSelectMsb",
            4 => "bankSelectLsb",
            _ => return None,
        };
        if !(0..=16).contains(&action.channel)
            || !(0..=127).contains(&action.data1)
            || !(0..=127).contains(&action.data2)
        {
            return None;
        }
        Some(json!({"kind":kind,"channel":action.channel,"data1":action.data1,"data2":action.data2}))
    }).collect::<Option<Vec<_>>>()?;
    let mut previous = 0;
    let mut default_found = default == 0;
    let entries = entries
        .iter()
        .map(|entry| {
            let trigger = match entry.trigger_mode {
                0 => "latching",
                1 => "momentary",
                _ => return None,
            };
            if !(previous + 1..=i32::from(u16::MAX)).contains(&entry.id)
                || !(-2000.0..=2000.0).contains(&entry.offset_ms)
                || !(0.0..=2000.0).contains(&entry.lead_ms)
            {
                return None;
            }
            previous = entry.id;
            default_found |= entry.id == default;
            let start = usize::try_from(entry.action_start).ok()?;
            let end = start.checked_add(usize::try_from(entry.action_count).ok()?)?;
            Some(json!({
                "id":entry.id, "trigger":trigger, "noteOffsetMs":entry.offset_ms,
                "triggerLeadMs":entry.lead_ms, "actions":actions.get(start..end)?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    default_found.then(|| json!({
        "format":"nota-articulation-map", "version":1, "defaultArticulationId":default, "articulations":entries,
    }))
}

/// # Safety
/// Each non-null pointer must refer to the corresponding readable entry, action or text array.
/// The JSON input is length-delimited UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_set_articulation_map(
    handle: *mut NotaEngine,
    id: i32,
    default: i32,
    entries: *const NotaArticulationEntry,
    entry_count: i32,
    actions: *const NotaArticulationAction,
    action_count: i32,
    original: *const c_char,
    original_len: i32,
) -> NotaResult {
    change(handle, |engine| {
        if !kind(engine, id, 1) {
            return Err(NotaResult::InvalidArg);
        }
        let entries =
            unsafe { read_array(entries, entry_count, 4096) }.ok_or(NotaResult::InvalidArg)?;
        let actions =
            unsafe { read_array(actions, action_count, 65536) }.ok_or(NotaResult::InvalidArg)?;
        let original = unsafe { read_array(original.cast::<u8>(), original_len, MAX_JSON) }
            .and_then(|text| std::str::from_utf8(text).ok())
            .ok_or(NotaResult::InvalidArg)?;
        let map = compile(default, entries, actions).ok_or(NotaResult::InvalidArg)?;
        edit_track(engine, id, |track| {
            track["articulationMap"] = map;
            track[ORIGINAL_JSON] = json!(original);
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_clear_articulation_map(
    handle: *mut NotaEngine,
    id: i32,
) -> NotaResult {
    change(handle, |engine| {
        if !kind(engine, id, 1) {
            return Err(NotaResult::InvalidArg);
        }
        edit_track(engine, id, |track| {
            let object = track.as_object_mut().expect("track object");
            object.remove("articulationMap");
            object.remove(ORIGINAL_JSON);
        })
    })
}

/// # Safety
/// A non-null output buffer with positive capacity must have at least that many writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_get_articulation_map_json(
    handle: *const NotaEngine,
    id: i32,
    out: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(track) = row(engine, id) else {
            return 0;
        };
        let serialized;
        let json = if let Some(original) = track[ORIGINAL_JSON].as_str() {
            original
        } else if !track["articulationMap"].is_null() {
            serialized = track["articulationMap"].to_string();
            &serialized
        } else {
            return 0;
        };
        let Ok(length) = i32::try_from(json.len()) else {
            return 0;
        };
        if !out.is_null() && capacity >= length {
            unsafe { ptr::copy_nonoverlapping(json.as_ptr(), out.cast(), json.len()) };
        }
        length
    })
}
