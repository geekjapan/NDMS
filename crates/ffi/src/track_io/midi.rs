// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{copy_text, edit_track, kind, read_array, read_text, row};
use crate::{
    NotaEngine, NotaResult, access, change,
    state::{Engine, MASTER_TRACK_ID},
};
use serde_json::{Value, json};
use std::{collections::HashSet, ffi::c_char};

const MAX_INPUT_SOURCES: i32 = 16;
const ALL: u16 = 0xffff;

#[derive(Default)]
struct Route {
    uid: String,
    name: String,
    mask: u16,
}

fn mask(channel: i32) -> u16 {
    if channel == 0 {
        ALL
    } else {
        1 << (channel - 1)
    }
}

fn primary_channel(channels: u16) -> i32 {
    if matches!(channels, 0 | ALL) {
        0
    } else {
        channels.trailing_zeros() as i32 + 1
    }
}

pub(super) fn source_of_uid(uid: &str) -> i32 {
    uid.strip_prefix("source:")
        .and_then(|number| number.parse::<i32>().ok())
        .filter(|source| (0..MAX_INPUT_SOURCES).contains(source))
        .unwrap_or(-1)
}

fn input_list(track: &Value) -> (Option<u16>, Vec<Route>) {
    if let Some(list) = track["midiInputs"].as_array() {
        return (
            None,
            list.iter()
                .filter_map(|entry| {
                    Some(Route {
                        uid: entry["uid"].as_str()?.to_owned(),
                        name: entry["name"].as_str().unwrap_or("").to_owned(),
                        mask: u16::try_from(entry["channels"].as_u64()?).ok()?,
                    })
                })
                .collect(),
        );
    }
    let legacy = track["midiInputChannel"].as_i64().unwrap_or(0).clamp(0, 16) as i32;
    if let Some(uid) = track["midiInputUid"].as_str().filter(|uid| !uid.is_empty()) {
        return (
            None,
            vec![Route {
                uid: uid.to_owned(),
                name: String::new(),
                mask: mask(legacy),
            }],
        );
    }
    let channels = track["midiInputAllChannels"]
        .as_u64()
        .and_then(|mask| u16::try_from(mask).ok())
        .unwrap_or_else(|| mask(legacy));
    (Some(channels), Vec::new())
}

fn write_inputs(
    engine: &mut Engine,
    id: i32,
    all: Option<u16>,
    routes: Vec<Route>,
) -> Result<(), NotaResult> {
    if !kind(engine, id, 1) {
        return Err(NotaResult::InvalidArg);
    }
    edit_track(engine, id, |track| {
        let object = track.as_object_mut().expect("track object");
        object.remove("midiInputUid");
        object.remove("midiInputChannel");
        if let Some(mask) = all {
            ndms_session::MidiInputRouting::write_all_channels(
                object,
                if mask == 0 { ALL } else { mask },
            );
        } else {
            object.remove("midiInputAllChannels");
            object.insert(
                "midiInputs".into(),
                json!(
                    routes
                        .into_iter()
                        .map(|route| {
                            json!({"uid":route.uid,"name":route.name,"channels":route.mask})
                        })
                        .collect::<Vec<_>>()
                ),
            );
        }
    })?;
    crate::live_midi::release_filtered_input(engine, id, None)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_midi_input(
    handle: *mut NotaEngine,
    id: i32,
    source: i32,
    channel: i32,
) -> NotaResult {
    if !(0..=16).contains(&channel) {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        if source == -2 {
            return write_inputs(engine, id, Some(mask(channel)), Vec::new());
        }
        let routes = if (0..MAX_INPUT_SOURCES).contains(&source) {
            vec![Route {
                uid: format!("source:{source}"),
                mask: mask(channel),
                ..Route::default()
            }]
        } else {
            Vec::new()
        };
        write_inputs(engine, id, None, routes)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_midi_input(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(track) = row(engine, id) else {
            return 0;
        };
        let (all, routes) = input_list(track);
        let (source, mask) = if let Some(all) = all {
            (-2, all)
        } else {
            let source = routes
                .iter()
                .map(|route| source_of_uid(&route.uid))
                .filter(|source| *source >= 0)
                .min()
                .unwrap_or(-1);
            (source, routes.first().map_or(ALL, |route| route.mask))
        };
        (source + 2) | (primary_channel(mask) << 8)
    })
}

/// # Safety
/// Non-null uid must be a readable NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_set_midi_input_uid(
    handle: *mut NotaEngine,
    id: i32,
    uid: *const c_char,
    channel: i32,
) -> NotaResult {
    if !(0..=16).contains(&channel) {
        return NotaResult::InvalidArg;
    }
    change(handle, |engine| {
        let uid = unsafe { read_text(uid) }.ok_or(NotaResult::InvalidArg)?;
        if uid.is_empty() {
            return write_inputs(engine, id, Some(mask(channel)), Vec::new());
        }
        write_inputs(
            engine,
            id,
            None,
            vec![Route {
                uid,
                mask: mask(channel),
                ..Route::default()
            }],
        )
    })
}

