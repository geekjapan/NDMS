// SPDX-License-Identifier: AGPL-3.0-only
// Device clipboard semantics follow Nota RackCard.Clipboard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

pub(super) mod assets;

use std::{collections::BTreeSet, io, sync::Arc};

use ndms_instruments::aurora_authoring::{self, KIND as AURORA};
use ndms_project::{MAX_RACK_STATE_BYTES, MAX_STRATA_STATE_BYTES};
use ndms_racks::{
    Child, Payload, RackKind, RackState,
    grouping::DRUM_BASE,
    links::{self, LinkOwner},
};
use serde_json::{Value, json};

use crate::{
    DeviceId, DeviceKind, ProjectSession, SessionError, TrackId,
    edit::{Candidate, list},
    identity::{DevicePosition, items},
    rack_edit,
    rack_grouping::{bus, cards},
    rack_transactions::{midi_learn, nested_drum},
};

use super::{
    Location, bus_mut, code, field, instrument::install_instrument, read_effect_state,
    read_instrument_state, read_native_state_with_limit, remap_bus, transfer::effect_ids,
    validate_builtin_instrument_replacement, validate_sidechain_capacity, validate_sidechain_part,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceClipboardSource {
    Track(DeviceId),
    Rack {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
        kind: DeviceKind,
        slot: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceClipboardDestination {
    Track {
        track: TrackId,
        index: usize,
    },
    Rack {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
        index: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceSnapshot(Arc<Snapshot>);

#[derive(Debug, PartialEq)]
struct Snapshot {
    generation: u64,
    kind: DeviceKind,
    child: Child,
    track_row: Option<Value>,
    key: Option<Sidechain>,
    rack_keys: Vec<RackSidechain>,
    internal_cc: Vec<Value>,
    assets: assets::CustomAssets,
    cc: bool,
}

#[derive(Debug, PartialEq)]
struct Sidechain {
    source: Option<TrackId>,
    part: Option<SourcePart>,
    retired_part: bool,
    tap_pre: bool,
    gain: Option<f64>,
}

#[derive(Debug, PartialEq)]
struct RackSidechain {
    row: Value,
    source: Option<TrackId>,
    part: Option<SourcePart>,
}

#[derive(Debug, PartialEq)]
struct SourcePart {
    slot: u8,
    instrument: DeviceId,
    layout: u64,
    rack_state: Option<String>,
}

impl SourcePart {
    fn capture(
        session: &ProjectSession,
        source: Option<TrackId>,
        slot: Option<u8>,
        budget: &mut ClipboardBudget,
    ) -> Result<Option<Self>, SessionError> {
        let Some(slot) = slot else {
            return Ok(None);
        };
        let track =
            source
                .and_then(|id| session.track_index(id))
                .ok_or(SessionError::InvalidEdit(
                    "sidechain part needs a source track",
                ))?;
        let identity = &session.current.ids.0[track];
        let instrument = identity.instrument.ok_or(SessionError::InvalidEdit(
            "sidechain part needs an instrument",
        ))?;
        let node = &session.document().manifest()["tracks"][track]["instrument"];
        let rack_state = Self::rack_state(node);
        if let Some(reference) = rack_state {
            io::Write::write_all(budget, reference.as_bytes())
                .map_err(|_| SessionError::InvalidEdit("device clipboard is too large"))?;
        }
        Ok(Some(Self {
            slot,
            instrument,
            layout: identity.instrument_part_layout,
            rack_state: rack_state.map(str::to_owned),
        }))
    }

    fn rack_state(node: &Value) -> Option<&str> {
        if matches!(node["kind"].as_i64(), Some(3 | 4)) {
            node["state"].as_str()
        } else {
            None
        }
    }

    fn resolve(&self, edit: &Candidate<'_>, track: Option<usize>) -> Result<u8, SessionError> {
        let stale = || SessionError::InvalidEdit("copied sidechain part has changed");
        let track = track.ok_or_else(stale)?;
        let identity = &edit.ids.0[track];
        let node = &edit.manifest["tracks"][track]["instrument"];
        if identity.instrument != Some(self.instrument)
            || identity.instrument_part_layout != self.layout
            || Self::rack_state(node) != self.rack_state.as_deref()
        {
            return Err(stale());
        }
        validate_sidechain_part(edit, Some(track), self.slot)?;
        Ok(self.slot)
    }
}

impl DeviceSnapshot {
    pub fn kind(&self) -> DeviceKind {
        self.0.kind
    }

    pub fn supports_track_device(kind: DeviceKind, row: &Value) -> bool {
        clipboard_code(kind, row).is_ok()
    }

    pub fn supports_rack_child(kind: DeviceKind, child: &Child) -> bool {
        match kind {
            DeviceKind::Audio => {
                child.is_hosted_effect()
                    || (child.plugin_id.is_empty()
                        && child.kind != 5
                        && (child.kind == 28 || kind.supports_builtin_effect(child.kind)))
            }
            DeviceKind::Midi => (0..=5).contains(&child.kind) && child.plugin_id.is_empty(),
            DeviceKind::Instrument => false,
        }
    }

    pub fn can_paste_in_rack(&self) -> bool {
        let child = &self.0.child;
        Self::supports_rack_child(self.0.kind, child)
            && (self.0.kind != DeviceKind::Audio
                || child.is_hosted_effect()
                || child.kind == 28
                || child.payload.bytes() == Some(&[]))
    }

    pub fn has_external_key(&self) -> bool {
        self.0.key.as_ref().is_some_and(|key| key.source.is_some())
    }

    pub fn has_midi_route(&self) -> bool {
        self.0.cc
    }
}

const MAX_CLIPBOARD_BYTES: u64 = 128 * 1024 * 1024;

struct ClipboardBudget(u64);

impl io::Write for ClipboardBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("device clipboard is too large"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl ProjectSession {
    pub fn snapshot_track_devices(
        &self,
        devices: impl IntoIterator<Item = DeviceId>,
    ) -> Result<Vec<DeviceSnapshot>, SessionError> {
        let mut budget = ClipboardBudget(MAX_CLIPBOARD_BYTES);
        devices
            .into_iter()
            .map(|id| self.snapshot_with_budget(DeviceClipboardSource::Track(id), &mut budget))
            .collect()
    }

    pub fn snapshot_device(
        &self,
        source: DeviceClipboardSource,
    ) -> Result<DeviceSnapshot, SessionError> {
        self.snapshot_with_budget(source, &mut ClipboardBudget(MAX_CLIPBOARD_BYTES))
    }

    fn snapshot_with_budget(
        &self,
        source: DeviceClipboardSource,
        budget: &mut ClipboardBudget,
    ) -> Result<DeviceSnapshot, SessionError> {
        let manifest = self.document().manifest();
        let ids = &self.current.ids;
        let mut rack_keys = Vec::new();
        let mut internal_cc = Vec::new();
        let mut assets = assets::CustomAssets::default();
        let (kind, child, track_row, key, cc) = match source {
            DeviceClipboardSource::Track(id) => {
                let location = Location::resolve(ids, id)?;
                let stage = location.kind();
                let row = location.node(manifest);
                let builtin = clipboard_code(stage, row)?;
                let rack_kind = match (stage, builtin) {
                    (DeviceKind::Audio, 5) => Some(RackKind::Audio),
                    (DeviceKind::Midi, 6) => Some(RackKind::Midi),
                    (DeviceKind::Instrument, 3) => Some(RackKind::Instrument),
                    (DeviceKind::Instrument, 4) => Some(RackKind::Drum),
                    _ => None,
                };
                if builtin == -1 || custom(stage, builtin) || rack_kind.is_some() {
                    for field in ["state", "preview"] {
                        if row[field].as_str().is_some_and(|path| {
                            !path.is_empty() && !path.starts_with("plugin-states/")
                        }) {
                            return Err(SessionError::InvalidEdit(
                                "invalid device state reference",
                            ));
                        }
                    }
                }
                serde_json::to_writer(&mut *budget, row)
                    .map_err(|_| SessionError::InvalidEdit("device clipboard is too large"))?;
                let params = if stage == DeviceKind::Midi && builtin <= 5 {
                    ndms_midi_effects::parameter_values(row)?
                } else {
                    match row.get("params").filter(|v| !v.is_null()) {
                        Some(v) => serde_json::from_value::<Vec<f32>>(v.clone())
                            .map_err(|_| SessionError::MalformedField("device parameters"))?,
                        None => Vec::new(),
                    }
                };
                let strata = stage == DeviceKind::Audio && builtin == 15;
                // Recorded loops have their own ceiling and do not spend the shared budget.
                let limit = match (strata, rack_kind) {
                    (true, _) => MAX_STRATA_STATE_BYTES as u64,
                    (_, Some(_)) => budget.0 + MAX_STRATA_STATE_BYTES as u64,
                    _ => budget.0,
                };
                let state = match stage {
                    DeviceKind::Instrument => read_instrument_state(self.document(), row, limit),
                    DeviceKind::Audio => read_effect_state(self.document(), row, limit),
                    DeviceKind::Midi => read_native_state_with_limit(self.document(), row, limit),
                }?
                .unwrap_or_default();
                let root = rack_kind
                    .map(|kind| match state.as_slice() {
                        [] => Ok(RackState::empty(kind)),
                        bytes => RackState::decode_readable(kind, bytes),
                    })
                    .transpose()?;
                let loops = match &root {
                    Some(root) => root.strata_bytes(),
                    None if strata => state.len(),
                    None => 0,
                };
                let state = if stage == DeviceKind::Instrument
                    && builtin == AURORA
                    && !row["wavetables"].is_null()
                {
                    aurora_authoring::portable_state(self.document(), row, &state)?
                } else {
                    state
                };
                budget.0 = budget
                    .0
                    .checked_sub((state.len() - loops) as u64)
                    .ok_or(SessionError::InvalidEdit("device clipboard is too large"))?;
                let preview = read_native_state_with_limit(
                    self.document(),
                    &json!({"state": row["preview"]}),
                    budget.0,
                )?
                .unwrap_or_default();
                budget.0 -= preview.len() as u64;
                let mut drops_cc = false;
                if let (Some(kind), Some(root)) = (rack_kind, root) {
                    let host = rack_edit::host(location)?;
                    let bus = bus(manifest, location.owner());
                    if kind != RackKind::Midi {
                        assets.capture_rack(self.document(), &root, budget)?;
                        rack_keys = capture_rack_sidechains(self, bus, host, root, budget)?;
                    }
                    if matches!(kind, RackKind::Instrument | RackKind::Midi) {
                        for (row, route) in items(&bus["nestedCcRoutes"])
                            .iter()
                            .zip(links::nested_cc_routes(bus)?)
                        {
                            if route.host != host {
                                continue;
                            }
                            if host == -1 && instrument_rack_host(i64::from(route.dest_device)) {
                                serde_json::to_writer(&mut *budget, row).map_err(|_| {
                                    SessionError::InvalidEdit("device clipboard is too large")
                                })?;
                                internal_cc.push(row.clone());
                            } else {
                                drops_cc = true;
                            }
                        }
                    }
                }
                let child = Child {
                    kind: builtin,
                    plugin_id: row["pluginId"].as_str().unwrap_or_default().to_owned(),
                    bypassed: row["bypassed"].as_bool().unwrap_or(false),
                    params,
                    payload: Payload::Bytes(state),
                    preview,
                    damaged: None,
                };
                let sidechain = match stage {
                    DeviceKind::Instrument => builtin == 11,
                    DeviceKind::Audio => DeviceKind::builtin_sidechain(builtin),
                    DeviceKind::Midi => false,
                };
                let key = if sidechain {
                    let source = track_id(self, &row["sidechainSource"]);
                    let slot = row["sidechainPart"]
                        .as_u64()
                        .map(u8::try_from)
                        .transpose()
                        .map_err(|_| SessionError::InvalidEdit("invalid sidechain part"))?;
                    Some(Sidechain {
                        source,
                        part: SourcePart::capture(self, source, slot, budget)?,
                        retired_part: row["sidechainPart"] == -2,
                        tap_pre: row["sidechainTapPre"].as_bool().unwrap_or(false),
                        gain: row["sidechainGain"].as_f64(),
                    })
                } else {
                    None
                };
                let cc = drops_cc
                    || stage == DeviceKind::Midi
                        && row["ccDestDevice"]
                            .as_i64()
                            .is_some_and(|target| target != -2)
                        && row["ccDestParam"].as_u64().is_some();
                let track_row = if row.is_null() {
                    json!({})
                } else {
                    row.clone()
                };
                (stage, child, Some(track_row), key, cc)
            }
            DeviceClipboardSource::Rack {
                rack,
                outer_chain,
                chain,
                kind,
                slot,
            } => {
                let location = Location::resolve(ids, rack)?;
                let mut state = self.rack_state(rack)?;
                let (state, host) = match outer_chain {
                    Some(index) => (nested_drum(&mut state, index)?, DRUM_BASE - index as i32),
                    None => (&mut state, rack_edit::host(location)?),
                };
                let row = state
                    .chains
                    .get(chain)
                    .ok_or(SessionError::InvalidEdit("unknown rack chain"))?;
                let child = match kind {
                    DeviceKind::Audio => row.effects.get(slot),
                    DeviceKind::Midi => row.midi.get(slot),
                    DeviceKind::Instrument => None,
                }
                .filter(|child| DeviceSnapshot::supports_rack_child(kind, child))
                .ok_or_else(unsupported)?
                .clone();
                let bus = bus(manifest, location.owner());
                let key = if kind == DeviceKind::Audio {
                    let mut routes = items(&bus["nestedSidechains"])
                        .iter()
                        .zip(links::nested_sidechains(bus)?)
                        .filter(|(_, route)| {
                            route.host == host && route.chain == chain && route.slot == slot as i32
                        });
                    let key = routes.next();
                    if routes.next().is_some() {
                        return Err(SessionError::InvalidEdit("ambiguous rack child sidechain"));
                    }
                    key.map(|(row, route)| {
                        let source = route.source.and_then(|index| self.track_id(index));
                        let slot = route
                            .part
                            .map(u8::try_from)
                            .transpose()
                            .map_err(|_| SessionError::InvalidEdit("invalid sidechain part"))?;
                        Ok::<_, SessionError>(Sidechain {
                            source,
                            part: SourcePart::capture(self, source, slot, budget)?,
                            retired_part: row["part"] == -2,
                            tap_pre: route.tap_pre,
                            gain: Some(f64::from(route.gain_db)),
                        })
                    })
                    .transpose()?
                } else {
                    None
                };
                let cc = kind == DeviceKind::Midi
                    && links::nested_cc_routes(bus)?.iter().any(|route| {
                        route.host == host && route.chain == chain && route.index == slot
                    });
                let saved = &location.node(manifest)[cards::FIELD][field(kind)][slot];
                let track_row = if outer_chain.is_none() && chain == 0 && saved.is_object() {
                    serde_json::to_writer(&mut *budget, saved)
                        .map_err(|_| SessionError::InvalidEdit("device clipboard is too large"))?;
                    let key = if kind == DeviceKind::Audio {
                        "builtinKind"
                    } else {
                        "kind"
                    };
                    let mut row =
                        json!({(key):child.kind,"params":child.params,"bypassed":child.bypassed});
                    if !child.plugin_id.is_empty() {
                        row["pluginId"] = json!(child.plugin_id);
                    }
                    cards::restore_card(&mut row, saved, kind);
                    Some(row)
                } else {
                    None
                };
                (kind, child, track_row, key, cc)
            }
        };
        if custom(kind, child.kind) {
            assets.capture(self.document(), &child, budget)?;
        }
        Ok(DeviceSnapshot(Arc::new(Snapshot {
            generation: self.stamp().generation,
            kind,
            child,
            track_row,
            key,
            rack_keys,
            internal_cc,
            assets,
            cc,
        })))
    }
}

fn instrument_rack_host(host: i64) -> bool {
    host == -1 || host <= i64::from(DRUM_BASE)
}

fn capture_rack_sidechains(
    session: &ProjectSession,
    bus: &Value,
    host: i32,
    mut root: RackState,
    budget: &mut ClipboardBudget,
) -> Result<Vec<RackSidechain>, SessionError> {
    let invalid = || SessionError::InvalidEdit("invalid rack clipboard sidechain");
    let mut addresses = BTreeSet::new();
    items(&bus["nestedSidechains"])
        .iter()
        .zip(links::nested_sidechains(bus)?)
        .filter(|(_, route)| route.host == host || host == -1 && route.host <= DRUM_BASE)
        .map(|(row, route)| {
            let rack = if route.host == host {
                &mut root
            } else {
                let outer = (i64::from(DRUM_BASE) - i64::from(route.host)) as usize;
                nested_drum(&mut root, outer)?
            };
            let chain = rack.chains.get(route.chain).ok_or_else(invalid)?;
            let accepts = if route.slot == -1 {
                route.host == -1 && chain.instrument.kind == 11
            } else {
                chain.effects.get(route.slot as usize).is_some_and(|child| {
                    DeviceKind::builtin_sidechain(child.kind)
                        && (route.part.is_none()
                            || DeviceKind::builtin_sidechain_part(child.kind, |_| None))
                })
            };
            if !accepts || !addresses.insert((route.host, route.chain, route.slot)) {
                return Err(invalid());
            }
            let source = route
                .source
                .map(|index| session.track_id(index).ok_or_else(invalid))
                .transpose()?;
            let part = route
                .part
                .map(|part| u8::try_from(part).map_err(|_| invalid()))
                .transpose()?;
            serde_json::to_writer(&mut *budget, row)
                .map_err(|_| SessionError::InvalidEdit("device clipboard is too large"))?;
            Ok(RackSidechain {
                row: row.clone(),
                source,
                part: SourcePart::capture(session, source, part, budget)?,
            })
        })
        .collect()
}

fn track_id(session: &ProjectSession, index: &Value) -> Option<TrackId> {
    index
        .as_u64()
        .and_then(|index| session.track_id(index as usize))
}

fn clipboard_code(kind: DeviceKind, row: &Value) -> Result<i32, SessionError> {
    if row["pluginId"].as_str().is_some_and(|id| !id.is_empty())
        && match kind {
            DeviceKind::Audio => row["builtinKind"] == -1,
            DeviceKind::Instrument => row["kind"] == -1,
            DeviceKind::Midi => false,
        }
    {
        // Preserve even an unavailable plug-in without opening it or granting consent.
        return Ok(-1);
    }
    let builtin = code(row, kind)?;
    let supported = match kind {
        DeviceKind::Audio | DeviceKind::Midi => kind.supports_builtin_effect(builtin),
        DeviceKind::Instrument => {
            u32::try_from(builtin).is_ok_and(DeviceKind::supports_builtin_instrument)
        }
    };
    if custom(kind, builtin) || supported {
        Ok(builtin)
    } else {
        Err(unsupported())
    }
}

pub(super) fn custom(kind: DeviceKind, builtin: i32) -> bool {
    matches!(
        (kind, builtin),
        (DeviceKind::Audio, 28) | (DeviceKind::Midi, 7) | (DeviceKind::Instrument, 20)
    )
}

fn unsupported() -> SessionError {
    SessionError::InvalidEdit("device is unsupported by the clipboard")
}

pub(super) fn paste(
    edit: &mut Candidate<'_>,
    destination: DeviceClipboardDestination,
    snapshot: &DeviceSnapshot,
) -> Result<(), SessionError> {
    let clip = &snapshot.0;
    if clip.generation != edit.generation {
        return Err(SessionError::InvalidEdit(
            "device clipboard belongs to another project",
        ));
    }
    clip.assets.stage(edit)?;
    match destination {
        DeviceClipboardDestination::Track { track, index } => paste_track(edit, track, index, clip),
        DeviceClipboardDestination::Rack {
            rack,
            outer_chain,
            chain,
            index,
        } => {
            if !snapshot.can_paste_in_rack() {
                return Err(SessionError::InvalidEdit(
                    "device binary state cannot be stored in a rack",
                ));
            }
            let location = Location::resolve(&edit.ids, rack)?;
            let row = location.node(&edit.manifest);
            let mut root = rack_edit::read_at(&edit.document, row, location)?;
            let devices = rack_edit::children::Shape::of(&root);
            let (state, host) = match outer_chain {
                Some(outer) => (nested_drum(&mut root, outer)?, DRUM_BASE - outer as i32),
                None => (&mut root, rack_edit::host(location)?),
            };
            let midi = clip.kind == DeviceKind::Midi;
            let mut child = clip.child.clone();
            if custom(clip.kind, child.kind) {
                child.bypassed = true;
            }
            let count = state.insert_child(chain, midi, index, child)?;
            let map: Vec<_> = (0..count)
                .map(|old| Some(old + usize::from(old >= index)))
                .collect();
            links::remap_children(
                &mut edit.manifest,
                location.owner(),
                host,
                chain,
                midi,
                &map,
            )?;
            if outer_chain.is_none() && root.chains.len() == 1 {
                cards::insert(
                    location.get_mut(edit)?,
                    clip.kind,
                    index,
                    clip.track_row.as_ref(),
                )?;
            }
            if !midi && let Some(identities) = edit.ids.1.get_mut(&rack) {
                identities.insert_effect(outer_chain, chain, index);
            }
            let address = crate::RackChildAddress {
                outer_chain,
                chain,
                kind: clip.kind,
                slot: index,
            };
            let after = rack_edit::children::Shape::of(&root);
            rack_edit::children::follow_insert(edit, rack, &devices, address, &after);
            rack_edit::stage_with_hosted(edit, location, rack, &root, None)
        }
    }
}

fn paste_track(
    edit: &mut Candidate<'_>,
    track: TrackId,
    index: usize,
    clip: &Snapshot,
) -> Result<(), SessionError> {
    let owner = if track == TrackId::MASTER {
        LinkOwner::Master
    } else {
        LinkOwner::Track(edit.track_index(track)?)
    };
    let target = bus(&edit.manifest, owner);
    let count = items(&target[field(clip.kind)]).len();
    if (clip.kind == DeviceKind::Instrument && index != 0)
        || index > count
        || (clip.kind != DeviceKind::Audio && target["type"] != 1)
    {
        return Err(SessionError::InvalidEdit(
            "incompatible device clipboard destination",
        ));
    }
    let child = &clip.child;
    let key = if clip.kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    };
    let mut row = clip.track_row.clone().unwrap_or_else(
        || json!({(key): child.kind, "params": child.params, "bypassed": child.bypassed}),
    );
    let fields = crate::edit::object(&mut row, "device")?;
    fields.insert(key.into(), json!(child.kind));
    if !child.plugin_id.is_empty() {
        fields.insert("pluginId".into(), json!(child.plugin_id));
    }
    for field in [
        "state",
        "preview",
        "ndmsCustomInstance",
        "ndmsCustomProgram",
        "sidechainSource",
        "sidechainPart",
        "ccDestDevice",
        "ccDestParam",
        "ccDestChain",
        "ccDestSlot",
    ] {
        fields.remove(field);
    }
    if let Some(key) = &clip.key {
        let source = key.source.and_then(|id| edit.track_index(id).ok());
        let part = key
            .part
            .as_ref()
            .map(|part| part.resolve(edit, source))
            .transpose()?;
        if let Some(source) = source.filter(|&source| LinkOwner::Track(source) != owner) {
            row["sidechainSource"] = json!(source);
            if let Some(part) = part {
                row["sidechainPart"] = json!(part);
            } else if key.retired_part {
                row["sidechainPart"] = json!(-2);
            }
        }
        row["sidechainTapPre"] = json!(key.tap_pre);
        if let Some(gain) = key.gain {
            row["sidechainGain"] = json!(gain);
        }
    }
    if clip.kind == DeviceKind::Midi && child.kind <= 5 {
        row["params"] = json!(child.params);
    }
    for (field, bytes) in [
        ("state", child.payload.bytes().ok_or_else(unsupported)?),
        ("preview", child.preview.as_slice()),
    ] {
        if bytes.is_empty() {
            continue;
        }
        if field == "state" && clip.kind == DeviceKind::Instrument && child.kind == AURORA {
            aurora_authoring::store_track_state(edit.document.to_mut(), &mut row, bytes, None)?;
        } else {
            let limit = match (clip.kind, child.kind) {
                (DeviceKind::Audio, 15) => MAX_STRATA_STATE_BYTES,
                (DeviceKind::Audio, 5) | (DeviceKind::Instrument, 3 | 4) => MAX_RACK_STATE_BYTES,
                _ => ndms_project::MAX_STATE_BYTES,
            };
            row[field] = json!(edit.stage_tracked_state_within(bytes, limit)?);
        }
    }
    let mut source = row["sidechainSource"]
        .as_u64()
        .map(|source| source as usize);
    if let (DeviceKind::Instrument, LinkOwner::Track(track)) = (clip.kind, owner) {
        replace_instrument(edit, track, row)?;
        if !clip.internal_cc.is_empty() {
            list(&mut edit.manifest["tracks"][track], "nestedCcRoutes")?
                .extend(clip.internal_cc.iter().cloned());
        }
    } else {
        if index < count {
            let map: Vec<_> = (0..count)
                .map(|old| Some(old + usize::from(old >= index)))
                .collect();
            remap_bus(edit, owner, clip.kind, &map)?;
        }
        let target = bus_mut(&mut edit.manifest, owner);
        if target.is_null() {
            *target = json!({});
        }
        list(target, field(clip.kind))?.insert(index, row);
        effect_ids(edit, owner, clip.kind).insert(index, DeviceId::new());
    }
    for key in &clip.rack_keys {
        let mut row = key.row.clone();
        if clip.kind == DeviceKind::Audio {
            row["host"] = json!(index);
        }
        if let Some(id) = key.source {
            let resolved = edit.track_index(id)?;
            if LinkOwner::Track(resolved) == owner {
                return Err(SessionError::InvalidEdit(
                    "rack sidechain needs a different track",
                ));
            }
            if let Some(part) = &key.part {
                row["part"] = json!(part.resolve(edit, Some(resolved))?);
            }
            row["source"] = json!(resolved);
            source = Some(resolved);
        }
        list(bus_mut(&mut edit.manifest, owner), "nestedSidechains")?.push(row);
    }
    if source.is_some() {
        validate_sidechain_capacity(edit, source)?;
        edit.validate_audio_routes = true;
    }
    Ok(())
}

fn replace_instrument(
    edit: &mut Candidate<'_>,
    track: usize,
    row: Value,
) -> Result<(), SessionError> {
    validate_builtin_instrument_replacement(edit, track)?;
    if items(&edit.manifest["tracks"][track]["automation"])
        .iter()
        .any(|lane| {
            lane["chain"].as_u64().is_some() && super::automation_targets_instrument_slot(lane)
        })
    {
        return Err(SessionError::InvalidEdit(
            "target rack has automated children",
        ));
    }
    midi_learn::take_device_rows(
        edit,
        DevicePosition {
            track,
            kind: DeviceKind::Instrument,
            index: 0,
        },
    )?;
    install_instrument(&mut edit.manifest, track, row)?;
    let bus = &mut edit.manifest["tracks"][track];
    if !bus["nestedSidechains"].is_null() {
        let routes = list(bus, "nestedSidechains")?;
        routes.retain(|row| !row["host"].as_i64().is_some_and(instrument_rack_host));
    }
    edit.ids.0[track].instrument = Some(DeviceId::new());
    edit.validate_audio_routes = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Command;

    #[test]
    fn f0463_clipboard_payload_budget_checks_binary_state_and_totals() {
        let (document, reference) = ndms_project::ProjectDocument::new()
            .with_plugin_state(&[1; 64])
            .unwrap();
        let source = json!({"kind":0,"state":reference});
        let session = ProjectSession::new(
            document
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[
                        {"type":1,"instrument":source},
                        {"type":1,"instrument":source}
                    ]
                }))
                .unwrap(),
        );
        let device = |index| {
            let track = session.track_id(index).unwrap();
            DeviceClipboardSource::Track(
                session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
            )
        };
        let row_bytes = serde_json::to_vec(&source).unwrap().len() as u64;
        assert!(
            session
                .snapshot_with_budget(device(0), &mut ClipboardBudget(row_bytes + 63))
                .is_err()
        );
        let mut budget = ClipboardBudget(2 * row_bytes + 127);
        assert!(session.snapshot_with_budget(device(0), &mut budget).is_ok());
        assert!(
            session
                .snapshot_with_budget(device(1), &mut budget)
                .is_err()
        );
    }

    #[test]
    fn f0463_invalid_destination_rolls_back_the_whole_paste() {
        let mut session = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[
                        {"type":1,"instrument":{"kind":0,"bypassed":true},"devices":[{"builtinKind":4}]},
                        {"type":0},
                        {"type":1,"instrument":{"kind":-2}}
                    ]
                }))
                .unwrap(),
        );
        let source = session.track_id(0).unwrap();
        let target = session.track_id(1).unwrap();
        let empty = session.track_id(2).unwrap();
        let instrument = session
            .device_id(source, DeviceKind::Instrument, 0)
            .unwrap();
        let audio = session.device_id(source, DeviceKind::Audio, 0).unwrap();
        let snapshots = session.snapshot_track_devices([audio, instrument]).unwrap();
        let paste = |track, snapshot| Command::PasteDeviceClipboard {
            destination: DeviceClipboardDestination::Track { track, index: 0 },
            snapshot,
        };
        session
            .apply(
                session.stamp(),
                &[Command::RemoveDevice { device: instrument }],
            )
            .unwrap();
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        assert!(
            session
                .apply(
                    stamp,
                    &[
                        paste(target, snapshots[0].clone()),
                        paste(target, snapshots[1].clone()),
                    ]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        session
            .apply(stamp, &[paste(empty, snapshots[1].clone())])
            .unwrap();
        let instrument = &session.document().manifest()["tracks"][2]["instrument"];
        assert_eq!(instrument["kind"], 0);
        assert_eq!(instrument["bypassed"], true);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    fn paste_instrument(track: TrackId, snapshot: DeviceSnapshot) -> Command {
        Command::PasteDeviceClipboard {
            destination: DeviceClipboardDestination::Track { track, index: 0 },
            snapshot,
        }
    }

    #[test]
    fn f0463_rack_clipboard_restores_child_sidechains_after_source_track_reorder() {
        let chain = || ndms_racks::Chain {
            effects: vec![Child {
                kind: 1,
                ..Child::default()
            }],
            ..Default::default()
        };
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(chain());
        let mut root = RackState::empty(RackKind::Instrument);
        let mut outer = chain();
        outer.instrument = Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        };
        root.chains.push(outer);
        let (document, reference) = ndms_project::ProjectDocument::new()
            .with_plugin_state(&root.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(
            document
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[
                        {"type":1,"instrument":{"kind":3,"state":reference},
                         "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":1,"gainDb":3.0},
                             {"host":-100000,"chain":0,"slot":0,"source":1,"tapPre":true}]},
                        {"type":1,"instrument":{"kind":0}},
                        {"type":1,"instrument":{"kind":0}}
                    ]
                }))
                .unwrap(),
        );
        let rack = session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let key = session.track_id(1).unwrap();
        let target = session.track_id(2).unwrap();
        let snapshot = session
            .snapshot_device(DeviceClipboardSource::Track(rack))
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::MoveTrack {
                    track: key,
                    index: 0,
                }],
            )
            .unwrap();

        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        assert!(
            session
                .apply(stamp, &[paste_instrument(key, snapshot.clone())])
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);

        session
            .apply(stamp, &[paste_instrument(target, snapshot)])
            .unwrap();
        let target = session.track_index(target).unwrap();
        let key = session.track_index(key).unwrap();
        assert_eq!(key, 0);
        assert_eq!(
            session.document().manifest()["tracks"][target]["nestedSidechains"],
            json!([
                {"host":-1,"chain":0,"slot":0,"source":key,"gainDb":3.0},
                {"host":-100000,"chain":0,"slot":0,"source":key,"tapPre":true}
            ])
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    #[test]
    fn f0463_flux_clipboard_rejects_a_seventeenth_sidechain_key() {
        let mut tracks = vec![
            json!({"type":1,"instrument":{"kind":11,"sidechainSource":1}}),
            json!({"type":0}),
            json!({"type":1,"instrument":{"kind":0}}),
        ];
        tracks.extend((3..19).map(|_| json!({"type":0})));
        let mut effects: Vec<_> = (3..18)
            .map(|source| json!({"builtinKind":1,"sidechainSource":source}))
            .collect();
        effects.push(json!({"builtinKind":1}));
        tracks.push(json!({"type":0,"devices":effects}));
        let mut session = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
                .unwrap(),
        );
        let flux = session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let target = session.track_id(2).unwrap();
        let device = session
            .device_id(session.track_id(19).unwrap(), DeviceKind::Audio, 15)
            .unwrap();
        let snapshot = session
            .snapshot_device(DeviceClipboardSource::Track(flux))
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    Command::SetInstrumentSidechain {
                        device: flux,
                        source: None,
                        part: None,
                    },
                    Command::SetDeviceSidechain {
                        device,
                        source: session.track_id(18),
                    },
                ],
            )
            .unwrap();
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        let paste = paste_instrument(target, snapshot);
        assert_eq!(super::super::sidechain_keys(&before).len(), 16);
        assert!(matches!(
            session.apply(stamp, std::slice::from_ref(&paste)),
            Err(SessionError::InvalidEdit(
                "all sixteen sidechain routes are in use"
            ))
        ));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        session
            .apply(
                stamp,
                &[Command::SetDeviceSidechain {
                    device,
                    source: None,
                }],
            )
            .unwrap();
        let before = session.document().manifest().clone();
        session.apply(session.stamp(), &[paste]).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][2]["instrument"]["sidechainSource"],
            1
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    #[test]
    fn f0463_flux_clipboard_keeps_a_retired_part_silent() {
        let mut rack = RackState::empty(RackKind::Drum);
        rack.chains.push(ndms_racks::Chain::default());
        let (document, reference) = ndms_project::ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(document.with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":11,"sidechainSource":1,"sidechainPart":0}},
                {"type":1,"instrument":{"kind":4,"state":reference}},
                {"type":1,"instrument":{"kind":0}}]
        })).unwrap());
        let flux = session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let key = session.track_id(1).unwrap();
        let target = session.track_id(2).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::ReplaceBuiltinInstrument {
                    track: key,
                    kind: 0,
                }],
            )
            .unwrap();
        let before = session.document().manifest().clone();
        assert_eq!(before["tracks"][0]["instrument"]["sidechainPart"], -2);
        let snapshot = session
            .snapshot_device(DeviceClipboardSource::Track(flux))
            .unwrap();
        session
            .apply(session.stamp(), &[paste_instrument(target, snapshot)])
            .unwrap();
        let pasted = &session.document().manifest()["tracks"][2]["instrument"];
        assert_eq!(pasted["sidechainSource"], 1);
        assert_eq!(pasted["sidechainPart"], -2);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    #[test]
    fn f0463_clipboard_cannot_replace_a_rack_with_an_outgoing_arp_route() {
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(ndms_racks::Chain {
            midi: vec![Child {
                kind: 0,
                ..Child::default()
            }],
            ..Default::default()
        });
        let (document, reference) = ndms_project::ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(document.with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":0}},
                {"type":1,"instrument":{"kind":3,"state":reference},"devices":[{"builtinKind":4}],
                 "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":0,"param":0}]}]
        })).unwrap());
        let synth = session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let target = session.track_id(1).unwrap();
        let snapshot = session
            .snapshot_device(DeviceClipboardSource::Track(synth))
            .unwrap();
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        assert!(matches!(
            session.apply(stamp, &[paste_instrument(target, snapshot)]),
            Err(SessionError::InvalidEdit(
                "instrument rack has routed children"
            ))
        ));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }

    #[test]
    fn f0463_clipboard_blocks_stale_rack_parts_even_with_identical_chain_state() {
        let mut key_rack = RackState::empty(RackKind::Drum);
        key_rack.chains.resize(2, ndms_racks::Chain::default());
        let mut listener_rack = RackState::empty(RackKind::Instrument);
        listener_rack.chains.push(ndms_racks::Chain {
            effects: vec![Child {
                kind: 1,
                ..Child::default()
            }],
            ..Default::default()
        });
        let (document, key_state) = ndms_project::ProjectDocument::new()
            .with_plugin_state(&key_rack.encode().unwrap())
            .unwrap();
        let (document, listener_state) = document
            .with_plugin_state(&listener_rack.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(
            document
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[
                        {"type":1,"instrument":{"kind":11,"sidechainSource":2,"sidechainPart":0}},
                        {"type":1,"instrument":{"kind":3,"state":listener_state},
                         "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":2,"part":0}]},
                        {"type":1,"instrument":{"kind":4,"state":key_state}},
                        {"type":1,"instrument":{"kind":0}}
                    ]
                }))
                .unwrap(),
        );
        let [flux, listener, key, target] =
            [0, 1, 2, 3].map(|index| session.track_id(index).unwrap());
        let source_device = |track| session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let key_device = source_device(key);
        let snapshots = session
            .snapshot_track_devices([source_device(flux), source_device(listener)])
            .unwrap();
        let key_snapshot = session
            .snapshot_device(DeviceClipboardSource::Track(key_device))
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::MoveTrack {
                    track: key,
                    index: 0,
                }],
            )
            .unwrap();
        let key_row = session.track_index(key).unwrap();
        let flux_row = session.track_index(flux).unwrap();
        let listener_row = session.track_index(listener).unwrap();
        let target_row = session.track_index(target).unwrap();

        for (snapshot, path) in snapshots.iter().zip(["instrument", "nestedSidechains"]) {
            session
                .apply(
                    session.stamp(),
                    &[paste_instrument(target, snapshot.clone())],
                )
                .unwrap();
            let pasted = &session.document().manifest()["tracks"][target_row][path];
            if path == "instrument" {
                assert_eq!(pasted["sidechainSource"], key_row);
                assert_eq!(pasted["sidechainPart"], 0);
            } else {
                assert_eq!(pasted[0]["source"], key_row);
                assert_eq!(pasted[0]["part"], 0);
            }
            session.undo(session.stamp()).unwrap();
        }

        let rejects_old_parts = |session: &mut ProjectSession| {
            let stamp = session.stamp();
            let before = session.document().manifest().clone();
            for snapshot in &snapshots {
                assert!(matches!(
                    session.apply(stamp, &[paste_instrument(target, snapshot.clone())]),
                    Err(SessionError::InvalidEdit(
                        "copied sidechain part has changed"
                    ))
                ));
                assert_eq!(session.stamp(), stamp);
                assert_eq!(session.document().manifest(), &before);
            }
        };

        session
            .apply(
                session.stamp(),
                &[Command::MoveRackChain {
                    rack: key_device,
                    chain: 0,
                    index: 1,
                }],
            )
            .unwrap();
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(
            session.device_id(key, DeviceKind::Instrument, 0),
            Some(key_device)
        );
        assert_eq!(tracks[key_row]["instrument"]["state"], key_state);
        assert_eq!(tracks[flux_row]["instrument"]["sidechainPart"], 1);
        assert_eq!(tracks[listener_row]["nestedSidechains"][0]["part"], 1);
        rejects_old_parts(&mut session);
        session.undo(session.stamp()).unwrap();

        session
            .apply(session.stamp(), &[paste_instrument(key, key_snapshot)])
            .unwrap();
        let tracks = &session.document().manifest()["tracks"];
        assert_ne!(
            session.device_id(key, DeviceKind::Instrument, 0),
            Some(key_device)
        );
        assert_eq!(tracks[key_row]["instrument"]["state"], key_state);
        assert_eq!(tracks[flux_row]["instrument"]["sidechainPart"], -2);
        assert_eq!(tracks[listener_row]["nestedSidechains"][0]["part"], -2);
        rejects_old_parts(&mut session);
    }
}
