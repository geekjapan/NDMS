// SPDX-License-Identifier: AGPL-3.0-only
// CV routing edits adapted from Nota's EngineModulation.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_project::ProjectDocument;

use super::*;

impl NotaCvRoute {
    fn legacy(
        source_kind: i32,
        source_mod: i32,
        source_device: i32,
        source_param: i32,
        target: Address,
    ) -> Self {
        Self {
            source_kind,
            source_mod,
            source_device,
            source_chain: -1,
            source_slot: -1,
            source_param,
            target_kind: target.kind,
            target_track: target.track,
            target_device: target.device,
            target_chain: target.chain,
            target_slot: target.slot,
            target_param: target.param,
            depth: 1.0,
            mode: 0,
        }
    }
}

impl Address {
    fn top(track: i32, kind: i32, device: i32, param: i32) -> Self {
        Self {
            track,
            kind,
            device,
            chain: -1,
            slot: -1,
            param,
        }
    }

    fn current(self, engine: &mut Engine) -> Option<f32> {
        if self.chain < 0 {
            if let Some(slots) = self.custom_slots(engine) {
                return *slots.get(self.param as usize)?;
            }
            let owner = Owner::resolve(engine, self.track)?;
            let row = owner.view(engine.document().manifest());
            return match self.kind {
                0 => crate::devices::audio_parameter(engine, self.track, self.device, self.param),
                1 if matches!(row["instrument"]["kind"].as_i64(), Some(3 | 4)) => {
                    crate::rack::read_rack(engine, self.track, -1)
                        .ok()?
                        .macro_values
                        .get(self.param as usize)
                        .copied()
                }
                1 => crate::plugin_host::device::authored_value(engine, self.track, -1, self.param),
                2 => {
                    let device = row["midiEffects"].get(self.device as usize)?;
                    let kind = signed(&device["kind"], 0);
                    if kind == 6 {
                        return crate::midi_rack::rack_macro_get(
                            engine,
                            self.track,
                            self.device,
                            self.param,
                        );
                    }
                    let info = midi_info(kind, self.param)?;
                    Some(
                        device["params"][self.param as usize]
                            .as_f64()
                            .map_or(info.default, |v| v as f32),
                    )
                }
                _ => None,
            };
        }
        let rack = crate::rack::read_rack(engine, self.track, self.device).ok()?;
        let chain = rack.chains.get(self.chain as usize)?;
        let param = self.param as usize;
        match self.kind {
            0 => {
                let child = chain.effects.get(self.slot as usize)?;
                let info = crate::rack::effect_parameters(child).get(param)?;
                Some(child.params.get(param).copied().unwrap_or(info.default))
            }
            1 if self.slot == -1 => {
                crate::rack::instrument_param_value(&chain.instrument, self.param)
            }
            2 => {
                let child = chain.midi.get(midi_slot(self.slot)?)?;
                let info = midi_info(child.kind, self.param)?;
                Some(child.params.get(param).copied().unwrap_or(info.default))
            }
            _ => None,
        }
    }
}

fn midi_slot(slot: i32) -> Option<usize> {
    usize::try_from(i64::from(MIDI_SLOT_BASE) - i64::from(slot)).ok()
}

fn midi_info(kind: i32, param: i32) -> Option<ndms_midi_effects::Parameter> {
    MidiEffectKind::ALL
        .get(kind as usize)?
        .param(param as usize)
}

fn append(engine: &mut Engine, track: i32, route: NotaCvRoute) -> Result<i32, NotaResult> {
    let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
    let target = route.target_address(track);
    if !target.resolves(engine) {
        return Err(NotaResult::InvalidArg);
    }
    let base = target.current(engine).unwrap_or(0.0);
    let index = i32::try_from(list(&owner.view(engine.document().manifest())["cvLinks"]).len())
        .map_err(|_| NotaResult::Unknown)?;
    restore(engine, track, route, base)?;
    Ok(index)
}

