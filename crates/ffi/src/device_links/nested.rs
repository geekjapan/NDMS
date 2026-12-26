// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_racks::{Child, RackState};

use super::*;
use crate::{NotaEngine, access, rack::read_rack};

#[derive(Clone, Copy)]
struct Key {
    source: i32,
    part: i32,
    pre: i32,
    gain: f32,
    mix: f32,
}

fn key_fields(value: &Value, nested: bool) -> Key {
    let (source, part, pre, gain, mix) = if nested {
        ("source", "part", "tapPre", "gainDb", "mix")
    } else {
        (
            "sidechainSource",
            "sidechainPart",
            "sidechainTapPre",
            "sidechainGain",
            "sidechainMix",
        )
    };
    Key {
        source: read_i32(value, source, -1),
        part: read_i32(value, part, -1),
        pre: i32::from(value[pre].as_bool().unwrap_or(false)),
        gain: read_f32(value, gain, 0.0),
        mix: read_f32(value, mix, 1.0),
    }
}

fn row_matches(value: &Value, host: i32, chain: i32, slot: i32, slot_field: &str) -> bool {
    read_i32(value, "host", 0) == host
        && read_i32(value, "chain", 0) == chain
        && read_i32(value, slot_field, 0) == slot
}

fn matches_sidechain(value: &Value, host: i32, chain: i32, slot: i32) -> bool {
    row_matches(value, host, chain, slot, "slot")
}

fn read_key(engine: &Engine, track: i32, host: i32, chain: i32, slot: i32) -> Option<Key> {
    let node = bus(engine.document().manifest(), owner(engine, track)?);
    let kind = sidechain_kind(engine, track, host, chain, slot)?;
    let mut key = if chain == -1 {
        key_fields(flat_child(node, slot)?, false)
    } else {
        let row = list(node, "nestedSidechains")
            .iter()
            .find(|row| matches_sidechain(row, host, chain, slot));
        let mut key = key_fields(row.unwrap_or(&Value::Null), true);
        if row.is_none() && slot >= 0 {
            key.pre = i32::from(ndms_effects::builtin_default_sidechain_tap_pre(kind));
        }
        key
    };
    key.source = usize::try_from(key.source)
        .ok()
        .and_then(|index| engine.track_id(index))
        .unwrap_or(-1);
    if key.source < 0 {
        key.part = -1;
    } else if !part_exists(engine, key.source, key.part) {
        key.part = -2;
    }
    Some(key)
}

fn flat_child(node: &Value, slot: i32) -> Option<&Value> {
    match slot {
        -1 => Family::Instrument.pick(node, 0),
        _ => Family::Effect.pick(node, slot),
    }
}

fn in_chain(rack: &RackState, chain: i32, slot: i32, midi: bool) -> Option<&Child> {
    let chain = rack.chains.get(usize::try_from(chain).ok()?)?;
    if midi {
        chain.midi.get(usize::try_from(slot).ok()?)
    } else if slot == -1 {
        (chain.instrument.kind >= 0 || !chain.instrument.plugin_id.is_empty())
            .then_some(&chain.instrument)
    } else {
        chain.effects.get(usize::try_from(slot).ok()?)
    }
}

fn sidechain_kind(engine: &Engine, track: i32, host: i32, chain: i32, slot: i32) -> Option<i32> {
    if chain == -1 {
        let node = bus(engine.document().manifest(), owner(engine, track)?);
        let child = flat_child(node, slot)?;
        return Some(read_i32(
            child,
            if slot == -1 { "kind" } else { "builtinKind" },
            0,
        ));
    }
    Some(in_chain(&read_rack(engine, track, host).ok()?, chain, slot, false)?.kind)
}

fn wants_midi(engine: &Engine, track: i32, host: i32, chain: i32, slot: i32, kind: i32) -> bool {
    if matches!(kind, 10 | 27 | 30) {
        return true;
    }
    if kind != 19 {
        return false;
    }
    let shutter = |params: &[f32]| {
        params.get(24).copied().unwrap_or(0.0) >= 0.5
            && params.get(16).copied().unwrap_or(0.0) >= 0.25
    };
    if chain >= 0 {
        return read_rack(engine, track, host)
            .ok()
            .and_then(|rack| {
                in_chain(&rack, chain, slot, false).map(|child| shutter(&child.params))
            })
            .unwrap_or(false);
    }
    false
}

