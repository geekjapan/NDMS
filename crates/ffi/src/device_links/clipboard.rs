// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Clipboard and cross-track edit semantics follow EngineDeviceTransfer.cpp.

use super::paths::{self, Address};
use super::*;
use crate::{NotaEngine, access};

#[derive(Clone)]
struct Entry {
    family: Family,
    row: Value,
    nested_keys: Vec<Value>,
    nested_cc: Vec<Value>,
    at: usize,
}

#[derive(Default)]
pub(crate) struct Clipboard(Vec<Entry>);

fn entry(engine: &Engine, source: LinkOwner, family: Family, index: i32) -> Option<Entry> {
    let node = bus(engine.document().manifest(), source);
    if family == Family::Instrument && !instrument_track(engine.document().manifest(), source) {
        return None;
    }
    let mut row = family.pick(node, index)?.clone();
    let to_track_id = |row: &mut Value, key: &str| {
        let value = read_i32(row, key, -1);
        if value >= 0 {
            row[key] = json!(engine.track_id(value as usize).unwrap_or(-1));
        }
    };
    to_track_id(&mut row, "sidechainSource");
    let at = usize::try_from(index).unwrap_or(0);
    let host = family.host(at);
    let mut nested_keys: Vec<_> = list(node, "nestedSidechains")
        .iter()
        .filter(|key| read_i32(key, "host", 0) == host)
        .cloned()
        .collect();
    for key in &mut nested_keys {
        to_track_id(key, "source");
    }
    let nested_cc = list(node, "nestedCcRoutes")
        .iter()
        .filter(|route| read_i32(route, "host", 0) == host)
        .cloned()
        .collect();
    Some(Entry {
        family,
        row,
        nested_keys,
        nested_cc,
        at,
    })
}

