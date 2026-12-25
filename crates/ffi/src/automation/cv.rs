// SPDX-License-Identifier: AGPL-3.0-only
// Project CV routing adapted from Nota's EngineModulation.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::{ParameterInfo, builtin_parameters};
use ndms_midi_effects::MidiEffectKind;
use serde_json::{Value, json};

use super::{Owner, aligned_or_null, list, list_mut, signed};
use crate::{
    NotaEngine, NotaResult, access, change,
    state::{Engine, MASTER_TRACK_ID},
};

const MIDI_SLOT_BASE: i32 = -1000;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaCvRoute {
    source_kind: i32,
    source_mod: i32,
    source_device: i32,
    source_chain: i32,
    source_slot: i32,
    source_param: i32,
    target_kind: i32,
    target_track: i32,
    target_device: i32,
    target_chain: i32,
    target_slot: i32,
    target_param: i32,
    depth: f32,
    mode: i32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaCvRoute>() == 56 && align_of::<NotaCvRoute>() == 4);
    assert!(offset_of!(NotaCvRoute, source_kind) == 0);
    assert!(offset_of!(NotaCvRoute, source_mod) == 4);
    assert!(offset_of!(NotaCvRoute, source_device) == 8);
    assert!(offset_of!(NotaCvRoute, source_chain) == 12);
    assert!(offset_of!(NotaCvRoute, source_slot) == 16);
    assert!(offset_of!(NotaCvRoute, source_param) == 20);
    assert!(offset_of!(NotaCvRoute, target_kind) == 24);
    assert!(offset_of!(NotaCvRoute, target_track) == 28);
    assert!(offset_of!(NotaCvRoute, target_device) == 32);
    assert!(offset_of!(NotaCvRoute, target_chain) == 36);
    assert!(offset_of!(NotaCvRoute, target_slot) == 40);
    assert!(offset_of!(NotaCvRoute, target_param) == 44);
    assert!(offset_of!(NotaCvRoute, depth) == 48);
    assert!(offset_of!(NotaCvRoute, mode) == 52);
};

#[derive(Clone, Copy)]
struct Address {
    track: i32,
    kind: i32,
    device: i32,
    chain: i32,
    slot: i32,
    param: i32,
}

impl Address {
    fn resolves(self, engine: &Engine) -> bool {
        let Ok(param) = usize::try_from(self.param) else {
            return false;
        };
        if self.chain < 0 {
            return self.direct(engine, param);
        }
        let Ok(rack) = crate::rack::read_rack(engine, self.track, self.device) else {
            return false;
        };
        let Some(chain) = rack.chains.get(self.chain as usize) else {
            return false;
        };
        match self.kind {
            0 => usize::try_from(self.slot)
                .ok()
                .and_then(|slot| chain.effects.get(slot))
                .is_some_and(|child| audio_param(child.kind, param)),
            1 => {
                self.slot == -1
                    && instrument_param(
                        chain.instrument.kind,
                        !chain.instrument.plugin_id.is_empty(),
                        param,
                    )
            }
            2 => usize::try_from(i64::from(MIDI_SLOT_BASE) - i64::from(self.slot))
                .ok()
                .and_then(|slot| chain.midi.get(slot))
                .is_some_and(|child| midi_param(child.kind, param)),
            _ => false,
        }
    }

    fn direct(self, engine: &Engine, param: usize) -> bool {
        let Some(owner) = Owner::resolve(engine, self.track) else {
            return false;
        };
        let row = owner.view(engine.document().manifest());
        match self.kind {
            0 => row["devices"]
                .get(self.device as usize)
                .is_some_and(|device| audio_param(signed(&device["builtinKind"], 0), param)),
            1 => instrument_param(
                signed(&row["instrument"]["kind"], -2),
                row["instrument"]["pluginId"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty()),
                param,
            ),
            2 => row["midiEffects"]
                .get(self.device as usize)
                .is_some_and(|midi| midi_param(signed(&midi["kind"], 0), param)),
            _ => false,
        }
    }
}

fn audio_param(kind: i32, param: usize) -> bool {
    u32::try_from(kind)
        .ok()
        .and_then(builtin_parameters)
        .and_then(|parameters| parameters.get(param))
        .is_some_and(|parameter| parameter.flags & ParameterInfo::CONFIG == 0)
}

fn midi_param(kind: i32, param: usize) -> bool {
    MidiEffectKind::ALL
        .get(kind as usize)
        .is_some_and(|kind| param < kind.param_count())
}

fn instrument_param(kind: i32, pending: bool, param: usize) -> bool {
    pending
        || ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
            .is_some_and(|entry| param < entry.parameters.len())
}

fn link(engine: &Engine, track: i32, index: i32) -> Option<&Value> {
    let owner = Owner::resolve(engine, track)?;
    list(&owner.view(engine.document().manifest())["cvLinks"]).get(index as usize)
}

