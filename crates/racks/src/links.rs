// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Addresses follow ProjectService.cs and EngineRack.cpp at ea4778c2d0b1048340542d955fdaec28642636e7.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::{Chain, Child, RackError, RackKind, RackState};

const INSTRUMENT: i32 = -1;
const MIDI_BASE: i32 = -1000;
const DRUM_BASE: i32 = -100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkOwner {
    Track(usize),
    Master,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NestedSidechain {
    pub host: i32,
    pub chain: usize,
    pub slot: i32,
    pub source: Option<usize>,
    pub part: Option<usize>,
    pub tap_pre: bool,
    pub gain_db: f32,
    pub mix: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NestedCcRoute {
    pub host: i32,
    pub chain: usize,
    pub index: usize,
    pub dest_device: i32,
    pub dest_chain: Option<usize>,
    pub dest_slot: i32,
    pub param: usize,
    pub depth: f32,
}

pub fn nested_sidechains(bus: &Value) -> Result<Vec<NestedSidechain>, RackError> {
    list(bus, "nestedSidechains")?
        .iter()
        .map(sidechain)
        .collect()
}

pub fn nested_cc_routes(bus: &Value) -> Result<Vec<NestedCcRoute>, RackError> {
    list(bus, "nestedCcRoutes")?.iter().map(cc_route).collect()
}

fn sidechain(value: &Value) -> Result<NestedSidechain, RackError> {
    require_object(value, "nestedSidechains")?;
    let route = NestedSidechain {
        host: int(value, "host", 0)?,
        chain: index(value, "chain", 0)?,
        slot: int(value, "slot", 0)?,
        source: option_index(value, "source")?,
        part: sidechain_part(value, "part")?,
        tap_pre: value
            .get("tapPre")
            .filter(|value| !value.is_null())
            .map_or(Ok(false), |value| {
                value.as_bool().ok_or(RackError::Invalid("tapPre"))
            })?,
        gain_db: float(value, "gainDb", 0.0)?,
        mix: float(value, "mix", 1.0)?.clamp(0.0, 1.0),
    };
    if (route.host < INSTRUMENT && drum_host_index(route.host).is_none())
        || route.slot < INSTRUMENT
        || (route.source.is_none() && route.part.is_some())
    {
        return Err(RackError::Invalid("nested sidechain address"));
    }
    Ok(route)
}

fn cc_route(value: &Value) -> Result<NestedCcRoute, RackError> {
    require_object(value, "nestedCcRoutes")?;
    let route = NestedCcRoute {
        host: int(value, "host", 0)?,
        chain: index(value, "chain", 0)?,
        index: index(value, "index", 0)?,
        dest_device: int(value, "destDevice", -2)?,
        dest_chain: option_index(value, "destChain")?,
        dest_slot: int(value, "destSlot", -1)?,
        param: index(value, "param", -1)?,
        depth: float(value, "depth", 1.0)?.clamp(0.0, 1.0),
    };
    if (route.host != INSTRUMENT && midi_host_index(route.host).is_none())
        || (route.dest_chain.is_none() && (route.dest_device < 0 || route.dest_slot != -1))
        || (route.dest_chain.is_some() && route.dest_slot < 0)
    {
        return Err(RackError::Invalid("nested CC route address"));
    }
    Ok(route)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CvTarget {
    Audio(usize),
    Midi(usize),
    Instrument,
    Child { host: i32, chain: usize, slot: i32 },
}

impl CvTarget {
    pub fn rack_macro(host: i32) -> Self {
        match host {
            INSTRUMENT => Self::Instrument,
            ..=DRUM_BASE => Self::Child {
                host: INSTRUMENT,
                chain: (DRUM_BASE - host) as usize,
                slot: INSTRUMENT,
            },
            host if host <= MIDI_BASE => Self::Midi((MIDI_BASE - host) as usize),
            _ => Self::Audio(host as usize),
        }
    }

    fn matches(self, link: &CvLink) -> bool {
        let target = link.target;
        match self {
            Self::Child { host, chain, slot } => {
                target.device == host && target.chain == Some(chain) && target.slot == slot
            }
            Self::Audio(index) => {
                target.chain.is_none() && link.target_kind == 0 && target.device as usize == index
            }
            Self::Midi(index) => {
                target.chain.is_none() && link.target_kind == 2 && target.device as usize == index
            }
            Self::Instrument => target.chain.is_none() && link.target_kind == 1,
        }
    }

    /// Update every cable that shares the edited control, including links owned by other tracks.
    pub fn set_base(self, manifest: &mut Value, target: LinkOwner, parameter: usize, value: f32) {
        let update = |owner, bus: &mut Value| {
            if let Some(routes) = bus.get_mut("cvLinks").and_then(Value::as_array_mut) {
                for row in routes {
                    if let Ok(link) = cv_link(row)
                        && link.target_param == parameter
                        && target_owner(owner, link.track) == target
                        && self.matches(&link)
                    {
                        row["base"] = json!(value);
                    }
                }
            }
        };
        if let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) {
            for (index, track) in tracks.iter_mut().enumerate() {
                update(LinkOwner::Track(index), track);
            }
        }
        if let Some(master) = manifest.get_mut("master") {
            update(LinkOwner::Master, master);
        }
    }
}

#[derive(Clone, Copy)]
struct CvPath {
    device: i32,
    chain: Option<usize>,
    slot: i32,
}

#[derive(Clone, Copy)]
struct CvLink {
    source_kind: i32,
    source_id: i32,
    source: CvPath,
    source_param: usize,
    target_kind: i32,
    track: i32,
    target: CvPath,
    target_param: usize,
}

fn cv_link(value: &Value) -> Result<CvLink, RackError> {
    require_object(value, "cvLinks")?;
    let source_kind = int(value, "sourceKind", 0)?;
    let target_kind = int(value, "targetKind", 0)?;
    let track = int(value, "targetTrack", -1)?;
    if !matches!(source_kind, 0 | 1) || !matches!(target_kind, 0..=2) || track < -2 {
        return Err(RackError::Invalid("CV endpoint kind or target track"));
    }
    if !matches!(int(value, "mode", 0)?, 0..=2) {
        return Err(RackError::Invalid("CV link mode"));
    }
    float(value, "depth", 1.0)?;
    float(value, "base", 0.0)?;
    let target_param = index(value, "param", -1)?;
    let source_param = if source_kind == 1 {
        index(value, "sourceParam", -1)?
    } else {
        0
    };
    let source = CvPath {
        device: int(value, "sourceDevice", -1)?,
        chain: option_index(value, "sourceChain")?,
        slot: int(value, "sourceSlot", -1)?,
    };
    let target = CvPath {
        device: int(value, "device", -1)?,
        chain: option_index(value, "targetChain")?,
        slot: int(value, "targetSlot", -1)?,
    };
    if (source_kind == 0 && source.chain.is_some())
        || (source.chain.is_none() && source.slot != -1)
        || (target.chain.is_none() && target.slot != -1)
    {
        return Err(RackError::Invalid("CV chain and slot"));
    }
    let source_id = int(value, "source", 0)?;
    if source_kind == 0 && source_id < 0 {
        return Err(RackError::Invalid("CV source modulator"));
    }
    Ok(CvLink {
        source_kind,
        source_id,
        source,
        source_param,
        target_kind,
        track,
        target,
        target_param,
    })
}

/// Validates positional sidecar references against the loaded racks and the project track order.
pub fn validate<'a>(
    manifest: &Value,
    racks: impl Fn(LinkOwner, i32) -> Option<&'a RackState>,
) -> Result<(), RackError> {
    for (owner, bus) in buses(manifest)? {
        let mut parents = BTreeSet::new();
        for route in nested_sidechains(bus)? {
            if let Some(source) = route.source {
                let source_owner = LinkOwner::Track(source);
                let source_bus = get_bus(manifest, source_owner)?;
                if let Some(part) = route.part {
                    let count = match int(&source_bus["instrument"], "kind", 0)? {
                        3 | 4 => rack_at(&racks, source_owner, INSTRUMENT)?.chains.len(),
                        12 => 8,
                        _ => 0,
                    };
                    if part >= count {
                        return Err(RackError::Invalid("nested sidechain source part"));
                    }
                }
                if !parents.insert((route.host, route.chain, route.slot)) {
                    return Err(RackError::Invalid("duplicate nested sidechain destination"));
                }
                let chain = chain_at(&racks, owner, route.host, route.chain)?;
                if route.slot == -1 && route.host != INSTRUMENT {
                    return Err(RackError::Invalid("nested sidechain instrument address"));
                }
                let child = slot_at(chain, route.slot)?;
                let accepts = match route.slot {
                    INSTRUMENT => child.kind == 11,
                    _ => ndms_effects::builtin_accepts_sidechain(child.kind as u32) != Some(false),
                };
                if !accepts
                    || (route.part.is_some()
                        && route.slot >= 0
                        && matches!(child.kind, 10 | 27 | 30))
                {
                    return Err(RackError::Invalid("nested sidechain consumer"));
                }
            }
        }

        let mut emitters = BTreeSet::new();
        for route in nested_cc_routes(bus)? {
            if owner == LinkOwner::Master
                || !emitters.insert((route.host, route.chain, route.index))
            {
                return Err(RackError::Invalid("nested CC source"));
            }
            let chain = chain_at(&racks, owner, route.host, route.chain)?;
            if chain
                .midi
                .get(route.index)
                .is_none_or(|device| device.kind != 0)
            {
                return Err(RackError::Invalid("nested CC source is not an arpeggiator"));
            }
            let kind = if let Some(chain) = route.dest_chain {
                slot_at(
                    chain_at(&racks, owner, route.dest_device, chain)?,
                    route.dest_slot,
                )?
                .kind
            } else {
                int(
                    top_device(bus, "devices", route.dest_device)?,
                    "builtinKind",
                    0,
                )?
            };
            validate_parameter(0, kind, route.param)?;
        }

        let modulators = list(bus, "modulators")?;
        for value in list(bus, "cvLinks")? {
            let link = cv_link(value)?;
            if link.source_kind == 0 {
                let mut found = false;
                for modulator in modulators {
                    found |= int(modulator, "id", 0)? == link.source_id;
                }
                if !found {
                    return Err(RackError::Invalid("CV source modulator does not exist"));
                }
            } else {
                validate_endpoint(bus, &racks, owner, link.source, 0, link.source_param)?;
            }
            let target = target_owner(owner, link.track);
            validate_endpoint(
                get_bus(manifest, target)?,
                &racks,
                target,
                link.target,
                link.target_kind,
                link.target_param,
            )?;
        }
    }
    Ok(())
}

fn validate_endpoint<'a>(
    bus: &Value,
    racks: &impl Fn(LinkOwner, i32) -> Option<&'a RackState>,
    owner: LinkOwner,
    path: CvPath,
    kind: i32,
    parameter: usize,
) -> Result<(), RackError> {
    let child_kind = if let Some(index) = path.chain {
        let chain = chain_at(racks, owner, path.device, index)?;
        let slot_kind = match path.slot {
            INSTRUMENT => 1,
            slot if slot <= MIDI_BASE => 2,
            _ => 0,
        };
        if slot_kind != kind {
            return Err(RackError::Invalid("CV target slot kind"));
        }
        slot_at(chain, path.slot)?.kind
    } else {
        match kind {
            0 => int(top_device(bus, "devices", path.device)?, "builtinKind", 0)?,
            1 if matches!(owner, LinkOwner::Track(_))
                && int(bus, "type", 0)? == 1
                && int(&bus["instrument"], "kind", 0)? != -2 =>
            {
                int(&bus["instrument"], "kind", 0)?
            }
            2 => int(top_device(bus, "midiEffects", path.device)?, "kind", 0)?,
            _ => return Err(RackError::Invalid("CV instrument target")),
        }
    };
    validate_parameter(kind, child_kind, parameter)
}

