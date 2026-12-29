// SPDX-License-Identifier: AGPL-3.0-only
// CV topology and checked routes adapted from Nota's EngineCvTopology.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::edits::{RouteEdit, set_route};
use super::{Address, MIDI_SLOT_BASE, NotaCvRoute, Owner, link, list, signed};
use crate::{
    NotaEngine, access,
    automation::modulation::{index_of, modulator_rows, set_input},
    state::{Engine, MASTER_TRACK_ID},
};

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct NotaCvEndpointIdentity {
    track: u64,
    object: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaCvPortAddress {
    identity: NotaCvEndpointIdentity,
    track: i32,
    rack: i32,
    chain: i32,
    slot: i32,
    parameter: i32,
    kind: i32,
}

#[repr(C)]
pub struct NotaCvTopologyLink {
    source: NotaCvPortAddress,
    target: NotaCvPortAddress,
    identity: u64,
    index: i32,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NotaModulatorEndpoint {
    identity: u64,
    track_identity: u64,
    track: i32,
    id: i32,
}

impl Default for NotaModulatorEndpoint {
    fn default() -> Self {
        Self {
            identity: 0,
            track_identity: 0,
            track: -1,
            id: -1,
        }
    }
}

#[repr(C)]
pub struct NotaCvTopologyModulator {
    endpoint: NotaModulatorEndpoint,
    input_a: NotaModulatorEndpoint,
    input_b: NotaModulatorEndpoint,
    kind: i32,
    inputs: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct NotaCvTopologySize {
    links: i32,
    modulators: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotaModulatorInputEdit {
    target: NotaModulatorEndpoint,
    expected: NotaModulatorEndpoint,
    source: NotaModulatorEndpoint,
    field: i32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaCvEndpointIdentity>() == 16 && align_of::<NotaCvEndpointIdentity>() == 8);
    assert!(offset_of!(NotaCvEndpointIdentity, track) == 0);
    assert!(offset_of!(NotaCvEndpointIdentity, object) == 8);
    assert!(size_of::<NotaCvPortAddress>() == 40 && align_of::<NotaCvPortAddress>() == 8);
    assert!(offset_of!(NotaCvPortAddress, identity) == 0);
    assert!(offset_of!(NotaCvPortAddress, track) == 16);
    assert!(offset_of!(NotaCvPortAddress, rack) == 20);
    assert!(offset_of!(NotaCvPortAddress, chain) == 24);
    assert!(offset_of!(NotaCvPortAddress, slot) == 28);
    assert!(offset_of!(NotaCvPortAddress, parameter) == 32);
    assert!(offset_of!(NotaCvPortAddress, kind) == 36);
    assert!(size_of::<NotaCvTopologyLink>() == 96 && align_of::<NotaCvTopologyLink>() == 8);
    assert!(offset_of!(NotaCvTopologyLink, source) == 0);
    assert!(offset_of!(NotaCvTopologyLink, target) == 40);
    assert!(offset_of!(NotaCvTopologyLink, identity) == 80);
    assert!(offset_of!(NotaCvTopologyLink, index) == 88);
    assert!(size_of::<NotaModulatorEndpoint>() == 24 && align_of::<NotaModulatorEndpoint>() == 8);
    assert!(offset_of!(NotaModulatorEndpoint, identity) == 0);
    assert!(offset_of!(NotaModulatorEndpoint, track_identity) == 8);
    assert!(offset_of!(NotaModulatorEndpoint, track) == 16);
    assert!(offset_of!(NotaModulatorEndpoint, id) == 20);
    assert!(
        size_of::<NotaCvTopologyModulator>() == 80 && align_of::<NotaCvTopologyModulator>() == 8
    );
    assert!(offset_of!(NotaCvTopologyModulator, endpoint) == 0);
    assert!(offset_of!(NotaCvTopologyModulator, input_a) == 24);
    assert!(offset_of!(NotaCvTopologyModulator, input_b) == 48);
    assert!(offset_of!(NotaCvTopologyModulator, kind) == 72);
    assert!(offset_of!(NotaCvTopologyModulator, inputs) == 76);
    assert!(size_of::<NotaCvTopologySize>() == 8 && align_of::<NotaCvTopologySize>() == 4);
    assert!(offset_of!(NotaCvTopologySize, links) == 0);
    assert!(offset_of!(NotaCvTopologySize, modulators) == 4);
    assert!(size_of::<NotaModulatorInputEdit>() == 80 && align_of::<NotaModulatorInputEdit>() == 8);
    assert!(offset_of!(NotaModulatorInputEdit, target) == 0);
    assert!(offset_of!(NotaModulatorInputEdit, expected) == 24);
    assert!(offset_of!(NotaModulatorInputEdit, source) == 48);
    assert!(offset_of!(NotaModulatorInputEdit, field) == 72);
};

fn track_identity(engine: &Engine, track: i32) -> u64 {
    engine
        .routing_identities
        .query(track, -1, -1, 4, -1)
        .unwrap_or(0)
}

fn modulator_endpoint(engine: &Engine, track: i32, id: i32) -> NotaModulatorEndpoint {
    if id < 0 {
        return NotaModulatorEndpoint::default();
    }
    NotaModulatorEndpoint {
        identity: engine
            .routing_identities
            .query(track, -1, -1, 5, id)
            .unwrap_or(0),
        track_identity: track_identity(engine, track),
        track,
        id,
    }
}

fn input(kind: i32, field: i32) -> Option<&'static str> {
    match (kind, field) {
        (5 | 6, 10) => Some("inputA"),
        (5, 11) => Some("inputB"),
        _ => None,
    }
}

fn observed_input(
    engine: &Engine,
    track: i32,
    target: i32,
    field: i32,
) -> Option<NotaModulatorEndpoint> {
    let rows = modulator_rows(engine, track);
    let row = &rows[index_of(rows, target)?];
    let key = input(signed(&row["kind"], -1), field)?;
    Some(modulator_endpoint(engine, track, signed(&row[key], -1)))
}

/// # Safety
/// A non-null output must point to one writable, aligned C endpoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_mod_input(
    handle: *const NotaEngine,
    track: i32,
    target: i32,
    field: i32,
    output: *mut NotaModulatorEndpoint,
) {
    if output.is_null() || !output.is_aligned() {
        return;
    }
    let source = access(
        handle,
        NotaModulatorEndpoint::default(),
        NotaModulatorEndpoint::default(),
        |engine| observed_input(engine, track, target, field).unwrap_or_default(),
    );
    unsafe { output.write(source) };
}

/// # Safety
/// A non-null edit must point to one readable, aligned C edit record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_edit_mod_input(
    handle: *mut NotaEngine,
    track: i32,
    edit: *const NotaModulatorInputEdit,
) -> u32 {
    const CHANGED: u32 = 0;
    const UNCHANGED: u32 = 1;
    const INVALID: u32 = 2;
    const STALE: u32 = 3;
    if edit.is_null() || !edit.is_aligned() {
        return INVALID;
    }
    access(handle, INVALID, STALE, |engine| {
        let edit = unsafe { edit.read() };
        let target = modulator_endpoint(engine, track, edit.target.id);
        if target.identity == 0 || target != edit.target {
            return STALE;
        }
        let Some(expected) = observed_input(engine, track, edit.target.id, edit.field) else {
            return INVALID;
        };
        if edit.source.id < -1 || edit.source.id == edit.target.id {
            return INVALID;
        }
        let source = modulator_endpoint(engine, track, edit.source.id);
        if expected != edit.expected
            || source != edit.source
            || (source.id >= 0 && source.identity == 0)
        {
            return STALE;
        }
        if expected == source {
            return UNCHANGED;
        }
        let Some(owner) = Owner::resolve(engine, track) else {
            return STALE;
        };
        match set_input(
            engine,
            owner,
            track,
            target.id,
            edit.field as usize,
            source.id,
        ) {
            Ok(()) => CHANGED,
            Err(_) => INVALID,
        }
    })
}

