// SPDX-License-Identifier: AGPL-3.0-only
// Edits of one track by id. As in Nota's TrackTools.cs, an id that no track has any more
// leaves the project as it is.

use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use super::{items, number, project_command, session_error, track_id};

fn kind(session: &ProjectSession, track: TrackId) -> Option<u64> {
    let index = session.track_index(track)?;
    let row = &session.document().manifest()["tracks"][index];
    Some(row["type"].as_u64().unwrap_or(0))
}

fn parent(session: &ProjectSession, track: TrackId) -> Option<TrackId> {
    let index = session.track_index(track)?;
    let group = session.document().manifest()["tracks"][index]["groupId"].as_u64()?;
    session.track_id(usize::try_from(group).ok()?)
}

/// Whether `track` is `group` or one of the groups around it.
fn encloses(session: &ProjectSession, track: TrackId, group: TrackId) -> bool {
    let rows = items(&session.document().manifest()["tracks"]).len();
    std::iter::successors(Some(group), |group| parent(session, *group))
        .take(rows)
        .any(|group| group == track)
}

/// The tracks a new group takes (TrackLifecycle.cpp createGroup): known ids once each, no
/// return, and not a group the new one would sit in.
pub(super) fn group_members(session: &ProjectSession, ids: &[TrackId]) -> Option<Vec<TrackId>> {
    let mut members = Vec::with_capacity(ids.len());
    for &id in ids {
        if kind(session, id).is_some_and(|kind| kind != 2) && !members.contains(&id) {
            members.push(id);
        }
    }
    let outer = parent(session, *members.first()?);
    let nested = outer.is_some_and(|outer| {
        members
            .iter()
            .any(|&member| encloses(session, member, outer))
    });
    (!nested).then_some(members)
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    expected: Stamp,
) -> Result<Value, String> {
    let track = track_id(args)?;
    let Some(track_kind) = kind(session, track) else {
        return Ok(Value::Null);
    };
    let command = match name {
        "set_track_monitor" if track_kind != 0 => return Ok(Value::Null),
        "move_track" => {
            // Returns keep their place behind the other tracks.
            if track_kind == 2 {
                return Ok(Value::Null);
            }
            let last = items(&session.document().manifest()["tracks"]).len() - 1;
            let index = args["toIndex"].as_i64().ok_or("Invalid toIndex")?;
            Command::MoveTrack {
                track,
                index: usize::try_from(index.max(0)).map_or(last, |index| index.min(last)),
            }
        }
        "set_track_group" => {
            let group = if args["groupId"].as_i64().is_some_and(|group| group < 0) {
                None
            } else {
                let group = serde_json::from_value(args["groupId"].clone());
                Some(group.map_err(|_| "Invalid groupId")?)
            };
            let fits = group.is_none_or(|group| {
                kind(session, group) == Some(3) && !encloses(session, track, group)
            });
            if track_kind == 2 || !fits {
                return Ok(Value::Null);
            }
            Command::SetTrackGroup { track, group }
        }
        // A batch refuses these levels as a whole. One edit takes the nearest.
        "set_track_volume" => Command::SetVolume {
            track,
            value: number(&args["volume"], f64::NAN).clamp(0.0, 1.0),
        },
        "set_track_pan" => Command::SetPan {
            track,
            value: number(&args["pan"], f64::NAN).clamp(-1.0, 1.0),
        },
        _ => project_command(name, args)?,
    };
    session
        .apply_outside_history(expected, command)
        .map_err(session_error)?;
    Ok(Value::Null)
}