pub(crate) fn part_exists(engine: &Engine, track: i32, part: i32) -> bool {
    if part == -1 {
        return engine.track_index(track).is_some();
    }
    let Some(index) = engine.track_index(track) else {
        return false;
    };
    let count = match read_i32(
        &engine.document().manifest()["tracks"][index]["instrument"],
        "kind",
        0,
    ) {
        3 | 4 => read_rack(engine, track, -1).map_or(0, |rack| rack.chains.len()),
        12 => 8,
        _ => 0,
    };
    usize::try_from(part).is_ok_and(|index| index < count)
}

fn set_key(engine: &mut Engine, track: i32, host: i32, chain: i32, slot: i32, mut key: Key) -> i32 {
    let Some(consumer_owner) = owner(engine, track) else {
        return -1;
    };
    let Some(kind) = sidechain_kind(engine, track, host, chain, slot) else {
        return -1;
    };
    if !(0..=1).contains(&key.pre)
        || !key.gain.is_finite()
        || !(0.0..=1.0).contains(&key.mix)
        || (slot >= 0 && key.part >= 0 && wants_midi(engine, track, host, chain, slot, kind))
    {
        return -1;
    }
    if key.source >= 0 {
        if !part_exists(engine, key.source, key.part) {
            return -1;
        }
        let Some(source) = engine.track_index(key.source) else {
            return -1;
        };
        key.source = source as i32;
    } else {
        key.source = -1;
        key.part = -1;
    }
    if slot == -1 {
        (key.pre, key.gain, key.mix) = (0, 0.0, 1.0);
    }
    let mut candidate = engine.document().manifest().clone();
    let Ok(consumer) = bus_mut(&mut candidate, consumer_owner) else {
        return -1;
    };
    if chain == -1 {
        let row = if slot == -1 {
            &mut consumer["instrument"]
        } else {
            &mut consumer["devices"][slot as usize]
        };
        row["sidechainSource"] = json!(key.source);
        row["sidechainPart"] = json!(key.part);
        row["sidechainTapPre"] = json!(key.pre != 0);
        row["sidechainGain"] = json!(key.gain);
        row["sidechainMix"] = json!(key.mix);
    } else {
        let Ok(routes) = list_mut(consumer, "nestedSidechains") else {
            return -1;
        };
        let row = keyed_row(routes, host, chain, slot, "slot");
        row["source"] = json!(key.source);
        row["part"] = json!(key.part);
        row["tapPre"] = json!(key.pre != 0);
        row["gainDb"] = json!(key.gain);
        row["mix"] = json!(key.mix);
    }
    if sidechain_routes(&candidate).len() > SIDECHAIN_CAPACITY {
        return -2;
    }
    engine
        .edit_live_manifest(|manifest| {
            *manifest = candidate;
            Ok(())
        })
        .map_or(-1, |()| 0)
}

fn keyed_row<'a>(
    rows: &'a mut Vec<Value>,
    host: i32,
    chain: i32,
    slot: i32,
    slot_field: &str,
) -> &'a mut Value {
    if let Some(index) = rows
        .iter()
        .position(|row| row_matches(row, host, chain, slot, slot_field))
    {
        return &mut rows[index];
    }
    let mut row = json!({"host":host,"chain":chain});
    row[slot_field] = json!(slot);
    rows.push(row);
    rows.last_mut().unwrap()
}