fn port(
    engine: &Engine,
    track: i32,
    rack: i32,
    chain: i32,
    slot: i32,
    kind: i32,
    parameter: i32,
) -> NotaCvPortAddress {
    let identity = NotaCvEndpointIdentity {
        track: track_identity(engine, track),
        object: engine
            .routing_identities
            .query(track, rack, chain, kind, slot)
            .unwrap_or(0),
    };
    NotaCvPortAddress {
        identity,
        track,
        rack,
        chain,
        slot,
        parameter,
        kind,
    }
}

fn device_port(engine: &Engine, address: Address) -> NotaCvPortAddress {
    let kind = match address.kind {
        0 => 1,
        1 => 0,
        2 => 2,
        _ => -1,
    };
    let (rack, slot) = if address.chain < 0 {
        (-1, if kind == 0 { -1 } else { address.device })
    } else {
        let slot = if kind == 2 {
            MIDI_SLOT_BASE
                .checked_sub(address.slot)
                .filter(|&slot| slot >= 0)
                .unwrap_or(-2)
        } else {
            address.slot
        };
        (address.device, slot)
    };
    port(
        engine,
        address.track,
        rack,
        address.chain,
        slot,
        kind,
        address.param,
    )
}

fn endpoints(
    engine: &Engine,
    owner: i32,
    route: NotaCvRoute,
) -> (NotaCvPortAddress, NotaCvPortAddress) {
    let source = if route.source_kind == 0 {
        port(engine, owner, -1, -1, route.source_mod, 5, -1)
    } else {
        device_port(engine, route.source_address(owner))
    };
    (source, device_port(engine, route.target_address(owner)))
}

