// SPDX-License-Identifier: AGPL-3.0-only
// Automation tool conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::BTreeMap;

use ndms_session::{
    AutomationBreakpoint, AutomationLaneKey, BuiltinAutomationEdit, Command, DeviceKind,
    ProjectSession, RackReadBudget, TrackId, automation_targets_instrument_slot,
    rack_layout::{RackAddress, automation_address, set_automation_address},
    saved_lane_address,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_LANES: usize = 512;
const MAX_POINTS: usize = 4096;

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct AutomationView {
    owners: BTreeMap<u32, Option<Owner>>,
    /// Envelopes stay in place when their clip moves.
    locked: bool,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Owner {
    lanes: Vec<Lane>,
    overridden: Vec<AutomationLaneKey>,
}

#[derive(Deserialize, Serialize)]
struct Lane {
    key: Option<AutomationLaneKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hidden: Option<[i64; 5]>,
    /// The device behind a hidden address, when the lane takes points by its index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rack: Option<RackLane>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removed_with_instrument: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hosted_parameter: Option<HostedParameter>,
    concealed: bool,
    count: usize,
    points: Option<Vec<AutomationBreakpoint>>,
}

#[derive(Deserialize, Serialize)]
struct RackLane {
    range: (f64, f64),
    overridden: bool,
}

/// What the commit has to find at the lane's index.
pub(crate) enum StagedLane {
    Builtin(AutomationLaneKey),
    Rack([i64; 5]),
}

#[derive(Deserialize, Serialize)]
struct HostedParameter {
    id: u32,
    suppressed: bool,
}

impl AutomationView {
    pub(crate) fn owner(&self, id: u32) -> Result<&Owner, &'static str> {
        self.owners.get(&id).ok_or("unknown trackId")?.as_ref()
            .ok_or("automation lanes are unavailable after structural edits or exceed the snapshot limit")
    }

    pub(crate) fn stage_hosted(
        &mut self,
        track: u32,
        slot: Option<usize>,
        parameter: u32,
    ) -> Result<(usize, bool), &'static str> {
        let key = AutomationLaneKey(3, slot.map_or(-1, |slot| slot as i64), -1);
        let owner = self.owner(track)?;
        let mut matching = owner.lanes.iter().enumerate().filter(|(_, lane)| {
            matches!(lane.key, Some(AutomationLaneKey(3, device, _)) if device == key.1)
                && lane
                    .hosted_parameter
                    .as_ref()
                    .is_some_and(|known| known.id == parameter)
        });
        if let Some((index, lane)) = matching.next() {
            if lane
                .hosted_parameter
                .as_ref()
                .is_some_and(|known| known.suppressed)
            {
                return Err("automation lane is suppressed");
            }
            if matching.next().is_some() {
                return Err("hosted automation lane is ambiguous");
            }
            return Ok((index, false));
        }
        if self
            .owners
            .values()
            .filter_map(Option::as_ref)
            .map(|owner| owner.lanes.len())
            .sum::<usize>()
            >= MAX_LANES
        {
            return Err("automation lane snapshot limit reached");
        }
        let owner = self.owners.get_mut(&track).unwrap().as_mut().unwrap();
        let index = owner.lanes.len();
        owner.lanes.push(Lane {
            key: Some(key),
            hidden: None,
            rack: None,
            removed_with_instrument: slot.is_none(),
            hosted_parameter: Some(HostedParameter {
                id: parameter,
                suppressed: false,
            }),
            concealed: true,
            count: 0,
            points: None,
        });
        Ok((index, true))
    }

    pub(crate) fn add_track(&mut self, id: u32) {
        self.owners.insert(id, Some(Owner::default()));
    }

    pub(crate) fn invalidate(&mut self, id: u32) {
        self.owners.insert(id, None);
    }

    pub(crate) fn remove_instrument_lanes(&mut self, track: u32) {
        let Some(Some(owner)) = self.owners.get_mut(&track) else {
            return;
        };
        owner.overridden.retain(|key| {
            !owner
                .lanes
                .iter()
                .any(|lane| lane.removed_with_instrument && lane.key == Some(*key))
        });
        owner.lanes.retain(|lane| !lane.removed_with_instrument);
    }

    pub(crate) fn after_rack_edit(&mut self, track: u32, edit: &ndms_session::RackEdit) {
        use ndms_session::RackEdit::*;
        // Removing hidden lanes can change even the index of a top-level volume lane.
        if matches!(
            edit,
            DuplicateChain { .. }
                | RemoveChain { .. }
                | SetChainInstrument { .. }
                | MoveChild { .. }
                | RemoveChild { .. }
        ) {
            self.invalidate(track);
        }
    }

    /// `ranges` are the ones of the lanes before the grouping, by index. A lane keeps its
    /// range when its device enters a rack.
    pub(crate) fn remap_rack_grouping(
        &mut self,
        id: u32,
        ranges: &[Option<(f64, f64)>],
        map: impl Fn(RackAddress) -> Option<RackAddress>,
    ) {
        let Some(Some(owner)) = self.owners.get_mut(&id) else {
            return;
        };
        let remap = |node: &mut Value| {
            automation_address(node).is_none_or(|address| {
                let Some(mapped) = map(address) else {
                    return false;
                };
                if mapped != address {
                    set_automation_address(node, mapped);
                }
                true
            })
        };
        let mut ranges = ranges.iter().copied();
        owner.lanes.retain_mut(|lane| {
            let range = ranges.next().flatten();
            let mut node = if let Some([target, device, parameter, chain, slot]) = lane.hidden {
                serde_json::json!({"target":target, "deviceIndex":device, "paramIndex":parameter, "chain":chain, "slot":slot})
            } else if let Some(AutomationLaneKey(target, device, parameter)) = lane.key {
                serde_json::json!({"target":target, "deviceIndex":device, "paramIndex":parameter})
            } else {
                return true;
            };
            let address = automation_address(&node);
            if !remap(&mut node) {
                return false;
            }
            if automation_address(&node) != address {
                lane.removed_with_instrument = automation_targets_instrument_slot(&node);
            }
            lane.key = AutomationLaneKey::from_lane(&node);
            let grouped = lane.hidden.is_none();
            lane.hidden = hidden_address(&node, lane.key);
            if grouped || lane.hidden.is_none() {
                lane.rack = range.filter(|_| lane.hidden.is_some()).map(|range| RackLane {
                    range,
                    overridden: false,
                });
            }
            true
        });
        owner.overridden.retain_mut(|key| {
            let AutomationLaneKey(target, device, parameter) = *key;
            let mut node =
                serde_json::json!({"target":target, "deviceIndex":device, "paramIndex":parameter});
            if let Some(mapped) = remap(&mut node)
                .then(|| AutomationLaneKey::from_lane(&node))
                .flatten()
            {
                *key = mapped;
                true
            } else {
                false
            }
        });
    }

    pub(crate) fn transfer(
        &mut self,
        kind: DeviceKind,
        (source, from): (u32, usize),
        (target, to): (u32, usize),
        copy: bool,
    ) -> Result<(), &'static str> {
        let family = match kind {
            DeviceKind::Audio => ndms_session::rack_layout::GroupFamily::Effect,
            DeviceKind::Midi => ndms_session::rack_layout::GroupFamily::Midi,
            DeviceKind::Instrument => return Err("effect transfer requires an effect chain"),
        };
        let flat = |AutomationLaneKey(target, index, _)| {
            let index = usize::try_from(index).ok()?;
            matches!(
                (kind, target),
                (DeviceKind::Audio, 2 | 3) | (DeviceKind::Midi, 4)
            )
            .then_some(index)
        };
        let guard = |owner: &Owner, first| {
            for lane in &owner.lanes {
                let affected = if let Some([target, index, param, chain, slot]) = lane.hidden {
                    automation_address(&serde_json::json!({
                        "target": target, "deviceIndex": index, "paramIndex": param,
                        "chain": chain, "slot": slot,
                    }))
                    .is_some_and(|address| address.family == family && address.index >= first)
                } else {
                    lane.key.and_then(flat).is_some_and(|index| index >= first)
                };
                if affected && (lane.hidden.is_some() || lane.concealed || lane.points.is_none()) {
                    return Err("device transfer would affect hidden automation");
                }
            }
            Ok(())
        };
        guard(self.owner(target)?, to)?;
        let mut lanes = Vec::new();
        let mut overrides = Vec::new();
        if !copy {
            guard(self.owner(source)?, from)?;
            let owner = self
                .owners
                .get_mut(&source)
                .and_then(Option::as_mut)
                .unwrap();
            let mut extract = |key: &mut AutomationLaneKey| {
                let Some(index) = flat(*key) else {
                    return false;
                };
                if index == from {
                    key.1 = to as i64;
                    true
                } else {
                    key.1 -= i64::from(index > from);
                    false
                }
            };
            lanes.extend(
                owner
                    .lanes
                    .extract_if(.., |lane| lane.key.as_mut().is_some_and(&mut extract)),
            );
            overrides.extend(owner.overridden.extract_if(.., extract));
        }
        let owner = self
            .owners
            .get_mut(&target)
            .and_then(Option::as_mut)
            .unwrap();
        for key in owner
            .lanes
            .iter_mut()
            .filter_map(|lane| lane.key.as_mut())
            .chain(&mut owner.overridden)
        {
            if flat(*key).is_some_and(|index| index >= to) {
                key.1 += 1;
            }
        }
        owner.lanes.extend(lanes);
        owner.overridden.extend(overrides);
        Ok(())
    }

    pub(crate) fn transfer_instrument(
        &mut self,
        source: u32,
        target: u32,
        copy: bool,
        old_kind: i32,
        new_kind: i32,
    ) -> Result<(), &'static str> {
        let direct =
            |key: AutomationLaneKey| matches!(key, AutomationLaneKey(2 | 3, index, _) if index < 0);
        let on_instrument = |lane: &Lane| {
            lane.hidden
                .is_some_and(|[_, host, _, _, _]| matches!(host, -1 | ..=-100_000))
        };
        let nested = |lane: &Lane| {
            on_instrument(lane) && lane.hidden.is_some_and(|[_, _, _, chain, _]| chain >= 0)
        };
        let unclear = |lane: &Lane| on_instrument(lane) && !nested(lane);
        if self.owner(target)?.lanes.iter().any(unclear) {
            return Err("instrument replacement would affect hidden automation");
        }
        self.owner(source)?;
        let destination = self.owners.get_mut(&target).unwrap().as_mut().unwrap();
        // The replaced rack takes the lanes of its children along.
        destination.lanes.retain(|lane| !nested(lane));
        destination.overridden.retain(|&key| !direct(key));
        if old_kind != new_kind {
            for lane in &mut destination.lanes {
                if lane.removed_with_instrument
                    && let Some(id) = lane
                        .key
                        .and_then(|key| key.instrument_parameter_id(old_kind))
                {
                    lane.key = AutomationLaneKey::instrument_key(new_kind, id);
                    lane.concealed |= lane.key.is_none();
                }
            }
        }
        if copy {
            return Ok(());
        }

        let destination = self.owner(target)?;
        let original = self.owner(source)?;
        let mut seen = std::collections::BTreeSet::new();
        for lane in &original.lanes {
            if unclear(lane) {
                return Err("instrument transfer would affect hidden automation");
            }
            let Some(key) = lane.key.filter(|&key| direct(key)) else {
                continue;
            };
            let mut matching = destination.lanes.iter().filter(|row| {
                row.removed_with_instrument == lane.removed_with_instrument && row.key == Some(key)
            });
            if lane.concealed
                || lane.points.is_none()
                || !seen.insert((key.0, key.1, key.2))
                || matching
                    .next()
                    .is_some_and(|lane| lane.concealed || lane.points.is_none())
                || matching.next().is_some()
            {
                return Err("instrument transfer would affect hidden or ambiguous automation");
            }
        }
        let original = self.owners.remove(&source).flatten().unwrap();
        let destination = self.owners.get_mut(&target).unwrap().as_mut().unwrap();
        let mut moved = std::collections::BTreeSet::new();
        for lane in original.lanes.into_iter().filter(|lane| {
            nested(lane) || lane.removed_with_instrument && lane.key.is_some_and(direct)
        }) {
            let Some(AutomationLaneKey(_, _, index)) = lane.key else {
                destination.lanes.push(lane);
                continue;
            };
            moved.insert(index);
            if let Some(existing) = destination
                .lanes
                .iter_mut()
                .find(|row| row.removed_with_instrument && row.key == lane.key)
            {
                *existing = lane;
            } else {
                destination.lanes.push(lane);
            }
        }
        destination.overridden.extend(
            original
                .overridden
                .into_iter()
                .filter(|&key| direct(key) && moved.contains(&key.2)),
        );
        Ok(())
    }

    pub(crate) fn invalidate_tracks(&mut self) {
        for (&id, owner) in &mut self.owners {
            if id != 0 {
                *owner = None;
            }
        }
    }

    pub(crate) fn capture<'a>(
        session: &ProjectSession,
        owners: impl IntoIterator<Item = (u32, Option<TrackId>, &'a Value)>,
    ) -> Self {
        let mut lane_budget = MAX_LANES;
        let mut point_budget = MAX_POINTS;
        let mut hidden_points = Vec::new();
        let mut rack_budget = RackReadBudget::default();
        let mut owners: BTreeMap<_, _> = owners
            .into_iter()
            .map(|(id, track, node)| {
                if !node["automation"].is_null() && !node["automation"].is_array() {
                    return (id, None);
                }
                let lanes = node["automation"].as_array().map_or(&[][..], Vec::as_slice);
                let Some(remaining) = lane_budget.checked_sub(lanes.len()) else {
                    return (id, None);
                };
                lane_budget = remaining;
                let overridden: Vec<_> = if lanes.is_empty() {
                    Vec::new()
                } else {
                    session
                        .overridden_automation(track)
                        .take(lanes.len())
                        .collect()
                };
                let mut ranges = session.rack_lane_ranges(track, &mut rack_budget);
                let mut owner = Owner::default();
                for (index, lane) in lanes.iter().enumerate() {
                    let hosted_parameter = (|| {
                        if lane["target"].as_i64() != Some(3)
                            || !lane["chain"].is_null()
                            || !(lane["slot"].is_null() || lane["slot"].as_i64() == Some(-1))
                        {
                            return None;
                        }
                        let slot = lane["deviceIndex"].as_i64().unwrap_or(-1);
                        let device = match slot {
                            -1 => &node["instrument"],
                            _ => node["devices"].get(usize::try_from(slot).ok()?)?,
                        };
                        let plugin = device.get("pluginId")?;
                        let id = serde_json::from_value::<ndms_session::PluginId>(plugin.clone())
                            .ok()?
                            .automation_parameter_number(lane["pluginParamId"].as_str()?)?;
                        Some((
                            AutomationLaneKey(3, slot, -1),
                            HostedParameter {
                                id,
                                suppressed: lane["suppressRead"] == true,
                            },
                        ))
                    })();
                    let key = hosted_parameter
                        .as_ref()
                        .map(|(key, _)| *key)
                        .or_else(|| AutomationLaneKey::builtin(node, lane));
                    let hidden = hidden_address(lane, key);
                    let rack = ranges
                        .remove(&index)
                        .filter(|_| hidden.is_some())
                        .map(|range| RackLane {
                            range,
                            overridden: overridden.contains(&index),
                        });
                    let concealed = !AutomationLaneKey::editable(node, lane)
                        || key.is_some_and(|key| key.owner_range(node, id == 0).is_err());
                    let count = lane["points"].as_array().map_or(0, Vec::len);
                    let points = if key.is_some() && !concealed {
                        capture_points(&lane["points"], &mut point_budget)
                    } else {
                        if hidden.is_some() && (!concealed || rack.is_some()) {
                            hidden_points.push((id, index, &lane["points"]));
                        }
                        None
                    };
                    if let Some(key) = key.filter(|_| overridden.contains(&index)) {
                        owner.overridden.push(key);
                    }
                    owner.lanes.push(Lane {
                        key,
                        hidden,
                        rack,
                        hosted_parameter: hosted_parameter.map(|(_, parameter)| parameter),
                        removed_with_instrument: automation_targets_instrument_slot(lane),
                        concealed,
                        count,
                        points,
                    });
                }
                (id, Some(owner))
            })
            .collect();
        // A hidden lane may become visible after ungrouping. Spend the remaining budget
        // only after securing the lanes that scripts could already read before grouping.
        for (id, index, points) in hidden_points {
            if let Some(Some(owner)) = owners.get_mut(&id) {
                owner.lanes[index].points = capture_points(points, &mut point_budget);
            }
        }
        Self {
            owners,
            locked: session.automation_locked(),
        }
    }

    /// Lift the points under a moved clip and land them with it, as Nota's captureClipAutomation
    /// and applyClipAutomation do.
    #[cfg(feature = "worker")]
    pub(crate) fn follow_clip(&mut self, moved: &crate::arrangement::ClipMove) {
        if self.locked {
            return;
        }
        let Some(Some(owner)) = self.owners.get_mut(&moved.track) else {
            return;
        };
        if owner.lanes.iter().all(|lane| lane.count == 0) {
            return;
        }
        let Some([from, to]) = moved.spans else {
            return self.invalidate(moved.track);
        };
        if (to[0] - from[0]).abs() <= 1e-9 || from[1] - from[0] <= 1e-6 {
            return;
        }
        let unknown = |lane: &Lane| {
            (!lane.concealed || lane.rack.is_some()) && lane.count > 0 && lane.points.is_none()
        };
        if owner.lanes.iter().any(unknown) {
            return self.invalidate(moved.track);
        }
        let within = |beat: f64, [start, end]: [f64; 2]| beat >= start - 1e-6 && beat <= end + 1e-6;
        for lane in &mut owner.lanes {
            let Some(points) = &mut lane.points else {
                continue;
            };
            let mut lifted: Vec<_> = points
                .extract_if(.., |point| within(point.beat, from))
                .collect();
            if lifted.is_empty() {
                continue;
            }
            points.retain(|point| !within(point.beat, to));
            for point in &mut lifted {
                point.beat = to[0] + (point.beat - from[0]).max(0.);
            }
            points.append(&mut lifted);
            points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
            lane.count = points.len();
        }
    }
}

