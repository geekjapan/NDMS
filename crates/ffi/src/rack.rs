// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// C ABI signatures follow nota_engine.h at ea4778c2d0b1048340542d955fdaec28642636e7.

use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char},
    path::Path,
    ptr,
};

use ndms_effects::{ParameterInfo, builtin_id, builtin_parameters};
use ndms_instruments::REGISTRATIONS;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_racks::{
    Chain, Child, EmbeddedSample, MacroMapping, Payload, RackKind, RackState,
    links::{self, LinkOwner},
};
use serde_json::{Value, json};

use crate::state::{Engine, MASTER_TRACK_ID};
use crate::tracks::identity::{Edit, List, RoutingIdentities};
use crate::{NotaEngine, NotaResult, access, guarded};

pub(crate) mod grain;
pub(crate) mod observation;
mod selftest;

const ROOT: i32 = -1;
const NESTED_BASE: i32 = -100_000;
const MIDI_BASE: i32 = -1000;
const BAD: NotaResult = NotaResult::InvalidArg;
const MAX_CHAINS: usize = 128;
const MAX_DEVICES: usize = 1024;

thread_local! {
    static RETURN_STRING: RefCell<CString> = RefCell::new(CString::default());
}

#[derive(Clone, Copy)]
enum Address {
    Instrument,
    Audio(usize),
    Midi(usize),
    Pad(usize),
}

impl Address {
    fn from_host(host: i32) -> Result<Self, NotaResult> {
        match host {
            ROOT => Ok(Self::Instrument),
            0.. => Ok(Self::Audio(host as usize)),
            ..=NESTED_BASE => Ok(Self::Pad(
                (i64::from(NESTED_BASE) - i64::from(host)) as usize,
            )),
            id if id <= MIDI_BASE => Ok(Self::Midi(
                (i64::from(MIDI_BASE) - i64::from(host)) as usize,
            )),
            _ => Err(BAD),
        }
    }

    fn info(self, bus: &Value) -> Result<(&Value, RackKind), NotaResult> {
        let (dto, kind) = match self {
            Self::Instrument | Self::Pad(_) => {
                let dto = &bus["instrument"];
                let kind = match dto["kind"].as_i64() {
                    Some(3) => RackKind::Instrument,
                    Some(4) if matches!(self, Self::Instrument) => RackKind::Drum,
                    _ => return Err(BAD),
                };
                (dto, kind)
            }
            Self::Audio(index) => {
                let dto = &bus["devices"][index];
                if dto["builtinKind"].as_i64() != Some(5) {
                    return Err(BAD);
                }
                (dto, RackKind::Audio)
            }
            Self::Midi(index) => {
                let dto = &bus["midiEffects"][index];
                if dto["kind"].as_i64() != Some(6) {
                    return Err(BAD);
                }
                (dto, RackKind::Midi)
            }
        };
        Ok((dto, kind))
    }

    fn stored_at(self, bus: &mut Value) -> Result<&mut Value, NotaResult> {
        match self {
            Self::Instrument | Self::Pad(_) => bus.get_mut("instrument"),
            Self::Audio(index) => bus
                .get_mut("devices")
                .and_then(|devices| devices.get_mut(index)),
            Self::Midi(index) => bus
                .get_mut("midiEffects")
                .and_then(|devices| devices.get_mut(index)),
        }
        .ok_or(BAD)
    }
}

fn owner(engine: &Engine, track: i32) -> Result<LinkOwner, NotaResult> {
    if track == MASTER_TRACK_ID {
        return Ok(LinkOwner::Master);
    }
    engine.track_index(track).map(LinkOwner::Track).ok_or(BAD)
}

fn bus(manifest: &Value, owner: LinkOwner) -> &Value {
    match owner {
        LinkOwner::Track(index) => &manifest["tracks"][index],
        LinkOwner::Master => &manifest["master"],
    }
}

fn bus_mut(manifest: &mut Value, owner: LinkOwner) -> Result<&mut Value, NotaResult> {
    match owner {
        LinkOwner::Track(index) => manifest
            .get_mut("tracks")
            .and_then(|tracks| tracks.get_mut(index)),
        LinkOwner::Master => manifest.get_mut("master"),
    }
    .ok_or(BAD)
}

fn decode_rack(
    document: &ProjectDocument,
    owner: LinkOwner,
    address: Address,
) -> Result<RackState, NotaResult> {
    let (dto, kind) = address.info(bus(document.manifest(), owner))?;
    let reference = match dto.get("state").filter(|value| !value.is_null()) {
        Some(value) => Some(value.as_str().ok_or(BAD)?),
        None => None,
    };
    ndms_racks::read_state(document, kind, reference).map_err(|_| BAD)
}

pub(crate) fn read_rack(engine: &Engine, track: i32, host: i32) -> Result<RackState, NotaResult> {
    read_document_rack(engine.document(), owner(engine, track)?, host)
}

pub(crate) fn read_document_rack(
    document: &ProjectDocument,
    owner: LinkOwner,
    host: i32,
) -> Result<RackState, NotaResult> {
    let address = Address::from_host(host)?;
    let rack = decode_rack(document, owner, address)?;
    if let Address::Pad(index) = address {
        let child = &rack.chains.get(index).ok_or(BAD)?.instrument;
        return child
            .payload
            .rack()
            .filter(|state| state.kind == RackKind::Drum)
            .cloned()
            .ok_or(BAD);
    }
    Ok(rack)
}

pub(crate) fn edit_rack<T>(
    engine: &mut Engine,
    track: i32,
    host: i32,
    checkpoint: bool,
    edit: impl FnOnce(&mut RackState) -> Result<T, NotaResult>,
) -> Result<T, NotaResult> {
    edit_rack_with_manifest(engine, track, host, checkpoint, |rack, _, _| edit(rack))
}

pub(crate) fn edit_rack_with_manifest<T>(
    engine: &mut Engine,
    track: i32,
    host: i32,
    checkpoint: bool,
    edit: impl FnOnce(&mut RackState, &mut Value, LinkOwner) -> Result<T, NotaResult>,
) -> Result<T, NotaResult> {
    let owner = owner(engine, track)?;
    let address = Address::from_host(host)?;
    engine.edit_document(checkpoint, |document| {
        rack_candidate(document, owner, address, edit)
    })
}

