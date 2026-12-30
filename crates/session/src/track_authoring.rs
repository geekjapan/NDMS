// SPDX-License-Identifier: AGPL-3.0-only
// Group ancestry and insertion order follow Nota TrackLifecycle.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::json;

mod clipboard;
pub use clipboard::TrackSnapshot;

use crate::edit::Candidate;
use crate::identity::{TrackIdentity, items};
use crate::{ClipId, Command, DeviceKind, SessionError, TrackId, TrackKind, routing};

pub(crate) fn new_track_drop(
    edit: &mut Candidate<'_>,
    clips: &[(ClipId, f64)],
) -> Result<Vec<(ClipId, TrackId, f64)>, SessionError> {
    if clips.is_empty() {
        return Err(SessionError::InvalidEdit(
            "select at least one arrangement clip",
        ));
    }
    let rows = items(&edit.manifest["tracks"]);
    let insertion = rows
        .iter()
        .rposition(|row| row["type"] != 2)
        .map_or(0, |i| i + 1);
    let mut sources = std::collections::HashMap::new();
    let mut copies = Vec::new();
    let mut moves = Vec::with_capacity(clips.len());
    for &(clip, start) in clips {
        let pos = edit.clip_position(clip)?;
        let track = pos.track;
        if pos.session
            || !matches!(rows[track]["type"].as_u64().unwrap_or(0), 0 | 1)
            || crate::live_freeze::is_member(rows, track)
        {
            return Err(SessionError::InvalidEdit(
                "expected an editable arrangement track",
            ));
        }
        let destination = *sources.entry(track).or_insert_with(|| {
            copies.push(track);
            TrackId::new()
        });
        moves.push((clip, destination, start));
    }
    let positions = (0..rows.len())
        .map(|i| Some(if i >= insertion { i + copies.len() } else { i }))
        .collect::<Vec<_>>();
    routing::remap(&mut edit.manifest, &positions)?;
    for (offset, source) in copies.into_iter().enumerate() {
        let mut row = edit.manifest["tracks"][source].clone();
        for field in [
            "audioClips",
            "midiClips",
            "takes",
            "sessionSlots",
            "automation",
        ] {
            row[field] = json!([]);
        }
        row["name"] = json!("");
        row["armed"] = json!(false);
        row["groupId"] = json!(-1);
        row["colorIndex"] = json!(-1);
        crate::assets::check_track_assets(&edit.document, &edit.document, &mut row)?;
        let identity = TrackIdentity::with_id(&row, sources[&source]);
        edit.tracks_mut()?.insert(insertion + offset, row);
        edit.ids.0.insert(insertion + offset, identity);
    }
    edit.validate_audio_routes = true;
    edit.validate_midi_routes = true;
    Ok(moves)
}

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
    // Unnamed, so the window shows the instrument's own name (TrackNames.cs:21-25).
    edit.create_track_with_id(TrackKind::Instrument, "", id)?;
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