fn validate_parameter(kind: i32, child_kind: i32, parameter: usize) -> Result<(), RackError> {
    let count = match kind {
        0 => ndms_effects::builtin_parameters(child_kind as u32).map(<[_]>::len),
        1 => ndms_instruments::REGISTRATIONS
            .iter()
            .find(|reg| reg.kind == child_kind)
            .map(|reg| reg.parameters.len()),
        _ => ndms_midi_effects::MidiEffectKind::ALL
            .into_iter()
            .find(|kind| *kind as i32 == child_kind)
            .map(ndms_midi_effects::MidiEffectKind::param_count),
    };
    if count.is_some_and(|count| parameter >= count) {
        return Err(RackError::Invalid("rack link parameter index"));
    }
    Ok(())
}

fn slot_at(chain: &Chain, slot: i32) -> Result<&Child, RackError> {
    let child = match slot {
        0.. => chain.effects.get(slot as usize),
        INSTRUMENT => (chain.instrument.kind >= 0 || !chain.instrument.plugin_id.is_empty())
            .then_some(&chain.instrument),
        slot if slot <= MIDI_BASE => chain
            .midi
            .get((i64::from(MIDI_BASE) - i64::from(slot)) as usize),
        _ => None,
    };
    child.ok_or(RackError::Invalid("rack child slot"))
}