fn modulator_snapshot(
    engine: &Engine,
    track: i32,
) -> impl Iterator<Item = NotaCvTopologyModulator> + '_ {
    modulator_rows(engine, track).iter().map(move |row| {
        let id = signed(&row["id"], -1);
        let kind = signed(&row["kind"], -1);
        let read = |field| {
            input(kind, field).map(|key| modulator_endpoint(engine, track, signed(&row[key], -1)))
        };
        let a = read(10);
        let b = read(11);
        NotaCvTopologyModulator {
            endpoint: modulator_endpoint(engine, track, id),
            input_a: a.unwrap_or_default(),
            input_b: b.unwrap_or_default(),
            kind,
            inputs: u32::from(a.is_some()) | (u32::from(b.is_some()) << 1),
        }
    })
}

fn links_snapshot(engine: &Engine, track: i32) -> impl Iterator<Item = NotaCvTopologyLink> + '_ {
    let route_rows = Owner::resolve(engine, track).map_or(&[][..], |owner| {
        list(&owner.view(engine.document().manifest())["cvLinks"])
    });
    route_rows
        .iter()
        .enumerate()
        .filter_map(move |(index, row)| {
            let identity = engine.cv_route_id(track, index)?;
            let (source, target) = endpoints(engine, track, NotaCvRoute::from_row(engine, row));
            (source.identity.object != 0 && target.identity.object != 0).then_some(
                NotaCvTopologyLink {
                    source,
                    target,
                    identity,
                    index: index as i32,
                },
            )
        })
}

/// # Safety
/// A non-null output size record and both positive-capacity writable arrays must
/// be aligned and nonoverlapping.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_cv_topology(
    handle: *const NotaEngine,
    links: *mut NotaCvTopologyLink,
    link_capacity: i32,
    modulators: *mut NotaCvTopologyModulator,
    modulator_capacity: i32,
    size: *mut NotaCvTopologySize,
) {
    if size.is_null() || !size.is_aligned() {
        return;
    }
    unsafe { size.write(NotaCvTopologySize::default()) };
    access(handle, (), (), |engine| {
        let tracks = (0..engine.track_count() as usize)
            .filter_map(|index| engine.track_id(index))
            .chain(std::iter::once(MASTER_TRACK_ID));
        let link_count = tracks
            .clone()
            .flat_map(|track| links_snapshot(engine, track))
            .count();
        let mod_count = tracks
            .clone()
            .flat_map(|track| modulator_snapshot(engine, track))
            .count();
        let (Ok(link_count), Ok(mod_count)) = (i32::try_from(link_count), i32::try_from(mod_count))
        else {
            return;
        };
        unsafe {
            size.write(NotaCvTopologySize {
                links: link_count,
                modulators: mod_count,
            })
        };
        if link_capacity < link_count
            || modulator_capacity < mod_count
            || (link_count != 0 && (links.is_null() || !links.is_aligned()))
            || (mod_count != 0 && (modulators.is_null() || !modulators.is_aligned()))
        {
            return;
        }
        for (index, link) in tracks
            .clone()
            .flat_map(|track| links_snapshot(engine, track))
            .enumerate()
        {
            unsafe { links.add(index).write(link) };
        }
        for (index, modulator) in tracks
            .flat_map(|track| modulator_snapshot(engine, track))
            .enumerate()
        {
            unsafe { modulators.add(index).write(modulator) };
        }
    });
}

