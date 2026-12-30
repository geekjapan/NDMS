// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Clipboard and cross-track edit semantics follow EngineDeviceTransfer.cpp.

use super::paths::{self, Address};
use super::*;
use crate::tracks::identity::{Edit, List, RoutingIdentities, with_edit};
use crate::{NotaEngine, access};
use ndms_racks::{Child, Payload};

#[derive(Clone)]
struct Entry {
    family: Family,
    row: Value,
    nested_keys: Vec<Value>,
    nested_cc: Vec<Value>,
    at: usize,
    inline_state: Vec<u8>,
    inline_preview: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct Clipboard(Vec<Entry>);

pub(crate) enum RackClip {
    Audio(Child),
    Midi(Child, Option<Value>),
    Instrument,
}

impl Clipboard {
    pub(crate) fn capture_child(
        engine: &mut Engine,
        track: i32,
        address: (i32, i32, i32),
        child: &Child,
        midi: bool,
    ) -> bool {
        let Some(bytes) = child.payload.bytes() else {
            return false;
        };
        let family = if midi { Family::Midi } else { Family::Effect };
        let kind_field = if midi { "kind" } else { "builtinKind" };
        let (host, chain, slot) = address;
        let Some(source) = owner(engine, track) else {
            return false;
        };
        let node = bus(engine.document().manifest(), source);
        let mut row = json!({(kind_field): child.kind, "params": child.params, "bypassed": child.bypassed,
            "pluginId": child.plugin_id});
        let route = list(
            node,
            if midi {
                "nestedCcRoutes"
            } else {
                "nestedSidechains"
            },
        )
        .iter()
        .find(|route| {
            read_i32(route, "host", -2) == host
                && read_i32(route, "chain", -1) == chain
                && read_i32(route, if midi { "index" } else { "slot" }, -1) == slot
        });
        if let Some(route) = route {
            if midi {
                paths::set_cc_address(&mut row, false, paths::cc_address(route, true));
                row["ccDestParam"] = json!(read_i32(route, "param", -1));
                row["ccDepth"] = json!(read_f32(route, "depth", 1.0));
            } else {
                row["sidechainSource"] = json!(
                    usize::try_from(read_i32(route, "source", -1))
                        .ok()
                        .and_then(|index| engine.track_id(index))
                        .unwrap_or(-1)
                );
                row["sidechainPart"] = json!(read_i32(route, "part", -1));
            }
        }
        engine.device_clipboard.0 = vec![Entry {
            family,
            row,
            nested_keys: Vec::new(),
            nested_cc: Vec::new(),
            at: 0,
            inline_state: bytes.to_vec(),
            inline_preview: child.preview.clone(),
        }];
        true
    }

    pub(crate) fn rack_clips(
        &self,
        document: &ProjectDocument,
    ) -> Result<Vec<RackClip>, NotaResult> {
        self.0
            .iter()
            .map(|entry| entry.rack_clip(document))
            .collect()
    }
}

pub(crate) fn place_rack_midi_route(
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    chain: i32,
    slot: usize,
    mut route: Value,
) -> Result<(), NotaResult> {
    route["host"] = json!(host);
    route["chain"] = json!(chain);
    route["index"] = json!(slot);
    list_mut(bus_mut(manifest, owner)?, "nestedCcRoutes")?.push(route);
    Ok(())
}

impl Entry {
    fn rack_clip(&self, document: &ProjectDocument) -> Result<RackClip, NotaResult> {
        let kind_field = match self.family {
            Family::Instrument => return Ok(RackClip::Instrument),
            Family::Midi => "kind",
            Family::Effect => "builtinKind",
        };
        let bytes = if self.inline_state.is_empty() {
            raw_state(document, &self.row)?
        } else {
            self.inline_state.clone()
        };
        let params = self.row["params"]
            .as_array()
            .map(|params| {
                params
                    .iter()
                    .map(|value| value.as_f64().map(|value| value as f32).ok_or(INVALID))
                    .collect()
            })
            .transpose()?
            .unwrap_or_default();
        let preview = if self.inline_preview.is_empty() {
            raw_state(document, &json!({"state": self.row["preview"]}))?
        } else {
            self.inline_preview.clone()
        };
        let child = Child {
            kind: read_i32(&self.row, kind_field, -1),
            plugin_id: self.row["pluginId"].as_str().unwrap_or_default().to_owned(),
            bypassed: self.row["bypassed"].as_bool().unwrap_or_default(),
            params,
            payload: Payload::Bytes(bytes),
            preview,
            damaged: None,
        };
        if self.family == Family::Effect {
            return Ok(RackClip::Audio(child));
        }
        let route = paths::cc_address(&self.row, false).map(|address| {
            let mut route = json!({"param": read_i32(&self.row, "ccDestParam", -1),
                "depth": read_f32(&self.row, "ccDepth", 1.0)});
            paths::set_cc_address(&mut route, true, Some(address));
            route
        });
        Ok(RackClip::Midi(child, route))
    }

    fn stage(&mut self, document: &mut ProjectDocument) -> Result<(), NotaResult> {
        for (field, bytes) in [
            ("state", &self.inline_state),
            ("preview", &self.inline_preview),
        ] {
            if !bytes.is_empty() {
                let (updated, path) = document.with_plugin_state(bytes).map_err(|_| INVALID)?;
                *document = updated;
                self.row[field] = json!(path);
            }
        }
        Ok(())
    }
}

fn entry(
    engine: &mut Engine,
    source: LinkOwner,
    family: Family,
    index: i32,
    copy: bool,
) -> Option<Entry> {
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    let inline_state = if copy && family == Family::Effect {
        let track = match source {
            LinkOwner::Master => MASTER_TRACK_ID,
            LinkOwner::Track(i) => engine.track_id(i)?,
        };
        crate::plugin_host::copy_effect_state(engine, track, index)
            .ok()?
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    let inline_state = Vec::new();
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
        inline_state,
        inline_preview: Vec::new(),
    })
}

