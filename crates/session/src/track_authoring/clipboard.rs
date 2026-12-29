// SPDX-License-Identifier: AGPL-3.0-only
// Track sets and clone placement follow Nota TrackLifecycle.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::HashMap;
use std::sync::Arc;

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::edit::{Candidate, object};
use crate::identity::{TrackIdentity, items};
use crate::routing;
use crate::{ClipKind, ProjectSession, SessionError, Stamp, TrackId};

/// The selected rows of a project snapshot, along with their original route identities.
#[derive(Clone)]
pub struct TrackSnapshot {
    generation: u64,
    document: Arc<ProjectDocument>,
    ids: Vec<TrackId>,
    selected: Vec<usize>,
    flat_bpm: Option<f64>,
}

impl ProjectSession {
    pub fn copy_tracks(&self, tracks: &[TrackId]) -> Result<TrackSnapshot, SessionError> {
        let document = &self.current.document;
        let rows = items(&document.manifest()["tracks"]);
        let selected = expand(rows, tracks, |id| self.track_index(id))?;
        if selected.iter().any(|&index| is_return(&rows[index])) {
            return Err(SessionError::InvalidEdit("return buses cannot be copied"));
        }
        if selected
            .iter()
            .any(|&index| crate::live_freeze::is_member(rows, index))
        {
            return Err(SessionError::InvalidEdit(
                "unlink live-frozen tracks before copying them",
            ));
        }
        let mut pattern_positions = vec![None; rows.len()];
        for &index in &selected {
            pattern_positions[index] = Some(index);
            crate::assets::check_track_assets(document, document, &mut rows[index].clone())?;
        }
        // Validate the entire copy before allowing a subsequent cut to remove any source.
        ProjectDocument::new().copy_pattern_rows_from(document, &pattern_positions)?;
        Ok(TrackSnapshot {
            generation: self.stamp().generation,
            document: Arc::clone(document),
            ids: self.current.ids.0.iter().map(|track| track.id).collect(),
            selected,
            flat_bpm: flat_bpm(self),
        })
    }

    pub fn paste_tracks(
        &mut self,
        expected: Stamp,
        snapshot: &TrackSnapshot,
        after: Option<TrackId>,
    ) -> Result<(Stamp, Vec<TrackId>), SessionError> {
        self.insert_track_copies(expected, snapshot, after, false)
    }

    pub fn duplicate_tracks(
        &mut self,
        expected: Stamp,
        tracks: &[TrackId],
    ) -> Result<(Stamp, Vec<TrackId>), SessionError> {
        self.check_stamp(expected)?;
        let snapshot = self.copy_tracks(tracks)?;
        let after = snapshot.selected.last().map(|&index| snapshot.ids[index]);
        self.insert_track_copies(expected, &snapshot, after, true)
    }

    fn insert_track_copies(
        &mut self,
        expected: Stamp,
        snapshot: &TrackSnapshot,
        after: Option<TrackId>,
        keep_parent: bool,
    ) -> Result<(Stamp, Vec<TrackId>), SessionError> {
        self.check_stamp(expected)?;
        if expected.generation != snapshot.generation {
            return Err(SessionError::InvalidEdit(
                "track clipboard belongs to a different project",
            ));
        }
        let placement = snapshot
            .flat_bpm
            .zip(flat_bpm(self))
            .filter(|(from, to)| from != to);
        let mut roots = Vec::new();
        let preview = self.build_preview(
            expected,
            |edit| {
                roots = insert(edit, snapshot, after, keep_parent, placement)?;
                Ok(())
            },
            false,
        )?;
        let stamp = self.commit_preview(preview)?;
        Ok((stamp, roots))
    }

    /// Delete selected regular tracks and all descendants, or a single return bus.
    pub fn delete_tracks(
        &mut self,
        expected: Stamp,
        tracks: &[TrackId],
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let rows = items(&self.document().manifest()["tracks"]);
        let selected = expand(rows, tracks, |id| self.track_index(id))?;
        if selected.iter().any(|&index| is_return(&rows[index])) {
            return match tracks {
                [track] => self.apply(expected, &[crate::Command::DeleteTrack { track: *track }]),
                _ => Err(SessionError::InvalidEdit("select a return bus on its own")),
            };
        }
        let preview = self.build_preview(
            expected,
            |edit| {
                let mut next = 0;
                let mut selected = selected.into_iter().peekable();
                let positions = (0..rows.len())
                    .map(|old| {
                        if selected.next_if_eq(&old).is_some() {
                            None
                        } else {
                            let new = next;
                            next += 1;
                            Some(new)
                        }
                    })
                    .collect::<Vec<_>>();
                crate::live_freeze::before_remove(edit, &positions)?;
                let mut kept = positions.iter();
                edit.tracks_mut()?
                    .retain(|_| kept.next().is_some_and(Option::is_some));
                let mut kept = positions.iter();
                edit.ids
                    .0
                    .retain(|_| kept.next().is_some_and(Option::is_some));
                routing::remap(&mut edit.manifest, &positions)
            },
            false,
        )?;
        self.commit_preview(preview)
    }
}