fn target_track(engine: &Engine, row: &Value) -> i32 {
    match signed(&row["targetTrack"], -1) {
        -2 => MASTER_TRACK_ID,
        index if index >= 0 => engine.track_id(index as usize).unwrap_or(-1),
        _ => -1,
    }
}

fn owner_destination(owner: Owner) -> i32 {
    match owner {
        Owner::Master => -2,
        Owner::Track(index) => index as i32,
    }
}

impl NotaCvRoute {
    fn from_row(engine: &Engine, row: &Value) -> Self {
        Self {
            source_kind: signed(&row["sourceKind"], 0),
            source_mod: signed(&row["source"], -1),
            source_device: signed(&row["sourceDevice"], -1),
            source_chain: signed(&row["sourceChain"], -1),
            source_slot: signed(&row["sourceSlot"], -1),
            source_param: signed(&row["sourceParam"], -1),
            target_kind: signed(&row["targetKind"], 0),
            target_track: target_track(engine, row),
            target_device: signed(&row["device"], -1),
            target_chain: signed(&row["targetChain"], -1),
            target_slot: signed(&row["targetSlot"], -1),
            target_param: signed(&row["param"], -1),
            depth: row["depth"].as_f64().unwrap_or(1.0) as f32,
            mode: signed(&row["mode"], 0),
        }
    }

    fn source_address(self, track: i32) -> Address {
        Address {
            track,
            kind: 0,
            device: self.source_device,
            chain: self.source_chain,
            slot: self.source_slot,
            param: self.source_param,
        }
    }

    fn target_address(self, track: i32) -> Address {
        Address {
            track: if self.target_track >= 0 {
                self.target_track
            } else {
                track
            },
            kind: self.target_kind,
            device: self.target_device,
            chain: self.target_chain,
            slot: self.target_slot,
            param: self.target_param,
        }
    }

    fn same_endpoints(self, other: Self) -> bool {
        self.source_kind == other.source_kind
            && self.source_mod == other.source_mod
            && self.source_device == other.source_device
            && self.source_chain == other.source_chain
            && self.source_slot == other.source_slot
            && self.source_param == other.source_param
            && self.target_kind == other.target_kind
            && self.target_track == other.target_track
            && self.target_device == other.target_device
            && self.target_chain == other.target_chain
            && self.target_slot == other.target_slot
            && self.target_param == other.target_param
    }

    fn row(self, destination: i32, base: f32) -> Value {
        let path = |chain, slot| (chain >= 0).then_some(slot);
        json!({
            "sourceKind": self.source_kind, "source": self.source_mod,
            "sourceDevice": self.source_device, "sourceParam": self.source_param,
            "sourceChain": path(self.source_chain, self.source_chain),
            "sourceSlot": path(self.source_chain, self.source_slot),
            "targetKind": self.target_kind, "targetTrack": destination,
            "device": self.target_device, "param": self.target_param,
            "targetChain": path(self.target_chain, self.target_chain),
            "targetSlot": path(self.target_chain, self.target_slot),
            "depth": self.depth.clamp(-1.0, 1.0), "mode": self.mode, "base": base
        })
    }
}

fn restore(
    engine: &mut Engine,
    track: i32,
    mut route: NotaCvRoute,
    base: f32,
) -> Result<(), NotaResult> {
    let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
    if !base.is_finite()
        || !route.depth.is_finite()
        || !(0..=1).contains(&route.source_kind)
        || route.source_chain < -1
        || route.target_chain < -1
    {
        return Err(NotaResult::InvalidArg);
    }
    let row = owner.view(engine.document().manifest());
    if route.source_kind == 0 {
        if !list(&row["modulators"])
            .iter()
            .any(|source| signed(&source["id"], -1) == route.source_mod)
            || route.source_chain != -1
        {
            return Err(NotaResult::InvalidArg);
        }
        route.source_device = -1;
        route.source_param = -1;
    } else {
        if !route.source_address(track).resolves(engine) {
            return Err(NotaResult::InvalidArg);
        }
        if route.source_chain < 0 && route.target_chain < 0 {
            route.source_mod = 0;
        }
    }
    let target = route.target_address(track);
    if !target.resolves(engine) {
        return Err(NotaResult::InvalidArg);
    }
    let destination = if target.track == track {
        route.target_track = -1;
        -1
    } else {
        owner_destination(Owner::resolve(engine, target.track).ok_or(NotaResult::InvalidArg)?)
    };
    if route.source_chain < 0 {
        route.source_slot = -1;
    }
    if route.target_chain < 0 {
        route.target_slot = -1;
    }
    if route.source_chain < 0
        && route.target_chain < 0
        && list(&row["cvLinks"])
            .iter()
            .any(|row| route.same_endpoints(NotaCvRoute::from_row(engine, row)))
    {
        return Err(NotaResult::InvalidArg);
    }
    engine.edit_manifest(|manifest| {
        list_mut(&mut owner.edit(manifest)["cvLinks"])?.push(route.row(destination, base));
        Ok(())
    })
}