fn capture(engine: &mut Engine, track: i32, family: Family, index: i32) -> bool {
    let Some(clip) =
        owner(engine, track).and_then(|source| entry(engine, source, family, index, true))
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
                let Some(clip) = entry(engine, source, family, index, true) else {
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
            if !retain_cc {
                paths::set_cc_address(&mut clip.row, false, None);
            } else if let Some(address) = paths::cc_address(&clip.row, false) {
                paths::set_cc_address(&mut clip.row, false, mapper(address));
            }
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

fn inserted_identity(ids: &mut RoutingIdentities, track: i32, family: Family, index: usize) {
    if family == Family::Instrument {
        ids.replace_instrument(track, None);
    } else {
        ids.edit(
            List::Top {
                track,
                midi: family == Family::Midi,
            },
            Edit::Insert(index),
        );
    }
}

fn paste_one(engine: &mut Engine, track: i32, family: Family, index: i32) -> i32 {
    let [clip] = engine.device_clipboard.0.as_slice() else {
        return -1;
    };
    if clip.family != family {
        return -1;
    }
    let clip = clip.clone();
    let Some(target) = owner(engine, track) else {
        return if family == Family::Instrument { -2 } else { -1 };
    };
    if family != Family::Effect && !instrument_track(engine.document().manifest(), target) {
        return if family == Family::Instrument { -2 } else { -1 };
    }
    place_one(engine, track, target, clip, index)
}

fn place_one(
    engine: &mut Engine,
    track: i32,
    target: LinkOwner,
    mut clip: Entry,
    index: i32,
) -> i32 {
    let family = clip.family;
    restore_keys(&mut clip, engine, target, false);
    engine
        .edit_document_with_routing(
            |document| {
                let mut document = document.clone();
                clip.stage(&mut document)?;
                let mut manifest = document.manifest().clone();
                let index = place(&mut manifest, target, clip, index, true)?;
                Ok((
                    document.with_manifest(manifest).map_err(|_| INVALID)?,
                    index,
                ))
            },
            |ids, index| inserted_identity(ids, track, family, *index),
        )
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
    let Some(clip) = entry(engine, target, family, index, true) else {
        return -1;
    };
    place_one(engine, track, target, clip, index.saturating_add(1))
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
            .edit_document_with_routing(
                |document| {
                    let mut document = document.clone();
                    let mut manifest = document.manifest().clone();
                    let (mut midi, mut effects) = (midi, effects);
                    let mut insertions = Vec::with_capacity(clips.len());
                    for mut clip in clips {
                        clip.stage(&mut document)?;
                        let family = clip.family;
                        let at = match family {
                            Family::Midi => {
                                let at = place(&mut manifest, target, clip, midi, false)?;
                                midi = at as i32 + 1;
                                at
                            }
                            Family::Effect => {
                                let at = place(&mut manifest, target, clip, effects, false)?;
                                effects = at as i32 + 1;
                                at
                            }
                            Family::Instrument => place(&mut manifest, target, clip, 0, false)?,
                        };
                        insertions.push((family, at));
                    }
                    Ok((
                        document.with_manifest(manifest).map_err(|_| INVALID)?,
                        insertions,
                    ))
                },
                |ids, insertions| {
                    for &(family, position) in insertions {
                        inserted_identity(ids, track, family, position);
                    }
                },
            )
            .map(|insertions| insertions.len() as i32)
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
        let Some(mut clip) = entry(engine, src, family, index, keep_source != 0) else {
            return -1;
        };
        if family != Family::Effect && !instrument_track(engine.document().manifest(), dst) {
            return -2;
        }
        let keep = keep_source != 0;
        let mut initial_flags = i32::from(restore_keys(&mut clip, engine, dst, true));
        if family == Family::Midi && paths::cc_address(&clip.row, false).is_some() {
            initial_flags |= 2;
        }
        let previous = clip.at;
        let build = |manifest: &mut Value, clip: Entry| {
            let mut result_flags = initial_flags;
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
            Ok((at, result_flags))
        };
        let adjust = |ids: &mut RoutingIdentities, (index, _): &(usize, i32)| {
            if keep {
                inserted_identity(ids, dest, family, *index);
            } else {
                let midi = match family {
                    Family::Instrument => None,
                    Family::Effect => Some(false),
                    Family::Midi => Some(true),
                };
                ids.transfer_top(source, dest, midi, previous, *index);
            }
        };
        let result = if !keep && family == Family::Instrument {
            with_edit(
                engine,
                |engine| {
                    crate::tracks::remove_edited(engine, source, |document| {
                        let mut manifest = document.manifest().clone();
                        let result = build(&mut manifest, clip)?;
                        Ok((manifest, result))
                    })
                    .map(|(index, flags)| (index, flags | 4))
                },
                adjust,
            )
        } else {
            engine.edit_document_with_routing(
                |document| {
                    let mut document = document.clone();
                    clip.stage(&mut document)?;
                    let mut manifest = document.manifest().clone();
                    let result = build(&mut manifest, clip)?;
                    Ok((
                        document.with_manifest(manifest).map_err(|_| INVALID)?,
                        result,
                    ))
                },
                adjust,
            )
        };
        result.map_or(-3, |(index, value)| {
            unsafe { write_out(flags, value) };
            index as i32
        })
    })
}
