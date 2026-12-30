// SPDX-License-Identifier: AGPL-3.0-only

use std::{collections::BTreeMap, sync::Arc};

use ndms_plugins::PluginId;
use ndms_racks::{Child, Payload, RackKind, RackState};
use serde_json::Value;

use crate::{
    DeviceId, DeviceKind, ProjectSession, RackEdit, SessionError, TrackId, device::Location,
    edit::Candidate, identity::Identities as SessionIdentities,
};

#[derive(Clone, Debug, Eq, PartialEq)]
struct ChildIdentity {
    id: DeviceId,
    plugin: PluginId,
    bypassed: bool,
    state: Arc<[u8]>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Identities {
    custom_layout: u64,
    reference: Option<String>,
    children: BTreeMap<RackHostedAddress, ChildIdentity>,
}

impl Identities {
    pub(crate) fn insert_effect(&mut self, drum: Option<usize>, chain: usize, index: usize) {
        self.children = std::mem::take(&mut self.children)
            .into_iter()
            .map(|(mut address, identity)| {
                if address.drum == drum
                    && address.chain == chain
                    && let Some(slot) = &mut address.slot
                    && *slot >= index
                {
                    *slot += 1;
                }
                (address, identity)
            })
            .collect();
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RackHostedAddress {
    pub drum: Option<usize>,
    pub chain: usize,
    pub slot: Option<usize>,
}

impl RackHostedAddress {
    pub fn child(self, root: &RackState) -> Option<&Child> {
        let rack = match self.drum {
            Some(drum) => drum_child(root, drum)?.payload.rack()?,
            None => root,
        };
        let chain = rack.chains.get(self.chain)?;
        match self.slot {
            Some(slot) if rack.kind != RackKind::Midi => chain.effects.get(slot),
            None if matches!(rack.kind, RackKind::Instrument | RackKind::Drum) => {
                Some(&chain.instrument)
            }
            _ => None,
        }
    }

    fn child_mut(self, root: &mut RackState) -> Option<&mut Child> {
        let rack = match self.drum {
            Some(drum) => crate::rack_transactions::nested_drum(root, drum).ok()?,
            None => root,
        };
        let chain = rack.chains.get_mut(self.chain)?;
        match self.slot {
            Some(slot) if rack.kind != RackKind::Midi => chain.effects.get_mut(slot),
            None if matches!(rack.kind, RackKind::Instrument | RackKind::Drum) => {
                Some(&mut chain.instrument)
            }
            _ => None,
        }
    }

    fn direct_effect(chain: usize, slot: usize) -> Self {
        Self {
            drum: None,
            chain,
            slot: Some(slot),
        }
    }
}

fn drum_child(root: &RackState, drum: usize) -> Option<&Child> {
    let instrument = &root.chains.get(drum)?.instrument;
    (root.kind == RackKind::Instrument && instrument.kind == 4).then_some(instrument)
}

pub(crate) fn activate(
    rack: &mut RackState,
    address: RackHostedAddress,
    plugin: PluginId,
) -> Result<bool, SessionError> {
    let child = address
        .child_mut(rack)
        .filter(|child| {
            child.kind == -1
                && child.plugin_id == plugin.to_string()
                && child.payload.bytes().is_some()
        })
        .ok_or(SessionError::InvalidEdit("the rack plug-in changed"))?;
    child.bypassed = false;
    Ok(true)
}

/// Where an activated plug-in of a rack is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RackPluginPlace {
    /// `TrackId::MASTER` for a rack on Master.
    pub track: TrackId,
    /// None is the rack in the instrument place.
    pub rack_slot: Option<usize>,
    pub address: RackHostedAddress,
    pub device: DeviceId,
    pub plugin: PluginId,
}

#[derive(Clone)]
pub struct RackHostedPosition {
    /// `None` is Master.
    pub track: Option<usize>,
    pub rack_slot: Option<usize>,
    pub address: RackHostedAddress,
    pub bypassed: bool,
    pub state: Arc<[u8]>,
}

impl RackHostedPosition {
    pub fn active_automation_parameter(&self, lane: &Value, plugin: PluginId) -> Option<u32> {
        let RackHostedAddress { drum, chain, slot } = self.address;
        drum.is_none()
            .then(|| lane_parameter(lane, self.rack_slot, chain, slot, plugin))?
    }
}

/// Lanes write the missing index of an instrument as -1 or null.
fn lane_parameter(
    lane: &Value,
    rack_slot: Option<usize>,
    chain: usize,
    slot: Option<usize>,
    plugin: PluginId,
) -> Option<u32> {
    let is = |value: &Value, index: Option<usize>| match index {
        Some(index) => value.as_u64() == Some(index as u64),
        None => value.is_null() || value.as_i64() == Some(-1),
    };
    (lane["target"].as_i64() == Some(3)
        && is(&lane["deviceIndex"], rack_slot)
        && is(&lane["chain"], Some(chain))
        && is(&lane["slot"], slot)
        && lane["suppressRead"] != true
        && !crate::identity::items(&lane["points"]).is_empty())
    .then_some(())?;
    plugin.automation_parameter_number(lane["pluginParamId"].as_str()?)
}

#[derive(Clone)]
pub struct RackEffectPosition {
    /// `None` is Master.
    pub track: Option<usize>,
    pub rack_slot: usize,
    pub chain: usize,
    pub slot: usize,
    pub bypassed: bool,
    pub state: Arc<[u8]>,
}

impl RackEffectPosition {
    pub fn active_automation_parameter(&self, lane: &Value, plugin: PluginId) -> Option<u32> {
        lane_parameter(
            lane,
            Some(self.rack_slot),
            self.chain,
            Some(self.slot),
            plugin,
        )
    }
}

impl ProjectSession {
    fn rack_owner(&self, track: Option<usize>) -> Option<TrackId> {
        track.map_or(Some(TrackId::MASTER), |track| self.track_id(track))
    }