fn capture_points(points: &Value, budget: &mut usize) -> Option<Vec<AutomationBreakpoint>> {
    let points = if points.is_null() {
        &[][..]
    } else {
        points.as_array()?.as_slice()
    };
    *budget = budget.checked_sub(points.len())?;
    points
        .iter()
        .map(|point| {
            Some(AutomationBreakpoint {
                beat: point["beat"].as_f64()?,
                value: point["value"].as_f64()?,
                curve: point["curve"].as_f64().unwrap_or(0.),
            })
        })
        .collect()
}

// A hidden lane with a slot but no chain still participates in rack remapping.
fn hidden_address(lane: &Value, key: Option<AutomationLaneKey>) -> Option<[i64; 5]> {
    if key.is_some() {
        return None;
    }
    saved_lane_address(lane)
}

pub(crate) fn rack_lane_commands(
    track: Option<TrackId>,
    address: [i64; 5],
    edit: BuiltinAutomationEdit,
) -> Vec<Command> {
    let replace = |index, points| Command::ReplaceLanePoints {
        track,
        index,
        expected: Some(address),
        points,
    };
    match edit {
        BuiltinAutomationEdit::Replace { index, points } => vec![replace(index, points)],
        // The first command checks that the index still names this lane.
        BuiltinAutomationEdit::Remove { index } => vec![
            replace(index, Vec::new()),
            Command::RemoveAutomationLane { track, index },
        ],
        _ => unreachable!("a script cannot add a lane in a rack"),
    }
}