fn top_device<'a>(bus: &'a Value, field: &'static str, index: i32) -> Result<&'a Value, RackError> {
    let devices = list(bus, field)?;
    usize::try_from(index)
        .ok()
        .and_then(|index| devices.get(index))
        .filter(|device| device.is_object())
        .ok_or(RackError::Invalid(field))
}

fn chain_at<'a>(
    racks: &impl Fn(LinkOwner, i32) -> Option<&'a RackState>,
    owner: LinkOwner,
    host: i32,
    chain: usize,
) -> Result<&'a Chain, RackError> {
    rack_at(racks, owner, host)?
        .chains
        .get(chain)
        .ok_or(RackError::Invalid("rack chain index"))
}

fn rack_at<'a>(
    racks: &impl Fn(LinkOwner, i32) -> Option<&'a RackState>,
    owner: LinkOwner,
    host: i32,
) -> Result<&'a RackState, RackError> {
    let rack = if let Some(outer) = drum_host_index(host) {
        racks(owner, INSTRUMENT)
            .and_then(|rack| rack.chains.get(outer))
            .and_then(|chain| chain.instrument.payload.rack())
            .filter(|rack| rack.kind == RackKind::Drum)
    } else {
        racks(owner, host).filter(|rack| match host {
            INSTRUMENT => matches!(rack.kind, RackKind::Instrument | RackKind::Drum),
            0.. => rack.kind == RackKind::Audio,
            host => midi_host_index(host).is_some() && rack.kind == RackKind::Midi,
        })
    };
    rack.ok_or(RackError::Invalid("rack link host"))
}