/// # Safety
/// Non-null routes and identities must point to one readable, aligned C record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_edit_cv(
    handle: *mut NotaEngine,
    track: i32,
    identity: u64,
    route: *const NotaCvRoute,
    source: *const NotaCvEndpointIdentity,
    target: *const NotaCvEndpointIdentity,
    expected: *const NotaCvRoute,
) -> u32 {
    const CHANGED: u32 = 0;
    const UNCHANGED: u32 = 1;
    const INVALID: u32 = 2;
    const DUPLICATE: u32 = 3;
    const STALE: u32 = 4;
    if route.is_null()
        || !route.is_aligned()
        || source.is_null()
        || !source.is_aligned()
        || target.is_null()
        || !target.is_aligned()
        || (!expected.is_null() && !expected.is_aligned())
        || (identity != 0) == expected.is_null()
    {
        return INVALID;
    }
    access(handle, INVALID, STALE, |engine| {
        let route = unsafe { route.read() };
        if !(0..=1).contains(&route.source_kind)
            || !(0..=2).contains(&route.target_kind)
            || route.source_chain < -1
            || route.target_chain < -1
        {
            return INVALID;
        }
        let (from, to) = endpoints(engine, track, route);
        if from.identity.object == 0
            || to.identity.object == 0
            || from.identity != unsafe { source.read() }
            || to.identity != unsafe { target.read() }
        {
            return STALE;
        }
        let allows = |port: NotaCvPortAddress, flag| {
            parameter_ports(engine, port)
                .get(port.parameter as usize)
                .is_some_and(|mask| *mask & flag != 0)
        };
        if (route.source_kind == 1 && !allows(from, 2)) || !allows(to, 1) {
            return INVALID;
        }
        if !expected.is_null() {
            let owner = Owner::resolve(engine, track).expect("checked identity");
            let count = list(&owner.view(engine.document().manifest())["cvLinks"]).len();
            let Some(index) =
                (0..count).find(|&index| engine.cv_route_id(track, index) == Some(identity))
            else {
                return STALE;
            };
            let Some(current) = link(engine, track, index as i32) else {
                return STALE;
            };
            if NotaCvRoute::from_row(engine, current) != unsafe { expected.read() } {
                return STALE;
            }
        }
        let revision = engine.revision();
        match set_route(engine, track, identity, route) {
            Ok(_) if engine.revision() == revision => UNCHANGED,
            Ok(_) => CHANGED,
            Err(RouteEdit::Invalid) => INVALID,
            Err(RouteEdit::Duplicate) => DUPLICATE,
        }
    })
}

fn audio_ports(kind: i32, authored: impl Fn(usize) -> Option<f32>) -> Vec<u8> {
    use ndms_effects::{ParameterInfo, builtin_parameters};
    let Ok(kind) = u32::try_from(kind) else {
        return Vec::new();
    };
    builtin_parameters(kind).map_or_else(Vec::new, |params| {
        params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                if super::CvOutput::from_parameter(kind, index).is_some() {
                    2
                } else if param.flags & ParameterInfo::EDITOR_VIEW == 0
                    && super::audio_param(kind as i32, index, &authored)
                {
                    3
                } else {
                    0
                }
            })
            .collect()
    })
}

fn midi_ports(kind: i32) -> Vec<u8> {
    use ndms_midi_effects::MidiEffectKind;
    MidiEffectKind::ALL
        .get(kind as usize)
        .map_or_else(Vec::new, |midi| {
            (0..midi.param_count())
                .map(|index| u8::from(midi.cv_parameter(index).is_some()))
                .collect()
        })
}