fn capture(engine: &mut Engine, track: i32, family: Family, index: i32) -> bool {
    let Some(clip) = owner(engine, track).and_then(|source| entry(engine, source, family, index))
    else {
        return false;
    };
    engine.device_clipboard.0 = vec![clip];
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_copy_device(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> NotaResult {
    access(handle, INVALID, INVALID, |engine| {
        if capture(engine, track, Family::Effect, index) {
            NotaResult::Ok
        } else {
            INVALID
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_copy_midi_effect(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> NotaResult {
    access(handle, INVALID, INVALID, |engine| {
        if capture(engine, track, Family::Midi, index) {
            NotaResult::Ok
        } else {
            INVALID
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_copy_instrument(handle: *mut NotaEngine, track: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(capture(engine, track, Family::Instrument, 0))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_clipboard_kind(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        match engine.device_clipboard.0.as_slice() {
            [] => 0,
            [clip] => match clip.family {
                Family::Effect => 1,
                Family::Midi => 2,
                Family::Instrument => 3,
            },
            _ => 4,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_clipboard_count(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        engine.device_clipboard.0.len() as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_device_clipboard_sidechain(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        match engine.device_clipboard.0.as_slice() {
            [clip] if clip.family == Family::Effect => {
                i32::from(read_i32(&clip.row, "sidechainSource", -1) >= 0)
            }
            _ => 0,
        }
    })
}

unsafe fn indices<'a>(values: *const i32, count: i32) -> Option<&'a [i32]> {
    if values.is_null() || count <= 0 {
        return Some(&[]);
    }
    if !values.is_aligned() || count > 65_536 {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(values, count as usize) })
}

/// # Safety
/// Each non-null array points to its stated number of initialized indices.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_copy_devices(
    handle: *mut NotaEngine,
    track: i32,
    midi: *const i32,
    midi_n: i32,
    instrument: i32,
    effects: *const i32,
    effects_n: i32,
) -> i32 {
    let Some(midi) = (unsafe { indices(midi, midi_n) }) else {
        return -1;
    };
    let Some(effects) = (unsafe { indices(effects, effects_n) }) else {
        return -1;
    };
    access(handle, -1, -1, |engine| {
        let Some(source) = owner(engine, track) else {
            return -1;
        };
        let mut midi = midi.to_vec();
        let mut effects = effects.to_vec();
        midi.sort_unstable();
        effects.sort_unstable();
        let mut entries = Vec::new();
        for (family, indices) in [
            (Family::Midi, midi.as_slice()),
            (Family::Instrument, if instrument != 0 { &[0] } else { &[] }),
            (Family::Effect, effects.as_slice()),
        ] {
            for &index in indices {
                let Some(clip) = entry(engine, source, family, index) else {
                    return -1;
                };
                entries.push(clip);
            }
        }
        if entries.is_empty() {
            return -1;
        }
        let count = entries.len() as i32;
        engine.device_clipboard.0 = entries;
        count
    })
}

fn position(count: usize, index: i32) -> usize {
    usize::try_from(index)
        .ok()
        .filter(|&index| index <= count)
        .unwrap_or(count)
}

fn restore_keys(clip: &mut Entry, engine: &Engine, target: LinkOwner, clear_self: bool) -> bool {
    let mut cleared = false;
    let mut restore = |row: &mut Value, source: &str, part: &str| {
        let id = read_i32(row, source, -1);
        if id < 0 {
            return;
        }
        let resolved = engine.track_index(id);
        let valid = resolved.filter(|index| !clear_self || LinkOwner::Track(*index) != target);
        row[source] = json!(valid.map_or(-1, |index| index as i32));
        if valid.is_none() {
            row[part] = json!(-1);
            cleared = true;
        }
    };
    restore(&mut clip.row, "sidechainSource", "sidechainPart");
    for row in &mut clip.nested_keys {
        restore(row, "source", "part");
    }
    cleared
}

fn only_host(row: &Value, host: i32) -> bool {
    read_i32(row, "host", 0) == host
}

fn place(
    manifest: &mut Value,
    target: LinkOwner,
    mut clip: Entry,
    index: i32,
    retain_cc: bool,
) -> Result<usize, NotaResult> {
    let family = clip.family;
    let at = if family == Family::Instrument {
        0
    } else {
        position(list(bus(manifest, target), family.field()).len(), index)
    };
    if family == Family::Instrument {
        let node = bus_mut(manifest, target)?;
        for field in ["nestedSidechains", "nestedCcRoutes"] {
            paths::retain(node, field, |row| !only_host(row, -1))?;
        }
        node["instrument"] = clip.row;
    } else {
        let mapper = paths::insert(family, at, 1);
        paths::remap(manifest, target, &mapper)?;
        if family == Family::Midi {
            let target = if retain_cc {
                paths::cc_address(&clip.row, false).and_then(mapper)
            } else {
                None
            };
            paths::set_cc_address(&mut clip.row, false, target);
        }
        list_mut(bus_mut(manifest, target)?, family.field())?.insert(at, clip.row);
    }
    let node = bus_mut(manifest, target)?;
    for mut row in clip.nested_keys {
        row["host"] = json!(family.host(at));
        list_mut(node, "nestedSidechains")?.push(row);
    }
    if retain_cc {
        for mut row in clip.nested_cc {
            if let Some(mut destination) = paths::cc_address(&row, true)
                && destination.family == family
            {
                if destination.index == clip.at && destination.chain.is_some() {
                    destination.index = at;
                } else if family != Family::Instrument && destination.index >= at {
                    destination.index += 1;
                }
                paths::set_cc_address(&mut row, true, Some(destination));
            }
            row["host"] = json!(family.host(at));
            list_mut(node, "nestedCcRoutes")?.push(row);
        }
    }
    Ok(at)
}

fn paste_one(engine: &mut Engine, track: i32, family: Family, index: i32) -> i32 {
    let [clip] = engine.device_clipboard.0.as_slice() else {
        return -1;
    };
    if clip.family != family {
        return -1;
    }
    let mut clip = clip.clone();
    let Some(target) = owner(engine, track) else {
        return if family == Family::Instrument { -2 } else { -1 };
    };
    if family != Family::Effect && !instrument_track(engine.document().manifest(), target) {
        return if family == Family::Instrument { -2 } else { -1 };
    }
    restore_keys(&mut clip, engine, target, false);
    engine
        .edit_manifest(|manifest| place(manifest, target, clip, index, true))
        .map_or(-1, |index| index as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_paste_device(handle: *mut NotaEngine, track: i32, index: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        paste_one(engine, track, Family::Effect, index)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_paste_midi_effect(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        paste_one(engine, track, Family::Midi, index)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_paste_instrument(handle: *mut NotaEngine, track: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        paste_one(engine, track, Family::Instrument, 0)
    })
}

fn duplicate(engine: &mut Engine, track: i32, family: Family, index: i32) -> i32 {
    let Some(target) = owner(engine, track) else {
        return -1;
    };
    let Some(mut clip) = entry(engine, target, family, index) else {
        return -1;
    };
    restore_keys(&mut clip, engine, target, false);
    engine
        .edit_manifest(|manifest| place(manifest, target, clip, index.saturating_add(1), true))
        .map_or(-1, |index| index as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_duplicate_device(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        duplicate(engine, track, Family::Effect, index)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_duplicate_midi_effect(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        duplicate(engine, track, Family::Midi, index)
    })
}

/// # Safety
/// A non-null skipped-count pointer has writable, properly aligned storage for one integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_paste_devices(
    handle: *mut NotaEngine,
    track: i32,
    midi: i32,
    effects: i32,
    skipped: *mut i32,
) -> i32 {
    if !optional_out(skipped) {
        return -1;
    }
    unsafe { write_out(skipped, 0) };
    access(handle, -1, -1, |engine| {
        let Some(target) = owner(engine, track) else {
            return -1;
        };
        if engine.device_clipboard.0.is_empty() {
            return -1;
        }
        let mut clips = engine.device_clipboard.0.clone();
        let count = clips.len();
        let can_insert = instrument_track(engine.document().manifest(), target);
        clips.retain(|clip| clip.family == Family::Effect || can_insert);
        let pasted = clips.len();
        unsafe { write_out(skipped, (count - pasted) as i32) };
        if pasted == 0 {
            return 0;
        }
        for clip in &mut clips {
            restore_keys(clip, engine, target, true);
        }
        engine
            .edit_manifest(|manifest| {
                let (mut midi, mut effects) = (midi, effects);
                for clip in clips {
                    match clip.family {
                        Family::Midi => {
                            midi = place(manifest, target, clip, midi, false)? as i32 + 1
                        }
                        Family::Effect => {
                            effects = place(manifest, target, clip, effects, false)? as i32 + 1
                        }
                        Family::Instrument => {
                            place(manifest, target, clip, 0, false)?;
                        }
                    }
                }
                Ok(pasted as i32)
            })
            .unwrap_or(-3)
    })
}

/// # Safety
/// A non-null flags pointer has writable, properly aligned storage for one integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_transfer_device(
    handle: *mut NotaEngine,
    source: i32,
    family: i32,
    index: i32,
    dest: i32,
    at: i32,
    keep_source: i32,
    flags: *mut i32,
) -> i32 {
    if !optional_out(flags) {
        return -1;
    }
    unsafe { write_out(flags, 0) };
    access(handle, -1, -1, |engine| {
        let Some(family) = Family::from_code(family) else {
            return -1;
        };
        let (Some(src), Some(dst)) = (owner(engine, source), owner(engine, dest)) else {
            return -1;
        };
        if src == dst {
            return -1;
        }
        let Some(mut clip) = entry(engine, src, family, index) else {
            return -1;
        };
        if family != Family::Effect && !instrument_track(engine.document().manifest(), dst) {
            return -2;
        }
        let keep = keep_source != 0;
        let mut result_flags = i32::from(restore_keys(&mut clip, engine, dst, true));
        if family == Family::Midi && paths::cc_address(&clip.row, false).is_some() {
            result_flags |= 2;
        }
        let previous = clip.at;
        let build = |manifest: &mut Value| {
            let lanes: Vec<_> = if keep {
                Vec::new()
            } else {
                list(bus(manifest, src), "automation")
                    .iter()
                    .filter(|lane| {
                        paths::automation_address(lane)
                            .is_some_and(|path| path.family == family && path.index == previous)
                    })
                    .cloned()
                    .collect()
            };
            if !keep && family != Family::Instrument {
                let node = bus_mut(manifest, src)?;
                list_mut(node, family.field())?.remove(previous);
                if paths::remap(manifest, src, paths::erase(family, previous))? {
                    result_flags |= 2;
                }
            }
            let at = place(manifest, dst, clip, at, false)?;
            for mut lane in lanes {
                if let Some(path) = paths::automation_address(&lane) {
                    paths::set_automation_address(&mut lane, Address { index: at, ..path });
                    let lanes = list_mut(bus_mut(manifest, dst)?, "automation")?;
                    if family == Family::Instrument
                        && path.chain.is_none()
                        && let Some(old) = lanes.iter_mut().find(|old| {
                            paths::automation_address(old) == Some(path)
                                && old["target"] == lane["target"]
                                && ((lane["pluginParamId"].is_null()
                                    && old["paramIndex"] == lane["paramIndex"])
                                    || (!lane["pluginParamId"].is_null()
                                        && old["pluginParamId"] == lane["pluginParamId"]))
                        })
                    {
                        *old = lane;
                    } else {
                        lanes.push(lane);
                    }
                }
            }
            Ok(at)
        };
        let result = if !keep && family == Family::Instrument {
            crate::tracks::remove_edited(engine, source, |document| {
                let mut manifest = document.manifest().clone();
                let at = build(&mut manifest)?;
                Ok((manifest, at))
            })
            .map(|index| (index, result_flags | 4))
        } else {
            engine
                .edit_manifest(build)
                .map(|index| (index, result_flags))
        };
        result.map_or(-3, |(index, value)| {
            unsafe { write_out(flags, value) };
            index as i32
        })
    })
}