fn midi_host_index(host: i32) -> Option<usize> {
    ((DRUM_BASE + 1)..=MIDI_BASE)
        .contains(&host)
        .then(|| (MIDI_BASE - host) as usize)
}

fn drum_host_index(host: i32) -> Option<usize> {
    (host <= DRUM_BASE).then(|| (i64::from(DRUM_BASE) - i64::from(host)) as usize)
}

/// Updates links for a rack chain reorder or deletion. Deleted destinations are disconnected.
pub fn remap_chains(
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    old_to_new: &[Option<usize>],
) -> Result<(), RackError> {
    validate_edit(manifest, owner, host, old_to_new)?;
    let mut next = manifest.clone();
    remap_in_place(&mut next, owner, host, old_to_new)?;
    *manifest = next;
    Ok(())
}

fn validate_edit(
    manifest: &Value,
    owner: LinkOwner,
    host: i32,
    old_to_new: &[Option<usize>],
) -> Result<(), RackError> {
    get_bus(manifest, owner)?;
    let mut used = BTreeSet::new();
    let limit = chain_limit(host);
    if (host < INSTRUMENT && midi_host_index(host).is_none() && drum_host_index(host).is_none())
        || old_to_new.len() > limit
        || old_to_new
            .iter()
            .flatten()
            .any(|&index| index >= limit || !used.insert(index))
    {
        return Err(RackError::Invalid("rack chain remap"));
    }
    Ok(())
}

fn chain_limit(host: i32) -> usize {
    if midi_host_index(host).is_some() {
        16
    } else {
        128
    }
}

/// Updates sidecars after duplicating a chain immediately after its original position.
pub fn duplicate_chain(
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    source: usize,
    chain_count: usize,
) -> Result<(), RackError> {
    if source >= chain_count || chain_count >= chain_limit(host) {
        return Err(RackError::Invalid("rack chain copy index"));
    }
    let at = source + 1;
    let positions: Vec<_> = (0..chain_count)
        .map(|index| Some(index + usize::from(index >= at)))
        .collect();
    validate_edit(manifest, owner, host, &positions)?;
    let mut next = manifest.clone();
    remap_in_place(&mut next, owner, host, &positions)?;
    let bus = get_bus_mut(&mut next, owner)?;
    for (field, is_cc) in [("nestedSidechains", false), ("nestedCcRoutes", true)] {
        edit_list(bus, field, |items| {
            let mut copies = Vec::new();
            for item in items.iter() {
                let (row_host, chain) = if is_cc {
                    let route = cc_route(item)?;
                    (route.host, route.chain)
                } else {
                    let route = sidechain(item)?;
                    (route.host, route.chain)
                };
                if row_host == host && chain == source {
                    let mut copy = item.clone();
                    copy["chain"] = json!(at);
                    if is_cc {
                        let route = cc_route(item)?;
                        if route.dest_device == host && route.dest_chain == Some(source) {
                            copy["destChain"] = json!(at);
                        } else if host == INSTRUMENT
                            && route.dest_chain.is_some()
                            && drum_host_index(route.dest_device) == Some(source)
                        {
                            copy["destDevice"] = json!(DRUM_BASE - at as i32);
                        }
                    }
                    copies.push(copy);
                } else if host == INSTRUMENT && drum_host_index(row_host) == Some(source) {
                    let mut copy = item.clone();
                    copy["host"] = json!(DRUM_BASE - at as i32);
                    copies.push(copy);
                }
            }
            items.extend(copies);
            Ok(())
        })?;
    }
    *manifest = next;
    Ok(())
}