/// # Safety
/// Every non-null output points to writable, properly aligned storage for one value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_sidechain(
    handle: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    source: *mut i32,
    pre: *mut i32,
    gain: *mut f32,
    mix: *mut f32,
) -> i32 {
    if ![source, pre].into_iter().all(optional_out) || ![gain, mix].into_iter().all(optional_out) {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Some(key) = read_key(engine, track, host, chain, slot) else {
            return -1;
        };
        unsafe {
            write_out(source, key.source);
            write_out(pre, key.pre);
            write_out(gain, key.gain);
            write_out(mix, key.mix);
        }
        0
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_set_sidechain(
    handle: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    source: i32,
    pre: i32,
    gain: f32,
    mix: f32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        set_key(
            engine,
            track,
            host,
            chain,
            slot,
            Key {
                source,
                part: -1,
                pre,
                gain,
                mix,
            },
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_accepts_sidechain(
    handle: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        if slot < 0 || chain < 0 {
            return 0;
        }
        i32::from(
            sidechain_kind(engine, track, host, chain, slot)
                .and_then(|kind| ndms_effects::builtin_accepts_sidechain(kind as u32))
                .unwrap_or(false),
        )
    })
}

/// # Safety
/// A non-null output points to writable, properly aligned storage for one part index.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_sidechain_part(
    handle: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    part: *mut i32,
) -> i32 {
    if !optional_out(part) {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Some(key) = read_key(engine, track, host, chain, slot) else {
            return -1;
        };
        unsafe { write_out(part, key.part) };
        0
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_set_sidechain_part(
    handle: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    part: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(mut key) =
            read_key(engine, track, host, chain, slot).filter(|key| key.source >= 0)
        else {
            return -1;
        };
        key.part = part;
        set_key(engine, track, host, chain, slot, key)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_set_sidechain_key(
    handle: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    source: i32,
    part: i32,
    pre: i32,
    gain: f32,
    mix: f32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        set_key(
            engine,
            track,
            host,
            chain,
            slot,
            Key {
                source,
                part,
                pre,
                gain,
                mix,
            },
        )
    })
}

/// # Safety
/// Every non-null output points to writable, properly aligned storage for one value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_midi_cc_dest(
    handle: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    index: i32,
    device: *mut i32,
    dest_chain: *mut i32,
    dest_slot: *mut i32,
    param: *mut i32,
    depth: *mut f32,
) -> i32 {
    if ![device, dest_chain, dest_slot, param]
        .into_iter()
        .all(optional_out)
        || !optional_out(depth)
    {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Some(owner) = owner(engine, track).filter(|_| host > DRUM_BASE) else {
            return -1;
        };
        let Ok(rack) = read_rack(engine, track, host) else {
            return -1;
        };
        let Some(child) = in_chain(&rack, chain, index, true) else {
            return -1;
        };
        let row = list(bus(engine.document().manifest(), owner), "nestedCcRoutes")
            .iter()
            .find(|row| row_matches(row, host, chain, index, "index"))
            .unwrap_or(&Value::Null);
        unsafe {
            write_out(device, read_i32(row, "destDevice", -2));
            write_out(dest_chain, read_i32(row, "destChain", -1));
            write_out(dest_slot, read_i32(row, "destSlot", -1));
            write_out(param, read_i32(row, "param", -1));
            write_out(
                depth,
                read_f32(row, "depth", if child.kind == 0 { 1.0 } else { 0.0 }),
            );
        }
        0
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_midi_set_cc_dest(
    handle: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    index: i32,
    device: i32,
    dest_chain: i32,
    dest_slot: i32,
    param: i32,
    depth: f32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Some(owner) = owner(engine, track).filter(|_| host > DRUM_BASE) else {
            return -1;
        };
        let Ok(rack) = read_rack(engine, track, host) else {
            return -1;
        };
        let Some(child) = in_chain(&rack, chain, index, true) else {
            return -1;
        };
        if !depth.is_finite()
            || (dest_chain >= 0
                && read_rack(engine, track, device)
                    .ok()
                    .is_none_or(|rack| dest_chain as usize >= rack.chains.len()))
        {
            return -1;
        }
        if child.kind != 0 {
            return 0;
        }
        engine
            .edit_live_manifest(|manifest| {
                let rows = list_mut(bus_mut(manifest, owner)?, "nestedCcRoutes")?;
                let row = keyed_row(rows, host, chain, index, "index");
                row["destDevice"] = json!(device);
                row["destChain"] = json!(dest_chain.max(-1));
                row["destSlot"] = json!(if dest_chain >= 0 { dest_slot } else { -1 });
                row["param"] = json!(param);
                row["depth"] = json!(depth.clamp(0.0, 1.0));
                Ok(())
            })
            .map_or(-1, |()| 0)
    })
}
