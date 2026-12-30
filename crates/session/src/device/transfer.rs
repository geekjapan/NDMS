// SPDX-License-Identifier: AGPL-3.0-only
// Device transfer addresses follow Nota EngineDeviceTransfer.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_racks::{RackReadBudget, RackState, grouping::paths, links::LinkOwner};
use serde_json::{Value, json};

use crate::edit::{Candidate, list, object};
use crate::identity::{DevicePosition, items};
use crate::rack_layout::GroupFamily;
use crate::rack_transactions::midi_learn;
use crate::{Command, DeviceId, DeviceKind, PluginId, ProjectSession, SessionError, TrackId};

use super::{
    Address, Location, automation_address, bus_mut,
    clipboard::{self, DeviceSnapshot},
    code, decode_index, defaults, field, get,
    instrument::{clear_instrument_controls, install_instrument},
    remap_bus, validate_builtin_instrument_replacement,
};

pub(super) fn effect_ids<'a>(
    edit: &'a mut Candidate<'_>,
    owner: LinkOwner,
    kind: DeviceKind,
) -> &'a mut Vec<DeviceId> {
    match owner {
        LinkOwner::Master => edit.ids.master_audio_devices_mut(),
        LinkOwner::Track(track) => edit.ids.0[track].device_chain_mut(kind),
    }
}

/// How many links of each kind a transfer cut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CutLinks {
    pub sidechains: usize,
    pub cv: usize,
    /// Arp CC assignments, in the chain or in a rack.
    pub cc: usize,
    /// Audio and MIDI inputs, and track outputs.
    pub routes: usize,
}

impl std::ops::AddAssign for CutLinks {
    fn add_assign(&mut self, other: Self) {
        self.sidechains += other.sidechains;
        self.cv += other.cv;
        self.cc += other.cc;
        self.routes += other.routes;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceTransferResult {
    /// Links of the transferred device. A copy goes without them, and the original keeps them.
    pub device: CutLinks,
    /// Links to the parts and rack children of the instrument it replaced.
    pub replaced: CutLinks,
    /// Links between the removed source track and the devices and tracks that stay.
    pub source_track: CutLinks,
    pub source_track_removed: bool,
}

impl std::ops::AddAssign for DeviceTransferResult {
    fn add_assign(&mut self, other: Self) {
        self.device += other.device;
        self.replaced += other.replaced;
        self.source_track += other.source_track;
        self.source_track_removed |= other.source_track_removed;
    }
}

/// Which devices may move, and whether playback approval moves with them. Every policy
/// cuts the links that cannot follow a device and counts them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Policy {
    Strict,
    Card,
    Report,
}

impl ProjectSession {
    /// Transfer in one history step. The caller can authorize placement by plug-in
    /// ID and role, but playback still needs fresh approval at the destination.
    pub fn transfer_device(
        &mut self,
        expected: crate::Stamp,
        device: DeviceId,
        track: TrackId,
        index: usize,
        copy: bool,
        approved: impl Fn(PluginId, DeviceKind) -> bool,
    ) -> Result<DeviceTransferResult, SessionError> {
        self.check_stamp(expected)?;
        let preview = self.build_preview(
            expected,
            |edit| transfer_approved(edit, device, track, index, copy, &approved),
            false,
        )?;
        self.commit_preview(preview)?;
        Ok(self.last_device_transfer().unwrap_or_default())
    }

