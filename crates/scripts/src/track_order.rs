// SPDX-License-Identifier: AGPL-3.0-only
// Track editing conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::{BTreeMap, BTreeSet};

use ndms_session::{Command, TrackId, TrackKind, track_move_order};
#[cfg(feature = "worker")]
use serde_json::Value;
use serde_json::json;

use crate::arrangement::Arrangement;
use crate::project_view::{ProjectView, RETURN_BUSES, RETURN_TRACK_TYPE, Track};
use crate::{
    ScriptError,
    wire::{Edit, MAX_BATCH_ITEMS},
};

pub(crate) enum TrackOrder {
    Unchanged,
    MissingRemoval,
    Move {
        track: u32,
        index: usize,
    },
    Remove {
        track: u32,
    },
    Ungroup {
        group: u32,
        parent: Option<u32>,
        children: Vec<u32>,
    },
}

impl TrackOrder {
    pub(crate) fn group(
        project: &mut ProjectView,
        arrangement: &mut Arrangement,
        members: &[u32],
        group: u32,
    ) -> Result<(), &'static str> {
        if members.is_empty() || members.len() > MAX_BATCH_ITEMS {
            return Err("invalid group member count");
        }
        let positions: BTreeMap<_, _> = project
            .tracks
            .iter()
            .enumerate()
            .map(|(index, track)| (track.id, index))
            .collect();
        let position = |id| positions.get(&id).copied().ok_or("unknown group member");
        let parent = project.tracks[position(members[0])?].group_id;
        let mut insertion = project.tracks.len();
        for &member in members {
            let index = position(member)?;
            if project.tracks[index].kind == "return" {
                return Err("return tracks cannot be grouped");
            }
            insertion = insertion.min(index);
        }

        let mut visited = BTreeSet::new();
        let mut ancestor = parent;
        while let Ok(id) = u32::try_from(ancestor) {
            if members.contains(&id) || !visited.insert(id) {
                return Err("group membership has a cycle");
            }
            ancestor = project.tracks[position(id)?].group_id;
        }