pub(crate) fn edit_rack_with_routing<T>(
    engine: &mut Engine,
    track: i32,
    host: i32,
    edit: impl FnOnce(&mut RackState, &mut Value, LinkOwner) -> Result<T, NotaResult>,
    adjust: impl FnOnce(&mut RoutingIdentities, &T),
) -> Result<T, NotaResult> {
    let owner = owner(engine, track)?;
    let address = Address::from_host(host)?;
    engine.edit_document_with_routing(
        |document| rack_candidate(document, owner, address, edit),
        adjust,
    )
}

pub(crate) fn edit_rack_staged(
    engine: &mut Engine,
    track: i32,
    host: i32,
    checkpoint: bool,
    staged: &ProjectDocument,
    edit: impl FnOnce(&mut RackState) -> Result<(), NotaResult>,
) -> Result<(), NotaResult> {
    let owner = owner(engine, track)?;
    let address = Address::from_host(host)?;
    engine.edit_document(checkpoint, |_| {
        rack_candidate(staged, owner, address, |rack, _, _| edit(rack))
    })
}

fn rack_candidate<T>(
    document: &ProjectDocument,
    owner: LinkOwner,
    address: Address,
    edit: impl FnOnce(&mut RackState, &mut Value, LinkOwner) -> Result<T, NotaResult>,
) -> Result<(ProjectDocument, T), NotaResult> {
    let mut manifest = document.manifest().clone();
    let mut root = decode_rack(document, owner, address)?;
    let rack = if let Address::Pad(index) = address {
        let child = &mut root.chains.get_mut(index).ok_or(BAD)?.instrument;
        let Payload::Rack(rack) = &mut child.payload else {
            return Err(BAD);
        };
        rack
    } else {
        &mut root
    };
    let result = edit(rack, &mut manifest, owner)?;
    let bytes = root.encode().map_err(|_| BAD)?;
    let (staged, reference) = document
        .with_plugin_state(&bytes)
        .map_err(|_| NotaResult::Unknown)?;
    address.stored_at(bus_mut(&mut manifest, owner)?)?["state"] = json!(reference);
    Ok((staged.with_manifest(manifest).map_err(|_| BAD)?, result))
}

pub(crate) fn child_instrument(kind: i32) -> Result<Child, NotaResult> {
    let mut child = Child {
        kind,
        ..Child::default()
    };
    if kind == 4 {
        child.payload = Payload::Rack(Box::new(RackState::empty(RackKind::Drum)));
    } else if kind != -1
        && !REGISTRATIONS
            .iter()
            .any(|instrument| instrument.kind == kind)
    {
        return Err(BAD);
    }
    Ok(child)
}

pub(crate) fn child_audio(kind: i32) -> Result<Child, NotaResult> {
    if matches!(kind, 5 | 28) || builtin_id(kind as u32).is_none() {
        return Err(BAD);
    }
    Ok(Child {
        kind,
        ..Child::default()
    })
}

fn get<T: Copy>(
    handle: *const NotaEngine,
    track: i32,
    missing: T,
    read: impl FnOnce(&RackState) -> Option<T>,
) -> T {
    access(handle, missing, missing, |engine| {
        read_rack(engine, track, ROOT)
            .ok()
            .and_then(|rack| read(&rack))
            .unwrap_or(missing)
    })
}

fn set(
    handle: *mut NotaEngine,
    track: i32,
    edit: impl FnOnce(&mut RackState) -> Result<(), NotaResult>,
) {
    access(handle, (), (), |engine| {
        let _ = edit_rack(engine, track, ROOT, true, edit);
    });
}

fn edit_index(
    handle: *mut NotaEngine,
    track: i32,
    edit: impl FnOnce(&mut RackState, &mut Value, LinkOwner) -> Result<i32, NotaResult>,
) -> i32 {
    access(handle, -1, -1, |engine| {
        edit_rack_with_manifest(engine, track, ROOT, true, edit).unwrap_or(-1)
    })
}

fn edit_identity_index(
    handle: *mut NotaEngine,
    track: i32,
    change: impl FnOnce(&mut RackState, &mut Value, LinkOwner) -> Result<i32, NotaResult>,
    adjust: impl FnOnce(&mut RoutingIdentities, &i32),
) -> i32 {
    access(handle, -1, -1, |engine| {
        edit_rack_with_routing(engine, track, ROOT, change, adjust).unwrap_or(-1)
    })
}

fn idx(index: i32) -> Result<usize, NotaResult> {
    usize::try_from(index).map_err(|_| BAD)
}

fn chain(rack: &RackState, index: i32) -> Option<&Chain> {
    rack.chains.get(idx(index).ok()?)
}

fn chain_mut(rack: &mut RackState, index: i32) -> Result<&mut Chain, NotaResult> {
    rack.chains.get_mut(idx(index)?).ok_or(BAD)
}

pub(crate) fn rack_string(value: &str) -> *const c_char {
    RETURN_STRING.with(|slot| {
        let mut slot = slot.borrow_mut();
        *slot = CString::new(value).unwrap_or_default();
        slot.as_ptr()
    })
}

fn finite(value: f32) -> Result<f32, NotaResult> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(BAD)
    }
}