fn remap_in_place(
    manifest: &mut Value,
    edited: LinkOwner,
    host: i32,
    map: &[Option<usize>],
) -> Result<(), RackError> {
    let track_count = list(manifest, "tracks")?.len();
    for owner in (0..track_count)
        .map(LinkOwner::Track)
        .chain([LinkOwner::Master])
    {
        if owner == LinkOwner::Master && manifest["master"].is_null() {
            continue;
        }
        let bus = get_bus_mut(manifest, owner)?;
        keep_links(bus, "nestedSidechains", |item| {
            let route = sidechain(item)?;
            if owner == edited
                && !remap_rack_path(
                    item,
                    (route.host, Some(route.chain)),
                    ("host", "chain"),
                    host,
                    map,
                )?
            {
                return Ok(false);
            }
            if let (LinkOwner::Track(source), Some(part)) = (edited, route.part)
                && host == INSTRUMENT
                && route.source == Some(source)
                && !change_index(item, "part", part, map)?
            {
                item["part"] = json!(-2);
            }
            Ok(true)
        })?;
        if owner == edited {
            if drum_host_index(host).is_none() {
                keep_links(bus, "automation", |item| {
                    if let Some(chain) = option_index(item, "chain")?
                        && int(item, "deviceIndex", -1)? == host
                    {
                        return change_index(item, "chain", chain, map);
                    }
                    Ok(true)
                })?;
            }
            keep_links(bus, "nestedCcRoutes", |item| {
                let route = cc_route(item)?;
                if route.host == host && !change_index(item, "chain", route.chain, map)? {
                    return Ok(false);
                }
                remap_rack_path(
                    item,
                    (route.dest_device, route.dest_chain),
                    ("destDevice", "destChain"),
                    host,
                    map,
                )
            })?;
            edit_list(bus, "midiEffects", |effects| {
                for effect in effects {
                    if let Some(chain) = option_index(effect, "ccDestChain")? {
                        let device = int(effect, "ccDestDevice", -2)?;
                        if !remap_rack_path(
                            effect,
                            (device, Some(chain)),
                            ("ccDestDevice", "ccDestChain"),
                            host,
                            map,
                        )? {
                            clear_cc_target(effect);
                        }
                    }
                }
                Ok(())
            })?;
        }
        if let LinkOwner::Track(source) = edited
            && host == INSTRUMENT
        {
            if let Some(instrument) = bus.get_mut("instrument").filter(|value| !value.is_null()) {
                remap_top_sidechain(instrument, source, map)?;
            }
            edit_list(bus, "devices", |devices| {
                for device in devices {
                    remap_top_sidechain(device, source, map)?;
                }
                Ok(())
            })?;
        }
        keep_links(bus, "cvLinks", |item| {
            let link = cv_link(item)?;
            if owner == edited
                && !remap_rack_path(
                    item,
                    (link.source.device, link.source.chain),
                    ("sourceDevice", "sourceChain"),
                    host,
                    map,
                )?
            {
                return Ok(false);
            }
            if target_owner(owner, link.track) == edited {
                return remap_rack_path(
                    item,
                    (link.target.device, link.target.chain),
                    ("device", "targetChain"),
                    host,
                    map,
                );
            }
            Ok(true)
        })?;
    }
    Ok(())
}

/// Updates routes for a reorder or removal of audio or MIDI children in one chain.
pub fn remap_children(
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    chain: usize,
    is_midi: bool,
    map: &[Option<usize>],
) -> Result<(), RackError> {
    validate_child_edit(manifest, owner, host, chain, is_midi, map)?;
    let mut next = manifest.clone();
    remap_children_in_place(&mut next, owner, host, chain, is_midi, map, None)?;
    *manifest = next;
    Ok(())
}

const MAX_CHILDREN: usize = 1024;

fn validate_child_edit(
    manifest: &Value,
    owner: LinkOwner,
    host: i32,
    chain: usize,
    is_midi: bool,
    map: &[Option<usize>],
) -> Result<(), RackError> {
    get_bus(manifest, owner)?;
    let midi_rack = midi_host_index(host).is_some();
    let mut used = BTreeSet::new();
    if (host < INSTRUMENT && !midi_rack && drum_host_index(host).is_none())
        || (is_midi && !midi_rack && host != INSTRUMENT)
        || (!is_midi && midi_rack)
        || chain >= (if is_midi { 16 } else { chain_limit(host) })
        || map.len() > MAX_CHILDREN
        || map
            .iter()
            .flatten()
            .any(|&index| index >= MAX_CHILDREN || !used.insert(index))
    {
        return Err(RackError::Invalid("rack child remap"));
    }
    Ok(())
}