    /// Identical children can trade places without changing any serialized bytes.
    pub fn custom_rack_layout(&self, rack: DeviceId) -> u64 {
        self.current
            .ids
            .1
            .get(&rack)
            .map_or(0, |ids| ids.custom_layout)
    }

    pub fn rack_effect_id(&self, rack: DeviceId, chain: usize, slot: usize) -> Option<DeviceId> {
        let (position, _) =
            hosted_rack_identities(self.document().manifest(), &self.current.ids, rack)?;
        (position.kind() == DeviceKind::Audio).then_some(())?;
        self.rack_hosted_id(rack, RackHostedAddress::direct_effect(chain, slot))
    }

    pub fn rack_hosted_id(&self, rack: DeviceId, address: RackHostedAddress) -> Option<DeviceId> {
        let (_, identities) =
            hosted_rack_identities(self.document().manifest(), &self.current.ids, rack)?;
        Some(identities.children.get(&address)?.id)
    }

    /// Where a plug-in stands in its rack now, with its saved state.
    pub(super) fn rack_hosted_leaf(
        &self,
        rack: DeviceId,
        device: DeviceId,
    ) -> Option<(RackHostedAddress, Arc<[u8]>)> {
        let (_, identities) =
            hosted_rack_identities(self.document().manifest(), &self.current.ids, rack)?;
        identities
            .children
            .iter()
            .find(|(_, leaf)| leaf.id == device)
            .map(|(&address, leaf)| (address, leaf.state.clone()))
    }

    /// Activated children only. A class in the same binary is a different plug-in.
    pub fn activated_rack_plugins(&self) -> impl Iterator<Item = (DeviceId, PluginId)> {
        self.activated_rack_places()
            .map(|place| (place.device, place.plugin))
    }

