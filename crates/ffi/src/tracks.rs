// SPDX-License-Identifier: AGPL-3.0-only
// Track and routing behavior follows Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

pub(crate) mod identity;
pub(crate) mod send_history;

use crate::{
    NotaEngine, NotaResult, access, change,
    state::{Engine, MASTER_TRACK_ID},
};

const RETURN_BUSES: usize = 4;

fn tracks(manifest: &Value) -> &[Value] {
    manifest["tracks"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn track(engine: &Engine, id: i32) -> Option<&Value> {
    let index = engine.track_index(id)?;
    Some(&engine.document().manifest()["tracks"][index])
}

fn kind(track: &Value) -> i64 {
    track["type"].as_i64().unwrap_or(0)
}

fn return_index(track: &Value) -> Option<usize> {
    (kind(track) == 2)
        .then(|| {
            track["returnIndex"]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .filter(|&index| index < RETURN_BUSES)
        })
        .flatten()
}

fn return_count(manifest: &Value) -> usize {
    tracks(manifest).iter().filter(|row| kind(row) == 2).count()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_group_track(handle: *mut NotaEngine) -> i32 {
    access(handle, -1, -1, |engine| {
        engine
            .add_track_row(json!({"type":3,"groupId":-1,"volume":1,"pan":0}))
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_return_track(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        let count = return_count(engine.document().manifest());
        if count >= RETURN_BUSES {
            return 0;
        }
        engine
            .add_track_row(json!({"type":2,"returnIndex":count,"groupId":-1,"volume":1,"pan":0}))
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_return_track_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        return_count(engine.document().manifest()) as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_return_index(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        track(engine, id)
            .and_then(return_index)
            .map_or(-1, |index| index as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_color(handle: *mut NotaEngine, id: i32, color: i32) -> NotaResult {
    change(handle, |engine| {
        if id == MASTER_TRACK_ID {
            engine.edit_manifest(|manifest| {
                let master = manifest
                    .as_object_mut()
                    .ok_or(NotaResult::InvalidArg)?
                    .entry("master")
                    .or_insert_with(|| json!({}));
                master
                    .as_object_mut()
                    .ok_or(NotaResult::InvalidArg)?
                    .insert("colorIndex".into(), json!(color));
                Ok(())
            })
        } else {
            engine.set_track_field(id, "colorIndex", json!(color))
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_color(handle: *mut NotaEngine, id: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        let row = if id == MASTER_TRACK_ID {
            &engine.document().manifest()["master"]
        } else {
            let Some(track) = track(engine, id) else {
                return -1;
            };
            track
        };
        row["colorIndex"]
            .as_i64()
            .and_then(|color| i32::try_from(color).ok())
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_piano_fold(
    handle: *mut NotaEngine,
    id: i32,
    on: i32,
) -> NotaResult {
    change(handle, |engine| {
        let index = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
        engine.edit_live_manifest(|manifest| {
            let node = &mut manifest["tracks"][index];
            let on = on != 0;
            if node["pianoFold"].as_bool().unwrap_or(false) != on {
                node["pianoFold"] = json!(on);
            }
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_piano_fold(handle: *mut NotaEngine, id: i32) -> i32 {
    get_flag(handle, id, "pianoFold")
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_edit_link(
    handle: *mut NotaEngine,
    id: i32,
    on: i32,
) -> NotaResult {
    change(handle, |engine| {
        let row = track(engine, id).ok_or(NotaResult::InvalidArg)?;
        if kind(row) != 3 {
            return Err(NotaResult::InvalidArg);
        }
        let on = on != 0;
        if row["editLink"].as_bool().unwrap_or(false) == on {
            return Ok(());
        }
        engine.set_track_field(id, "editLink", json!(on))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_edit_link(handle: *mut NotaEngine, id: i32) -> i32 {
    get_flag(handle, id, "editLink")
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_cue(handle: *mut NotaEngine, id: i32, on: i32) -> NotaResult {
    change(handle, |engine| {
        engine.set_track_field(id, "cue", json!(on != 0))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_cue(handle: *const NotaEngine, id: i32) -> i32 {
    get_flag(handle, id, "cue")
}

fn get_flag(handle: *const NotaEngine, id: i32, field: &str) -> i32 {
    access(handle, -1, -1, |engine| {
        track(engine, id).map_or(-1, |row| i32::from(row[field].as_bool().unwrap_or(false)))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_track_group(
    handle: *mut NotaEngine,
    id: i32,
    group: i32,
) -> NotaResult {
    change(handle, |engine| {
        let index = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
        if kind(&engine.document().manifest()["tracks"][index]) == 2 || group == id {
            return Err(NotaResult::InvalidArg);
        }
        let parent = if group < 0 {
            -1
        } else {
            let index = engine.track_index(group).ok_or(NotaResult::InvalidArg)?;
            if kind(&engine.document().manifest()["tracks"][index]) != 3 {
                return Err(NotaResult::InvalidArg);
            }
            index as i32
        };
        engine.edit_manifest(|manifest| {
            let row = &mut manifest["tracks"][index];
            if row["groupId"].as_i64().unwrap_or(-1) != i64::from(parent) {
                row["groupId"] = json!(parent);
                validate_routes(manifest)?;
            }
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_send(
    handle: *mut NotaEngine,
    id: i32,
    bus: i32,
    level: f32,
) -> NotaResult {
    change(handle, |engine| {
        let Some(bus) = usize::try_from(bus).ok().filter(|&bus| bus < RETURN_BUSES) else {
            return Ok(());
        };
        let Some(index) = engine.track_index(id) else {
            return Ok(());
        };
        if !level.is_finite() {
            return Ok(());
        }
        let current = send_level(&engine.document().manifest()["tracks"][index], bus);
        let result = engine.edit_live_manifest(|m| {
            set_send(&mut m["tracks"][index], bus, level)?;
            if (current == 0.) != (level == 0.) {
                validate_main_routes(m)?;
            }
            Ok(())
        });
        if result == Err(NotaResult::InvalidArg) {
            Ok(())
        } else {
            result
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_send(handle: *const NotaEngine, id: i32, bus: i32) -> f32 {
    if !(0..RETURN_BUSES as i32).contains(&bus) {
        return 0.;
    }
    access(handle, 0., 0., |engine| {
        track(engine, id).map_or(0., |row| send_level(row, bus as usize))
    })
}

/// # Safety
/// For nonzero count, each input must contain count initialized and aligned elements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_set_send_connections(
    handle: *mut NotaEngine,
    id: i32,
    returns: *const i32,
    levels: *const f32,
    count: i32,
) -> NotaResult {
    let Ok(count) = usize::try_from(count) else {
        return NotaResult::InvalidArg;
    };
    if count > RETURN_BUSES
        || count != 0 && (!valid_range(returns, count) || !valid_range(levels, count))
    {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        let index = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
        if count == 0 {
            return Ok(());
        }
        // SAFETY: caller guarantees both initialized inputs and their lifetime.
        let returns = unsafe { std::slice::from_raw_parts(returns, count) };
        let levels = unsafe { std::slice::from_raw_parts(levels, count) };
        let mut seen = [false; RETURN_BUSES];
        let mut connections = Vec::with_capacity(count);
        for (&target, &level) in returns.iter().zip(levels) {
            let bus = track(engine, target)
                .and_then(return_index)
                .ok_or(NotaResult::InvalidArg)?;
            if !level.is_finite() || std::mem::replace(&mut seen[bus], true) {
                return Err(NotaResult::InvalidArg);
            }
            let row = &engine.document().manifest()["tracks"][index];
            let before = send_level(row, bus);
            if before != level {
                connections.push((target, bus, before, level));
            }
        }
        let changes = connections
            .iter()
            .map(|&(target, _, before, after)| {
                ((id, target), send_history::SendChange { before, after })
            })
            .collect();
        engine.edit_send_connections(changes, |manifest| {
            for (_, bus, _, level) in connections {
                set_send(&mut manifest["tracks"][index], bus, level)?;
            }
            validate_main_routes(manifest)
        })
    })
}

fn send_level(row: &Value, bus: usize) -> f32 {
    row["sends"][bus].as_f64().unwrap_or(0.) as f32
}

fn set_send(row: &mut Value, bus: usize, level: f32) -> Result<(), NotaResult> {
    if send_level(row, bus) == level {
        return Ok(());
    }
    let slots = row
        .as_object_mut()
        .ok_or(NotaResult::InvalidArg)?
        .entry("sends")
        .or_insert_with(|| json!([0, 0, 0, 0]));
    let slots = slots.as_array_mut().ok_or(NotaResult::InvalidArg)?;
    if slots.len() <= bus {
        slots.resize(bus + 1, json!(0));
    }
    slots[bus] = json!(level);
    Ok(())
}

fn valid_range<T>(ptr: *const T, count: usize) -> bool {
    count <= isize::MAX as usize / std::mem::size_of::<T>() && !ptr.is_null() && ptr.is_aligned()
}

fn main_edges(manifest: &Value) -> Vec<Vec<usize>> {
    let rows = tracks(manifest);
    let mut edges = vec![Vec::new(); rows.len()];
    let returns = rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| return_index(row).map(|bus| (bus, index)))
        .collect::<Vec<_>>();
    for (index, row) in rows.iter().enumerate() {
        let as_index = |field: &str| row[field].as_u64().and_then(|id| usize::try_from(id).ok());
        let group = as_index("groupId");
        if let Some(route) = if row["mainOutput"].is_null() {
            group
        } else {
            as_index("mainOutput")
        } {
            edges[index].push(route);
        }
        for &(bus, target) in &returns {
            if send_level(row, bus) != 0. {
                edges[index].push(target);
            }
        }
    }
    edges
}

pub(crate) fn validate_main_routes(manifest: &Value) -> Result<(), NotaResult> {
    acyclic(&main_edges(manifest))
}

fn validate_routes(manifest: &Value) -> Result<(), NotaResult> {
    let rows = tracks(manifest);
    let mut groups = vec![Vec::new(); rows.len()];
    let mut edges = main_edges(manifest);
    for (index, row) in rows.iter().enumerate() {
        if let Some(group) = row["groupId"]
            .as_u64()
            .and_then(|id| usize::try_from(id).ok())
        {
            groups[index].push(group);
        }
        for fx in row["devices"].as_array().into_iter().flatten() {
            if let Some(source) = fx["sidechainSource"]
                .as_u64()
                .and_then(|source| usize::try_from(source).ok())
            {
                let source_edges = edges.get_mut(source).ok_or(NotaResult::InvalidArg)?;
                // Whole-track detectors can read the previous block in a cycle.
                if fx["sidechainPart"].as_u64().is_some() {
                    source_edges.push(index);
                }
            }
        }
    }
    acyclic(&groups)?;
    acyclic(&edges)
}

fn acyclic(edges: &[Vec<usize>]) -> Result<(), NotaResult> {
    let mut degree = vec![0usize; edges.len()];
    for &target in edges.iter().flatten() {
        *degree.get_mut(target).ok_or(NotaResult::InvalidArg)? += 1;
    }
    let mut open = degree
        .iter()
        .enumerate()
        .filter(|(_, count)| **count == 0)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let mut visited = 0;
    while let Some(index) = open.pop() {
        visited += 1;
        for &target in &edges[index] {
            degree[target] -= 1;
            if degree[target] == 0 {
                open.push(target);
            }
        }
    }
    if visited == edges.len() {
        Ok(())
    } else {
        Err(NotaResult::InvalidArg)
    }
}

mod layout;
mod sidechain;
pub(crate) use layout::{TrackClipboard, remove_edited};

pub(crate) fn remove_single(engine: &mut Engine, id: i32) -> Result<(), NotaResult> {
    remove_edited(engine, id, |document| Ok((document.manifest().clone(), ())))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_move_track(
    handle: *mut NotaEngine,
    id: i32,
    destination: i32,
) -> NotaResult {
    change(handle, |engine| layout::reorder(engine, id, destination))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_duplicate_track(handle: *mut NotaEngine, id: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        layout::duplicate_single(engine, id, false).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_track_like(handle: *mut NotaEngine, id: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        layout::duplicate_single(engine, id, true).unwrap_or(-1)
    })
}

/// # Safety
/// ids must address count initialized, properly aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_create_group(
    handle: *mut NotaEngine,
    ids: *const i32,
    count: i32,
) -> i32 {
    // SAFETY: caller supplies count initialized i32s.
    let Some(ids) = (unsafe { track_ids(ids, count) }) else {
        return -1;
    };
    access(handle, -1, -1, |engine| {
        layout::create_group(engine, ids).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_ungroup(handle: *mut NotaEngine, group: i32) -> NotaResult {
    change(handle, |engine| layout::ungroup(engine, group))
}

/// # Safety
/// ids must address count initialized i32s. A non-null output with positive cap must point
/// to cap writable, aligned i32s and must be writable after reading the input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_duplicate_tracks(
    handle: *mut NotaEngine,
    ids: *const i32,
    count: i32,
    out: *mut i32,
    cap: i32,
) -> i32 {
    if !valid_output(out, cap) {
        return -1;
    }
    // SAFETY: caller guarantees the input. Copy it before the potentially overlapping output.
    let Some(ids) = (unsafe { track_ids(ids, count) }).map(<[i32]>::to_vec) else {
        return -1;
    };
    access(handle, -1, -1, |engine| {
        let Ok(result) = layout::duplicate_many(engine, &ids) else {
            return -1;
        };
        // SAFETY: caller guarantees a validated optional output.
        unsafe { write_ids(out, cap, &result) }
    })
}

/// # Safety
/// ids must address count initialized, properly aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_remove_tracks(
    handle: *mut NotaEngine,
    ids: *const i32,
    count: i32,
) -> NotaResult {
    // SAFETY: caller supplies count initialized i32s.
    let Some(ids) = (unsafe { track_ids(ids, count) }) else {
        return NotaResult::InvalidArg;
    };
    change(handle, |engine| layout::remove(engine, ids))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_copy(handle: *mut NotaEngine, id: i32) -> NotaResult {
    change(handle, |engine| {
        engine.track_clipboard = Some(TrackClipboard::copy(engine, &[id])?);
        Ok(())
    })
}

/// # Safety
/// ids must address count initialized, properly aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_copy_many(
    handle: *mut NotaEngine,
    ids: *const i32,
    count: i32,
) -> NotaResult {
    // SAFETY: caller supplies count initialized i32s.
    let Some(ids) = (unsafe { track_ids(ids, count) }) else {
        return NotaResult::InvalidArg;
    };
    change(handle, |engine| {
        engine.track_clipboard = Some(TrackClipboard::copy(engine, ids)?);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_has_clipboard(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.track_clipboard.is_some())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_paste(handle: *mut NotaEngine) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(clipboard) = engine.track_clipboard.clone() else {
            return -1;
        };
        layout::paste(engine, &clipboard, -1, false)
            .ok()
            .and_then(|ids| ids.first().copied())
            .unwrap_or(-1)
    })
}

/// # Safety
/// A non-null output with positive cap must address cap writable, properly aligned i32 values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_paste_after(
    handle: *mut NotaEngine,
    after: i32,
    out: *mut i32,
    cap: i32,
) -> i32 {
    if !valid_output(out, cap) {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Some(clipboard) = engine.track_clipboard.clone() else {
            return -1;
        };
        let Ok(result) = layout::paste(engine, &clipboard, after, false) else {
            return -1;
        };
        // SAFETY: caller guarantees a validated optional output.
        unsafe { write_ids(out, cap, &result) }
    })
}

unsafe fn track_ids<'a>(ids: *const i32, count: i32) -> Option<&'a [i32]> {
    let count = usize::try_from(count).ok()?;
    if count == 0 || !valid_range(ids, count) {
        return None;
    }
    // SAFETY: caller gives an initialized slice for the duration of the call.
    Some(unsafe { std::slice::from_raw_parts(ids, count) })
}

fn valid_output(out: *mut i32, cap: i32) -> bool {
    out.is_null() || cap <= 0 || valid_range(out, cap as usize)
}

unsafe fn write_ids(out: *mut i32, cap: i32, ids: &[i32]) -> i32 {
    if !out.is_null() && cap > 0 {
        // SAFETY: output is caller-provided and result is independently allocated.
        unsafe {
            std::ptr::copy_nonoverlapping(ids.as_ptr(), out, ids.len().min(cap as usize));
        }
    }
    ids.len() as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_routing_object_id(
    handle: *const NotaEngine,
    id: i32,
    rack: i32,
    chain: i32,
    kind: i32,
    slot: i32,
) -> u64 {
    access(handle, 0, 0, |engine| {
        engine
            .routing_identities
            .query(id, rack, chain, kind, slot)
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_instrument_id(handle: *const NotaEngine, id: i32) -> i64 {
    nota_routing_object_id(handle, id, -1, -1, 0, -1) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_id(handle: *const NotaEngine, id: i32, slot: i32) -> i64 {
    nota_routing_object_id(handle, id, -1, -1, 1, slot) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_id(
    handle: *const NotaEngine,
    id: i32,
    rack: i32,
    chain: i32,
) -> i64 {
    if chain < 0 {
        return 0;
    }
    nota_routing_object_id(handle, id, rack, chain, 3, -1) as i64
}