mod editing {
    use crate::project_view::ProjectView;
    use ndms_session::{MAX_BUILTIN_AUTOMATION_POINTS, SessionError, sorted_lane_points};
    use serde_json::json;

    use super::*;

    impl AutomationView {
        #[cfg(feature = "worker")]
        pub(crate) fn query(
            &self,
            project: &ProjectView,
            id: u32,
            index: Option<usize>,
        ) -> Result<Value, &'static str> {
            project.automation_track(id)?;
            let owner = self.owner(id)?;
            let visible = |lane: &Lane| {
                lane.key
                    .filter(|key| !lane.concealed && range(project, id, *key).is_ok())
            };
            if let Some(index) = index {
                let lane = owner
                    .lanes
                    .get(index)
                    .filter(|lane| lane.rack.is_some() || visible(lane).is_some())
                    .ok_or("automation lane is unavailable")?;
                return lane
                    .points
                    .as_ref()
                    .map(|points| json!(points))
                    .ok_or("automation points exceed the snapshot limit");
            }
            Ok(json!(owner.lanes.iter().enumerate().filter_map(|(index, lane)| {
                if let (Some([kind, device, parameter, ..]), Some(rack)) = (lane.hidden, &lane.rack) {
                    let target = match kind {
                        2 => "device_param",
                        3 => "plugin_param",
                        _ => "midi_param",
                    };
                    return Some(json!({"index":index,"target":target,"deviceIndex":device,"paramIndex":parameter,
                        "pointCount":lane.count,"controller":null,"overridden":rack.overridden}));
                }
                let AutomationLaneKey(kind, device, parameter) = visible(lane)?;
                let target = match kind {
                    0 => "volume",
                    1 => "pan",
                    2 => "device_param",
                    4 => "midi_param",
                    6 => "tempo",
                    7 => "midi_cc",
                    _ => unreachable!(),
                };
                let controller = (kind == 7).then(|| crate::controller::name(parameter as u16));
                let overridden = lane.count > 0 && (owner.overridden.contains(&AutomationLaneKey(kind, device, parameter))
                    || kind == 6 && project.initial_tempo_curve && project.tempo_override_requested);
                Some(json!({"index":index,"target":target,"deviceIndex":device,"paramIndex":parameter,
                    "pointCount":lane.count,"controller":controller,"overridden":overridden}))
            }).collect::<Vec<_>>()))
        }