/// # Safety
/// A non-null output buffer with positive capacity must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_get_midi_input_uid(
    handle: *const NotaEngine,
    id: i32,
    out: *mut c_char,
    capacity: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let uid = row(engine, id)
            .and_then(|track| input_list(track).1.into_iter().next())
            .map(|route| route.uid)
            .unwrap_or_default();
        unsafe { copy_text(&uid, out, capacity) }
    })
}

/// # Safety
/// Each non-null input array must contain count entries, and non-null name/UID pointers
/// must point to readable NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_set_midi_inputs(
    handle: *mut NotaEngine,
    id: i32,
    all: i32,
    all_channels: u16,
    uids: *const *const c_char,
    names: *const *const c_char,
    masks: *const u16,
    count: i32,
) -> NotaResult {
    change(handle, |engine| {
        let uids = unsafe { read_array(uids, count, 4096) }.ok_or(NotaResult::InvalidArg)?;
        let masks = unsafe { read_array(masks, count, 4096) }.ok_or(NotaResult::InvalidArg)?;
        let names = if names.is_null() {
            &[]
        } else {
            unsafe { read_array(names, count, 4096) }.ok_or(NotaResult::InvalidArg)?
        };
        let mut routes: Vec<Route> = Vec::new();
        for (index, (&uid, &mask)) in uids.iter().zip(masks).enumerate() {
            let uid = unsafe { read_text(uid) }.ok_or(NotaResult::InvalidArg)?;
            if uid.is_empty() || mask == 0 {
                continue;
            }
            if let Some(prior) = routes.iter_mut().find(|prior| prior.uid == uid) {
                prior.mask |= mask;
            } else {
                let name =
                    unsafe { read_text(names.get(index).copied().unwrap_or(std::ptr::null())) }
                        .ok_or(NotaResult::InvalidArg)?;
                routes.push(Route { uid, name, mask });
            }
        }
        write_inputs(engine, id, (all != 0).then_some(all_channels), routes)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_midi_input_count(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, -2, -2, |engine| {
        if !kind(engine, id, 1) {
            return -2;
        }
        let (all, routes) = input_list(row(engine, id).expect("instrument row"));
        if all.is_some() {
            -1
        } else {
            routes.len() as i32
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_midi_input_all_channels(handle: *const NotaEngine, id: i32) -> u16 {
    access(handle, 0, 0, |engine| {
        row(engine, id).map_or(0, |track| input_list(track).0.unwrap_or(ALL))
    })
}

/// # Safety
/// Non-null mask must be aligned and writable. Non-null out with positive capacity
/// must be writable for that many bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_midi_input_at(
    handle: *const NotaEngine,
    id: i32,
    index: i32,
    field: i32,
    out: *mut c_char,
    capacity: i32,
    mask: *mut u16,
) -> i32 {
    if index < 0 || !mask.is_null() && !mask.is_aligned() {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Some(track) = row(engine, id) else {
            return -1;
        };
        let (_, routes) = input_list(track);
        let Some(route) = routes.get(index as usize) else {
            return -1;
        };
        if !mask.is_null() {
            unsafe { mask.write(route.mask) };
        }
        unsafe {
            copy_text(
                if field == 1 { &route.name } else { &route.uid },
                out,
                capacity,
            )
        }
    })
}

/// # Safety
/// Non-null uid must be a readable NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_source_of_uid(
    handle: *const NotaEngine,
    uid: *const c_char,
) -> i32 {
    access(handle, -1, -1, |_| {
        unsafe { read_text(uid) }
            .as_deref()
            .map_or(-1, source_of_uid)
    })
}

pub(crate) fn midi_source_indices(track: &Value) -> impl Iterator<Item = usize> + '_ {
    let array = track["midiFromTracks"]
        .as_array()
        .map_or_else(|| std::slice::from_ref(&track["midiFrom"]), Vec::as_slice);
    array
        .iter()
        .filter_map(|value| usize::try_from(value.as_i64()?).ok())
}

fn midi_sources(engine: &Engine, id: i32) -> Vec<i32> {
    let Some(track) = row(engine, id) else {
        return Vec::new();
    };
    let mut sources: Vec<_> = midi_source_indices(track)
        .filter_map(|index| engine.track_id(index))
        .collect();
    for &(slot, source) in engine.orphaned_midi_sources(id) {
        sources.insert(slot.min(sources.len()), source);
    }
    sources
}

fn set_midi_sources(engine: &mut Engine, id: i32, sources: &[i32]) -> Result<(), NotaResult> {
    if !kind(engine, id, 1) {
        return Err(NotaResult::InvalidArg);
    }
    let mut distinct = HashSet::new();
    let mut indices = Vec::with_capacity(sources.len());
    for source in sources {
        if *source == id || !kind(engine, *source, 1) || !distinct.insert(*source) {
            return Err(NotaResult::InvalidArg);
        }
        indices.push(engine.track_index(*source).ok_or(NotaResult::InvalidArg)?);
    }
    let track = row(engine, id).ok_or(NotaResult::InvalidArg)?;
    if !engine.orphaned_midi_sources(id).is_empty()
        && track["midiFromTracks"] == json!(indices)
        && track.get("midiFrom").is_none()
    {
        engine.checkpoint_track(id)?;
    }
    edit_track(engine, id, |track| {
        track["midiFromTracks"] = json!(indices);
        track
            .as_object_mut()
            .expect("track object")
            .remove("midiFrom");
    })?;
    engine.clear_orphaned_midi_sources(id);
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_midi_source(
    handle: *mut NotaEngine,
    id: i32,
    source: i32,
) -> NotaResult {
    change(handle, |engine| {
        let active = source >= 0 && source != id;
        if kind(engine, id, 1) && (!active || kind(engine, source, 1)) {
            set_midi_sources(
                engine,
                id,
                if active {
                    std::slice::from_ref(&source)
                } else {
                    &[]
                },
            )?;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_midi_source(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        midi_sources(engine, id).first().copied().unwrap_or(-1)
    })
}

/// # Safety
/// Non-null sources must address count readable, aligned integers when count is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_set_midi_sources(
    handle: *mut NotaEngine,
    id: i32,
    sources: *const i32,
    count: i32,
) -> NotaResult {
    change(handle, |engine| {
        let sources = unsafe { read_array(sources, count, 256) }.ok_or(NotaResult::InvalidArg)?;
        set_midi_sources(engine, id, sources)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_midi_source_count(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, 0, 0, |engine| midi_sources(engine, id).len() as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_midi_source_at(handle: *const NotaEngine, id: i32, index: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        midi_sources(engine, id)
            .get(index as usize)
            .copied()
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_midi_offset_ms(
    handle: *mut NotaEngine,
    id: i32,
    ms: f64,
) -> NotaResult {
    change(handle, |engine| {
        if engine.track_index(id).is_some() {
            let offset = if ms.is_finite() {
                ms.clamp(-2000.0, 2000.0)
            } else {
                0.0
            };
            if row(engine, id)
                .and_then(|track| track["midiOffsetMs"].as_f64())
                .unwrap_or(0.0)
                != offset
            {
                edit_track(engine, id, |track| track["midiOffsetMs"] = json!(offset))?;
            }
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_get_midi_offset_ms(handle: *const NotaEngine, id: i32) -> f64 {
    access(handle, 0.0, 0.0, |engine| {
        row(engine, id)
            .and_then(|track| track["midiOffsetMs"].as_f64())
            .unwrap_or(0.0)
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
pub enum NotaMainOutputResult {
    Ok = 0,
    InvalidSource = 1,
    InvalidDestination = 2,
    IncompatibleDestination = 3,
    Cycle = 4,
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_main_output(
    handle: *mut NotaEngine,
    id: i32,
    destination: i32,
) -> NotaMainOutputResult {
    use NotaMainOutputResult as Status;
    access(
        handle,
        Status::InvalidSource,
        Status::InvalidSource,
        |engine| {
            let Some(index) = engine.track_index(id) else {
                return Status::InvalidSource;
            };
            let encoded = match destination {
                -2 => None,
                -1 => Some(-1),
                MASTER_TRACK_ID => Some(-2),
                id => {
                    let Some(target) = engine.track_index(id) else {
                        return Status::InvalidDestination;
                    };
                    if kind(engine, id, 1) {
                        return Status::IncompatibleDestination;
                    }
                    Some(target as i64)
                }
            };
            match engine.edit_main_output(index, encoded) {
                Ok(()) => Status::Ok,
                Err(NotaResult::InvalidArg) => Status::Cycle,
                Err(_) => Status::InvalidSource,
            }
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_main_output(handle: *const NotaEngine, id: i32) -> i32 {
    access(handle, -3, -3, |engine| {
        let Some(index) = engine.track_index(id) else {
            return -3;
        };
        if let Some(target) = engine.orphaned_main_output(index) {
            return target;
        }
        match engine.document().manifest()["tracks"][index]["mainOutput"].as_i64() {
            None => -2,
            Some(-2) => MASTER_TRACK_ID,
            Some(index) => usize::try_from(index)
                .ok()
                .and_then(|index| engine.track_id(index))
                .unwrap_or(-1),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bypass_releases_only_the_source_voice_and_keeps_midi_routed() {
        use crate::{
            devices::nota_track_set_device_bypassed,
            live_midi::{nota_track_note_off, nota_track_note_on},
            nota_engine_create, nota_engine_destroy,
            track_instrument::nota_engine_add_instrument_track,
        };
        let handle = nota_engine_create();
        let source = nota_engine_add_instrument_track(handle);
        let receiver = nota_engine_add_instrument_track(handle);
        assert_eq!(
            nota_track_set_midi_source(handle, receiver, source),
            NotaResult::Ok
        );
        let render = || {
            access(handle, None, None, |engine| {
                engine.render(&mut [[0.0; 2]; 256], None, None).unwrap();
                let instruments = engine.instrument_readback()?;
                Some([
                    instruments.sounding_notes(0)?[0],
                    instruments.sounding_notes(1)?[0],
                ])
            })
            .unwrap()
        };
        let bypass = |on| nota_track_set_device_bypassed(handle, source, -1, on);
        let a = 1u64 << 60;
        let b = 1u64 << 61;
        assert_eq!(nota_track_note_on(handle, source, 60, 0.8), NotaResult::Ok);
        assert_eq!(render(), [a, a]);
        assert_eq!(bypass(1), NotaResult::Ok);
        assert_eq!(render(), [0, a]);
        assert_eq!(nota_track_note_on(handle, source, 61, 0.8), NotaResult::Ok);
        assert_eq!(render(), [0, a | b]);
        assert_eq!(bypass(0), NotaResult::Ok);
        assert_eq!(render(), [0, a | b]);
        assert_eq!(nota_track_note_off(handle, source, 60), NotaResult::Ok);
        assert_eq!(render(), [0, b]);
        assert_eq!(nota_track_note_off(handle, source, 61), NotaResult::Ok);
        assert_eq!(bypass(1), NotaResult::Ok);
        assert_eq!(render(), [0, 0]);
        nota_engine_destroy(handle);
    }

    #[test]
    fn removed_midi_sources_keep_ids_and_order_without_leaving_graph_edges() {
        let mut engine = Engine::new();
        let tracks: Vec<_> = (0..4)
            .map(|_| engine.add_track_row(json!({"type": 1})).unwrap())
            .collect();
        let [first, second, third, destination] = tracks[..] else {
            unreachable!()
        };
        set_midi_sources(&mut engine, destination, &[third, first, second]).unwrap();

        engine.remove_track(first).unwrap();
        engine.remove_track(third).unwrap();
        assert_eq!(midi_sources(&engine, destination), [third, first, second]);
        assert_eq!(
            row(&engine, destination).unwrap()["midiFromTracks"],
            json!([engine.track_index(second).unwrap()])
        );

        engine.undo().unwrap();
        assert!(engine.track_index(third).is_some());
        assert_eq!(midi_sources(&engine, destination), [third, first, second]);
        engine.redo().unwrap();
        assert!(engine.track_index(third).is_none());
        assert_eq!(midi_sources(&engine, destination), [third, first, second]);

        set_midi_sources(&mut engine, destination, &[second]).unwrap();
        assert_eq!(midi_sources(&engine, destination), [second]);
        engine.undo().unwrap();
        assert_eq!(midi_sources(&engine, destination), [third, first, second]);
    }
}