    /// What the last edit cut by transferring devices. A later edit, undo or redo ends it.
    pub fn last_device_transfer(&self) -> Option<DeviceTransferResult> {
        self.device_transfer_at
            .filter(|(stamp, _)| *stamp == self.stamp)
            .map(|(_, result)| result)
    }
}

pub(super) fn device_at(
    edit: &Candidate<'_>,
    track: TrackId,
    kind: DeviceKind,
    slot: usize,
) -> Result<DeviceId, SessionError> {
    let device = match track {
        TrackId::MASTER if kind == DeviceKind::Audio => edit.ids.master_audio_device_id(slot),
        TrackId::MASTER => None,
        _ => {
            let devices = edit.ids.0[edit.track_index(track)?].devices(kind);
            devices.get(slot).copied()
        }
    };
    device.ok_or(SessionError::InvalidEdit("unknown source device index"))
}

/// A transfer for someone other than the owner. Every device arrives without playback
/// approval, and `approved` decides about each plug-in that the transfer touches.
pub(super) fn transfer_approved(
    edit: &mut Candidate<'_>,
    device: DeviceId,
    track: TrackId,
    index: usize,
    copy: bool,
    approved: &dyn Fn(PluginId, DeviceKind) -> bool,
) -> Result<(), SessionError> {
    let location = Location::resolve(&edit.ids, device)?;
    if (location.owner() == LinkOwner::Master || track == TrackId::MASTER)
        && is_custom(location.node(&edit.manifest), location.kind())
    {
        return Err(SessionError::InvalidEdit(
            "use the desktop to move Custom devices to or from Master",
        ));
    }
    let mut budget = RackReadBudget::default();
    let mut check = |position: Location| check_placement(edit, position, &mut budget, approved);
    check(location)?;
    if location.kind() == DeviceKind::Instrument {
        let target = edit.track_index(track)?;
        check(Location::Track(DevicePosition {
            track: target,
            kind: DeviceKind::Instrument,
            index: 0,
        }))?;
        if !copy {
            // An instrument move also removes all inserts on the source track.
            let source = location.track()?.track;
            for kind in [DeviceKind::Audio, DeviceKind::Midi] {
                for index in 0..edit.ids.0[source].devices(kind).len() {
                    check(Location::Track(DevicePosition {
                        track: source,
                        kind,
                        index,
                    }))?;
                }
            }
        }
    }
    if !copy {
        // Rack child IDs are local playback permissions, never project data.
        edit.ids.1.remove(&device);
    }
    transfer(edit, device, track, index, copy, Policy::Report)
}

fn check_placement(
    edit: &Candidate<'_>,
    location: Location,
    budget: &mut RackReadBudget,
    approved: &dyn Fn(PluginId, DeviceKind) -> bool,
) -> Result<(), SessionError> {
    let kind = location.kind();
    let document = &*edit.document;
    let row = location.node(&edit.manifest);
    if kind == DeviceKind::Instrument && !row.is_object() && !row.is_null() {
        return Err(SessionError::MalformedField("instrument"));
    }
    if let Some(plugin) = crate::hosted::id(row)? {
        if !crate::hosted::supports(row, kind, plugin) || !approved(plugin, kind) {
            return Err(unapproved());
        }
        for field in ["state", "preview"] {
            if !row[field].is_null()
                && !row[field]
                    .as_str()
                    .is_some_and(|path| path.is_empty() || path.starts_with("plugin-states/"))
            {
                return Err(SessionError::InvalidEdit("invalid plug-in state reference"));
            }
        }
        return Ok(());
    }
    let code = code(row, kind)?;
    match (kind, code) {
        (DeviceKind::Audio, 5) | (DeviceKind::Midi, 6) | (DeviceKind::Instrument, 3 | 4) => {
            let rack = crate::rack_edit::read_bounded(document, row, location, budget)?;
            check_rack(&rack, approved)
        }
        (DeviceKind::Instrument, -2) => Ok(()),
        (DeviceKind::Instrument, n)
            if u32::try_from(n).is_ok_and(DeviceKind::supports_builtin_instrument) =>
        {
            Ok(())
        }
        _ if kind.supports_builtin_effect(code) || clipboard::custom(kind, code) => Ok(()),
        _ => Err(SessionError::InvalidEdit("unsupported device transfer")),
    }
}

fn check_rack(
    rack: &RackState,
    approved: &dyn Fn(PluginId, DeviceKind) -> bool,
) -> Result<(), SessionError> {
    for chain in &rack.chains {
        let children = std::iter::once((DeviceKind::Instrument, &chain.instrument))
            .chain(chain.effects.iter().map(|child| (DeviceKind::Audio, child)))
            .chain(chain.midi.iter().map(|child| (DeviceKind::Midi, child)));
        for (kind, child) in children {
            if !child.plugin_id.is_empty() {
                let plugin = child.plugin_id.parse().map_err(|_| unapproved())?;
                if child.kind != -1
                    || child.payload.bytes().is_none()
                    || kind == DeviceKind::Midi
                    || !approved(plugin, kind)
                {
                    return Err(unapproved());
                }
            }
            if let Some(inner) = child.payload.rack() {
                check_rack(inner, approved)?;
            }
        }
    }
    Ok(())
}

fn is_custom(row: &Value, kind: DeviceKind) -> bool {
    row["pluginId"].is_null() && code(row, kind).is_ok_and(|code| clipboard::custom(kind, code))
}

/// Local approval follows the device ID, so a moved plug-in or program needs another one.
/// A round trip must not revive a previous playback or state grant.
fn needs_new_identity(row: &Value, kind: DeviceKind, policy: Policy) -> bool {
    policy == Policy::Report && (!row["pluginId"].is_null() || is_custom(row, kind))
}

fn unapproved() -> SessionError {
    SessionError::InvalidEdit(
        "device transfer needs project edit permission for every affected plug-in",
    )
}

pub(super) fn transfer(
    edit: &mut Candidate<'_>,
    device: DeviceId,
    track: TrackId,
    index: usize,
    copy: bool,
    policy: Policy,
) -> Result<(), SessionError> {
    let result = transfer_links(edit, device, track, index, copy, policy)?;
    *edit.device_transfer.get_or_insert_default() += result;
    Ok(())
}

fn transfer_links(
    edit: &mut Candidate<'_>,
    device: DeviceId,
    track: TrackId,
    index: usize,
    copy: bool,
    policy: Policy,
) -> Result<DeviceTransferResult, SessionError> {
    let location = Location::resolve(&edit.ids, device)?;
    let source = location.track().ok();
    if source.is_none() && policy == Policy::Strict {
        return Err(SessionError::UnknownDevice(device));
    }
    let (owner, kind, slot) = (location.owner(), location.kind(), location.index());
    let destination = if policy != Policy::Strict && track == TrackId::MASTER {
        if kind != DeviceKind::Audio {
            return Err(SessionError::InvalidEdit(
                "Master only accepts audio effects",
            ));
        }
        LinkOwner::Master
    } else {
        LinkOwner::Track(edit.track_index(track)?)
    };
    if owner == destination {
        return Err(SessionError::InvalidEdit(
            "device transfer needs another track",
        ));
    }
    let bus = |owner| match owner {
        LinkOwner::Master => &edit.manifest["master"],
        LinkOwner::Track(index) => &edit.manifest["tracks"][index],
    };
    if [owner, destination].iter().any(|&owner| {
        let frozen = &bus(owner)["frozenState"];
        !frozen.is_null() && frozen != ""
    }) {
        return Err(SessionError::InvalidEdit(
            "cannot transfer devices on frozen tracks",
        ));
    }
    if policy == Policy::Card
        && !DeviceSnapshot::supports_track_device(kind, location.node(&edit.manifest))
    {
        return Err(SessionError::InvalidEdit("unsupported device transfer"));
    }
    if let (Some(source), LinkOwner::Track(destination)) = (source, destination)
        && kind == DeviceKind::Instrument
    {
        if policy == Policy::Strict {
            validate_builtin_instrument_replacement(edit, source.track)?;
        }
        return transfer_instrument(edit, source, destination, copy, policy);
    }
    let mut cut = CutLinks::default();
    let target = bus(destination);
    if kind == DeviceKind::Midi && target["type"].as_u64() != Some(1) {
        return Err(SessionError::InvalidEdit(
            "MIDI effects require an instrument track",
        ));
    }
    let target_count = items(&target[field(kind)]).len();
    if index > target_count {
        return Err(SessionError::InvalidEdit(
            "device destination is out of bounds",
        ));
    }
    // The panel shows one XL device on a track, so the one that arrives goes back to L.
    let joins_xl = policy == Policy::Card
        && kind == DeviceKind::Audio
        && items(&target["devices"])
            .iter()
            .any(|effect| xl_view(effect).is_some());
    let old_track = bus_mut(&mut edit.manifest, owner);
    let effect = &old_track[field(kind)][slot];
    if policy == Policy::Strict && defaults(kind, code(effect, kind)?).is_none() {
        return Err(SessionError::InvalidEdit("effect kind is unavailable"));
    }
    let mut effect = transfer_row(effect, policy);
    if joins_xl && let Some(index) = xl_view(&effect) {
        effect["params"][index] = json!(0.0);
    }
    if kind == DeviceKind::Midi && has_cc_destination(&effect) {
        if [&effect["ccDestChain"], &effect["ccDestSlot"]]
            .iter()
            .any(|part| !part.is_null() && part.as_i64().is_none())
        {
            return Err(SessionError::InvalidEdit(
                "device transfer would lose an unreadable CC or modulation route",
            ));
        }
        // Nota clears any target here, even one that names no insert on the source track.
        paths::set_cc_address(&mut effect, false, None);
        cut.cc += 1;
    }
    let linked = |raw: &Value, address: Address| {
        raw.as_i64().and_then(|value| decode_index(address, value)) == Some((kind, slot))
    };
    if copy {
        // CC routes from a MIDI rack name inserts on its original track.
        cut.cc += items(&old_track["nestedCcRoutes"])
            .iter()
            .filter(|row| linked(&row["host"], Address::Host))
            .count();
    }
    let mut nested = select_rows(old_track, "nestedSidechains", copy, |row| {
        linked(&row["host"], Address::Host)
    })?;
    let mut automation = if copy {
        Vec::new()
    } else {
        select_rows(old_track, "automation", false, |row| {
            automation_address(row).is_some_and(|address| linked(&row["deviceIndex"], address))
        })?
    };

    let moved = match source {
        Some(source) if !copy => midi_learn::take_device_rows(edit, source)?,
        _ => midi_learn::DeviceRows::default(),
    };
    let id = if copy {
        DeviceId::new()
    } else {
        let count = effect_ids(edit, owner, kind).len();
        let mapping = (0..count)
            .map(|old| (old != slot).then(|| old - usize::from(old > slot)))
            .collect::<Vec<_>>();
        let links = modulation(&edit.manifest);
        remap_bus(edit, owner, kind, &mapping)?;
        cut += modulation_lost(&edit.manifest, links);
        list(bus_mut(&mut edit.manifest, owner), field(kind))?.remove(slot);
        let original = effect_ids(edit, owner, kind).remove(slot);
        if needs_new_identity(&effect, kind, policy) {
            DeviceId::new()
        } else {
            original
        }
    };

    let mapping = (0..target_count)
        .map(|old| Some(old + usize::from(old >= index)))
        .collect::<Vec<_>>();
    if index != target_count {
        remap_bus(edit, destination, kind, &mapping)?;
    } else if let LinkOwner::Track(track) = destination
        && edit.has_controller_rows()
    {
        edit.sync_track_sidecars()?;
        midi_learn::remap_devices(edit.document.to_mut(), track, kind, &mapping)?;
    }
    if let LinkOwner::Track(track) = destination {
        midi_learn::append_device_rows(edit, DevicePosition { track, index, kind }, moved)?;
        cut.sidechains += clear_self_key(&mut effect, "sidechainSource", "sidechainPart", track);
        for row in &mut nested {
            cut.sidechains += clear_self_key(row, "source", "part", track);
        }
    } else if moved.has_learned() {
        return Err(SessionError::InvalidEdit(
            "Master cannot host rack MIDI mappings",
        ));
    }
    effect_ids(edit, destination, kind).insert(index, id);
    let target = bus_mut(&mut edit.manifest, destination);
    if target.is_null() {
        *target = json!({});
    }
    list(target, field(kind))?.insert(index, effect);
    for row in &mut automation {
        resume_lane(row);
        let address = automation_address(row).expect("automation was collected by address");
        row["deviceIndex"] = json!(super::encode_index(address, kind, index));
    }
    if !automation.is_empty() {
        list(target, "automation")?.extend(automation);
    }
    for row in &mut nested {
        row["host"] = json!(super::encode_index(Address::Host, kind, index));
    }
    if !nested.is_empty() {
        list(target, "nestedSidechains")?.extend(nested);
    }
    edit.validate_audio_routes = true;
    Ok(DeviceTransferResult {
        device: cut,
        ..Default::default()
    })
}

fn resume_lane(lane: &mut Value) {
    if lane["suppressRead"] == true {
        lane["suppressRead"] = json!(false);
    }
}

// Runtime handles belong to the old track and must never grant access on the new one.
fn transfer_row(row: &Value, policy: Policy) -> Value {
    let mut row = row.clone();
    if policy == Policy::Report && !row["pluginId"].is_null() {
        row["bypassed"] = json!(true);
    }
    if let Some(fields) = row.as_object_mut() {
        fields.remove("ndmsCustomInstance");
        fields.remove("ndmsCustomProgram");
    }
    row
}

fn transfer_instrument(
    edit: &mut Candidate<'_>,
    source: DevicePosition,
    destination: usize,
    copy: bool,
    policy: Policy,
) -> Result<DeviceTransferResult, SessionError> {
    if policy != Policy::Report {
        validate_builtin_instrument_replacement(edit, destination)?;
    }
    let mut instrument = transfer_row(get(edit, source), policy);
    if instrument["kind"] == -2 {
        return Err(SessionError::InvalidEdit("source instrument is empty"));
    }
    if instrument.is_null() {
        instrument = json!({});
    }
    if instrument["kind"].is_null() {
        object(&mut instrument, "instrument")?.insert("kind".into(), json!(0));
    }
    let mut cut = CutLinks {
        sidechains: clear_self_key(
            &mut instrument,
            "sidechainSource",
            "sidechainPart",
            destination,
        ),
        ..Default::default()
    };
    let is_host = |raw: &Value| {
        raw.as_i64()
            .and_then(|raw| decode_index(Address::Host, raw))
            == Some((DeviceKind::Instrument, 0))
    };
    let nested_lane = |lane: &Value| {
        lane["chain"].as_u64().is_some()
            && (lane["deviceIndex"].is_null() || is_host(&lane["deviceIndex"]))
    };
    // Nota leaves these links on the retired chains. Here they are addressed by
    // position and would reach into the arriving instrument.
    let links = modulation(&edit.manifest);
    clear_instrument_controls(&mut edit.manifest, destination, false);
    select_rows(
        &mut edit.manifest["tracks"][destination],
        "automation",
        false,
        nested_lane,
    )?;
    let mut replaced = modulation_lost(&edit.manifest, links);
    let source_track = &mut edit.manifest["tracks"][source.track];
    let (internal_cc, external_cc): (Vec<_>, Vec<_>) = items(&source_track["nestedCcRoutes"])
        .iter()
        .filter(|row| is_host(&row["host"]))
        .cloned()
        .partition(|row| is_host(&row["destDevice"]) && row["destChain"].as_u64().is_some());
    cut.cc += external_cc.len();
    let nested = select_rows(source_track, "nestedSidechains", true, |row| {
        is_host(&row["host"])
    })?;
    let lanes = if copy {
        Vec::new()
    } else {
        select_rows(source_track, "automation", true, |lane| {
            direct_instrument_lane(lane) || nested_lane(lane)
        })?
    };
    let dest = DevicePosition {
        track: destination,
        index: 0,
        kind: DeviceKind::Instrument,
    };
    midi_learn::take_device_rows(edit, dest)?;
    if !copy {
        let moved = midi_learn::take_device_rows(edit, source)?;
        midi_learn::append_device_rows(edit, dest, moved)?;
    }
    // The replaced instrument takes its own key along, as does a removed source track.
    replaced.sidechains = buses(&edit.manifest)
        .filter(|(owner, _)| copy || *owner != LinkOwner::Track(source.track))
        .map(|(owner, bus)| {
            let instrument = owner != LinkOwner::Track(destination);
            listeners(bus, destination, true, instrument)
        })
        .sum();
    install_instrument(&mut edit.manifest, destination, instrument)?;
    let target = &mut edit.manifest["tracks"][destination];
    if !internal_cc.is_empty() {
        list(target, "nestedCcRoutes")?.extend(internal_cc);
    }
    if !lanes.is_empty() {
        let target_lanes = list(target, "automation")?;
        for mut lane in lanes {
            resume_lane(&mut lane);
            merge_instrument_lane(target_lanes, lane)?;
        }
    }
    if !nested.is_empty() {
        for mut row in nested {
            cut.sidechains += clear_self_key(&mut row, "source", "part", destination);
            list(target, "nestedSidechains")?.push(row);
        }
    }
    let source_identity = &edit.ids.0[source.track];
    let source_track = source_identity.id;
    let instrument_id =
        if copy || needs_new_identity(&target["instrument"], DeviceKind::Instrument, policy) {
            DeviceId::new()
        } else {
            source_identity
                .instrument
                .expect("identity came from an instrument")
        };
    edit.ids.0[destination].instrument = Some(instrument_id);
    let mut removed = CutLinks::default();
    if !copy {
        removed = track_links(&edit.manifest, source.track);
        edit.apply_all(&[Command::DeleteTrack {
            track: source_track,
        }])?;
    }
    edit.validate_audio_routes = true;
    Ok(DeviceTransferResult {
        device: cut,
        replaced,
        source_track: removed,
        source_track_removed: !copy,
    })
}

fn direct_instrument_lane(lane: &Value) -> bool {
    lane["target"] == 3
        && (lane["deviceIndex"] == -1 || lane["deviceIndex"].is_null())
        && lane["chain"].as_u64().is_none()
}

fn merge_instrument_lane(target: &mut Vec<Value>, mut lane: Value) -> Result<(), SessionError> {
    fn parameter_id(lane: &Value) -> Option<&str> {
        lane["pluginParamId"].as_str().filter(|id| !id.is_empty())
    }

    if direct_instrument_lane(&lane)
        && let Some(existing) = target.iter_mut().find(|existing| {
            direct_instrument_lane(existing)
                && parameter_id(existing) == parameter_id(&lane)
                && (parameter_id(&lane).is_some() || existing["paramIndex"] == lane["paramIndex"])
        })
    {
        let new = object(&mut lane, "automation lane")?;
        let existing = object(existing, "automation lane")?;
        for (field, value) in std::mem::take(new) {
            match field.as_str() {
                "paramIndex" | "points" => {
                    existing.insert(field, value);
                }
                // A held gesture belongs to the lane that stays.
                "target" | "deviceIndex" | "pluginParamId" | "chain" | "suppressRead" => {}
                _ if existing
                    .get(&field)
                    .is_some_and(|previous| previous != &value) =>
                {
                    return Err(SessionError::InvalidEdit(
                        "instrument automation lane metadata conflicts",
                    ));
                }
                _ => {
                    existing.insert(field, value);
                }
            }
        }
    } else {
        target.push(lane);
    }
    Ok(())
}

fn select_rows(
    owner: &mut Value,
    key: &'static str,
    copy: bool,
    matching: impl Fn(&Value) -> bool,
) -> Result<Vec<Value>, SessionError> {
    if owner[key].is_null() {
        return Ok(Vec::new());
    }
    let rows = list(owner, key)?;
    if copy {
        return Ok(rows.iter().filter(|row| matching(row)).cloned().collect());
    }
    let mut selected = Vec::new();
    let mut kept = Vec::with_capacity(rows.len());
    for row in std::mem::take(rows) {
        if matching(&row) {
            selected.push(row);
        } else {
            kept.push(row);
        }
    }
    *rows = kept;
    Ok(selected)
}

/// A device on its own key source would listen to itself.
fn clear_self_key(row: &mut Value, source: &str, part: &str, destination: usize) -> usize {
    let listens = row[source].as_u64() == Some(destination as u64);
    if listens {
        row[source] = json!(-1);
        row[part] = json!(-1);
    }
    usize::from(listens)
}

/// A CV or Arp CC link, by the devices it connects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModulationLink {
    pub cc: bool,
    pub from: (TrackId, LinkEnd),
    pub to: (TrackId, LinkEnd),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub enum LinkEnd {
    /// An audio or MIDI effect. A device in its rack counts as the rack.
    Effect(DeviceId),
    Instrument,
    /// A device in the instrument rack.
    RackChild,
    /// Anything else on the track, or a device that does not exist.
    Other,
}

impl ProjectSession {
    pub fn modulation_links(&self) -> impl Iterator<Item = ModulationLink> + '_ {
        buses(self.document().manifest()).flat_map(move |(owner, bus)| {
            let cv = items(&bus["cvLinks"]).iter().filter_map(move |row| {
                let [from, to] = paths::cv_ends(row, owner);
                self.modulation_link(false, owner, from, to)
            });
            let on_track = move |address: Option<_>| address.map(|address| (owner, address));
            let arps =
                items(&bus["midiEffects"])
                    .iter()
                    .enumerate()
                    .filter_map(move |(slot, row)| {
                        let to = paths::cc_address(row, false)?;
                        let from = paths::Address::flat(GroupFamily::Midi, slot);
                        self.modulation_link(true, owner, on_track(Some(from)), on_track(Some(to)))
                    });
            let nested = items(&bus["nestedCcRoutes"]).iter().filter_map(move |row| {
                let from = on_track(paths::cc_route_host(row));
                let to = on_track(paths::cc_address(row, true));
                self.modulation_link(true, owner, from, to)
            });
            cv.chain(arps).chain(nested)
        })
    }

