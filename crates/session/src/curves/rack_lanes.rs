// SPDX-License-Identifier: AGPL-3.0-only
// Saved lanes of devices in racks, addressed by their index as in
// AutomationTools.cs:60-62 and EngineAutomationWrite.cpp:708-743 at Nota ea4778c2.

use std::collections::BTreeMap;

use ndms_racks::{
    Child, RackReadBudget, RackState,
    grouping::{
        Family, MIDI_BASE,
        paths::{Address, automation_address},
    },
};
use serde_json::Value;

use super::{automation_owner, rack_midi, write_points};
use crate::{
    AutomationBreakpoint, AutomationLaneKey, DeviceKind, ProjectSession, SessionError, TrackId,
    device::{self, Location},
    edit::Candidate,
    identity::{DevicePosition, items},
    rack_edit,
};

const UNAVAILABLE: SessionError =
    SessionError::InvalidEdit("the rack device of this automation lane is unavailable");

/// The target, host, parameter, chain and slot of a saved device lane. A lane outside a rack has
/// chain -1.
pub fn saved_lane_address(lane: &Value) -> Option<[i64; 5]> {
    automation_address(lane)?;
    Some([
        lane["target"].as_i64()?,
        lane["deviceIndex"].as_i64().unwrap_or(-1),
        lane["paramIndex"].as_i64().unwrap_or(-1),
        lane["chain"].as_i64().unwrap_or(-1),
        lane["slot"].as_i64().unwrap_or(0),
    ])
}

/// The rack that holds the lane's device. A Drum Rack in a chain has no lanes of its own:
/// ParamResolve.h:22-33.
fn host(track: Option<usize>, owner: &Value, address: Address) -> Option<Location> {
    let kind = match address.family {
        Family::Effect => DeviceKind::Audio,
        Family::Midi => DeviceKind::Midi,
        Family::Instrument => DeviceKind::Instrument,
    };
    let index = address.index;
    match track {
        None => {
            (kind == DeviceKind::Audio && index < items(&owner["devices"]).len())
                .then_some(Location::Master(index))
        }
        Some(track) => {
            let exists = match kind {
                DeviceKind::Audio => index < items(&owner["devices"]).len(),
                DeviceKind::Midi => index < items(&owner["midiEffects"]).len(),
                DeviceKind::Instrument => index == 0 && owner["instrument"].is_object(),
            };
            exists.then_some(Location::Track(DevicePosition { track, kind, index }))
        }
    }
}

fn builtin(child: &Child) -> Result<&Child, SessionError> {
    child
        .plugin_id
        .is_empty()
        .then_some(child)
        .ok_or(SessionError::InvalidEdit(
            "the owner cannot share automation of a plug-in in a rack",
        ))
}

/// The values that a lane of a built-in device in `rack` holds.
fn range(rack: &RackState, address: Address, lane: &Value) -> Result<(f64, f64), SessionError> {
    let index = address
        .chain
        .and_then(|chain| usize::try_from(chain).ok())
        .ok_or(UNAVAILABLE)?;
    let chain = rack.chains.get(index).ok_or(UNAVAILABLE)?;
    let param = || {
        lane["paramIndex"]
            .as_u64()
            .and_then(|param| usize::try_from(param).ok())
            .ok_or(UNAVAILABLE)
    };
    match (lane["target"].as_i64(), address.slot) {
        (Some(2), slot @ 0..) => {
            let child = builtin(chain.effects.get(slot as usize).ok_or(UNAVAILABLE)?)?;
            let param = param()?;
            if child.kind == 28 {
                return (param < ndms_custom::MAX_PARAMETERS)
                    .then_some((0., 1.))
                    .ok_or(UNAVAILABLE);
            }
            let range = device::parameter_range_for_code(DeviceKind::Audio, child.kind, param)?;
            if ndms_effects::builtin_parameters(child.kind as u32)
                .and_then(|parameters| parameters.get(param))
                .is_some_and(|parameter| parameter.flags & ndms_effects::ParameterInfo::CONFIG != 0)
            {
                return Err(SessionError::InvalidEdit(
                    "device configuration cannot be automated",
                ));
            }
            Ok(range)
        }
        (Some(3), slot @ 0..) => {
            builtin(chain.effects.get(slot as usize).ok_or(UNAVAILABLE)?)?;
            Err(UNAVAILABLE)
        }
        (Some(3), -1) => {
            let child = builtin(&chain.instrument)?;
            let AutomationLaneKey(_, _, param) = lane["pluginParamId"]
                .as_str()
                .and_then(|id| AutomationLaneKey::instrument_key(child.kind, id))
                .ok_or(UNAVAILABLE)?;
            device::automation_range(DeviceKind::Instrument, child.kind, param as usize)
        }
        (Some(4), slot @ ..=MIDI_BASE) => {
            rack_midi::control(rack, index, (MIDI_BASE - slot) as usize, param()?)
                .map(|(range, _)| range)
                .ok_or(UNAVAILABLE)
        }
        _ => Err(UNAVAILABLE),
    }
}

pub(crate) fn replace_points(
    edit: &mut Candidate<'_>,
    track: Option<TrackId>,
    index: usize,
    expected: Option<[i64; 5]>,
    points: &[AutomationBreakpoint],
) -> Result<(), SessionError> {
    let track = track.map(|track| edit.track_index(track)).transpose()?;
    let owner = automation_owner(&edit.manifest, track);
    let lane = items(&owner["automation"])
        .get(index)
        .ok_or(SessionError::InvalidEdit(
            "automation lane no longer exists",
        ))?;
    if expected.is_some() && saved_lane_address(lane) != expected {
        return Err(SessionError::InvalidEdit(
            "automation lane identity changed",
        ));
    }
    if lane["suppressRead"] == true {
        return Err(SessionError::InvalidEdit("automation lane is suppressed"));
    }
    let address = automation_address(lane)
        .filter(|address| address.chain.is_some())
        .ok_or(UNAVAILABLE)?;
    let host = host(track, owner, address).ok_or(UNAVAILABLE)?;
    let rack = rack_edit::read_at(&edit.document, host.node(&edit.manifest), host)?;
    let range = range(&rack, address, lane)?;
    write_points(edit, (track, index), false, 0., range, points)
}

impl ProjectSession {
    /// The value range of each saved lane, by index, whose points
    /// [`crate::Command::ReplaceLanePoints`] can replace.
    pub fn rack_lane_ranges(
        &self,
        track: Option<TrackId>,
        budget: &mut RackReadBudget,
    ) -> BTreeMap<usize, (f64, f64)> {
        let track = match track {
            Some(track) => match self.track_index(track) {
                Some(index) => Some(index),
                None => return BTreeMap::new(),
            },
            None => None,
        };
        let manifest = self.document().manifest();
        let owner = automation_owner(manifest, track);
        let mut racks = BTreeMap::new();
        let mut ranges = BTreeMap::new();
        for (index, lane) in items(&owner["automation"]).iter().enumerate() {
            if lane["chain"].is_null() || lane["suppressRead"] == true {
                continue;
            }
            let Some((address, host)) = automation_address(lane)
                .filter(|address| address.chain.is_some())
                .and_then(|address| Some((address, host(track, owner, address)?)))
            else {
                continue;
            };
            let rack = racks
                .entry((address.family.host(address.index), address.index))
                .or_insert_with(|| {
                    rack_edit::read_bounded(self.document(), host.node(manifest), host, budget).ok()
                });
            if let Some(range) = rack
                .as_ref()
                .and_then(|rack| range(rack, address, lane).ok())
            {
                ranges.insert(index, range);
            }
        }
        ranges
    }
}
