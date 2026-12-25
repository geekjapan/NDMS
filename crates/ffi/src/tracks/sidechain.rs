// SPDX-License-Identifier: AGPL-3.0-only
// Sidechain address and settings contract follows Nota EngineRouting.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::HashSet;
use std::ptr;

use super::{tracks, validate_routes};
use crate::{
    NotaEngine, NotaResult, access,
    state::{Engine, MASTER_TRACK_ID},
};
use serde_json::{Value, json};

const CAPACITY: usize = 16;

#[derive(Clone, Copy)]
struct Destination {
    owner: Option<usize>,
    rack: i32,
    chain: i32,
    kind: i32,
    slot: i32,
    builtin: i32,
}

impl Destination {
    fn resolve(
        engine: &Engine,
        id: i32,
        rack: i32,
        chain: i32,
        kind: i32,
        slot: i32,
    ) -> Option<Self> {
        let owner = if id == MASTER_TRACK_ID {
            None
        } else {
            Some(engine.track_index(id)?)
        };
        let layout = engine.document().manifest();
        let row = owner.map_or(&layout["master"], |index| &layout["tracks"][index]);
        let builtin = match chain {
            -1 if kind == 0 && slot == -1 && owner.is_some() && row["type"].as_i64() == Some(1) => {
                row["instrument"]["kind"].as_i64().unwrap_or(0)
            }
            -1 if kind == 1 && slot >= 0 => {
                let device = row["devices"].get(slot as usize)?;
                device["builtinKind"].as_i64().unwrap_or(0)
            }
            0.. => {
                let state = crate::rack::read_rack(engine, id, rack).ok()?;
                let chain = state.chains.get(chain as usize)?;
                i64::from(match kind {
                    0 if slot == -1 => chain.instrument.kind,
                    1 if slot >= 0 => chain.effects.get(slot as usize)?.kind,
                    _ => return None,
                })
            }
            _ => return None,
        };
        if kind == 0 && builtin == -2 {
            return None;
        }
        Some(Self {
            owner,
            rack,
            chain,
            kind,
            slot,
            builtin: i32::try_from(builtin).ok()?,
        })
    }

    fn capability(self) -> i32 {
        if self.kind == 0 {
            return i32::from(self.chain == -1 && self.builtin == 11);
        }
        if self.builtin < 0 {
            return 0;
        }
        if ndms_effects::builtin_accepts_midi_key(self.builtin as u32) {
            return 2;
        }
        i32::from(ndms_effects::builtin_accepts_sidechain(self.builtin as u32).unwrap_or(false))
    }

    fn bus(self, manifest: &Value) -> &Value {
        self.owner
            .map_or(&manifest["master"], |index| &manifest["tracks"][index])
    }

    fn matches(self, item: &Value) -> bool {
        item["host"].as_i64() == Some(i64::from(self.rack))
            && item["chain"].as_i64() == Some(i64::from(self.chain))
            && item["slot"].as_i64() == Some(i64::from(self.slot))
    }

    fn read(self, engine: &Engine) -> Settings {
        let bus = self.bus(engine.document().manifest());
        let nested = self.chain >= 0;
        let empty = Value::Null;
        let node = if nested {
            bus["nestedSidechains"]
                .as_array()
                .and_then(|rows| rows.iter().find(|item| self.matches(item)))
                .unwrap_or(&empty)
        } else if self.kind == 0 {
            &bus["instrument"]
        } else {
            &bus["devices"][self.slot as usize]
        };
        let field = |top, nested_key| if nested { nested_key } else { top };
        let index = node[field("sidechainSource", "source")]
            .as_u64()
            .and_then(|index| usize::try_from(index).ok());
        let source = index.and_then(|index| engine.track_id(index)).unwrap_or(-1);
        Settings {
            source,
            part: if source < 0 {
                -1
            } else {
                let part = node[field("sidechainPart", "part")].as_i64().unwrap_or(-1) as i32;
                if crate::device_links::part_exists(engine, source, part) {
                    part
                } else {
                    -2
                }
            },
            pre: i32::from(
                node[field("sidechainTapPre", "tapPre")]
                    .as_bool()
                    .unwrap_or(false),
            ),
            gain: node[field("sidechainGain", "gainDb")]
                .as_f64()
                .unwrap_or(0.) as f32,
            mix: node[field("sidechainMix", "mix")].as_f64().unwrap_or(1.) as f32,
        }
    }