/// # Safety
/// A non-null route must point to a readable, aligned C route.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_restore_cv(
    handle: *mut NotaEngine,
    track: i32,
    route: *const NotaCvRoute,
    base: f32,
) -> i32 {
    if route.is_null() || !route.is_aligned() {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        i32::from(restore(engine, track, unsafe { route.read() }, base).is_ok())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_cv_link_count(handle: *const NotaEngine, track: i32) -> i32 {
    access(handle, 0, 0, |engine| {
        Owner::resolve(engine, track).map_or(0, |owner| {
            list(&owner.view(engine.document().manifest())["cvLinks"]).len() as i32
        })
    })
}

macro_rules! read_field {
    ($symbol:ident, $field:ident, $missing:expr, $null:expr) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $symbol(handle: *const NotaEngine, track: i32, index: i32) -> i32 {
            access(handle, $null, $null, |engine| {
                link(engine, track, index)
                    .map_or($missing, |row| NotaCvRoute::from_row(engine, row).$field)
            })
        }
    };
}

read_field!(nota_track_cv_link_source_kind, source_kind, 0, -1);
read_field!(nota_track_cv_link_source, source_mod, -1, -1);
read_field!(nota_track_cv_link_source_device, source_device, -1, -1);
read_field!(nota_track_cv_link_source_param, source_param, -1, -1);
read_field!(nota_track_cv_link_target_kind, target_kind, 0, -1);
read_field!(nota_track_cv_link_target_track, target_track, -1, -1);
read_field!(nota_track_cv_link_device, target_device, -1, -1);
read_field!(nota_track_cv_link_param, target_param, -1, -1);
read_field!(nota_track_cv_link_mode, mode, 0, 0);

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_cv_link_depth(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        link(engine, track, index).map_or(0.0, |row| NotaCvRoute::from_row(engine, row).depth)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_cv_link_base(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
) -> f32 {
    access(handle, 0.0, 0.0, |engine| {
        link(engine, track, index)
            .and_then(|row| row["base"].as_f64())
            .unwrap_or(0.0) as f32
    })
}

/// # Safety
/// Each non-null output points to writable aligned C integer storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_cv_link_path(
    handle: *const NotaEngine,
    track: i32,
    index: i32,
    source_chain: *mut i32,
    source_slot: *mut i32,
    target_chain: *mut i32,
    target_slot: *mut i32,
) -> i32 {
    let pointers = [source_chain, source_slot, target_chain, target_slot];
    if pointers.iter().any(|pointer| !aligned_or_null(*pointer)) {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        let Some(row) = link(engine, track, index) else {
            return -1;
        };
        let route = NotaCvRoute::from_row(engine, row);
        let fields = [
            route.source_chain,
            route.source_slot,
            route.target_chain,
            route.target_slot,
        ];
        for (pointer, value) in pointers.into_iter().zip(fields) {
            if !pointer.is_null() {
                unsafe { pointer.write(value) };
            }
        }
        0
    })
}

fn set_live(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    key: &'static str,
    value: Value,
) -> NotaResult {
    change(handle, |engine| {
        let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
        if value.is_null() || link(engine, track, index).is_none() {
            return Err(NotaResult::InvalidArg);
        }
        engine.edit_live_manifest(|manifest| {
            owner.edit(manifest)["cvLinks"][index as usize][key] = value;
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_cv_link_depth(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    depth: f32,
) -> NotaResult {
    let value = if depth.is_finite() {
        json!(depth.clamp(-1.0, 1.0))
    } else {
        Value::Null
    };
    set_live(handle, track, index, "depth", value)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_cv_link_mode(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    mode: i32,
) -> NotaResult {
    set_live(handle, track, index, "mode", json!(mode))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_set_cv_link_base(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
    base: f32,
) -> NotaResult {
    set_live(handle, track, index, "base", json!(base))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_param_modulated(
    handle: *const NotaEngine,
    kind: i32,
    track: i32,
    device: i32,
    param: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(destination) = Owner::resolve(engine, track) else {
            return 0;
        };
        let doc = engine.document().manifest();
        let destination = owner_destination(destination);
        let addressed = |owner: i32, row: &Value| {
            list(&row["cvLinks"]).iter().any(|link| {
                let target = signed(&link["targetTrack"], -1);
                (if target == -1 { owner } else { target }) == destination
                    && signed(&link["targetChain"], -1) == -1
                    && signed(&link["targetKind"], 0) == kind
                    && signed(&link["device"], -1) == device
                    && signed(&link["param"], -1) == param
            })
        };
        i32::from(
            addressed(-2, &doc["master"])
                || list(&doc["tracks"])
                    .iter()
                    .enumerate()
                    .any(|(index, row)| addressed(index as i32, row)),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_device_param_modulated(
    handle: *const NotaEngine,
    track: i32,
    device: i32,
    param: i32,
) -> i32 {
    nota_track_param_modulated(handle, 0, track, device, param)
}