/// Clones a child's sidechain or CC route, then keeps all other links attached to their originals.
#[allow(
    clippy::too_many_arguments,
    reason = "matches the editor child insertion coordinates"
)]
pub fn duplicate_child(
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    chain: usize,
    is_midi: bool,
    source: usize,
    index: usize,
    count: usize,
) -> Result<(), RackError> {
    if source >= count || index > count || count >= MAX_CHILDREN {
        return Err(RackError::Invalid("rack child copy index"));
    }
    let positions: Vec<_> = (0..count)
        .map(|old| Some(old + usize::from(old >= index)))
        .collect();
    validate_child_edit(manifest, owner, host, chain, is_midi, &positions)?;
    let mut next = manifest.clone();
    remap_children_in_place(&mut next, owner, host, chain, is_midi, &positions, None)?;
    let original = source + usize::from(source >= index);
    let field = if is_midi {
        "nestedCcRoutes"
    } else {
        "nestedSidechains"
    };
    edit_list(get_bus_mut(&mut next, owner)?, field, |items| {
        let mut copies = Vec::new();
        for item in items.iter() {
            let (route_host, route_chain, child) = if is_midi {
                let route = cc_route(item)?;
                (route.host, route.chain, Some(route.index))
            } else {
                let route = sidechain(item)?;
                (route.host, route.chain, usize::try_from(route.slot).ok())
            };
            if route_host == host && route_chain == chain && child == Some(original) {
                let mut copy = item.clone();
                copy[if is_midi { "index" } else { "slot" }] = json!(index);
                copies.push(copy);
            }
        }
        items.extend(copies);
        Ok(())
    })?;
    *manifest = next;
    Ok(())
}

/// Transfers a child to the end of a sibling chain, preserving references to it.
#[allow(
    clippy::too_many_arguments,
    reason = "routes use both chain and child coordinates"
)]
pub fn transfer_child(
    manifest: &mut Value,
    owner: LinkOwner,
    host: i32,
    chain: usize,
    is_midi: bool,
    source: usize,
    count: usize,
    destination: (usize, usize),
) -> Result<(), RackError> {
    if chain == destination.0 || source >= count || destination.1 >= MAX_CHILDREN {
        return Err(RackError::Invalid("rack child transfer"));
    }
    let map: Vec<_> = (0..count)
        .map(|i| (i != source).then_some(i - usize::from(i > source)))
        .collect();
    validate_child_edit(manifest, owner, host, chain, is_midi, &map)?;
    let unchanged: Vec<_> = (0..destination.1).map(Some).collect();
    validate_child_edit(manifest, owner, host, destination.0, is_midi, &unchanged)?;
    let bus = get_bus(manifest, owner)?;
    let addresses = if is_midi {
        nested_cc_routes(bus)?
            .into_iter()
            .map(|route| (route.host, route.chain, route.index))
            .collect::<Vec<_>>()
    } else {
        nested_sidechains(bus)?
            .into_iter()
            .filter_map(|route| Some((route.host, route.chain, usize::try_from(route.slot).ok()?)))
            .collect()
    };
    let mut slots = BTreeSet::new();
    for (route_host, route_chain, slot) in addresses {
        if route_host == host
            && (route_chain == chain || route_chain == destination.0)
            && !slots.insert((route_chain, slot))
        {
            return Err(RackError::Invalid("ambiguous rack child route"));
        }
    }
    let mut next = manifest.clone();
    remap_children_in_place(
        &mut next,
        owner,
        host,
        destination.0,
        is_midi,
        &unchanged,
        None,
    )?;
    remap_children_in_place(
        &mut next,
        owner,
        host,
        chain,
        is_midi,
        &map,
        Some((source, destination)),
    )?;
    *manifest = next;
    Ok(())
}

type Transfer = Option<(usize, (usize, usize))>;