    pub fn activated_rack_places(&self) -> impl Iterator<Item = RackPluginPlace> {
        self.current
            .ids
            .1
            .keys()
            .filter_map(|&rack| {
                hosted_rack_identities(self.document().manifest(), &self.current.ids, rack)
            })
            .filter_map(|(position, identities)| {
                let (track, slot) = match position {
                    Location::Master(index) => (TrackId::MASTER, Some(index)),
                    Location::Track(position) => (
                        self.track_id(position.track)?,
                        (position.kind == DeviceKind::Audio).then_some(position.index),
                    ),
                };
                Some((track, slot, identities))
            })
            .flat_map(|(track, rack_slot, identities)| {
                identities
                    .children
                    .iter()
                    .map(move |(address, leaf)| RackPluginPlace {
                        track,
                        rack_slot,
                        address: *address,
                        device: leaf.id,
                        plugin: leaf.plugin,
                    })
            })
    }

    pub fn hosted_rack_child(
        &self,
        track: TrackId,
        rack: DeviceId,
        device: DeviceId,
        plugin: PluginId,
    ) -> Option<RackHostedPosition> {
        let leaf = hosted_position(
            self.document().manifest(),
            &self.current.ids,
            rack,
            device,
            plugin,
        )?;
        (self.rack_owner(leaf.track) == Some(track)).then_some(leaf)
    }

    /// The rack of a track that holds an activated plug-in.
    pub fn rack_with_hosted(
        &self,
        track: TrackId,
        device: DeviceId,
        plugin: PluginId,
    ) -> Option<(DeviceId, RackHostedPosition)> {
        let mut racks = self.current.ids.1.keys();
        racks.find_map(|&rack| {
            let child = self.hosted_rack_child(track, rack, device, plugin)?;
            Some((rack, child))
        })
    }

