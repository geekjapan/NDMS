// SPDX-License-Identifier: AGPL-3.0-only

use std::{collections::BTreeMap, sync::Arc};

use ndms_plugins::PluginId;
use ndms_racks::{Payload, RackState};
use serde_json::Value;

use crate::{
    DeviceId, DeviceKind, ProjectSession, RackEdit, SessionError, TrackId, device,
    edit::Candidate,
    identity::{DevicePosition, Identities as SessionIdentities},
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
    reference: Option<String>,
    children: BTreeMap<(usize, usize), ChildIdentity>,
}

#[derive(Clone)]
pub struct RackEffectPosition {
    pub track: usize,
    pub rack_slot: usize,
    pub chain: usize,
    pub slot: usize,
    pub bypassed: bool,
    pub state: Arc<[u8]>,
}

impl RackEffectPosition {
    pub fn active_automation_parameter(&self, lane: &Value, plugin: PluginId) -> Option<u32> {
        (lane["target"].as_i64() == Some(3)
            && lane["deviceIndex"].as_u64() == Some(self.rack_slot as u64)
            && lane["chain"].as_u64() == Some(self.chain as u64)
            && lane["slot"].as_u64() == Some(self.slot as u64)
            && lane["suppressRead"] != true
            && !crate::identity::items(&lane["points"]).is_empty())
        .then_some(())?;
        plugin.automation_parameter_number(lane["pluginParamId"].as_str()?)
    }
}

impl ProjectSession {
    pub fn rack_effect_id(&self, rack: DeviceId, chain: usize, slot: usize) -> Option<DeviceId> {
        let (_, identities) =
            hosted_rack_identities(self.document().manifest(), &self.current.ids, rack)?;
        Some(identities.children.get(&(chain, slot))?.id)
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
        (self.track_id(leaf.track) == Some(track)).then_some(leaf)
    }
}

pub(crate) fn effect_position(
    manifest: &Value,
    ids: &SessionIdentities,
    rack: DeviceId,
    effect: DeviceId,
    plugin: PluginId,
) -> Option<RackEffectPosition> {
    let (position, identities) = hosted_rack_identities(manifest, ids, rack)?;
    let ((chain, slot), leaf) = identities
        .children
        .iter()
        .find(|(_, leaf)| leaf.id == effect && leaf.plugin == plugin)?;
    let node = device::node(manifest, position);
    Some(RackEffectPosition {
        track: position.track,
        rack_slot: position.index,
        chain: *chain,
        slot: *slot,
        bypassed: leaf.bypassed || node["bypassed"] == true,
        state: leaf.state.clone(),
    })
}

fn hosted_rack_identities<'a>(
    manifest: &Value,
    ids: &'a SessionIdentities,
    rack: DeviceId,
) -> Option<(DevicePosition, &'a Identities)> {
    let position = ids.device_position(rack)?;
    let node = device::node(manifest, position);
    let identities = ids.1.get(&rack)?;
    (position.kind == DeviceKind::Audio
        && node["builtinKind"] == 5
        && node["state"].as_str() == identities.reference.as_deref())
    .then_some((position, identities))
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
    let position = device::position(batch, rack)?;
    if device::get(batch, position)["state"].as_str() != identities.reference.as_deref() {
        return Err(stale());
    }
    let ((chain, slot), _) = identities
        .children
        .iter()
        .find(|(_, leaf)| leaf.id == device && leaf.plugin == plugin)
        .ok_or_else(stale)?;
    let child = state
        .chains
        .get_mut(*chain)
        .and_then(|chain| chain.effects.get_mut(*slot))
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
    position: DevicePosition,
    previous: Option<&str>,
    root: &RackState,
    edit: &RackEdit,
) {
    let adding = matches!(edit, RackEdit::ActivateHostedEffect { .. });
    if !adding && !batch.ids.1.contains_key(&rack) {
        return;
    }
    let reference = device::get(batch, position)["state"]
        .as_str()
        .map(str::to_owned);
    let identities = batch.ids.1.entry(rack).or_default();
    if identities.reference.as_deref() != previous {
        identities.children.clear();
    }
    identities.reference = reference;
    let children = std::mem::take(&mut identities.children);
    for ((chain, slot), mut leaf) in children {
        let Some((chain, slot)) = map_position(chain, slot, edit, root) else {
            continue;
        };
        if let Some(child) = root
            .chains
            .get(chain)
            .and_then(|chain| chain.effects.get(slot))
            && child.kind == -1
            && child.plugin_id == leaf.plugin.to_string()
            && let Some(bytes) = child.payload.bytes()
        {
            leaf.bypassed = child.bypassed;
            if bytes != leaf.state.as_ref() {
                leaf.state = Arc::from(bytes);
            }
            identities.children.insert((chain, slot), leaf);
        }
    }
    if let RackEdit::ActivateHostedEffect {
        chain,
        slot,
        plugin_id,
    } = *edit
    {
        let child = &root.chains[chain].effects[slot];
        identities
            .children
            .entry((chain, slot))
            .or_insert_with(|| ChildIdentity {
                id: DeviceId::new(),
                plugin: plugin_id,
                bypassed: child.bypassed,
                state: Arc::from(child.payload.bytes().expect("validated hosted child")),
            });
    }
}

fn map_position(
    chain: usize,
    slot: usize,
    edit: &RackEdit,
    state: &RackState,
) -> Option<(usize, usize)> {
    Some(match *edit {
        RackEdit::MoveChain { chain: from, index } => (moved(chain, from, index), slot),
        RackEdit::DuplicateChain { index, .. } => (chain + usize::from(chain >= index), slot),
        RackEdit::RemoveChain { chain: removed } => {
            if chain == removed {
                return None;
            }
            (chain - usize::from(chain > removed), slot)
        }
        RackEdit::MoveChild {
            chain: at,
            kind: DeviceKind::Audio,
            slot: from,
            index,
        } if chain == at => (chain, moved(slot, from, index)),
        RackEdit::DuplicateChild {
            chain: at,
            kind: DeviceKind::Audio,
            index,
            ..
        } if chain == at => (chain, slot + usize::from(slot >= index)),
        RackEdit::RemoveChild {
            chain: at,
            kind: DeviceKind::Audio,
            slot: removed,
        } if chain == at => {
            if slot == removed {
                return None;
            }
            (chain, slot - usize::from(slot > removed))
        }
        RackEdit::MoveChildToChain {
            chain: at,
            kind: DeviceKind::Audio,
            slot: from,
            destination,
        } if chain == at => {
            if slot == from {
                (destination, state.chains[destination].effects.len() - 1)
            } else {
                (chain, slot - usize::from(slot > from))
            }
        }
        _ => (chain, slot),
    })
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
            let current = batch.ids.device_position(*id).is_some_and(|position| {
                let node = device::get(batch, position);
                position.kind == DeviceKind::Audio
                    && node["builtinKind"] == 5
                    && node["state"].as_str() == identities.reference.as_deref()
            });
            (!current).then_some(*id)
        })
        .collect::<Vec<_>>();
    for id in removed {
        batch.ids.1.remove(&id);
    }
}