fn parameter_ports(engine: &Engine, address: NotaCvPortAddress) -> Vec<u8> {
    let Some(owner) = Owner::resolve(engine, address.track) else {
        return Vec::new();
    };
    if address.chain < 0 {
        let row = owner.view(engine.document().manifest());
        let custom = match address.kind {
            0 => crate::custom::cv_slots(engine, address.track, 0, -1),
            1 => crate::custom::cv_slots(engine, address.track, 0, address.slot),
            2 => crate::custom::cv_slots(engine, address.track, 1, address.slot),
            _ => None,
        };
        if let Some(slots) = custom {
            let flags = if address.kind == 1 { 3 } else { 1 };
            return slots
                .iter()
                .map(|slot| if slot.is_some() { flags } else { 0 })
                .collect();
        }
        return match address.kind {
            0 => {
                let kind = signed(&row["instrument"]["kind"], -2);
                if matches!(kind, 3 | 4) {
                    return crate::rack::read_rack(engine, address.track, -1)
                        .map_or_else(|_| Vec::new(), |rack| vec![1; rack.macro_values.len()]);
                }
                ndms_instruments::REGISTRATIONS
                    .iter()
                    .find(|entry| entry.kind == kind)
                    .map_or_else(Vec::new, |entry| {
                        entry
                            .parameters
                            .iter()
                            .map(|p| u8::from(p.id != "view"))
                            .collect()
                    })
            }
            1 => row["devices"]
                .get(address.slot as usize)
                .map_or_else(Vec::new, |device| {
                    audio_ports(signed(&device["builtinKind"], 0), |i| {
                        device["params"][i].as_f64().map(|v| v as f32)
                    })
                }),
            2 => row["midiEffects"]
                .get(address.slot as usize)
                .map_or_else(Vec::new, |device| match signed(&device["kind"], 0) {
                    6 => super::midi_rack(engine, address.track, address.slot).map_or_else(
                        Vec::new,
                        |state| {
                            (0..state.macro_values.len())
                                .map(|index| u8::from(state.midi_cv_macro(index).is_some()))
                                .collect()
                        },
                    ),
                    kind => midi_ports(kind),
                }),
            _ => Vec::new(),
        };
    }
    let Ok(rack) = crate::rack::read_rack(engine, address.track, address.rack) else {
        return Vec::new();
    };
    let Some(chain) = rack.chains.get(address.chain as usize) else {
        return Vec::new();
    };
    match address.kind {
        0 => {
            let child = &chain.instrument;
            (0..crate::rack::instrument_param_count(child))
                .map(|index| u8::from(super::child_instrument_param(child, index as usize)))
                .collect()
        }
        1 => chain
            .effects
            .get(address.slot as usize)
            .map_or_else(Vec::new, |effect| {
                audio_ports(effect.kind, |i| effect.params.get(i).copied())
            }),
        2 => chain
            .midi
            .get(address.slot as usize)
            .map_or_else(Vec::new, |effect| midi_ports(effect.kind)),
        _ => Vec::new(),
    }
}

/// # Safety
/// A non-null address must point to an aligned C port address. A non-null output
/// must be writable for `capacity` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_cv_parameter_ports(
    handle: *const NotaEngine,
    address: *const NotaCvPortAddress,
    first: i32,
    output: *mut u8,
    capacity: i32,
) -> i32 {
    if address.is_null()
        || !address.is_aligned()
        || first < 0
        || capacity < 0
        || (capacity > 0 && output.is_null())
    {
        return 0;
    }
    let address = unsafe { address.read() };
    access(handle, 0, 0, |engine| {
        let current = port(
            engine,
            address.track,
            address.rack,
            address.chain,
            address.slot,
            address.kind,
            address.parameter,
        );
        if current.identity != address.identity || current.identity.object == 0 {
            return 0;
        }
        let ports = parameter_ports(engine, address);
        let Some(ports) = ports.get(first as usize..) else {
            return 0;
        };
        for (index, &port) in ports.iter().take(capacity as usize).enumerate() {
            unsafe { output.add(index).write(port) };
        }
        ports.len() as i32
    })
}

#[cfg(test)]
pub(super) fn first_target_ports(handle: *const NotaEngine, track: i32) -> Vec<u8> {
    let target = access(handle, None, None, |engine| {
        links_snapshot(engine, track).next().map(|link| link.target)
    })
    .expect("registered CV endpoints");
    let mut ports = [0; 8];
    let count = unsafe {
        nota_routing_cv_parameter_ports(handle, &target, 0, ports.as_mut_ptr(), ports.len() as i32)
    };
    ports[..count as usize].to_vec()
}

#[test]
fn shutter_output_mask_cannot_be_used_as_an_input() {
    let ports = audio_ports(19, |_| None);
    assert_eq!(ports[27], 2);
    assert_eq!(ports[24], 0);
    assert_eq!(ports[28..60], [3; 32]);
    assert_eq!(audio_ports(19, |i| (i == 24).then_some(1.0))[16], 0);
}