fn add(handle: *mut NotaEngine, track: i32, route: NotaCvRoute) -> i32 {
    access(handle, -1, -1, |engine| {
        append(engine, track, route).unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_cv_link(
    handle: *mut NotaEngine,
    track: i32,
    mod_id: i32,
    device: i32,
    param: i32,
) -> i32 {
    nota_track_add_cv_link_to_target(handle, track, mod_id, 0, -1, device, param)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_cv_link_to(
    handle: *mut NotaEngine,
    track: i32,
    mod_id: i32,
    target: i32,
    device: i32,
    param: i32,
) -> i32 {
    nota_track_add_cv_link_to_target(handle, track, mod_id, 0, target, device, param)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_cv_link_to_target(
    handle: *mut NotaEngine,
    track: i32,
    mod_id: i32,
    kind: i32,
    target: i32,
    device: i32,
    param: i32,
) -> i32 {
    add(
        handle,
        track,
        NotaCvRoute::legacy(0, mod_id, -1, -1, Address::top(target, kind, device, param)),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_cv_link_from_param(
    handle: *mut NotaEngine,
    track: i32,
    source_device: i32,
    source_param: i32,
    target: i32,
    target_device: i32,
    target_param: i32,
) -> i32 {
    nota_track_add_cv_link_from_param_target(
        handle,
        track,
        source_device,
        source_param,
        0,
        target,
        target_device,
        target_param,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_cv_link_from_param_target(
    handle: *mut NotaEngine,
    track: i32,
    source_device: i32,
    source_param: i32,
    kind: i32,
    target: i32,
    target_device: i32,
    target_param: i32,
) -> i32 {
    add(
        handle,
        track,
        NotaCvRoute::legacy(
            1,
            0,
            source_device,
            source_param,
            Address::top(target, kind, target_device, target_param),
        ),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_add_nested_cv_link(
    handle: *mut NotaEngine,
    track: i32,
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
) -> i32 {
    let mut route = NotaCvRoute::legacy(
        source_kind,
        source_mod,
        source_device,
        source_param,
        Address {
            track: target_track,
            kind: target_kind,
            device: target_device,
            chain: target_chain,
            slot: target_slot,
            param: target_param,
        },
    );
    route.source_chain = source_chain;
    route.source_slot = source_slot;
    add(handle, track, route)
}

fn restore_direct(
    target: Address,
    owner: Owner,
    manifest: &mut Value,
    base: f32,
    custom: Option<&[Option<f32>]>,
) -> Result<(), NotaResult> {
    let row = owner.edit(manifest);
    let param = target.param as usize;
    if let Some(slots) = custom {
        if let Some(Some(value)) = slots.get(param)
            && *value != base
        {
            let device = match target.kind {
                0 => &mut row["devices"][target.device as usize],
                1 => &mut row["instrument"],
                2 => &mut row["midiEffects"][target.device as usize],
                _ => return Err(NotaResult::InvalidArg),
            };
            let values = list_mut(&mut device["params"])?;
            // Preserve the saved values of all earlier slots when adding an override.
            values.extend(
                slots
                    .iter()
                    .take(param + 1)
                    .skip(values.len())
                    .map(|v| json!(v.unwrap_or(0.0))),
            );
            values[param] = json!(base.clamp(0.0, 1.0));
        }
        return Ok(());
    }
    match target.kind {
        0 => {
            let Some(device) = row["devices"].get_mut(target.device as usize) else {
                return Ok(());
            };
            let kind = signed(&device["builtinKind"], 0) as u32;
            let Some(params) = builtin_parameters(kind) else {
                return Ok(());
            };
            let Some(meta) = params.get(param) else {
                return Ok(());
            };
            let values = list_mut(&mut device["params"])?;
            values.extend(params.iter().skip(values.len()).map(|p| json!(p.default)));
            values[param] = json!(base.clamp(meta.minimum, meta.maximum));
        }
        2 => {
            let Some(device) = row["midiEffects"].get_mut(target.device as usize) else {
                return Ok(());
            };
            let kind = signed(&device["kind"], 0);
            let Some(meta) = midi_info(kind, target.param) else {
                return Ok(());
            };
            let values = list_mut(&mut device["params"])?;
            values.extend(
                (values.len()..=param)
                    .map(|index| json!(midi_info(kind, index as i32).map_or(0.0, |p| p.default))),
            );
            values[param] = json!(base.clamp(meta.min, meta.max));
        }
        // An instrument keeps its controls outside the manifest: see `restored`.
        _ => {}
    }
    Ok(())
}

/// The song with a built-in instrument's control back at the base of the cable that leaves it.
fn restored(engine: &Engine, target: Address, base: f32) -> Result<ProjectDocument, NotaResult> {
    if target.kind != 1 || target.chain >= 0 || target.custom_slots(engine).is_some() {
        return Ok(engine.document().clone());
    }
    crate::plugin_host::device::with_instrument_value(engine, target.track, target.param, base)
}

fn remove(engine: &mut Engine, track: i32, index: i32) -> Result<(), NotaResult> {
    let owner = Owner::resolve(engine, track).ok_or(NotaResult::InvalidArg)?;
    let row = link(engine, track, index).ok_or(NotaResult::InvalidArg)?;
    let route = NotaCvRoute::from_row(engine, row);
    let target = route.target_address(track);
    let base = row["base"].as_f64().unwrap_or_default() as f32;
    let remove_row = |manifest: &mut Value| {
        list_mut(&mut owner.edit(manifest)["cvLinks"])?.remove(index as usize);
        Ok(())
    };
    let rack_host = match target.kind {
        1 => Some(-1),
        2 => crate::midi_rack::midi_host(target.device),
        _ => None,
    };
    if target.chain < 0
        && let Some(host) = rack_host
        && let Ok(state) = crate::rack::read_rack(engine, target.track, host)
        && state.macro_values.get(target.param as usize).is_some()
    {
        return crate::rack::edit_rack_with_manifest(
            engine,
            target.track,
            host,
            true,
            |rack, manifest, _| {
                let param = target.param as usize;
                if target.kind == 2 {
                    rack.macro_values[param] = base.clamp(0.0, 1.0);
                    rack.apply_initial_macros()
                        .map_err(|_| NotaResult::InvalidArg)?;
                } else {
                    rack.apply_macro(param, base.clamp(0.0, 1.0))
                        .map_err(|_| NotaResult::InvalidArg)?;
                }
                remove_row(manifest)
            },
        );
    }
    if target.chain >= 0 && target.resolves(engine) {
        return crate::rack::edit_rack_with_manifest(
            engine,
            target.track,
            target.device,
            true,
            |rack, manifest, _| {
                let chain = rack
                    .chains
                    .get_mut(target.chain as usize)
                    .ok_or(NotaResult::InvalidArg)?;
                match target.kind {
                    0 => crate::rack::set_effect_param(
                        &mut chain.effects[target.slot as usize],
                        target.param,
                        base,
                    )?,
                    1 => crate::rack::set_instrument_param(
                        &mut chain.instrument,
                        target.param,
                        base,
                    )?,
                    2 => {
                        let child = &mut chain.midi
                            [midi_slot(target.slot).ok_or(NotaResult::InvalidArg)?];
                        let param = target.param as usize;
                        let info =
                            midi_info(child.kind, target.param).ok_or(NotaResult::InvalidArg)?;
                        child
                            .params
                            .extend((child.params.len()..=param).map(|index| {
                                midi_info(child.kind, index as i32).map_or(0.0, |p| p.default)
                            }));
                        child.params[param] = base.clamp(info.min, info.max);
                    }
                    _ => {}
                }
                remove_row(manifest)
            },
        );
    }
    let destination = Owner::resolve(engine, target.track);
    let custom = target.custom_slots(engine);
    let document = restored(engine, target, base)?;
    engine.edit_document(true, |_| {
        let mut manifest = document.manifest().clone();
        if target.chain < 0
            && let Some(destination) = destination
        {
            restore_direct(target, destination, &mut manifest, base, custom.as_deref())?;
        }
        remove_row(&mut manifest)?;
        let document = document.with_manifest(manifest);
        Ok((document.map_err(|_| NotaResult::InvalidArg)?, ()))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_remove_cv_link(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> NotaResult {
    change(handle, |engine| remove(engine, track, index))
}

fn by_identity(engine: &Engine, track: i32, identity: u64) -> Option<i32> {
    let owner = Owner::resolve(engine, track)?;
    let count = list(&owner.view(engine.document().manifest())["cvLinks"]).len();
    let index = (0..count).find(|&index| engine.cv_route_id(track, index) == Some(identity))?;
    i32::try_from(index).ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_routing_remove_cv(
    handle: *mut NotaEngine,
    track: i32,
    identity: u64,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Some(index) = by_identity(engine, track, identity) else {
            return 0;
        };
        i32::from(remove(engine, track, index).is_ok())
    })
}

pub(super) enum RouteEdit {
    Invalid,
    Duplicate,
}

impl From<NotaResult> for RouteEdit {
    fn from(_: NotaResult) -> Self {
        Self::Invalid
    }
}

pub(super) fn set_route(
    engine: &mut Engine,
    track: i32,
    identity: u64,
    mut requested: NotaCvRoute,
) -> Result<i32, RouteEdit> {
    if !(-1.0..=1.0).contains(&requested.depth) || !(0..=2).contains(&requested.mode) {
        return Err(RouteEdit::Invalid);
    }
    if requested.target_kind == 1 && requested.target_chain < 0 {
        requested.target_device = -1;
    }
    let (owner, route, destination) = resolve_route(engine, track, requested)?;
    let target = route.target_address(track);
    let index = if identity == 0 {
        None
    } else {
        Some(by_identity(engine, track, identity).ok_or(RouteEdit::Invalid)? as usize)
    };
    let manifest = engine.document().manifest();
    let links = list(&owner.view(manifest)["cvLinks"]);
    for (position, row) in links.iter().enumerate() {
        let existing = NotaCvRoute::from_row(engine, row);
        if !route.same_endpoints(existing) {
            continue;
        }
        if let Some(index) = index {
            if position != index {
                return Err(RouteEdit::Duplicate);
            }
            if existing.depth == route.depth && existing.mode == route.mode {
                return Ok(index as i32);
            }
        } else {
            return Ok(position as i32);
        }
    }
    if route.output_feedback(engine, track, index) {
        return Err(RouteEdit::Invalid);
    }
    let value = target.current(engine).unwrap_or(0.0);
    let manifest = engine.document().manifest();
    let links = list(&owner.view(manifest)["cvLinks"]);
    let base = |row: &Value| row["base"].as_f64().unwrap_or_default() as f32;
    let existing_base = |owner_track, owner_row: &Value| {
        list(&owner_row["cvLinks"]).iter().find_map(|row| {
            let other = NotaCvRoute::from_row(engine, row);
            (other.target_address(owner_track) == target).then(|| base(row))
        })
    };
    let current = existing_base(MASTER_TRACK_ID, &manifest["master"])
        .or_else(|| {
            list(&manifest["tracks"])
                .iter()
                .enumerate()
                .find_map(|(index, row)| existing_base(engine.track_id(index)?, row))
        })
        .unwrap_or(value);
    let Some(index) = index else {
        let index = i32::try_from(links.len()).map_err(|_| RouteEdit::Invalid)?;
        engine.edit_manifest(|manifest| {
            list_mut(&mut owner.edit(manifest)["cvLinks"])?.push(route.row(destination, current));
            Ok(())
        })?;
        return Ok(index);
    };
    let old_row = &links[index];
    let before = NotaCvRoute::from_row(engine, old_row);
    let old_target = before.target_address(track);
    let old_base = base(old_row);
    let retargeted = old_target != target;
    if retargeted
        && old_target.chain >= 0
        && old_target
            .current(engine)
            .is_some_and(|value| value != old_base)
    {
        return Err(RouteEdit::Invalid);
    }
    let old_owner = Owner::resolve(engine, old_target.track);
    let custom = old_target.custom_slots(engine);
    let document = if retargeted {
        restored(engine, old_target, old_base)?
    } else {
        engine.document().clone()
    };
    engine.edit_cv_route_preserving_id(document, track, index, |manifest| {
        if retargeted
            && old_target.chain < 0
            && let Some(old_owner) = old_owner
        {
            restore_direct(old_target, old_owner, manifest, old_base, custom.as_deref())?;
        }
        let row = route.row(destination, if retargeted { current } else { old_base });
        owner.edit(manifest)["cvLinks"][index] = row;
        Ok(())
    })?;
    Ok(index as i32)
}

/// # Safety
/// A non-null route must point to one readable, aligned C route.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_set_cv(
    handle: *mut NotaEngine,
    track: i32,
    identity: u64,
    route: *const NotaCvRoute,
) -> i32 {
    if route.is_null() || !route.is_aligned() {
        return -1;
    }
    access(handle, -1, -1, |engine| {
        match set_route(engine, track, identity, unsafe { route.read() }) {
            Ok(index) => index,
            Err(RouteEdit::Duplicate) => -2,
            Err(RouteEdit::Invalid) => -1,
        }
    })
}

#[cfg(test)]
mod instrument_replacement_tests {
    use super::*;

    #[test]
    fn replacing_instrument_keeps_indexed_automation_and_cv() {
        use crate::{
            automation::{
                NotaAutomationPoint,
                cv::{nota_routing_cv_id, nota_track_cv_link_count},
                modulation::nota_track_add_modulator,
                nota_track_add_automation_lane, nota_track_automation_get_points,
                nota_track_automation_lane_count, nota_track_automation_set_points,
            },
            devices::{
                nota_track_add_builtin_device, nota_track_clear_instrument,
                nota_track_instrument_kind, nota_track_set_builtin_instrument,
            },
            history::{
                nota_engine_can_undo, nota_engine_clear_undo_history, nota_engine_redo,
                nota_engine_undo,
            },
            nota_engine_create, nota_engine_destroy,
            track_instrument::nota_engine_add_empty_instrument_track,
            tracks::nota_track_instrument_id,
        };

        let engine = nota_engine_create();
        let track = nota_engine_add_empty_instrument_track(engine);
        let owner = crate::nota_engine_add_audio_track(engine);
        assert_eq!(
            nota_track_set_builtin_instrument(engine, track, 0),
            NotaResult::Ok
        );
        let original = nota_track_instrument_id(engine, track);
        let lane = nota_track_add_automation_lane(engine, track, 3, -1, 0);
        assert_eq!(lane, 0);
        let point = NotaAutomationPoint {
            beat: 1.0,
            value: 0.4,
            curve: 0.0,
        };
        assert_eq!(
            unsafe { nota_track_automation_set_points(engine, track, lane, &point, 1) },
            NotaResult::Ok
        );
        let modulator = nota_track_add_modulator(engine, owner, 0);
        assert_eq!(
            nota_track_add_cv_link_to_target(engine, owner, modulator, 1, track, -1, 0),
            0
        );
        let route = nota_routing_cv_id(engine, owner, 0);
        assert!(route > 0);
        assert_eq!(nota_track_add_builtin_device(engine, owner, 0), 0);
        assert_eq!(nota_track_add_cv_link(engine, owner, modulator, 0, 0), 1);
        let effect_route = nota_routing_cv_id(engine, owner, 1);
        assert!(effect_route > 0);
        nota_engine_clear_undo_history(engine);

        assert_eq!(
            nota_track_set_builtin_instrument(engine, track, 999),
            NotaResult::Unknown
        );
        assert_eq!(
            nota_track_set_builtin_instrument(engine, owner, 0),
            NotaResult::Unknown
        );
        assert_eq!(nota_engine_can_undo(engine), 0);
        assert_eq!(
            nota_track_set_builtin_instrument(engine, track, 0),
            NotaResult::Ok
        );
        let fresh = nota_track_instrument_id(engine, track);
        assert!(fresh > 0 && fresh != original);
        assert_eq!(nota_track_automation_lane_count(engine, track), 1);
        assert_eq!(nota_routing_cv_id(engine, owner, 0), route);
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert_eq!(nota_track_instrument_id(engine, track), original);
        assert_eq!(nota_engine_can_undo(engine), 0);
        assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
        assert_eq!(nota_track_instrument_id(engine, track), fresh);

        assert_eq!(
            nota_track_set_builtin_instrument(engine, track, 18),
            NotaResult::Ok
        );
        assert_eq!(nota_track_instrument_kind(engine, track), 18);
        let mut actual = NotaAutomationPoint {
            beat: 0.0,
            value: 0.0,
            curve: 0.0,
        };
        assert_eq!(
            unsafe { nota_track_automation_get_points(engine, track, lane, &mut actual, 1) },
            1
        );
        assert_eq!(
            (actual.beat, actual.value, actual.curve),
            (point.beat, point.value, point.curve)
        );
        assert_eq!(nota_routing_cv_id(engine, owner, 0), route);

        assert_eq!(nota_track_clear_instrument(engine, track), NotaResult::Ok);
        assert_eq!(nota_track_automation_lane_count(engine, track), 0);
        assert_eq!(nota_track_cv_link_count(engine, owner), 1);
        assert_eq!(nota_routing_cv_id(engine, owner, 0), effect_route);
        assert_eq!(
            nota_track_clear_instrument(engine, track),
            NotaResult::Unknown
        );
        assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
        assert_eq!(nota_track_instrument_kind(engine, track), 18);
        assert_eq!(nota_track_automation_lane_count(engine, track), 1);
        assert_eq!(nota_routing_cv_id(engine, owner, 0), route);
        assert_eq!(nota_routing_cv_id(engine, owner, 1), effect_route);
        nota_engine_destroy(engine);
    }
}
