// SPDX-License-Identifier: AGPL-3.0-only
// Device transfer addresses follow Nota EngineDeviceTransfer.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_midi_effects::MidiEffectKind;
use ndms_racks::{RackReadBudget, RackState, grouping::paths, links::LinkOwner};
use serde_json::{Value, json};

use crate::edit::{Candidate, list, object};
use crate::identity::{DevicePosition, items};
use crate::rack_transactions::midi_learn;
use crate::{Command, DeviceId, DeviceKind, PluginId, ProjectSession, SessionError, TrackId};

use super::{
    Address, Location, automation_address, bus_mut,
    clipboard::{self, DeviceSnapshot},
    code, decode_index, defaults, field, get,
    instrument::{clear_instrument_controls, install_instrument},
    remap_bus, validate_builtin_instrument_replacement,
};

/// Moving onto the key source would turn the sidechain into a self-connection.
pub fn effect_uses_sidechain(track: &Value, stage: DeviceKind, slot: usize, source: usize) -> bool {
    let expected = Some(source as u64);
    let row = if stage == DeviceKind::Instrument {
        (slot == 0).then_some(&track["instrument"])
    } else {
        items(&track[field(stage)]).get(slot)
    };
    row.is_some_and(|row| row["sidechainSource"].as_u64() == expected)
        || items(&track["nestedSidechains"]).iter().any(|row| {
            row["source"].as_u64() == expected
                && row["host"]
                    .as_i64()
                    .and_then(|host| decode_index(Address::Host, host))
                    == Some((stage, slot))
        })
}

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceTransferResult {
    pub sidechain_cleared: bool,
    pub links_dropped: bool,
    pub source_track_removed: bool,
}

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
        let location = Location::resolve(&self.current.ids, device)?;
        if (location.owner() == LinkOwner::Master || track == TrackId::MASTER)
            && is_custom(location.node(self.document().manifest()), location.kind())
        {
            return Err(SessionError::InvalidEdit(
                "use the desktop to move Custom devices to or from Master",
            ));
        }
        let mut budget = RackReadBudget::default();
        let mut check =
            |position: Location| check_placement(self, position, &mut budget, &approved);
        check(location)?;
        if location.kind() == DeviceKind::Instrument {
            let target = self
                .track_index(track)
                .ok_or(SessionError::UnknownTrack(track))?;
            check(Location::Track(DevicePosition {
                track: target,
                kind: DeviceKind::Instrument,
                index: 0,
            }))?;
            if !copy {
                // An instrument move also removes all inserts on the source track.
                let source = location.track()?.track;
                for kind in [DeviceKind::Audio, DeviceKind::Midi] {
                    for index in 0..self.current.ids.0[source].devices(kind).len() {
                        check(Location::Track(DevicePosition {
                            track: source,
                            kind,
                            index,
                        }))?;
                    }
                }
            }
        }
        let mut result = DeviceTransferResult::default();
        let preview = self.build_preview(
            expected,
            |edit| {
                if !copy {
                    // Rack child IDs are local playback permissions, never project data.
                    edit.ids.1.remove(&device);
                }
                result = transfer(edit, device, track, index, copy, Policy::Report)?;
                Ok(())
            },
            false,
        )?;
        self.commit_preview(preview)?;
        Ok(result)
    }
}