fn expand(
    rows: &[Value],
    tracks: &[TrackId],
    index_of: impl Fn(TrackId) -> Option<usize>,
) -> Result<Vec<usize>, SessionError> {
    if tracks.is_empty() {
        return Err(SessionError::InvalidEdit("select at least one track"));
    }
    let mut selected = vec![false; rows.len()];
    for &id in tracks {
        selected[index_of(id).ok_or(SessionError::UnknownTrack(id))?] = true;
    }
    let mut children = vec![Vec::new(); rows.len()];
    for (index, row) in rows.iter().enumerate() {
        if !is_return(row)
            && let Some(group) = parent(row).filter(|&group| {
                rows.get(group)
                    .is_some_and(|row| row["type"].as_u64() == Some(3))
            })
        {
            children[group].push(index);
        }
    }
    let mut queue = (0..rows.len())
        .filter(|&index| selected[index])
        .collect::<Vec<_>>();
    while let Some(index) = queue.pop() {
        for &child in &children[index] {
            if !std::mem::replace(&mut selected[child], true) {
                queue.push(child);
            }
        }
    }
    let mut indices = Vec::new();
    for (index, included) in selected.into_iter().enumerate() {
        if included {
            if !matches!(rows[index]["type"].as_u64(), None | Some(0..=3)) {
                return Err(SessionError::InvalidEdit(
                    "selection contains an unsupported track type",
                ));
            }
            indices.push(index);
        }
    }
    Ok(indices)
}

fn restore_aurora_copy(
    edit: &mut Candidate<'_>,
    source: &ProjectDocument,
    row: &mut Value,
) -> Result<(), SessionError> {
    use ndms_instruments::aurora_authoring::{portable_state, store_track_state};

    let mut instrument = row["instrument"].clone();
    let fields = object(&mut row["instrument"], "instrument")?;
    fields.remove("state");
    fields.remove("wavetables");
    crate::assets::check_track_assets(source, &edit.document, row)?;
    let state = crate::device::read_native_state_from(source, &instrument)?.unwrap_or_default();
    let portable = portable_state(source, &instrument, &state)?;
    store_track_state(edit.document.to_mut(), &mut instrument, &portable, None)?;
    row["instrument"] = instrument;
    Ok(())
}

fn insert(
    edit: &mut Candidate<'_>,
    snapshot: &TrackSnapshot,
    after: Option<TrackId>,
    keep_parent: bool,
    placement: Option<(f64, f64)>,
) -> Result<Vec<TrackId>, SessionError> {
    let rows = items(&edit.manifest["tracks"]);
    let source_rows = items(&snapshot.document.manifest()["tracks"]);
    let anchor = after
        .map(|id| edit.track_index(id))
        .transpose()?
        .filter(|&index| !is_return(&rows[index]));
    let insertion = anchor.map_or_else(
        || {
            rows.iter()
                .rposition(|row| !is_return(row))
                .map_or(0, |last| last + 1)
        },
        |index| index + 1,
    );
    let count = snapshot.selected.len();
    let positions = (0..rows.len())
        .map(|index| Some(index + usize::from(index >= insertion) * count))
        .collect::<Vec<_>>();
    let current = edit
        .ids
        .0
        .iter()
        .zip(&positions)
        .map(|(track, &index)| (track.id, index))
        .collect::<HashMap<_, _>>();
    let previous = snapshot
        .ids
        .iter()
        .map(|id| current.get(id).copied().flatten())
        .collect::<Vec<_>>();
    let mut new_positions = vec![None; snapshot.ids.len()];
    for (offset, &old) in snapshot.selected.iter().enumerate() {
        new_positions[old] = Some(insertion + offset);
    }
    let copied = new_positions
        .iter()
        .zip(&previous)
        .map(|(new, &old)| new.or(old))
        .collect::<Vec<_>>();
    let group = anchor
        .and_then(|index| parent(&rows[index]))
        .and_then(|index| positions.get(index).copied().flatten());
    let send_map = return_map(source_rows, rows, &snapshot.ids, &edit.ids.0)?;
    routing::remap(&mut edit.manifest, &positions)?;

    let mut roots = Vec::new();
    let mut copies = Vec::with_capacity(count);
    let mut ids = Vec::with_capacity(count);
    for &old in &snapshot.selected {
        let mut row = source_rows[old].clone();
        let source_parent = parent(&row);
        let copied_parent =
            source_parent.and_then(|index| new_positions.get(index).copied().flatten());
        routing::remap_track(&mut row, &previous, &copied)?;
        let new_parent = copied_parent.or_else(|| {
            if keep_parent {
                source_parent.and_then(|index| previous.get(index).copied().flatten())
            } else {
                group
            }
        });
        row["groupId"] = new_parent.map_or(json!(-1), |index| json!(index));
        if let Some((map, count)) = &send_map {
            routing::remap_sends(&mut row, map, *count)?;
        }
        for kind in [ClipKind::Midi, ClipKind::Audio] {
            if let Some(clips) = row.get_mut(kind.field()).and_then(Value::as_array_mut) {
                for clip in clips {
                    object(clip, "clip")?.remove("clipSourceId");
                }
            }
        }
        if let Some((from, to)) = placement {
            place_audio_track(&mut row, from, to);
        }
        if let Err(error) =
            crate::assets::check_track_assets(&snapshot.document, &edit.document, &mut row)
        {
            // A save or undo can retire private table grants while the clipboard still owns them.
            let instrument = &row["instrument"];
            if instrument["kind"] != ndms_instruments::aurora_authoring::KIND
                || !instrument["pluginId"].is_null()
                || !instrument["wavetables"].is_array()
            {
                return Err(error);
            }
            restore_aurora_copy(edit, &snapshot.document, &mut row)?;
        }
        let identity = TrackIdentity::from_track(&row);
        if copied_parent.is_none() {
            roots.push(identity.id);
        }
        copies.push(row);
        ids.push(identity);
    }
    edit.tracks_mut()?.splice(insertion..insertion, copies);
    edit.ids.0.splice(insertion..insertion, ids);
    edit.sync_track_sidecars()?;
    if snapshot.document.has_pattern_rows_sidecar() {
        edit.document
            .to_mut()
            .copy_pattern_rows_from(&snapshot.document, &new_positions)?;
    }
    edit.validate_audio_routes = true;
    edit.validate_midi_routes = true;
    Ok(roots)
}