    fn modulation_link(
        &self,
        cc: bool,
        owner: LinkOwner,
        from: Option<(LinkOwner, paths::Address)>,
        to: Option<(LinkOwner, paths::Address)>,
    ) -> Option<ModulationLink> {
        let end = |end: Option<(LinkOwner, paths::Address)>| {
            let (owner, address) =
                end.map_or((owner, None), |(owner, address)| (owner, Some(address)));
            let track = match owner {
                LinkOwner::Master => TrackId::MASTER,
                LinkOwner::Track(index) => self.track_id(index)?,
            };
            let device = |kind, index| self.device_id(track, kind, index).map(LinkEnd::Effect);
            let end = match address {
                Some(address) if address.family == GroupFamily::Instrument => {
                    Some(if address.chain.is_some() {
                        LinkEnd::RackChild
                    } else {
                        LinkEnd::Instrument
                    })
                }
                Some(address) if address.family == GroupFamily::Midi => {
                    device(DeviceKind::Midi, address.index)
                }
                Some(address) => device(DeviceKind::Audio, address.index),
                None => None,
            };
            Some((track, end.unwrap_or(LinkEnd::Other)))
        };
        Some(ModulationLink {
            cc,
            from: end(from)?,
            to: end(to)?,
        })
    }
}

/// The parameter that shows this device in XL.
fn xl_view(effect: &Value) -> Option<usize> {
    let kind = u32::try_from(code(effect, DeviceKind::Audio).ok()?).ok()?;
    let parameters = ndms_effects::builtin_parameters(kind)?;
    let index = parameters
        .iter()
        .rposition(|parameter| parameter.name == "View")?;
    let size = effect["params"][index].as_f64()?.round_ties_even();
    (parameters[index].maximum == 2.0 && size == 2.0).then_some(index)
}