fn check_placement(
    session: &ProjectSession,
    location: Location,
    budget: &mut RackReadBudget,
    approved: &dyn Fn(PluginId, DeviceKind) -> bool,
) -> Result<(), SessionError> {
    let kind = location.kind();
    let document = session.document();
    let row = location.node(document.manifest());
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
    let mut result = DeviceTransferResult::default();
    if let LinkOwner::Track(target) = destination {
        result.sidechain_cleared = effect_uses_sidechain(bus(owner), kind, slot, target);
    }
    if let (Some(source), LinkOwner::Track(destination)) = (source, destination)
        && kind == DeviceKind::Instrument
    {
        if policy == Policy::Strict {
            validate_builtin_instrument_replacement(edit, source.track)?;
        }
        result.links_dropped = transfer_instrument(edit, source, destination, copy, policy)?;
        result.source_track_removed = !copy;
        return Ok(result);
    }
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
    let old_track = bus_mut(&mut edit.manifest, owner);
    let effect = &old_track[field(kind)][slot];
    if policy == Policy::Strict && defaults(kind, code(effect, kind)?).is_none() {
        return Err(SessionError::InvalidEdit("effect kind is unavailable"));
    }
    let mut effect = transfer_row(effect, policy);
    if kind == DeviceKind::Midi && has_cc_destination(&effect) {
        let nested = policy == Policy::Report
            && effect["kind"] == MidiEffectKind::Arpeggiator as i32
            && effect["ccDestChain"].as_u64().is_some()
            && (effect["ccDestSlot"].is_null() || effect["ccDestSlot"].as_u64().is_some())
            && paths::cc_address(&effect, false).is_some_and(|address| address.chain.is_some());
        if !nested && arp_cc_transfer_slot(old_track, slot).is_none() {
            return Err(would_disconnect());
        }
        // The destination slot names an insert on the source track.
        paths::set_cc_address(&mut effect, false, None);
        result.links_dropped = true;
    }
    let linked = |raw: &Value, address: Address| {
        raw.as_i64().and_then(|value| decode_index(address, value)) == Some((kind, slot))
    };
    if items(&old_track["nestedCcRoutes"])
        .iter()
        .any(|row| linked(&row["host"], Address::Host))
    {
        if policy != Policy::Report {
            return Err(would_disconnect());
        }
        // CC routes from a MIDI rack name inserts on its original track.
        result.links_dropped = true;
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
        _ => Vec::new(),
    };
    let id = if copy {
        DeviceId::new()
    } else {
        let count = effect_ids(edit, owner, kind).len();
        let mapping = (0..count)
            .map(|old| (old != slot).then(|| old - usize::from(old > slot)))
            .collect::<Vec<_>>();
        let connections = modulation_count(&edit.manifest);
        remap_bus(edit, owner, kind, &mapping)?;
        if modulation_count(&edit.manifest) != connections {
            if policy != Policy::Report {
                return Err(would_disconnect());
            }
            result.links_dropped = true;
        }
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
        && !edit.document.midi_map_rows().is_empty()
    {
        edit.sync_track_sidecars()?;
        midi_learn::remap_devices(edit.document.to_mut(), track, kind, &mapping)?;
    }
    if let LinkOwner::Track(track) = destination {
        midi_learn::append_device_rows(edit, DevicePosition { track, index, kind }, moved)?;
        clear_self_key(&mut effect, "sidechainSource", "sidechainPart", track);
        for row in &mut nested {
            clear_self_key(row, "source", "part", track);
        }
    } else if !moved.is_empty() {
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
    Ok(result)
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
) -> Result<bool, SessionError> {
    if policy != Policy::Report {
        validate_builtin_instrument_replacement(edit, destination)?;
    }
    let links = (policy != Policy::Report).then(|| modulation_count(&edit.manifest));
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
    clear_self_key(
        &mut instrument,
        "sidechainSource",
        "sidechainPart",
        destination,
    );
    let is_host = |raw: &Value| {
        raw.as_i64()
            .and_then(|raw| decode_index(Address::Host, raw))
            == Some((DeviceKind::Instrument, 0))
    };
    let nested_lane = |lane: &Value| {
        lane["chain"].as_u64().is_some()
            && (lane["deviceIndex"].is_null() || is_host(&lane["deviceIndex"]))
    };
    let mut detached = false;
    if policy == Policy::Report {
        // Nota leaves these links on the retired chains. Here they are addressed by
        // position and would reach into the arriving instrument.
        let routes = modulation_count(&edit.manifest);
        clear_instrument_controls(&mut edit.manifest, destination, false);
        select_rows(
            &mut edit.manifest["tracks"][destination],
            "automation",
            false,
            nested_lane,
        )?;
        detached = modulation_count(&edit.manifest) != routes;
    } else if items(&edit.manifest["tracks"][destination]["automation"])
        .iter()
        .any(nested_lane)
    {
        return Err(SessionError::InvalidEdit(
            "target rack has automated children",
        ));
    }
    let source_track = &mut edit.manifest["tracks"][source.track];
    let mut internal_cc = Vec::new();
    for row in items(&source_track["nestedCcRoutes"])
        .iter()
        .filter(|row| is_host(&row["host"]))
    {
        if policy != Policy::Report {
            return Err(would_disconnect());
        }
        if is_host(&row["destDevice"]) && row["destChain"].as_u64().is_some() {
            internal_cc.push(row.clone());
        } else {
            detached = true;
        }
    }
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
            clear_self_key(&mut row, "source", "part", destination);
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
    if !copy {
        edit.apply_all(&[Command::DeleteTrack {
            track: source_track,
        }])?;
    }
    // The native sourceTrackRemoved flag accounts for the removed track's links.
    if links.is_some_and(|count| modulation_count(&edit.manifest) != count) {
        return Err(would_disconnect());
    }
    edit.validate_audio_routes = true;
    Ok(detached)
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

fn clear_self_key(row: &mut Value, source: &str, part: &str, destination: usize) {
    if row[source].as_u64() == Some(destination as u64) {
        row[source] = json!(-1);
        row[part] = json!(-1);
    }
}

impl ProjectSession {
    /// The direct local audio insert whose Arp CC assignment would be cleared on transfer.
    pub fn arp_cc_transfer_target(&self, device: DeviceId) -> Option<DeviceId> {
        let source = self.arp_cc_source(device)?;
        let slot = arp_cc_transfer_slot(
            &self.document().manifest()["tracks"][source.track],
            source.index,
        )?;
        self.device_id_at_track_index(source.track, DeviceKind::Audio, slot)
    }

    /// The address a script can track while staging changes to the insert's mode.
    pub fn arp_cc_transfer_candidate(&self, device: DeviceId) -> Option<(DeviceId, usize)> {
        let source = self.arp_cc_source(device)?;
        let track = &self.document().manifest()["tracks"][source.track];
        let (slot, parameter) = arp_cc_transfer_address(track, source.index)?;
        if !ndms_effects::builtin_parameter_mappable_in_default_mode(
            &track["devices"][slot],
            parameter,
        ) {
            return None;
        }
        let id = self.device_id_at_track_index(source.track, DeviceKind::Audio, slot)?;
        Some((id, parameter))
    }

    fn arp_cc_source(&self, device: DeviceId) -> Option<DevicePosition> {
        self.current
            .ids
            .device_position(device)
            .filter(|source| source.kind == DeviceKind::Midi)
    }
}

fn arp_cc_transfer_slot(track: &Value, slot: usize) -> Option<usize> {
    let (target, parameter) = arp_cc_transfer_address(track, slot)?;
    ndms_effects::builtin_parameter_mappable(&track["devices"][target], parameter).then_some(target)
}

fn arp_cc_transfer_address(track: &Value, slot: usize) -> Option<(usize, usize)> {
    let arp = &track["midiEffects"][slot];
    if code(arp, DeviceKind::Midi).ok()? != MidiEffectKind::Arpeggiator as i32
        || !arp["ccDestChain"].is_null()
        || !arp["ccDestSlot"].is_null()
    {
        return None;
    }
    let target_slot = usize::try_from(arp["ccDestDevice"].as_u64()?).ok()?;
    let parameter = usize::try_from(arp["ccDestParam"].as_u64()?).ok()?;
    let target = &track["devices"][target_slot];
    let kind = u32::try_from(code(target, DeviceKind::Audio).ok()?).ok()?;
    ((target["state"].is_null() || !ndms_effects::builtin_reads_state(kind))
        && ndms_effects::builtin_is_supported(kind)
        && ndms_effects::builtin_parameters(kind).is_some_and(|params| parameter < params.len()))
    .then_some((target_slot, parameter))
}

fn has_cc_destination(row: &Value) -> bool {
    row["ccDestParam"].as_u64().is_some()
        && row["ccDestDevice"]
            .as_i64()
            .is_some_and(|host| host >= -1 || host <= super::MIDI_RACK_BASE)
}

fn modulation_count(manifest: &Value) -> usize {
    items(&manifest["tracks"])
        .iter()
        .chain(std::iter::once(&manifest["master"]))
        .map(|track| {
            items(&track["cvLinks"]).len()
                + items(&track["nestedCcRoutes"]).len()
                + items(&track["midiEffects"])
                    .iter()
                    .filter(|row| has_cc_destination(row))
                    .count()
        })
        .sum()
}

fn would_disconnect() -> SessionError {
    SessionError::InvalidEdit("device transfer would disconnect a CC or modulation route")
}