        #[cfg(feature = "worker")]
        pub(crate) fn reenable(
            &mut self,
            project: &mut ProjectView,
            id: u32,
            index: Option<usize>,
        ) -> Result<usize, &'static str> {
            if project.automation_track(id).is_err() {
                return Ok(0);
            }
            let owner = self.owner(id)?;
            let tempo = AutomationLaneKey(6, -1, -1);
            let mut resumed = Vec::new();
            for (lane_index, lane) in owner.lanes.iter().enumerate() {
                let Some(key) = lane.key else { continue };
                if index.is_some_and(|index| index != lane_index)
                    || lane.concealed
                    || lane.count == 0
                    || range(project, id, key).is_err()
                    || !(owner.overridden.contains(&key)
                        || key == tempo
                            && project.initial_tempo_curve
                            && project.tempo_override_requested)
                {
                    continue;
                }
                if key == tempo {
                    let points = lane
                        .points
                        .as_deref()
                        .ok_or("tempo curve exceeds the snapshot limit")?;
                    project.transport.bpm =
                        ndms_session::automation_tempo_at(points, project.transport.position_beats)
                            .map_err(|_| "project tempo map is invalid")?;
                    project.tempo_override_requested = false;
                    project.tempo_automated = true;
                }
                resumed.push(key);
            }
            let owner = self.owners.get_mut(&id).unwrap().as_mut().unwrap();
            owner.overridden.retain(|key| !resumed.contains(key));
            Ok(resumed.len())
        }

        pub(crate) fn stage(
            &mut self,
            project: &ProjectView,
            id: u32,
            edit: Option<&BuiltinAutomationEdit>,
        ) -> Result<(Option<StagedLane>, Value), &'static str> {
            project.automation_track(id)?;
            let Some(edit) = edit else {
                return Ok((None, json!(-1)));
            };
            let owner = self.owner(id)?;
            if let BuiltinAutomationEdit::Remove { index }
            | BuiltinAutomationEdit::Replace { index, .. } = edit
                && let Some(lane) = owner.lanes.get(*index)
                && let (Some(address), Some(rack)) = (lane.hidden, &lane.rack)
            {
                if let BuiltinAutomationEdit::Replace { points, .. } = edit {
                    let points = sorted_lane_points(points, rack.range).map_err(reason)?;
                    self.replace_points(id, *index, points)?;
                } else {
                    self.owners
                        .get_mut(&id)
                        .unwrap()
                        .as_mut()
                        .unwrap()
                        .lanes
                        .remove(*index);
                }
                return Ok((Some(StagedLane::Rack(address)), Value::Null));
            }
            let key = match edit {
                BuiltinAutomationEdit::Add {
                    key: AutomationLaneKey(0, ..),
                } if id == 0 => return Ok((None, json!(-1))),
                BuiltinAutomationEdit::Add { key } => *key,
                BuiltinAutomationEdit::AddInstrumentParameter { id: parameter } => {
                    let code = project
                        .native_instrument_kind(id)
                        .ok_or("editable built-in instrument required")?;
                    AutomationLaneKey::instrument_key(code, parameter)
                        .ok_or("unknown editable instrument parameter id")?
                }
                BuiltinAutomationEdit::Remove { index }
                | BuiltinAutomationEdit::Replace { index, .. } => owner
                    .lanes
                    .get(*index)
                    .and_then(|lane| lane.key)
                    .ok_or("automation lane is unavailable")?,
            };
            let range = range(project, id, key)?;
            let mut matching = owner
                .lanes
                .iter()
                .enumerate()
                .filter(|(_, lane)| lane.key == Some(key));
            let existing = matching.next();
            if matching.next().is_some() || existing.is_some_and(|(_, lane)| lane.concealed) {
                return Err("automation lane is unavailable");
            }
            let owners = self.owners.values().filter_map(Option::as_ref);
            match edit {
                BuiltinAutomationEdit::Add { .. }
                | BuiltinAutomationEdit::AddInstrumentParameter { .. } => {
                    let instrument_parameter = project
                        .native_instrument_kind(id)
                        .and_then(|kind| key.instrument_parameter_id(kind));
                    if matches!(key, AutomationLaneKey(2, -1, _)) && instrument_parameter.is_none()
                    {
                        return Err("instrument parameter cannot be automated");
                    }
                    if let Some((index, _)) = existing {
                        return Ok((None, json!(index)));
                    }
                    if owners.map(|owner| owner.lanes.len()).sum::<usize>() >= MAX_LANES {
                        return Err("automation lane snapshot limit reached");
                    }
                    let owner = self.owners.get_mut(&id).unwrap().as_mut().unwrap();
                    let index = owner.lanes.len();
                    owner.lanes.push(Lane {
                        key: Some(key),
                        hidden: None,
                        rack: None,
                        removed_with_instrument: instrument_parameter.is_some(),
                        hosted_parameter: None,
                        concealed: false,
                        count: 0,
                        points: Some(Vec::new()),
                    });
                    Ok((Some(StagedLane::Builtin(key)), json!(index)))
                }
                BuiltinAutomationEdit::Remove { index } => {
                    self.owners
                        .get_mut(&id)
                        .unwrap()
                        .as_mut()
                        .unwrap()
                        .lanes
                        .remove(*index);
                    Ok((Some(StagedLane::Builtin(key)), Value::Null))
                }
                BuiltinAutomationEdit::Replace { index, points } => {
                    let points = key.sorted_points(points, range).map_err(reason)?;
                    self.replace_points(id, *index, points)?;
                    Ok((Some(StagedLane::Builtin(key)), Value::Null))
                }
            }
        }

        fn replace_points(
            &mut self,
            id: u32,
            index: usize,
            points: Vec<AutomationBreakpoint>,
        ) -> Result<(), &'static str> {
            let lane = &self.owner(id)?.lanes[index];
            if lane.count > MAX_BUILTIN_AUTOMATION_POINTS || lane.points.is_none() {
                return Err("existing automation points exceed the edit or snapshot limit");
            }
            let total = self
                .owners
                .values()
                .filter_map(Option::as_ref)
                .flat_map(|owner| &owner.lanes)
                .filter_map(|lane| lane.points.as_ref())
                .map(Vec::len)
                .sum::<usize>();
            if total - lane.count + points.len() > MAX_POINTS {
                return Err("automation point snapshot limit reached");
            }
            let lane = &mut self.owners.get_mut(&id).unwrap().as_mut().unwrap().lanes[index];
            lane.count = points.len();
            lane.points = Some(points);
            Ok(())
        }

        #[cfg(feature = "worker")]
        pub(crate) fn tempo(&self) -> Option<(bool, bool)> {
            let owner = self.owner(0).ok()?;
            let key = AutomationLaneKey(6, -1, -1);
            let active = owner
                .lanes
                .iter()
                .any(|lane| lane.key == Some(key) && lane.count > 0);
            Some((active, owner.overridden.contains(&key)))
        }
    }

    impl ProjectView {
        /// The value ranges of a track's visible lanes, by index.
        pub(crate) fn lane_ranges(&self, id: u32) -> Vec<Option<(f64, f64)>> {
            let Ok(owner) = self.automation.owner(id) else {
                return Vec::new();
            };
            let range = |lane: &Lane| range(self, id, lane.key.filter(|_| !lane.concealed)?).ok();
            owner.lanes.iter().map(range).collect()
        }
    }

    fn range(
        project: &ProjectView,
        id: u32,
        key: AutomationLaneKey,
    ) -> Result<(f64, f64), &'static str> {
        key.range(id == 0, project.automation_track(id)?, |kind, index| {
            project.automation_device(id, kind, index)
        })
        .map_err(reason)
    }

    fn reason(error: SessionError) -> &'static str {
        match error {
            SessionError::InvalidEdit(reason) => reason,
            _ => "automation target is unavailable",
        }
    }
}