fn add_instrument_rack(handle: *mut NotaEngine, kind: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        engine
            .add_track_row(json!({
                "type": 1, "volume": 1.0, "pan": 0.0,
                "instrument": {"kind": kind}, "midiClips": []
            }))
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_instrument_rack_track(handle: *mut NotaEngine) -> i32 {
    add_instrument_rack(handle, 3)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_add_drum_rack_track(handle: *mut NotaEngine) -> i32 {
    add_instrument_rack(handle, 4)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_count(handle: *const NotaEngine, track: i32) -> i32 {
    get(handle, track, 0, |rack| Some(rack.chains.len() as i32))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_add_chain(handle: *mut NotaEngine, track: i32, kind: i32) -> i32 {
    edit_index(handle, track, |rack, _, _| {
        if rack.chains.len() >= MAX_CHAINS || (kind == 4 && rack.kind != RackKind::Instrument) {
            return Err(BAD);
        }
        let index = rack.chains.len();
        rack.chains.push(Chain {
            instrument: child_instrument(kind)?,
            ..Chain::default()
        });
        Ok(index as i32)
    })
}

pub(crate) fn removal_map(len: usize, index: usize) -> Result<Vec<Option<usize>>, NotaResult> {
    if index >= len {
        return Err(BAD);
    }
    Ok((0..len)
        .map(|slot| match slot.cmp(&index) {
            std::cmp::Ordering::Less => Some(slot),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(slot - 1),
        })
        .collect())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_remove_chain(handle: *mut NotaEngine, track: i32, index: i32) -> i32 {
    i32::from(
        edit_identity_index(
            handle,
            track,
            |rack, manifest, owner| {
                let index = idx(index)?;
                let remap = removal_map(rack.chains.len(), index)?;
                links::remap_chains(manifest, owner, ROOT, &remap).map_err(|_| BAD)?;
                rack.chains.remove(index);
                rack.mappings.retain_mut(|mapping| {
                    if mapping.chain == index as i32 {
                        return false;
                    }
                    if mapping.chain > index as i32 {
                        mapping.chain -= 1;
                    }
                    true
                });
                Ok(1)
            },
            |ids, _| {
                ids.edit(
                    List::Chains { track, host: ROOT },
                    Edit::Remove(index as usize),
                );
            },
        ) == 1,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_duplicate_chain(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    edit_identity_index(
        handle,
        track,
        |rack, manifest, owner| {
            let index = idx(index)?;
            let count = rack.chains.len();
            let duplicate = rack.duplicate_chain(index).map_err(|_| BAD)?;
            links::duplicate_chain(manifest, owner, ROOT, index, count).map_err(|_| BAD)?;
            Ok(duplicate as i32)
        },
        |ids, result| {
            ids.edit(
                List::Chains { track, host: ROOT },
                Edit::Insert(*result as usize),
            );
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_set_chain_instrument(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    kind: i32,
) -> i32 {
    i32::from(
        edit_identity_index(
            handle,
            track,
            |rack, manifest, owner| {
                if kind < 0 || (kind == 4 && rack.kind != RackKind::Instrument) {
                    return Err(BAD);
                }
                let chain = chain_mut(rack, index)?;
                let was_nested = chain.instrument.kind == 4;
                chain.instrument = child_instrument(kind)?;
                chain.sampler = None;
                rack.mappings
                    .retain(|mapping| mapping.chain != index || mapping.device != -1);
                if was_nested && let LinkOwner::Track(track) = owner {
                    let bus = &mut manifest["tracks"][track];
                    for key in ["nestedSidechains", "nestedCcRoutes"] {
                        if let Some(routes) = bus[key].as_array_mut() {
                            routes.retain(|row| {
                                row["host"].as_i64()
                                    != Some(i64::from(NESTED_BASE) - i64::from(index))
                            });
                        }
                    }
                }
                Ok(1)
            },
            |ids, _| {
                ids.replace_instrument(track, Some((ROOT, index)));
            },
        ) == 1,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_instrument_kind(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    get(handle, track, -2, |rack| {
        let child = &chain(rack, index)?.instrument;
        Some(if child.kind == -1 && child.plugin_id.is_empty() {
            -2
        } else {
            child.kind
        })
    })
}

macro_rules! chain_scalar {
    ($getter:ident, $setter:ident, $field:ident, $ty:ty, $fallback:expr, $to_value:expr, $from_value:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $getter(handle: *const NotaEngine, track: i32, index: i32) -> $ty {
            get(handle, track, $fallback, |rack| {
                Some(($to_value)(chain(rack, index)?.$field))
            })
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn $setter(handle: *mut NotaEngine, track: i32, index: i32, value: $ty) {
            set(handle, track, |rack| {
                chain_mut(rack, index)?.$field = ($from_value)(value)?;
                Ok(())
            });
        }
    };
}

macro_rules! chain_float {
    ($getter:ident, $setter:ident, $field:ident, $fallback:expr, $lo:expr, $hi:expr) => {
        chain_scalar!(
            $getter,
            $setter,
            $field,
            f32,
            $fallback,
            |value| value,
            |value| finite(value).map(|value| value.clamp($lo, $hi))
        );
    };
}

chain_float!(
    nota_rack_chain_gain,
    nota_rack_set_chain_gain,
    gain,
    1.0,
    0.0,
    4.0
);
chain_float!(
    nota_rack_chain_pan,
    nota_rack_set_chain_pan,
    pan,
    0.0,
    -1.0,
    1.0
);
chain_float!(
    nota_rack_chain_decay,
    nota_rack_set_chain_decay,
    decay,
    1.0,
    0.0,
    1.0
);
chain_scalar!(
    nota_rack_chain_mute,
    nota_rack_set_chain_mute,
    mute,
    i32,
    0,
    i32::from,
    |value| Ok(value != 0)
);
chain_scalar!(
    nota_rack_chain_solo,
    nota_rack_set_chain_solo,
    solo,
    i32,
    0,
    i32::from,
    |value| Ok(value != 0)
);
chain_scalar!(
    nota_rack_chain_choke,
    nota_rack_set_chain_choke,
    choke_group,
    i32,
    0,
    |value| value,
    |value: i32| Ok(value.clamp(0, 8))
);
chain_scalar!(
    nota_rack_chain_tune,
    nota_rack_set_chain_tune,
    tune,
    i32,
    0,
    |value| value,
    |value: i32| Ok(value.clamp(-48, 48))
);
chain_scalar!(
    nota_rack_chain_trigger_note,
    nota_rack_set_chain_trigger_note,
    trigger,
    i32,
    -1,
    |value| value,
    |value| (-1..=127).contains(&value).then_some(value).ok_or(BAD)
);

macro_rules! rack_float {
    ($getter:ident, $setter:ident, $field:ident, $fallback:expr, $max:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $getter(handle: *const NotaEngine, track: i32) -> f32 {
            get(handle, track, $fallback, |rack| Some(rack.$field))
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn $setter(handle: *mut NotaEngine, track: i32, value: f32) {
            set(handle, track, |rack| {
                rack.$field = finite(value)?.clamp(0.0, $max);
                Ok(())
            });
        }
    };
}

rack_float!(nota_rack_volume, nota_rack_set_volume, volume, 1.0, 4.0);
rack_float!(nota_rack_glide, nota_rack_set_glide, glide, 0.0, 1.0);
rack_float!(nota_rack_swing, nota_rack_set_swing, swing, 0.0, 1.0);
rack_float!(
    nota_rack_humanize,
    nota_rack_set_humanize,
    humanize,
    0.0,
    1.0
);

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_mono(handle: *const NotaEngine, track: i32) -> i32 {
    get(handle, track, 0, |rack| Some(i32::from(rack.mono)))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_set_mono(handle: *mut NotaEngine, track: i32, value: i32) {
    set(handle, track, |rack| {
        rack.mono = value != 0;
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_name(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> *const c_char {
    get(handle, track, rack_string(""), |rack| {
        Some(rack_string(&chain(rack, index)?.name))
    })
}

/// # Safety
/// A non-null name must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_set_chain_name(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    name: *const c_char,
) {
    guarded((), || {
        let Ok(name) = (unsafe { text_or_empty(name) }) else {
            return;
        };
        set(handle, track, |rack| {
            chain_mut(rack, index)?.name = name.to_owned();
            Ok(())
        });
    });
}

/// # Safety
/// A non-null value must be a readable NUL-terminated UTF-8 string.
pub(crate) unsafe fn text_or_empty<'a>(value: *const c_char) -> Result<&'a str, NotaResult> {
    if value.is_null() {
        Ok("")
    } else {
        unsafe { CStr::from_ptr(value) }.to_str().map_err(|_| BAD)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_set_chain_zone(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    key_lo: i32,
    key_hi: i32,
    velocity_lo: i32,
    velocity_hi: i32,
) {
    set(handle, track, |rack| {
        let chain = chain_mut(rack, index)?;
        let key_hi = key_hi.clamp(0, 127);
        let velocity_hi = velocity_hi.clamp(0, 127);
        chain.key = [key_lo.clamp(0, key_hi), key_hi];
        chain.velocity = [velocity_lo.clamp(0, velocity_hi), velocity_hi];
        Ok(())
    });
}

/// # Safety
/// Each non-null, aligned output must be writable for one i32.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_zone(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    key_lo: *mut i32,
    key_hi: *mut i32,
    velocity_lo: *mut i32,
    velocity_hi: *mut i32,
) {
    let [kl, kh, vl, vh] = get(handle, track, [0, 127, 0, 127], |rack| {
        let chain = chain(rack, index)?;
        Some([
            chain.key[0],
            chain.key[1],
            chain.velocity[0],
            chain.velocity[1],
        ])
    });
    unsafe {
        write_opt(key_lo, kl);
        write_opt(key_hi, kh);
        write_opt(velocity_lo, vl);
        write_opt(velocity_hi, vh);
    }
}

/// # Safety
/// A non-null, aligned destination must be writable for a T.
unsafe fn write_opt<T>(destination: *mut T, value: T) {
    if !destination.is_null() && destination.is_aligned() {
        unsafe { destination.write(value) };
    }
}

const INSTRUMENT_NAMES: &str = include_str!("rack/instrument-names.tsv");
const EFFECT_NAMES: &str = include_str!("rack/effect-names.tsv");

fn display_field(table: &'static str, kind: i32, index: usize) -> Option<&'static str> {
    let row = table.lines().find_map(|row| {
        let (candidate, fields) = row.split_once('\t')?;
        (candidate.parse::<i32>().ok()? == kind).then_some(fields)
    })?;
    row.split('\t').nth(index)
}

pub(crate) fn instrument_name(child: &Child) -> &str {
    display_field(INSTRUMENT_NAMES, child.kind, 0).unwrap_or(&child.plugin_id)
}

pub(crate) fn instrument_param_name(child: &Child, param: i32) -> Option<&'static str> {
    display_field(INSTRUMENT_NAMES, child.kind, idx(param).ok()? + 1)
}

pub(crate) fn instrument_param_id(child: &Child, param: i32) -> Option<&'static str> {
    let param = idx(param).ok()?;
    if child.kind == 4 {
        return [
            "macro1", "macro2", "macro3", "macro4", "macro5", "macro6", "macro7", "macro8",
        ]
        .get(param)
        .copied();
    }
    Some(
        REGISTRATIONS
            .iter()
            .find(|part| part.kind == child.kind)?
            .parameters
            .get(param)?
            .id,
    )
}

pub(crate) fn instrument_param_default(child: &Child, param: i32) -> Option<f32> {
    let index = idx(param).ok()?;
    if child.kind == 4 {
        return (index < 8).then_some(0.0);
    }
    Some(
        REGISTRATIONS
            .iter()
            .find(|part| part.kind == child.kind)?
            .parameters
            .get(index)?
            .default,
    )
}

pub(crate) fn instrument_param_count(child: &Child) -> i32 {
    if child.kind == 4 {
        8
    } else {
        REGISTRATIONS
            .iter()
            .find(|part| part.kind == child.kind)
            .map_or(0, |part| part.parameters.len() as i32)
    }
}

fn instrument_param_start(kind: i32, data: &[u8]) -> Option<usize> {
    if kind != 1 {
        return matches!(kind, 0 | 2 | 6..=11 | 13..=16).then_some(0);
    }
    let word = |index: usize| {
        Some(u32::from_le_bytes(data.get(index..index + 4)?.try_into().ok()?) as usize)
    };
    match data.get(..4)? {
        b"SLC1" => Some(24 + word(12)?.checked_mul(8)?),
        b"SLC2" => Some(48 + word(12)?.checked_mul(8)? + word(28)?.checked_mul(16)?),
        _ => None,
    }
}

fn instrument_bytes(child: &Child) -> Result<Vec<u8>, NotaResult> {
    match &child.payload {
        Payload::Rack(rack) => rack.encode().map_err(|_| BAD),
        Payload::Bytes(bytes) if !bytes.is_empty() || child.kind == -1 => Ok(bytes.clone()),
        Payload::Bytes(_) if child.kind == 1 => {
            Ok(include_bytes!("rack/sampler-init.bin").to_vec())
        }
        Payload::Bytes(_) if instrument_param_start(child.kind, &[]).is_some() => {
            let registration = REGISTRATIONS
                .iter()
                .find(|part| part.kind == child.kind)
                .ok_or(BAD)?;
            Ok(registration
                .parameters
                .iter()
                .flat_map(|param| param.default.to_le_bytes())
                .collect())
        }
        _ => Err(BAD),
    }
}

pub(crate) fn instrument_param_value(child: &Child, param: i32) -> Option<f32> {
    let param = idx(param).ok()?;
    if let Some(rack) = child.payload.rack() {
        return rack.macro_values.get(param).copied();
    }
    let default = instrument_param_default(child, param as i32)?;
    let data = child.payload.bytes()?;
    if data.is_empty() {
        return Some(default);
    }
    let offset = instrument_param_start(child.kind, data)?.checked_add(param.checked_mul(4)?)?;
    let Some(bytes) = data.get(offset..offset.checked_add(4)?) else {
        return Some(default);
    };
    let value = f32::from_le_bytes(bytes.try_into().ok()?);
    value.is_finite().then_some(value)
}

pub(crate) fn set_instrument_param(
    child: &mut Child,
    param: i32,
    value: f32,
) -> Result<(), NotaResult> {
    let value = finite(value)?.clamp(0.0, 1.0);
    let index = idx(param)?;
    if let Payload::Rack(rack) = &mut child.payload {
        *rack.macro_values.get_mut(index).ok_or(BAD)? = value;
        return rack.apply_initial_macros().map_err(|_| BAD);
    }
    if instrument_param_default(child, param).is_none() {
        return Err(BAD);
    }
    let mut data = instrument_bytes(child)?;
    let start = instrument_param_start(child.kind, &data)
        .filter(|&start| start <= data.len())
        .ok_or(BAD)?;
    if !(data.len() - start).is_multiple_of(4) {
        return Err(BAD);
    }
    let offset = start + index * 4;
    while data.len() <= offset {
        let missing = ((data.len() - start) / 4) as i32;
        data.extend(
            instrument_param_default(child, missing)
                .ok_or(BAD)?
                .to_le_bytes(),
        );
    }
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    child.payload = Payload::Bytes(data);
    Ok(())
}

fn device(rack: &RackState, chain_index: i32, index: i32) -> Option<&Child> {
    chain(rack, chain_index)?.effects.get(idx(index).ok()?)
}

pub(crate) fn effect_name(child: &Child) -> &str {
    display_field(EFFECT_NAMES, child.kind, 0).unwrap_or(&child.plugin_id)
}

pub(crate) fn effect_parameters(child: &Child) -> &'static [ParameterInfo] {
    builtin_parameters(child.kind as u32).unwrap_or_default()
}

pub(crate) fn set_effect_param(
    child: &mut Child,
    param: i32,
    value: f32,
) -> Result<(), NotaResult> {
    let params = effect_parameters(child);
    let param = idx(param)?;
    let info = params.get(param).ok_or(BAD)?;
    let value = finite(value)?.clamp(info.minimum, info.maximum);
    while child.params.len() <= param {
        child.params.push(params[child.params.len()].default);
    }
    child.params[param] = value;
    Ok(())
}

macro_rules! instrument_query {
    ($name:ident, $rackdev:ident -> $ty:ty) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(handle: *const NotaEngine, track: i32, index: i32) -> $ty {
            crate::rack_dev::instrument::$rackdev(handle, track, ROOT, index)
        }
    };
    ($name:ident, $rackdev:ident($param:ident) -> $ty:ty) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(
            handle: *const NotaEngine,
            track: i32,
            index: i32,
            $param: i32,
        ) -> $ty {
            crate::rack_dev::instrument::$rackdev(handle, track, ROOT, index, $param)
        }
    };
}

instrument_query!(nota_rack_chain_instrument_name, nota_rackdev_chain_instrument_name -> *const c_char);
instrument_query!(nota_rack_chain_instrument_plugin_id, nota_rackdev_chain_instrument_plugin_id -> *const c_char);
instrument_query!(nota_rack_chain_instrument_param_count, nota_rackdev_chain_instrument_param_count -> i32);
instrument_query!(nota_rack_chain_instrument_param_name, nota_rackdev_chain_instrument_param_name(param) -> *const c_char);
instrument_query!(nota_rack_chain_instrument_param_id, nota_rackdev_chain_instrument_param_id(param) -> *const c_char);
instrument_query!(nota_rack_chain_instrument_param_default, nota_rackdev_chain_instrument_param_default(param) -> f32);
instrument_query!(nota_rack_chain_instrument_param_get, nota_rackdev_chain_instrument_param_get(param) -> f32);

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_instrument_param_set(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    param: i32,
    value: f32,
) {
    crate::rack_dev::instrument::nota_rackdev_chain_instrument_param_set(
        handle, track, ROOT, index, param, value,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_device_count(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    get(handle, track, 0, |rack| {
        Some(chain(rack, index)?.effects.len() as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_add_chain_device(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    kind: i32,
) -> i32 {
    edit_index(handle, track, |rack, _, _| {
        let devices = &mut chain_mut(rack, index)?.effects;
        if devices.len() >= MAX_DEVICES {
            return Err(BAD);
        }
        let added = devices.len();
        devices.push(child_audio(kind)?);
        Ok(added as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_remove_chain_device(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    slot: i32,
) -> i32 {
    i32::from(
        edit_identity_index(
            handle,
            track,
            |rack, manifest, owner| {
                let selected = idx(slot)?;
                let devices = &mut chain_mut(rack, index)?.effects;
                let remap = removal_map(devices.len(), selected)?;
                links::remap_children(manifest, owner, ROOT, idx(index)?, false, &remap)
                    .map_err(|_| BAD)?;
                devices.remove(selected);
                rack.mappings.retain_mut(|mapping| {
                    if mapping.chain != index || mapping.device < 0 {
                        return true;
                    }
                    match remap.get(mapping.device as usize) {
                        Some(None) => return false,
                        Some(Some(new)) => mapping.device = *new as i32,
                        None => {}
                    }
                    true
                });
                Ok(1)
            },
            |ids, _| {
                ids.edit(
                    List::Children {
                        track,
                        host: ROOT,
                        chain: index,
                        midi: false,
                    },
                    Edit::Remove(slot as usize),
                );
            },
        ) == 1,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_move_chain_device(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    from: i32,
    to: i32,
) -> i32 {
    i32::from(
        edit_identity_index(
            handle,
            track,
            |rack, manifest, owner| {
                let index = idx(index)?;
                let count = rack.chains.get(index).ok_or(BAD)?.effects.len();
                let from = idx(from)?;
                if from >= count {
                    return Err(BAD);
                }
                let to = to.clamp(0, count as i32 - 1) as usize;
                let remap = rack.move_child(index, false, from, to).map_err(|_| BAD)?;
                links::remap_children(manifest, owner, ROOT, index, false, &remap)
                    .map_err(|_| BAD)?;
                Ok(to as i32)
            },
            |ids, result| {
                ids.edit(
                    List::Children {
                        track,
                        host: ROOT,
                        chain: index,
                        midi: false,
                    },
                    Edit::Move(from as usize, *result as usize),
                );
            },
        ) >= 0,
    )
}

macro_rules! device_query {
    ($name:ident -> $ty:ty, $fallback:expr, $read:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(
            handle: *const NotaEngine,
            track: i32,
            index: i32,
            slot: i32,
        ) -> $ty {
            get(handle, track, $fallback, |rack| {
                ($read)(device(rack, index, slot)?)
            })
        }
    };
    ($name:ident($param:ident) -> $ty:ty, $fallback:expr, $read:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(
            handle: *const NotaEngine,
            track: i32,
            index: i32,
            slot: i32,
            $param: i32,
        ) -> $ty {
            get(handle, track, $fallback, |rack| {
                ($read)(device(rack, index, slot)?, idx($param).ok()?)
            })
        }
    };
}

device_query!(nota_rack_chain_device_name -> *const c_char, rack_string(""), |child| Some(rack_string(effect_name(child))));
device_query!(nota_rack_chain_device_builtin_kind -> i32, -1, |child: &Child| Some(child.kind));
device_query!(nota_rack_chain_device_param_count -> i32, 0, |child| Some(effect_parameters(child).len() as i32));
device_query!(nota_rack_chain_device_param_name(param) -> *const c_char, rack_string(""),
    |child, param: usize| Some(rack_string(effect_parameters(child).get(param)?.name)));
device_query!(nota_rack_chain_device_param_min(param) -> f32, 0.0,
    |child, param: usize| Some(effect_parameters(child).get(param)?.minimum));
device_query!(nota_rack_chain_device_param_max(param) -> f32, 1.0,
    |child, param: usize| Some(effect_parameters(child).get(param)?.maximum));
device_query!(nota_rack_chain_device_param_get(param) -> f32, 0.0,
    |child: &Child, param: usize| Some(child.params.get(param).copied().unwrap_or(effect_parameters(child).get(param)?.default)));
device_query!(nota_rack_chain_device_bypassed -> i32, 0, |child: &Child| Some(i32::from(child.bypassed)));

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_device_param_set(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    slot: i32,
    param: i32,
    value: f32,
) {
    set(handle, track, |rack| {
        set_effect_param(
            chain_mut(rack, index)?
                .effects
                .get_mut(idx(slot)?)
                .ok_or(BAD)?,
            param,
            value,
        )
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_set_chain_device_bypassed(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    slot: i32,
    bypassed: i32,
) {
    set(handle, track, |rack| {
        chain_mut(rack, index)?
            .effects
            .get_mut(idx(slot)?)
            .ok_or(BAD)?
            .bypassed = bypassed != 0;
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_macro_get(handle: *const NotaEngine, track: i32, index: i32) -> f32 {
    get(handle, track, 0.0, |rack| {
        rack.macro_values.get(idx(index).ok()?).copied()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_macro_set(handle: *mut NotaEngine, track: i32, index: i32, value: f32) {
    set(handle, track, |rack| {
        *rack.macro_values.get_mut(idx(index)?).ok_or(BAD)? = finite(value)?.clamp(0.0, 1.0);
        rack.apply_initial_macros().map_err(|_| BAD)
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_macro_name(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> *const c_char {
    get(handle, track, rack_string(""), |rack| {
        let name = rack.macro_names.get(idx(index).ok()?)?;
        Some(if name.is_empty() {
            rack_string(&format!("Macro {}", index + 1))
        } else {
            rack_string(name)
        })
    })
}

/// # Safety
/// A non-null name must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_set_macro_name(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    name: *const c_char,
) {
    guarded((), || {
        let Ok(name) = (unsafe { text_or_empty(name) }) else {
            return;
        };
        set(handle, track, |rack| {
            *rack.macro_names.get_mut(idx(index)?).ok_or(BAD)? = name.to_owned();
            Ok(())
        });
    });
}

fn macro_target(
    rack: &RackState,
    chain_index: i32,
    device_index: i32,
    param: i32,
) -> Result<(), NotaResult> {
    let index = idx(param)?;
    if device_index == -3 {
        return if param == 0 { Ok(()) } else { Err(BAD) };
    }
    let chain = chain(rack, chain_index).ok_or(BAD)?;
    let valid = match device_index {
        -2 => index < 4,
        -1 => param < instrument_param_count(&chain.instrument),
        ..=MIDI_BASE => {
            let slot = (i64::from(MIDI_BASE) - i64::from(device_index)) as usize;
            chain
                .midi
                .get(slot)
                .and_then(|child| ndms_midi_effects::MidiEffectKind::ALL.get(child.kind as usize))
                .is_some_and(|kind| index < kind.param_count())
        }
        0.. => chain
            .effects
            .get(device_index as usize)
            .is_some_and(|child| index < effect_parameters(child).len()),
        _ => false,
    };
    if valid { Ok(()) } else { Err(BAD) }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_add_macro_mapping(
    handle: *mut NotaEngine,
    track: i32,
    macro_index: i32,
    mut chain: i32,
    device: i32,
    parameter: i32,
    min: f32,
    max: f32,
) -> i32 {
    edit_index(handle, track, |rack, _, _| {
        if !(0..8).contains(&macro_index) {
            return Err(BAD);
        }
        macro_target(rack, chain, device, parameter)?;
        if device == -3 {
            chain = -1;
        }
        if let Some(index) = rack.mappings.iter().position(|mapping| {
            mapping.chain == chain && mapping.device == device && mapping.parameter == parameter
        }) {
            rack.mappings[index].macro_index = macro_index;
            rack.apply_initial_macros().map_err(|_| BAD)?;
            return Ok(index as i32);
        }
        let index = rack.mappings.len();
        rack.mappings.push(MacroMapping {
            macro_index,
            chain,
            device,
            parameter,
            min: finite(min)?,
            max: finite(max)?,
            curve: 0,
        });
        rack.apply_initial_macros().map_err(|_| BAD)?;
        Ok(index as i32)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_mapping_count(handle: *const NotaEngine, track: i32) -> i32 {
    get(handle, track, 0, |rack| Some(rack.mappings.len() as i32))
}

/// # Safety
/// Non-null, aligned outputs must each be writable for one value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_mapping_info(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    macro_index: *mut i32,
    chain: *mut i32,
    device: *mut i32,
    parameter: *mut i32,
    min: *mut f32,
    max: *mut f32,
) -> i32 {
    let Some(mapping) = get(handle, track, None, |rack| {
        Some(rack.mappings.get(idx(index).ok()?).copied())
    }) else {
        return 0;
    };
    unsafe {
        write_opt(macro_index, mapping.macro_index);
        write_opt(chain, mapping.chain);
        write_opt(device, mapping.device);
        write_opt(parameter, mapping.parameter);
        write_opt(min, mapping.min);
        write_opt(max, mapping.max);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_remove_mapping(handle: *mut NotaEngine, track: i32, index: i32) -> i32 {
    i32::from(
        edit_index(handle, track, |rack, _, _| {
            let index = idx(index)?;
            if index >= rack.mappings.len() {
                return Err(BAD);
            }
            rack.mappings.remove(index);
            Ok(1)
        }) == 1,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_set_mapping_range(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    min: f32,
    max: f32,
) -> i32 {
    i32::from(
        edit_index(handle, track, |rack, _, _| {
            let mapping = rack.mappings.get_mut(idx(index)?).ok_or(BAD)?;
            mapping.min = finite(min)?;
            mapping.max = finite(max)?;
            rack.apply_initial_macros().map_err(|_| BAD)?;
            Ok(1)
        }) == 1,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_mapping_curve(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    get(handle, track, 0, |rack| {
        Some(rack.mappings.get(idx(index).ok()?)?.curve)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_set_mapping_curve(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    curve: i32,
) -> i32 {
    i32::from(
        edit_index(handle, track, |rack, _, _| {
            rack.mappings.get_mut(idx(index)?).ok_or(BAD)?.curve = curve.clamp(0, 3);
            rack.apply_initial_macros().map_err(|_| BAD)?;
            Ok(1)
        }) == 1,
    )
}

pub(crate) fn load_sample(
    path: &Path,
    root: i32,
    loop_enabled: bool,
) -> Result<EmbeddedSample, NotaResult> {
    let audio = Audio::read(path).map_err(|_| BAD)?;
    if audio.frames.is_empty() || audio.frames.len() > 16_000_000 {
        return Err(BAD);
    }
    Ok(EmbeddedSample {
        root: root.clamp(0, 127),
        loop_enabled,
        channels: 2,
        frames: audio.frames.len() as i64,
        sample_rate: f64::from(audio.sample_rate),
        samples: audio.frames.into_iter().flatten().collect(),
    })
}

/// # Safety
/// The non-null path must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_add_sampler_chain(
    handle: *mut NotaEngine,
    track: i32,
    path: *const c_char,
    root: i32,
    loop_enabled: i32,
) -> i32 {
    guarded(-1, || {
        let Ok(path) = (unsafe { text_or_empty(path) }) else {
            return -1;
        };
        let Ok(sample) = load_sample(Path::new(path), root, loop_enabled != 0) else {
            return -1;
        };
        edit_index(handle, track, |rack, _, _| {
            if rack.chains.len() >= MAX_CHAINS {
                return Err(BAD);
            }
            let index = rack.chains.len() as i32;
            rack.chains.push(Chain {
                instrument: child_instrument(1)?,
                sampler: Some(sample),
                ..Chain::default()
            });
            Ok(index)
        })
    })
}

/// # Safety
/// The non-null path must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_set_chain_sampler_sample(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    path: *const c_char,
    root: i32,
) -> i32 {
    guarded(0, || {
        let Ok(path) = (unsafe { text_or_empty(path) }) else {
            return 0;
        };
        let Ok(sample) = load_sample(Path::new(path), root, false) else {
            return 0;
        };
        i32::from(
            edit_index(handle, track, |rack, _, _| {
                let chain = chain_mut(rack, index)?;
                if chain.instrument.kind != 1 {
                    chain.instrument = child_instrument(1)?;
                }
                chain.sampler = Some(sample);
                Ok(1)
            }) == 1,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_set_chain_sampler_root(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    root: i32,
) -> i32 {
    i32::from(
        edit_index(handle, track, |rack, _, _| {
            let chain = chain_mut(rack, index)?;
            if chain.instrument.kind != 1 {
                return Err(BAD);
            }
            let sample = chain.sampler.get_or_insert(EmbeddedSample {
                root: 60,
                loop_enabled: false,
                channels: 0,
                frames: 0,
                sample_rate: 44100.0,
                samples: Vec::new(),
            });
            sample.root = root.clamp(0, 127);
            Ok(1)
        }) == 1,
    )
}

/// # Safety
/// A non-null out must be writable for capacity bytes when capacity is nonnegative.
pub(crate) unsafe fn instrument_state_copy(child: &Child, out: *mut u8, capacity: i32) -> i32 {
    let Ok(bytes) = instrument_bytes(child) else {
        return 0;
    };
    let Ok(length) = i32::try_from(bytes.len()) else {
        return 0;
    };
    if !out.is_null() && capacity >= length {
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    }
    length
}

/// # Safety
/// Non-null out must be writable for capacity bytes when capacity is nonnegative.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_instrument_get_state(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    out: *mut u8,
    capacity: i32,
) -> i32 {
    get(handle, track, 0, |rack| {
        Some(unsafe { instrument_state_copy(&chain(rack, index)?.instrument, out, capacity) })
    })
}

/// # Safety
/// A non-null input must be readable for size bytes for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_instrument_set_state_undoable(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    bytes: *const u8,
    size: i32,
) -> i32 {
    let Some(bytes) = (unsafe { state_input(bytes, size) }) else {
        return 0;
    };
    access(handle, 0, 0, |engine| {
        if let Some(result) =
            crate::rack_dev::plugin::restore_instrument_state(engine, track, ROOT, index, bytes)
        {
            return i32::from(result.is_ok());
        }
        let document = engine.document().clone();
        i32::from(
            edit_rack(engine, track, ROOT, true, |rack| {
                replace_instrument_state(&document, chain_mut(rack, index)?, bytes)
            })
            .is_ok(),
        )
    })
}

/// # Safety
/// A non-null input must be readable for size bytes for the duration of the call.
pub(crate) unsafe fn state_input<'a>(bytes: *const u8, size: i32) -> Option<&'a [u8]> {
    if bytes.is_null() || !(1..=128 * 1024 * 1024).contains(&size) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(bytes, size as usize) })
}

pub(crate) fn replace_instrument_state(
    doc: &ProjectDocument,
    chain: &mut Chain,
    bytes: &[u8],
) -> Result<(), NotaResult> {
    let kind = chain.instrument.kind;
    if kind == 4 {
        let state = RackState::decode(RackKind::Drum, bytes).map_err(|_| BAD)?;
        chain.instrument.payload = Payload::Rack(Box::new(state));
        return Ok(());
    }
    if REGISTRATIONS.iter().all(|entry| entry.kind != kind) {
        return Err(BAD);
    }
    let spec = 48_000;
    if kind == 1 {
        let sample = chain.sampler.as_ref();
        let frames = sample
            .filter(|sample| sample.channels > 0)
            .map_or_else(Vec::new, |sample| {
                sample
                    .samples
                    .chunks_exact(sample.channels as usize)
                    .map(|frame| [frame[0], *frame.get(1).unwrap_or(&frame[0])])
                    .collect()
            });
        let audio = Audio {
            sample_rate: sample.map_or(44100, |s| s.sample_rate.round() as u32),
            frames,
        };
        ndms_instruments::Instrument::prepare_embedded_sampler(
            audio,
            sample.map_or(60, |sample| sample.root as u8),
            sample.is_some_and(|sample| sample.loop_enabled),
            Some(bytes),
            spec,
        )
        .map_err(|_| BAD)?;
    } else {
        ndms_instruments::Instrument::prepare_with_state(
            doc,
            &json!({"kind":kind}),
            Some(bytes),
            spec,
        )
        .map_err(|_| BAD)?;
    }
    chain.instrument.payload = Payload::Bytes(bytes.to_vec());
    Ok(())
}

pub(crate) fn record_instrument_before(
    engine: &mut Engine,
    track: i32,
    host: i32,
    index: i32,
    bytes: &[u8],
) -> Result<(), NotaResult> {
    let document = engine.document();
    let (previous, ()) = rack_candidate(
        document,
        owner(engine, track)?,
        Address::from_host(host)?,
        |rack, _, _| replace_instrument_state(document, chain_mut(rack, index)?, bytes),
    )?;
    engine.record_previous_document(track, previous)
}

/// # Safety
/// A non-null before must be readable for size bytes for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_instrument_record_state_undo(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    before: *const u8,
    size: i32,
) -> i32 {
    let Some(bytes) = (unsafe { state_input(before, size) }) else {
        return 0;
    };
    access(handle, 0, 0, |engine| {
        i32::from(record_instrument_before(engine, track, ROOT, index, bytes).is_ok())
    })
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaRackSamplerInfo {
    sample_id: i64,
    root_note: i32,
    r#loop: i32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaRackSamplerInfo>() == 16);
    assert!(align_of::<NotaRackSamplerInfo>() == align_of::<i64>());
    assert!(offset_of!(NotaRackSamplerInfo, sample_id) == 0);
    assert!(offset_of!(NotaRackSamplerInfo, root_note) == 8);
    assert!(offset_of!(NotaRackSamplerInfo, r#loop) == 12);
};

pub(crate) fn sampler_info(chain: &Chain) -> Option<NotaRackSamplerInfo> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if chain.instrument.kind != 1 {
        return None;
    }
    let Some(sample) = &chain.sampler else {
        return Some(NotaRackSamplerInfo {
            sample_id: 0,
            root_note: 60,
            r#loop: 0,
        });
    };
    // Rack blobs store PCM, without a native process-local asset handle. Use the
    // embedded media's identity so trim, root-note and mixer edits keep the handle.
    let sample_id = if sample.samples.is_empty() {
        0
    } else {
        let mut hash = DefaultHasher::new();
        sample.sample_rate.to_bits().hash(&mut hash);
        sample.channels.hash(&mut hash);
        for value in &sample.samples {
            value.to_bits().hash(&mut hash);
        }
        ((hash.finish() as i64) & i64::MAX).max(1)
    };
    Some(NotaRackSamplerInfo {
        sample_id,
        root_note: sample.root,
        r#loop: i32::from(sample.loop_enabled),
    })
}

/// # Safety
/// Out must be null or aligned and writable for one sampler-info record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_sampler_info(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    out: *mut NotaRackSamplerInfo,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return 0;
    }
    let Some(info) = get(handle, track, None, |rack| {
        Some(sampler_info(chain(rack, index)?))
    }) else {
        return 0;
    };
    unsafe {
        out.write(info);
    }
    1
}
