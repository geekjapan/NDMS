// SPDX-License-Identifier: AGPL-3.0-only
// Automation tool conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::BTreeMap;

use ndms_session::{AutomationBreakpoint, AutomationLaneKey, ProjectSession, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_LANES: usize = 512;
const MAX_POINTS: usize = 4096;

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct AutomationView {
    owners: BTreeMap<u32, Option<Owner>>,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Owner {
    lanes: Vec<Lane>,
    overridden: Vec<AutomationLaneKey>,
}

#[derive(Deserialize, Serialize)]
struct Lane {
    key: Option<AutomationLaneKey>,
    concealed: bool,
    count: usize,
    points: Option<Vec<AutomationBreakpoint>>,
}

impl AutomationView {
    pub(crate) fn owner(&self, id: u32) -> Result<&Owner, &'static str> {
        self.owners.get(&id).ok_or("unknown trackId")?.as_ref()
            .ok_or("automation lanes are unavailable after structural edits or exceed the snapshot limit")
    }

    pub(crate) fn add_track(&mut self, id: u32) {
        self.owners.insert(id, Some(Owner::default()));
    }

    pub(crate) fn invalidate(&mut self, id: u32) {
        self.owners.insert(id, None);
    }

    pub(crate) fn after_rack_edit(&mut self, track: u32, edit: &ndms_session::RackEdit) {
        use ndms_session::RackEdit::*;
        // Removing nested lanes can change even the index of a top-level volume lane.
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
        let owners = owners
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
                let mut owner = Owner::default();
                for (index, lane) in lanes.iter().enumerate() {
                    let key = AutomationLaneKey::from_lane(lane);
                    let concealed = AutomationLaneKey::concealed(lane)
                        || key.is_some_and(|key| key.owner_range(node, id == 0).is_err());
                    let points = lane["points"].as_array().map_or(&[][..], Vec::as_slice);
                    let count = points.len();
                    let points = if key.is_some()
                        && !concealed
                        && count <= point_budget
                        && (lane["points"].is_null() || lane["points"].is_array())
                    {
                        point_budget -= count;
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
                    } else {
                        None
                    };
                    if let Some(key) = key.filter(|_| overridden.contains(&index)) {
                        owner.overridden.push(key);
                    }
                    owner.lanes.push(Lane {
                        key,
                        concealed,
                        count,
                        points,
                    });
                }
                (id, Some(owner))
            })
            .collect();
        Self { owners }
    }
}

#[cfg(feature = "worker")]
mod worker {
    use crate::project_view::ProjectView;
    use ndms_session::{
        BuiltinAutomationEdit, MAX_BUILTIN_AUTOMATION_POINTS, SessionError,
        builtin_instrument_parameter_index,
    };
    use serde_json::json;

    use super::*;

    impl AutomationView {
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
                    .filter(|lane| visible(lane).is_some())
                    .ok_or("automation lane is unavailable")?;
                return lane
                    .points
                    .as_ref()
                    .map(|points| json!(points))
                    .ok_or("automation points exceed the snapshot limit");
            }
            Ok(json!(owner.lanes.iter().enumerate().filter_map(|(index, lane)| {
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

        pub(crate) fn stage(
            &mut self,
            project: &ProjectView,
            id: u32,
            edit: Option<BuiltinAutomationEdit>,
        ) -> Result<(bool, Value), &'static str> {
            project.automation_track(id)?;
            let Some(edit) = edit else {
                return Ok((false, json!(-1)));
            };
            let owner = self.owner(id)?;
            let key = match &edit {
                BuiltinAutomationEdit::Add {
                    key: AutomationLaneKey(0, ..),
                } if id == 0 => return Ok((false, json!(-1))),
                BuiltinAutomationEdit::Add { key } => *key,
                BuiltinAutomationEdit::AddInstrumentParameter { id: parameter } => {
                    let code = project
                        .native_instrument_kind(id)
                        .ok_or("editable built-in instrument required")?;
                    let parameter = builtin_instrument_parameter_index(code, parameter)
                        .ok_or("unknown editable instrument parameter id")?;
                    AutomationLaneKey(2, -1, parameter as i64)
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
                    if let Some((index, _)) = existing {
                        return Ok((false, json!(index)));
                    }
                    if owners.map(|owner| owner.lanes.len()).sum::<usize>() >= MAX_LANES {
                        return Err("automation lane snapshot limit reached");
                    }
                    let owner = self.owners.get_mut(&id).unwrap().as_mut().unwrap();
                    let index = owner.lanes.len();
                    owner.lanes.push(Lane {
                        key: Some(key),
                        concealed: false,
                        count: 0,
                        points: Some(Vec::new()),
                    });
                    Ok((true, json!(index)))
                }
                BuiltinAutomationEdit::Remove { index } => {
                    self.owners
                        .get_mut(&id)
                        .unwrap()
                        .as_mut()
                        .unwrap()
                        .lanes
                        .remove(index);
                    Ok((true, Value::Null))
                }
                BuiltinAutomationEdit::Replace { index, points } => {
                    let lane = &owner.lanes[index];
                    if lane.count > MAX_BUILTIN_AUTOMATION_POINTS || lane.points.is_none() {
                        return Err("existing automation points exceed the edit or snapshot limit");
                    }
                    let total = owners
                        .flat_map(|owner| &owner.lanes)
                        .filter_map(|lane| lane.points.as_ref())
                        .map(Vec::len)
                        .sum::<usize>();
                    if total - lane.count + points.len() > MAX_POINTS {
                        return Err("automation point snapshot limit reached");
                    }
                    let points = key.sorted_points(&points, range).map_err(reason)?;
                    let lane =
                        &mut self.owners.get_mut(&id).unwrap().as_mut().unwrap().lanes[index];
                    lane.count = points.len();
                    lane.points = Some(points);
                    Ok((true, Value::Null))
                }
            }
        }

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