    pub fn hosted_rack_effect(
        &self,
        track: TrackId,
        rack: DeviceId,
        effect: DeviceId,
        plugin: PluginId,
    ) -> Option<RackEffectPosition> {
        let leaf = effect_position(
            self.document().manifest(),
            &self.current.ids,
            rack,
            effect,
            plugin,
        )?;
        (self.rack_owner(leaf.track) == Some(track)).then_some(leaf)
    }
}

pub(crate) fn effect_position(
    manifest: &Value,
    ids: &SessionIdentities,
    rack: DeviceId,
    effect: DeviceId,
    plugin: PluginId,
) -> Option<RackEffectPosition> {
    let leaf = hosted_position(manifest, ids, rack, effect, plugin)?;
    if leaf.address.drum.is_some() {
        return None;
    }
    Some(RackEffectPosition {
        track: leaf.track,
        rack_slot: leaf.rack_slot?,
        chain: leaf.address.chain,
        slot: leaf.address.slot?,
        bypassed: leaf.bypassed,
        state: leaf.state,
    })
}

fn hosted_position(
    manifest: &Value,
    ids: &SessionIdentities,
    rack: DeviceId,
    device: DeviceId,
    plugin: PluginId,
) -> Option<RackHostedPosition> {
    let (position, identities) = hosted_rack_identities(manifest, ids, rack)?;
    let (&address, leaf) = identities
        .children
        .iter()
        .find(|(_, leaf)| leaf.id == device && leaf.plugin == plugin)?;
    let node = position.node(manifest);
    Some(RackHostedPosition {
        track: position.track().ok().map(|position| position.track),
        rack_slot: (position.kind() == DeviceKind::Audio).then_some(position.index()),
        address,
        bypassed: leaf.bypassed || node["bypassed"] == true,
        state: leaf.state.clone(),
    })
}

fn hosted_rack_identities<'a>(
    manifest: &Value,
    ids: &'a SessionIdentities,
    rack: DeviceId,
) -> Option<(Location, &'a Identities)> {
    let position = Location::resolve(ids, rack).ok()?;
    let node = position.node(manifest);
    let identities = ids.1.get(&rack)?;
    (is_rack(position.kind(), node) && node["state"].as_str() == identities.reference.as_deref())
        .then_some((position, identities))
}

fn is_rack(kind: DeviceKind, node: &Value) -> bool {
    match kind {
        DeviceKind::Audio => node["builtinKind"] == 5,
        DeviceKind::Instrument => matches!(node["kind"].as_i64(), Some(3 | 4)),
        DeviceKind::Midi => false,
    }
}

pub(crate) fn set_state(
    batch: &Candidate<'_>,
    rack: DeviceId,
    state: &mut RackState,
    device: DeviceId,
    plugin: PluginId,
    expected: &[u8],
    bytes: &[u8],
) -> Result<bool, SessionError> {
    let stale = || SessionError::InvalidEdit("rack plug-in state changed since it was captured");
    let identities = batch.ids.1.get(&rack).ok_or_else(stale)?;
    let position = Location::resolve(&batch.ids, rack)?;
    if position.node(&batch.manifest)["state"].as_str() != identities.reference.as_deref() {
        return Err(stale());
    }
    let (&address, _) = identities
        .children
        .iter()
        .find(|(_, leaf)| leaf.id == device && leaf.plugin == plugin)
        .ok_or_else(stale)?;
    let child = address
        .child_mut(state)
        .filter(|child| child.kind == -1 && child.plugin_id == plugin.to_string())
        .ok_or_else(stale)?;
    if child.payload.bytes() != Some(expected) {
        return Err(stale());
    }
    crate::hosted::validate_state(plugin, bytes)?;
    if bytes == expected {
        return Ok(false);
    }
    child.payload = Payload::Bytes(bytes.to_vec());
    Ok(true)
}

pub(crate) fn update(
    batch: &mut Candidate<'_>,
    rack: DeviceId,
    position: Location,
    previous: Option<&str>,
    root: &RackState,
    change: Option<(Option<usize>, &RackEdit)>,
) {
    let added = match change {
        Some((
            _,
            RackEdit::ActivateHostedEffect {
                chain,
                slot,
                plugin_id,
            },
        )) => Some((RackHostedAddress::direct_effect(*chain, *slot), *plugin_id)),
        Some((
            drum,
            RackEdit::ActivateHostedChild {
                chain,
                slot,
                plugin_id,
            },
        )) => Some((
            RackHostedAddress {
                drum,
                chain: *chain,
                slot: *slot,
            },
            *plugin_id,
        )),
        _ => None,
    };
    // Removing the last effect and inserting an identical one can happen in
    // a single edit. The final state alone cannot tell those instances apart.
    let changed_layout = match change {
        Some((
            _,
            RackEdit::RemoveChain { .. }
            | RackEdit::SetChainInstrument { .. }
            | RackEdit::RemoveChild {
                kind: DeviceKind::Audio,
                ..
            },
        )) => true,
        None
        | Some((
            _,
            RackEdit::MoveChain { .. }
            | RackEdit::DuplicateChain { .. }
            | RackEdit::MoveChild {
                kind: DeviceKind::Audio,
                ..
            }
            | RackEdit::MoveChildToChain {
                kind: DeviceKind::Audio,
                ..
            }
            | RackEdit::DuplicateChild {
                kind: DeviceKind::Audio,
                ..
            },
        )) => root.chains.iter().any(|chain| {
            let custom =
                |chain: &ndms_racks::Chain| chain.effects.iter().any(|child| child.kind == 28);
            custom(chain)
                || chain
                    .instrument
                    .payload
                    .rack()
                    .is_some_and(|rack| rack.chains.iter().any(custom))
        }),
        _ => false,
    };
    if !changed_layout && added.is_none() && !batch.ids.1.contains_key(&rack) {
        return;
    }
    let reference = position.node(&batch.manifest)["state"]
        .as_str()
        .map(str::to_owned);
    let identities = batch.ids.1.entry(rack).or_default();
    if identities.reference.as_deref() != previous {
        identities.children.clear();
    }
    if changed_layout {
        identities.custom_layout = crate::identity::next_id();
    }
    identities.reference = reference;
    let children = std::mem::take(&mut identities.children);
    for (address, mut leaf) in children {
        let address = match change {
            Some((drum, edit)) => match map_position(address, drum, edit, root) {
                Some(address) => address,
                None => continue,
            },
            None => address,
        };
        if let Some(child) = address.child(root)
            && child.kind == -1
            && child.plugin_id == leaf.plugin.to_string()
            && let Some(bytes) = child.payload.bytes()
        {
            leaf.bypassed = child.bypassed
                || address
                    .drum
                    .and_then(|drum| drum_child(root, drum))
                    .is_some_and(|child| child.bypassed);
            if bytes != leaf.state.as_ref() {
                leaf.state = Arc::from(bytes);
            }
            identities.children.insert(address, leaf);
        }
    }
    if let Some((address, plugin)) = added {
        let child = address.child(root).expect("validated hosted child");
        identities
            .children
            .entry(address)
            .or_insert_with(|| ChildIdentity {
                id: DeviceId::new(),
                plugin,
                bypassed: child.bypassed
                    || address
                        .drum
                        .and_then(|drum| drum_child(root, drum))
                        .is_some_and(|child| child.bypassed),
                state: Arc::from(child.payload.bytes().expect("validated hosted child")),
            });
    }
}

fn map_chain(chain: usize, edit: &RackEdit) -> Option<usize> {
    Some(match *edit {
        RackEdit::MoveChain { chain: from, index } => moved(chain, from, index),
        RackEdit::DuplicateChain { index, .. } => chain + usize::from(chain >= index),
        RackEdit::RemoveChain { chain: removed } => {
            if chain == removed {
                return None;
            }
            chain - usize::from(chain > removed)
        }
        RackEdit::SetChainInstrument { chain: changed, .. } if chain == changed => return None,
        _ => chain,
    })
}

fn map_position(
    mut address: RackHostedAddress,
    drum: Option<usize>,
    edit: &RackEdit,
    root: &RackState,
) -> Option<RackHostedAddress> {
    if address.drum != drum {
        if drum.is_none() {
            address.drum = Some(map_chain(address.drum?, edit)?);
        }
        return Some(address);
    }
    let old_chain = address.chain;
    // Replacing an instrument retires that identity and its nested rack, not sibling effects.
    if address.slot.is_none() || !matches!(edit, RackEdit::SetChainInstrument { .. }) {
        address.chain = map_chain(old_chain, edit)?;
    }
    let Some(slot) = address.slot else {
        return Some(address);
    };
    address.slot = Some(match *edit {
        RackEdit::MoveChild {
            chain,
            kind: DeviceKind::Audio,
            slot: from,
            index,
        } if old_chain == chain => moved(slot, from, index),
        RackEdit::DuplicateChild {
            chain,
            kind: DeviceKind::Audio,
            index,
            ..
        } if old_chain == chain => slot + usize::from(slot >= index),
        RackEdit::RemoveChild {
            chain,
            kind: DeviceKind::Audio,
            slot: removed,
        } if old_chain == chain => {
            if slot == removed {
                return None;
            }
            slot - usize::from(slot > removed)
        }
        RackEdit::MoveChildToChain {
            chain,
            kind: DeviceKind::Audio,
            slot: from,
            destination,
        } if old_chain == chain => {
            if slot == from {
                address.chain = destination;
                let rack = match drum {
                    Some(drum) => drum_child(root, drum)?.payload.rack()?,
                    None => root,
                };
                rack.chains[destination].effects.len() - 1
            } else {
                slot - usize::from(slot > from)
            }
        }
        _ => slot,
    });
    Some(address)
}

fn moved(position: usize, from: usize, to: usize) -> usize {
    if position == from {
        to
    } else if from < position && position <= to {
        position - 1
    } else if to <= position && position < from {
        position + 1
    } else {
        position
    }
}

pub(crate) fn prune(batch: &mut Candidate<'_>) {
    let removed = batch
        .ids
        .1
        .iter()
        .filter_map(|(id, identities)| {
            let current = Location::resolve(&batch.ids, *id).is_ok_and(|position| {
                let node = position.node(&batch.manifest);
                is_rack(position.kind(), node)
                    && node["state"].as_str() == identities.reference.as_deref()
            });
            (!current).then_some(*id)
        })
        .collect::<Vec<_>>();
    for id in removed {
        batch.ids.1.remove(&id);
    }
}
