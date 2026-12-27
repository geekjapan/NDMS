// SPDX-License-Identifier: AGPL-3.0-only
// Group ancestry and insertion order follow Nota TrackLifecycle.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::json;

mod clipboard;
pub use clipboard::TrackSnapshot;

use crate::edit::Candidate;
use crate::{Command, DeviceKind, SessionError, TrackId, TrackKind};

pub(crate) fn group(edit: &mut Candidate<'_>, tracks: &[TrackId]) -> Result<(), SessionError> {
    group_with_id(edit, tracks, None)
}

pub(crate) fn group_with_id(
    edit: &mut Candidate<'_>,
    tracks: &[TrackId],
    id: Option<TrackId>,
) -> Result<(), SessionError> {
    let original_positions = tracks
        .iter()
        .map(|id| edit.track_index(*id))
        .collect::<Result<Vec<_>, _>>()?;
    let first = *original_positions.first().ok_or(SessionError::InvalidEdit(
        "select at least one track to group",
    ))?;
    let insertion = *original_positions.iter().min().unwrap();
    if original_positions.iter().any(|&index| {
        edit.manifest["tracks"][index]["type"].as_u64() == Some(u64::from(TrackKind::Return.code()))
    }) {
        return Err(SessionError::InvalidEdit("return tracks cannot be grouped"));
    }
    let first_id = edit.ids.0[first].id;
    edit.create_track_with_id(TrackKind::Group, "Group", id)?;
    let group = edit.ids.0.last().expect("new group identity").id;
    edit.insert_track_at(group, insertion)?;
    let first = edit.track_index(first_id)?;
    let parent = edit.manifest["tracks"][first]["groupId"].clone();
    // Move first so every existing reference, including the inherited parent, has its new index.
    edit.track_mut(group)?["groupId"] = if parent.is_null() { json!(-1) } else { parent };
    for &track in tracks {
        edit.track_mut(track)?["groupId"] = json!(insertion);
    }
    edit.validate_audio_routes = true;
    Ok(())
}

pub(crate) fn instrument(
    edit: &mut Candidate<'_>,
    kind: u32,
    id: Option<TrackId>,
) -> Result<(), SessionError> {
    let kind = i32::try_from(kind)
        .map_err(|_| SessionError::InvalidEdit("instrument kind is unavailable"))?;
    edit.create_track_with_id(
        TrackKind::Instrument,
        TrackKind::DEFAULT_INSTRUMENT_NAME,
        id,
    )?;
    let track = edit.ids.0.last().expect("new instrument track identity").id;
    crate::device::apply(
        edit,
        &Command::InsertDevice {
            track,
            kind: DeviceKind::Instrument,
            builtin_kind: kind,
            index: 0,
        },
    )
}