fn remap_children_in_place(
    manifest: &mut Value,
    edited: LinkOwner,
    host: i32,
    chain: usize,
    is_midi: bool,
    map: &[Option<usize>],
    transfer: Transfer,
) -> Result<(), RackError> {
    let track_count = list(manifest, "tracks")?.len();
    for owner in (0..track_count)
        .map(LinkOwner::Track)
        .chain([LinkOwner::Master])
    {
        if owner == LinkOwner::Master && manifest["master"].is_null() {
            continue;
        }
        let bus = get_bus_mut(manifest, owner)?;
        if owner == edited {
            if drum_host_index(host).is_none() {
                keep_links(bus, "automation", |item| {
                    if let Some(lane_chain) = option_index(item, "chain")?
                        && lane_chain == chain
                        && int(item, "deviceIndex", -1)? == host
                    {
                        let slot = int(item, "slot", 0)?;
                        return remap_child_slot(
                            item, "chain", "slot", slot, is_midi, map, transfer,
                        );
                    }
                    Ok(true)
                })?;
            }
            if !is_midi {
                keep_links(bus, "nestedSidechains", |item| {
                    let route = sidechain(item)?;
                    if route.host == host && route.chain == chain {
                        return remap_child_slot(
                            item, "chain", "slot", route.slot, false, map, transfer,
                        );
                    }
                    Ok(true)
                })?;
            }
            keep_links(bus, "nestedCcRoutes", |item| {
                let route = cc_route(item)?;
                if is_midi && route.host == host && route.chain == chain {
                    if let Some((source, (to_chain, to_slot))) = transfer
                        && route.index == source
                    {
                        item["chain"] = json!(to_chain);
                        item["index"] = json!(to_slot);
                        return Ok(true);
                    }
                    return change_index(item, "index", route.index, map);
                }
                if !is_midi && route.dest_device == host && route.dest_chain == Some(chain) {
                    return remap_child_slot(
                        item,
                        "destChain",
                        "destSlot",
                        route.dest_slot,
                        false,
                        map,
                        transfer,
                    );
                }
                Ok(true)
            })?;
            if !is_midi {
                edit_list(bus, "midiEffects", |effects| {
                    for effect in effects {
                        if option_index(effect, "ccDestChain")? == Some(chain)
                            && int(effect, "ccDestDevice", -2)? == host
                        {
                            let slot = int(effect, "ccDestSlot", 0)?;
                            if !remap_child_slot(
                                effect,
                                "ccDestChain",
                                "ccDestSlot",
                                slot,
                                false,
                                map,
                                transfer,
                            )? {
                                clear_cc_target(effect);
                            }
                        }
                    }
                    Ok(())
                })?;
            }
        }
        keep_links(bus, "cvLinks", |item| {
            let link = cv_link(item)?;
            if owner == edited
                && link.source.device == host
                && link.source.chain == Some(chain)
                && !remap_child_slot(
                    item,
                    "sourceChain",
                    "sourceSlot",
                    link.source.slot,
                    is_midi,
                    map,
                    transfer,
                )?
            {
                return Ok(false);
            }
            if target_owner(owner, link.track) == edited
                && link.target.device == host
                && link.target.chain == Some(chain)
            {
                return remap_child_slot(
                    item,
                    "targetChain",
                    "targetSlot",
                    link.target.slot,
                    is_midi,
                    map,
                    transfer,
                );
            }
            Ok(true)
        })?;
    }
    Ok(())
}

fn remap_child_slot(
    item: &mut Value,
    chain_field: &'static str,
    slot_field: &'static str,
    slot: i32,
    is_midi: bool,
    map: &[Option<usize>],
    transfer: Transfer,
) -> Result<bool, RackError> {
    if let Some((source, (to_chain, to_slot))) = transfer {
        let encode = |index: usize| {
            if is_midi {
                MIDI_BASE - index as i32
            } else {
                index as i32
            }
        };
        if slot == encode(source) {
            item[chain_field] = json!(to_chain);
            item[slot_field] = json!(encode(to_slot));
            return Ok(true);
        }
    }
    remap_slot(item, slot_field, slot, is_midi, map)
}

fn remap_slot(
    item: &mut Value,
    field: &'static str,
    slot: i32,
    is_midi: bool,
    map: &[Option<usize>],
) -> Result<bool, RackError> {
    let index = match (is_midi, slot) {
        (true, ..=MIDI_BASE) => (i64::from(MIDI_BASE) - i64::from(slot)) as usize,
        (false, 0..) => slot as usize,
        _ => return Ok(true),
    };
    let Some(new) = mapped(index, map)? else {
        return Ok(false);
    };
    if new != index {
        item[field] = json!(if is_midi {
            MIDI_BASE - new as i32
        } else {
            new as i32
        });
    }
    Ok(true)
}

fn clear_cc_target(effect: &mut Value) {
    effect["ccDestDevice"] = json!(-1);
    effect["ccDestParam"] = json!(-1);
    effect["ccDestChain"] = Value::Null;
    effect["ccDestSlot"] = Value::Null;
}

fn remap_top_sidechain(
    value: &mut Value,
    source: usize,
    map: &[Option<usize>],
) -> Result<(), RackError> {
    if option_index(value, "sidechainSource")? == Some(source)
        && let Some(part) = sidechain_part(value, "sidechainPart")?
        && !change_index(value, "sidechainPart", part, map)?
    {
        value["sidechainPart"] = json!(-2);
    }
    Ok(())
}

fn remap_rack_path(
    item: &mut Value,
    (device, position): (i32, Option<usize>),
    (host_field, chain_field): (&'static str, &'static str),
    host: i32,
    map: &[Option<usize>],
) -> Result<bool, RackError> {
    let Some(position) = position else {
        return Ok(true);
    };
    if device == host {
        return change_index(item, chain_field, position, map);
    }
    if host == INSTRUMENT
        && let Some(outer) = drum_host_index(device)
    {
        let Some(new) = mapped(outer, map)? else {
            return Ok(false);
        };
        let address = DRUM_BASE
            .checked_sub(new as i32)
            .ok_or(RackError::Invalid("nested drum rack address"))?;
        if new != outer {
            item[host_field] = json!(address);
        }
    }
    Ok(true)
}

fn target_owner(owner: LinkOwner, target: i32) -> LinkOwner {
    match target {
        -2 => LinkOwner::Master,
        -1 => owner,
        index => LinkOwner::Track(index as usize),
    }
}