fn has_cc_destination(row: &Value) -> bool {
    paths::cc_address(row, false).is_some()
}

fn buses(manifest: &Value) -> impl Iterator<Item = (LinkOwner, &Value)> {
    items(&manifest["tracks"])
        .iter()
        .enumerate()
        .map(|(index, track)| (LinkOwner::Track(index), track))
        .chain([(LinkOwner::Master, &manifest["master"])])
}

fn modulation(manifest: &Value) -> CutLinks {
    let mut links = CutLinks::default();
    for (_, bus) in buses(manifest) {
        links.cv += items(&bus["cvLinks"]).len();
        links.cc += items(&bus["nestedCcRoutes"]).len()
            + items(&bus["midiEffects"])
                .iter()
                .filter(|row| has_cc_destination(row))
                .count();
    }
    links
}

fn modulation_lost(manifest: &Value, before: CutLinks) -> CutLinks {
    let after = modulation(manifest);
    CutLinks {
        cv: before.cv - after.cv,
        cc: before.cc - after.cc,
        ..Default::default()
    }
}

fn listeners(bus: &Value, source: usize, parts_only: bool, instrument: bool) -> usize {
    let listens = |row: &Value, key: &str, part: &str| {
        row[key].as_u64() == Some(source as u64) && (!parts_only || row[part].as_u64().is_some())
    };
    instrument
        .then_some(&bus["instrument"])
        .into_iter()
        .chain(items(&bus["devices"]))
        .filter(|row| listens(row, "sidechainSource", "sidechainPart"))
        .count()
        + items(&bus["nestedSidechains"])
            .iter()
            .filter(|row| listens(row, "source", "part"))
            .count()
}