    fn write(
        self,
        manifest: &mut Value,
        source: Option<usize>,
        settings: Settings,
    ) -> Result<(), NotaResult> {
        let bus = if let Some(index) = self.owner {
            &mut manifest["tracks"][index]
        } else {
            &mut manifest["master"]
        };
        let source = source.map_or(-1, |index| index as i32);
        if self.chain == -1 {
            let device = if self.kind == 0 {
                &mut bus["instrument"]
            } else {
                &mut bus["devices"][self.slot as usize]
            };
            let device = device.as_object_mut().ok_or(NotaResult::InvalidArg)?;
            for (field, value) in [
                ("sidechainSource", json!(source)),
                ("sidechainPart", json!(settings.part)),
                ("sidechainTapPre", json!(settings.pre != 0)),
                ("sidechainGain", json!(settings.gain)),
                ("sidechainMix", json!(settings.mix)),
            ] {
                device.insert(field.into(), value);
            }
        } else {
            let rows = bus
                .as_object_mut()
                .ok_or(NotaResult::InvalidArg)?
                .entry("nestedSidechains")
                .or_insert_with(|| json!([]));
            if rows.is_null() {
                *rows = json!([]);
            }
            let rows = rows.as_array_mut().ok_or(NotaResult::InvalidArg)?;
            let existing = rows.iter().position(|item| self.matches(item));
            let row = if let Some(existing) = existing {
                &mut rows[existing]
            } else {
                rows.push(json!({"host":self.rack,"chain":self.chain,"slot":self.slot}));
                rows.last_mut().ok_or(NotaResult::InvalidArg)?
            };
            for (field, value) in [
                ("source", json!(source)),
                ("part", json!(settings.part)),
                ("tapPre", json!(settings.pre != 0)),
                ("gainDb", json!(settings.gain)),
                ("mix", json!(settings.mix)),
            ] {
                row[field] = value;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Settings {
    source: i32,
    part: i32,
    pre: i32,
    gain: f32,
    mix: f32,
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_routing_sidechain_kind(
    handle: *const NotaEngine,
    id: i32,
    rack: i32,
    chain: i32,
    kind: i32,
    slot: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        Destination::resolve(engine, id, rack, chain, kind, slot).map_or(0, Destination::capability)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_routing_set_sidechain(
    handle: *mut NotaEngine,
    id: i32,
    rack: i32,
    chain: i32,
    kind: i32,
    slot: i32,
    source: i32,
    part: i32,
    pre: i32,
    gain: f32,
    mix: f32,
) -> i32 {
    if !(0..=1).contains(&pre)
        || !gain.is_finite()
        || !(0. ..=1.).contains(&mix)
        || source == MASTER_TRACK_ID
        || (source >= 0 && part < -1)
    {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Some(destination) = Destination::resolve(engine, id, rack, chain, kind, slot)
            .filter(|target| target.capability() != 0)
        else {
            return -1;
        };
        let source_index = if source < 0 {
            None
        } else {
            if part >= 0
                && (destination.capability() == 2
                    || !crate::device_links::part_exists(engine, source, part))
            {
                return -1;
            }
            let Some(index) = engine.track_index(source) else {
                return -1;
            };
            Some(index)
        };
        let settings = Settings {
            source: source.max(-1),
            part: if source < 0 { -1 } else { part },
            pre,
            gain,
            mix,
        };
        if destination.read(engine) == settings {
            return 0;
        }
        let mut full = false;
        let result = engine.edit_manifest(|manifest| {
            destination.write(manifest, source_index, settings)?;
            if !fits(manifest) {
                full = true;
                return Err(NotaResult::InvalidArg);
            }
            validate_routes(manifest)
        });
        if full {
            -2
        } else if result.is_ok() {
            0
        } else {
            -1
        }
    })
}

fn fits(manifest: &Value) -> bool {
    let mut used = HashSet::new();
    for bus in tracks(manifest)
        .iter()
        .chain(std::iter::once(&manifest["master"]))
    {
        for fx in bus["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(std::iter::once(&bus["instrument"]))
        {
            if let Some(source) = fx["sidechainSource"].as_u64() {
                used.insert((source, fx["sidechainPart"].as_i64().unwrap_or(-1)));
            }
        }
        for route in bus["nestedSidechains"].as_array().into_iter().flatten() {
            let part = route["part"].as_i64().unwrap_or(-1);
            if let Some(source) = route["source"].as_u64()
                && part >= -1
            {
                used.insert((source, part));
            }
        }
        if bus["monitor"].as_bool() == Some(true)
            && let Some(source) = bus["recordInput"]
                .as_u64()
                .and_then(|encoded| encoded.checked_sub(2))
        {
            used.insert((source, -1));
        }
    }
    used.len() <= CAPACITY
}

/// # Safety
/// Each non-null output must address one writable, aligned value of its declared type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_sidechain(
    handle: *const NotaEngine,
    id: i32,
    rack: i32,
    chain: i32,
    kind: i32,
    slot: i32,
    source: *mut i32,
    part: *mut i32,
    pre: *mut i32,
    gain: *mut f32,
    mix: *mut f32,
) -> i32 {
    if ![source, part, pre]
        .into_iter()
        .all(|ptr| ptr.is_null() || ptr.is_aligned())
        || ![gain, mix]
            .into_iter()
            .all(|ptr| ptr.is_null() || ptr.is_aligned())
    {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(destination) = Destination::resolve(engine, id, rack, chain, kind, slot) else {
            return 0;
        };
        let settings = destination.read(engine);
        // SAFETY: non-null outputs were checked for alignment; the caller provides writable storage.
        unsafe {
            for (out, value) in [
                (source, settings.source),
                (part, settings.part),
                (pre, settings.pre),
            ] {
                if !out.is_null() {
                    ptr::write(out, value);
                }
            }
            for (out, value) in [(gain, settings.gain), (mix, settings.mix)] {
                if !out.is_null() {
                    ptr::write(out, value);
                }
            }
        }
        1
    })
}