fn mapped(old: usize, map: &[Option<usize>]) -> Result<Option<usize>, RackError> {
    map.get(old)
        .copied()
        .ok_or(RackError::Invalid("rack chain link index"))
}

fn change_index(
    value: &mut Value,
    field: &'static str,
    old: usize,
    map: &[Option<usize>],
) -> Result<bool, RackError> {
    let Some(new) = mapped(old, map)? else {
        return Ok(false);
    };
    if new != old {
        value[field] = json!(new);
    }
    Ok(true)
}

fn get_bus(manifest: &Value, owner: LinkOwner) -> Result<&Value, RackError> {
    let bus = match owner {
        LinkOwner::Track(index) => list(manifest, "tracks")?.get(index),
        LinkOwner::Master => manifest.get("master"),
    }
    .ok_or(RackError::Invalid("rack link track"))?;
    require_object(bus, "rack link track")?;
    Ok(bus)
}

fn get_bus_mut(manifest: &mut Value, owner: LinkOwner) -> Result<&mut Value, RackError> {
    let bus = match owner {
        LinkOwner::Track(index) => manifest
            .get_mut("tracks")
            .and_then(Value::as_array_mut)
            .and_then(|tracks| tracks.get_mut(index)),
        LinkOwner::Master => manifest.get_mut("master"),
    }
    .ok_or(RackError::Invalid("rack link track"))?;
    require_object(bus, "rack link track")?;
    Ok(bus)
}

fn buses(manifest: &Value) -> Result<impl Iterator<Item = (LinkOwner, &Value)>, RackError> {
    require_object(manifest, "project")?;
    let tracks = list(manifest, "tracks")?;
    let master = manifest.get("master").filter(|value| !value.is_null());
    if tracks.iter().chain(master).any(|value| !value.is_object()) {
        return Err(RackError::Invalid("rack link track"));
    }
    Ok(tracks
        .iter()
        .enumerate()
        .map(|(index, bus)| (LinkOwner::Track(index), bus))
        .chain(master.map(|bus| (LinkOwner::Master, bus))))
}

fn int(value: &Value, field: &'static str, default: i32) -> Result<i32, RackError> {
    value
        .get(field)
        .filter(|value| !value.is_null())
        .map_or(Ok(default), |value| {
            value
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .ok_or(RackError::Invalid(field))
        })
}

fn float(value: &Value, field: &'static str, default: f32) -> Result<f32, RackError> {
    value
        .get(field)
        .filter(|value| !value.is_null())
        .map_or(Ok(default), |value| {
            value
                .as_f64()
                .map(|value| value as f32)
                .filter(|value| value.is_finite())
                .ok_or(RackError::Invalid(field))
        })
}

fn index(value: &Value, field: &'static str, default: i32) -> Result<usize, RackError> {
    usize::try_from(int(value, field, default)?).map_err(|_| RackError::Invalid(field))
}

fn sidechain_part(value: &Value, field: &'static str) -> Result<Option<usize>, RackError> {
    match int(value, field, -1)? {
        -2 | -1 => Ok(None),
        part => usize::try_from(part)
            .map(Some)
            .map_err(|_| RackError::Invalid(field)),
    }
}

fn option_index(value: &Value, field: &'static str) -> Result<Option<usize>, RackError> {
    match int(value, field, -1)? {
        -1 => Ok(None),
        0..=i32::MAX => Ok(Some(index(value, field, -1)?)),
        _ => Err(RackError::Invalid(field)),
    }
}

fn require_object(value: &Value, field: &'static str) -> Result<(), RackError> {
    value
        .is_object()
        .then_some(())
        .ok_or(RackError::Invalid(field))
}

fn list<'a>(value: &'a Value, field: &'static str) -> Result<&'a [Value], RackError> {
    match value.get(field) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        _ => Err(RackError::Invalid(field)),
    }
}

fn edit_list(
    bus: &mut Value,
    field: &'static str,
    action: impl FnOnce(&mut Vec<Value>) -> Result<(), RackError>,
) -> Result<(), RackError> {
    if let Some(value) = bus.get_mut(field).filter(|value| !value.is_null()) {
        action(value.as_array_mut().ok_or(RackError::Invalid(field))?)?;
    }
    Ok(())
}

fn keep_links(
    bus: &mut Value,
    field: &'static str,
    mut keep: impl FnMut(&mut Value) -> Result<bool, RackError>,
) -> Result<(), RackError> {
    edit_list(bus, field, |items| {
        let mut kept = Vec::with_capacity(items.len());
        for mut item in std::mem::take(items) {
            if keep(&mut item)? {
                kept.push(item);
            }
        }
        *items = kept;
        Ok(())
    })
}