        project.add_track(group, TrackKind::Group, "Group", None);
        project.tracks.last_mut().unwrap().group_id = parent;
        project.tracks[insertion..].rotate_right(1);
        for &member in members {
            project.tracks[positions[&member] + 1].group_id = i64::from(group);
        }
        arrangement.add_track(group, TrackKind::Group);
        arrangement.update_track_order(project.tracks.iter().map(|track| track.id), None);
        Ok(())
    }

    pub(crate) fn stage(
        project: &mut ProjectView,
        arrangement: &mut Arrangement,
        edit: &Edit,
    ) -> Result<Option<Self>, &'static str> {
        let id = match *edit {
            Edit::MoveTrack { track_id, .. } | Edit::RemoveTrack { track_id } => track_id,
            Edit::Ungroup { group_id } => group_id,
            _ => return Ok(None),
        };
        let Some(index) = project
            .tracks
            .iter()
            .position(|track| i64::from(track.id) == id)
        else {
            return match edit {
                Edit::RemoveTrack { .. } => Ok(Some(Self::MissingRemoval)),
                Edit::MoveTrack { .. } => Ok(Some(Self::Unchanged)),
                _ => Err("unknown groupId"),
            };
        };
        let track = project.tracks[index].id;
        let return_slot = (project.tracks[index].kind == "return").then(|| {
            project.tracks[..index]
                .iter()
                .filter(|track| track.kind == "return")
                .count()
        });
        let result = match *edit {
            Edit::MoveTrack { to_index, .. } => {
                let to = (to_index.max(0) as usize).min(project.tracks.len() - 1);
                let types = project.tracks.iter().map(|track| {
                    json!({"type": (track.kind == "return").then_some(RETURN_TRACK_TYPE)})
                }).collect::<Vec<_>>();
                let Some(order) = track_move_order(&types, index, to)
                    .map_err(|_| "move_track requires a regular track")?
                else {
                    return Ok(Some(Self::Unchanged));
                };
                let mut tracks = std::mem::take(&mut project.tracks)
                    .into_iter()
                    .map(Some)
                    .collect::<Vec<_>>();
                project.tracks = order
                    .into_iter()
                    .map(|old| tracks[old].take().unwrap())
                    .collect();
                Self::Move { track, index: to }
            }
            Edit::RemoveTrack { .. } => {
                if project.tracks[index].kind == "return" {
                    compact_returns(&mut project.tracks, index)?;
                    project.invalidate_lane_indices();
                }
                for child in project
                    .tracks
                    .iter_mut()
                    .filter(|child| child.group_id == id)
                {
                    child.group_id = -1;
                }
                project.tracks.remove(index);
                Self::Remove { track }
            }
            Edit::Ungroup { .. } => {
                if project.tracks[index].kind != "group" {
                    return Err("ungroup requires a group track");
                }
                let parent = project.tracks[index].group_id;
                let mut children = Vec::new();
                for child in project
                    .tracks
                    .iter_mut()
                    .filter(|child| child.group_id == id)
                {
                    child.group_id = parent;
                    children.push(child.id);
                }
                project.tracks.remove(index);
                Self::Ungroup {
                    group: track,
                    parent: u32::try_from(parent).ok(),
                    children,
                }
            }
            _ => unreachable!(),
        };
        let removed = (!matches!(result, Self::Move { .. })).then_some(track);
        if let Some(id) = removed {
            project.mosaics.remove(&id);
            project.sidechains.remove_track(id, return_slot);
            project.links.remove_track(id);
            for track in &mut project.tracks {
                track.inputs.remove_source(id);
            }
            project.racks.remove(&id);
            project.rack_chains.remove(&id);
            project.rack_layouts.remove(&id);
            project.rhythms.remove(&id);
            project.twins.remove(&id);
        }
        arrangement.update_track_order(project.tracks.iter().map(|track| track.id), removed);
        Ok(Some(result))
    }

    #[cfg(feature = "worker")]
    pub(crate) fn reply(&self) -> (bool, Value) {
        match self {
            Self::Unchanged => (false, Value::Null),
            Self::MissingRemoval => (false, Value::Bool(false)),
            Self::Remove { .. } => (true, Value::Bool(true)),
            Self::Move { .. } | Self::Ungroup { .. } => (true, Value::Null),
        }
    }

    pub(crate) fn append_commands(
        self,
        ids: &[(u32, TrackId)],
        commands: &mut Vec<Command>,
    ) -> Result<(), ScriptError> {
        let resolve = |id| resolve_track(ids, id);
        match self {
            Self::Unchanged | Self::MissingRemoval => {
                return Err(ScriptError::Input("unexpected no-op track order edit"));
            }
            Self::Move { track, index } => commands.push(Command::MoveTrack {
                track: resolve(track)?,
                index,
            }),
            Self::Remove { track } => commands.push(Command::DeleteTrack {
                track: resolve(track)?,
            }),
            Self::Ungroup {
                group,
                parent,
                children,
            } => {
                let group = resolve(group)?;
                let parent = parent.map(resolve).transpose()?;
                for track in children {
                    commands.push(Command::SetTrackGroup {
                        track: resolve(track)?,
                        group: parent,
                    });
                }
                commands.push(Command::DeleteTrack { track: group });
            }
        }
        Ok(())
    }
}

pub(crate) fn resolve_track(ids: &[(u32, TrackId)], id: u32) -> Result<TrackId, ScriptError> {
    ids.iter()
        .find_map(|(public, track)| (*public == id).then_some(*track))
        .ok_or(ScriptError::Input("unknown trackId"))
}

fn compact_returns(tracks: &mut [Track], removed: usize) -> Result<(), &'static str> {
    let mut remap = [None; RETURN_BUSES];
    let mut next = 0;
    for (old, (index, track)) in tracks
        .iter_mut()
        .enumerate()
        .filter(|(_, track)| track.kind == "return")
        .enumerate()
    {
        if old >= remap.len() || track.return_index.is_some_and(|slot| slot != old) {
            return Err("invalid return bus order");
        }
        if index != removed {
            remap[old] = Some(next);
            track.return_index = Some(next);
            next += 1;
        }
    }
    for track in tracks {
        let sends = std::mem::take(&mut track.sends);
        for (old, new) in remap.into_iter().enumerate() {
            if let Some(new) = new {
                track.sends[new] = sends[old];
            }
        }
    }
    Ok(())
}