/// Links with one end on a track that is about to go and the other on something that stays.
/// The instrument on the track stays, because it has already moved.
fn track_links(manifest: &Value, track: usize) -> CutLinks {
    let removed = &manifest["tracks"][track];
    let mut links = CutLinks::default();
    for (owner, bus) in buses(manifest) {
        let targets_track = |link: &Value| match link["targetTrack"].as_i64().unwrap_or(-1) {
            -1 => owner == LinkOwner::Track(track),
            target => target == track as i64,
        };
        let targets_instrument = |link: &Value| link["targetKind"].as_i64() == Some(1);
        links.cv += items(&bus["cvLinks"])
            .iter()
            .filter(|link| {
                if owner == LinkOwner::Track(track) {
                    !targets_track(link) || targets_instrument(link)
                } else {
                    targets_track(link)
                }
            })
            .count();
        if owner == LinkOwner::Track(track) {
            continue;
        }
        links.sidechains += listeners(bus, track, false, true);
        let source = track as u64;
        links.routes += usize::from(bus["mainOutput"].as_u64() == Some(source))
            + usize::from(bus["recordInput"].as_u64() == Some(source + 2))
            + usize::from(if bus["midiFromTracks"].is_null() {
                bus["midiFrom"].as_u64() == Some(source)
            } else {
                items(&bus["midiFromTracks"])
                    .iter()
                    .any(|input| input.as_u64() == Some(source))
            });
    }
    let to_instrument = |row: &Value, nested| {
        paths::cc_address(row, nested)
            .is_some_and(|address| address.family == GroupFamily::Instrument)
    };
    links.cc = items(&removed["midiEffects"])
        .iter()
        .filter(|row| to_instrument(row, false))
        .count()
        + items(&removed["nestedCcRoutes"])
            .iter()
            .filter(|row| {
                to_instrument(row, true)
                    && row["host"]
                        .as_i64()
                        .and_then(|host| decode_index(Address::Host, host))
                        .is_some_and(|(kind, _)| kind != DeviceKind::Instrument)
            })
            .count();
    links
}