type SendRemap = ([Option<usize>; routing::RETURNS], usize);

fn return_map(
    source: &[Value],
    current: &[Value],
    source_ids: &[TrackId],
    current_ids: &[TrackIdentity],
) -> Result<Option<SendRemap>, SessionError> {
    let previous = source
        .iter()
        .zip(source_ids)
        .filter(|(row, _)| is_return(row));
    let live = current
        .iter()
        .zip(current_ids)
        .filter(|(row, _)| is_return(row));
    let mut old_slots = HashMap::new();
    for (expected, (row, id)) in previous.enumerate() {
        old_slots.insert(*id, routing::return_slot(row, expected)?);
    }
    let mut map = [None; routing::RETURNS];
    let mut count = 0;
    for (expected, (row, track)) in live.enumerate() {
        let new = routing::return_slot(row, expected)?;
        if let Some(&old) = old_slots.get(&track.id) {
            let slot = map
                .get_mut(old)
                .ok_or(SessionError::MalformedField("returnIndex"))?;
            *slot = Some(new);
        }
        count += 1;
    }
    Ok((old_slots.len() != count
        || map[..count.min(map.len())]
            .iter()
            .enumerate()
            .any(|(index, slot)| *slot != Some(index)))
    .then_some((map, count)))
}

fn is_return(row: &Value) -> bool {
    row["type"].as_u64() == Some(2)
}

fn parent(row: &Value) -> Option<usize> {
    row["groupId"]
        .as_u64()
        .and_then(|id| usize::try_from(id).ok())
}

fn flat_bpm(session: &ProjectSession) -> Option<f64> {
    if session.tempo_automated() || session.tempo_overridden() {
        return None;
    }
    let bpm = session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap_or(120.0);
    (bpm.is_finite() && bpm > 0.0).then_some(bpm)
}

fn place_audio_track(track: &mut Value, from: f64, to: f64) {
    let ratio = to / from;
    if let Some(clips) = track.get_mut("audioClips").and_then(Value::as_array_mut) {
        for clip in clips {
            if let Some(time) = clip["retainedTiming"]["startSeconds"].as_f64() {
                clip["startBeat"] = json!(time * to / 60.0);
                continue;
            }
            let warped = clip["warpEnabled"]
                .as_bool()
                .unwrap_or_else(|| clip["warpEnabled"].as_i64().unwrap_or_default() != 0);
            if warped {
                continue;
            }
            scale(clip, &["startBeat"], ratio);
            for name in ["volumeEnvelope", "panEnvelope"] {
                if let Some(points) = clip.get_mut(name).and_then(Value::as_array_mut) {
                    for point in points {
                        scale(point, &["beat"], ratio);
                    }
                }
            }
            for (name, fields) in [
                ("adsr", &["attack", "decay", "release"][..]),
                ("loop", &["begin", "end", "offset", "duration"][..]),
                ("loopTiming", &["offset", "duration"][..]),
            ] {
                if let Some(node) = clip.get_mut(name) {
                    scale(node, fields, ratio);
                }
            }
        }
    }
    if let Some(takes) = track.get_mut("takes").and_then(Value::as_array_mut) {
        for take in takes {
            scale(take, &["originBeat"], ratio);
        }
    }
}

fn scale(row: &mut Value, fields: &[&str], ratio: f64) {
    for field in fields {
        if let Some(slot) = row.get_mut(field)
            && let Some(number) = slot.as_f64()
        {
            *slot = json!(number * ratio);
        }
    }
}
