// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Source-clock retention follows Nota's boundary tempo mapping at ea4778c2.

use std::{borrow::Cow, collections::BTreeSet};

use ndms_engine::freeze_blob::{FrozenState, Mapping, capture_profile};
use ndms_project::ProjectDocument;
use ndms_transport::{MeterMap, TempoMap, TempoMapping, TempoPoint, TimeError};
use serde_json::{Value, json};

use super::{automation_owner_mut, insert_lane};
use crate::edit::{Candidate, list, set_number, validate_number, validate_position};
use crate::{SessionError, SessionMedia};

pub(crate) fn apply(
    edit: &mut Candidate<'_>,
    beat: f64,
    seconds: f64,
    sample_rate: u32,
) -> Result<(), SessionError> {
    validate_position(beat)?;
    if sample_rate == 0 {
        return Err(TimeError::SampleRate.into());
    }
    let meter = MeterMap::from_manifest(&edit.manifest)?;
    let next_bar = meter.beat_at_bar(meter.bar_at_beat(beat).saturating_add(1));
    let original = TempoMap::from_manifest(&edit.manifest)?;
    let mapping = TempoMapping::new(&edit.manifest, beat, next_bar)?;
    let Some((_, candidate)) = mapping.preview(seconds, sample_rate) else {
        return Err(TimeError::Tempo.into());
    };
    edit.automation_resumes
        .insert(super::overrides::ManualTarget::Tempo);
    let Some(candidate) = candidate else {
        return Ok(());
    };
    validate_audio(&edit.manifest)?;
    let flat_bpm = edit.manifest["transport"]["bpm"].as_f64().unwrap_or(120.0);
    let source_points = if original.has_tempo_lane() {
        point_rows(mapping.source())
    } else {
        json!([])
    };
    let source = capture_profile(&edit.manifest, f64::from(sample_rate), 0.)
        .ok_or(SessionError::InvalidEdit("invalid tempo mapping source"))?;
    retain_frozen(
        &mut edit.document,
        &mut edit.manifest,
        flat_bpm,
        source.as_ref(),
        true,
    )?;
    let mut media = SessionMedia::new(&edit.document, original.clone());
    for track in edit
        .manifest
        .get_mut("tracks")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let frozen = track["type"].as_i64().unwrap_or(0) == 0
            && track["frozenState"].as_str().is_some_and(|s| !s.is_empty());
        let clips = track.get_mut("audioClips").and_then(Value::as_array_mut);
        if !frozen && clips.as_ref().is_none_or(|clips| clips.is_empty()) {
            continue;
        }
        for clip in clips.into_iter().flatten() {
            media.retain_mapping_clock(clip, &candidate.map, flat_bpm, &source_points)?;
        }
        for take in track
            .get_mut("takes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let before = take["originBeat"]
                .as_f64()
                .ok_or(SessionError::MalformedField("originBeat"))?;
            let seconds = original.seconds_at(before);
            let after = candidate.map.beat_at_seconds(seconds);
            validate_number(after, -1e8, 1e8, "invalid take position for tempo mapping")?;
            take["originBeat"] = json!(after);
        }
    }
    let owner = automation_owner_mut(&mut edit.manifest, None)?;
    let points = point_rows(&candidate.points);
    if owner["automation"].is_null() {
        insert_lane(
            owner,
            json!({"target":6,"deviceIndex":-1,"paramIndex":-1,"points":points}),
        )?;
        return Ok(());
    }
    let mut lanes = list(owner, "automation")?
        .iter_mut()
        .filter(|lane| lane["target"].as_i64() == Some(6));
    if let Some(lane) = lanes.next() {
        if lanes.next().is_some() {
            return Err(SessionError::InvalidEdit(
                "tempo mapping requires one master tempo lane",
            ));
        }
        lane["points"] = points;
    } else {
        insert_lane(
            owner,
            json!({"target":6,"deviceIndex":-1,"paramIndex":-1,"points":points}),
        )?;
    }
    Ok(())
}

fn point_rows(points: &[TempoPoint]) -> Value {
    Value::Array(points.iter().map(|point| {
        json!({"beat":point.beat,"value":point.bpm as f32,"curve":point.curve as f32})
    }).collect())
}

pub(crate) fn validate_audio(manifest: &Value) -> Result<(), SessionError> {
    for track in crate::identity::items(&manifest["tracks"]) {
        let frozen = &track["frozenState"];
        if !frozen.is_null() && !frozen.is_string() {
            return Err(SessionError::MalformedField("frozenState"));
        }
        for clip in crate::identity::items(&track["audioClips"]) {
            let region = &clip["loop"];
            if !region.is_null() {
                let begin = region["begin"].as_f64().unwrap_or(0.);
                if begin < 0.
                    || region["end"].as_f64().is_none_or(|end| end <= begin)
                    || region["duration"]
                        .as_f64()
                        .is_none_or(|duration| duration <= 0.)
                {
                    return Err(SessionError::InvalidEdit(
                        "invalid audio loop for tempo mapping",
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn place_for_bpm(
    document: &mut Cow<'_, ProjectDocument>,
    manifest: &mut Value,
    bpm: f64,
) -> Result<(), SessionError> {
    let clock = TempoMap::from_manifest(manifest)?;
    let from = clock.bpm_at(0.);
    if clock.has_tempo_lane() || from == bpm {
        return Ok(());
    }
    if let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) {
        for track in tracks {
            place_audio_clips(track, from, bpm)?;
        }
    }
    retain_frozen(document, manifest, from, None, false)
}

/// `document` as it plays while a hand moves its tempo. Audio that keeps its own time stays at
/// its second, unless the hand leads over a Tempo lane: EngineTempoPlacement.cpp 51-83.
pub fn at_hand_tempo(
    document: ProjectDocument,
    bpm: f64,
    leads_lane: bool,
) -> Result<ProjectDocument, SessionError> {
    let mut manifest = document.manifest().clone();
    let mut document = Cow::Owned(document);
    if !leads_lane {
        place_for_bpm(&mut document, &mut manifest, bpm)?;
    }
    manifest["transport"]["bpm"] = json!(bpm);
    for lane in manifest
        .pointer_mut("/master/automation")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter(|lane| lane["target"] == 6)
    {
        lane["points"] = json!([]);
    }
    if leads_lane {
        place_starts(&mut manifest, None)?;
    }
    Ok(document.with_manifest(manifest)?)
}

fn retain_frozen(
    document: &mut Cow<'_, ProjectDocument>,
    manifest: &mut Value,
    bpm: f64,
    source: Option<&Mapping>,
    map_grid: bool,
) -> Result<(), SessionError> {
    let mut replaced = BTreeSet::new();
    if let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) {
        for (index, track) in tracks.iter_mut().enumerate() {
            if let Some(reference) = track["frozenState"].as_str().filter(|s| !s.is_empty())
                && track["type"].as_i64().unwrap_or(0) == 0
                && (map_grid
                    || track["audioClips"].as_array().is_some_and(|clips| {
                        !clips.is_empty() && clips.iter().all(|clip| !warped(clip))
                    }))
                && let Some(state) = FrozenState::retain_clock(
                    document, index, reference, bpm, source,
                )
                .map_err(|_| SessionError::InvalidEdit("cannot preserve frozen audio timing"))?
            {
                let (next, name, _) = document.with_retained_plugin_state(state.bytes())?;
                replaced.insert(reference.to_owned());
                *document = Cow::Owned(next);
                track["frozenState"] = Value::String(name);
            }
        }
    }
    if !replaced.is_empty() {
        document
            .to_mut()
            .prune_staged_plugin_states(manifest, replaced);
    }
    Ok(())
}

pub(crate) fn place_audio_clips(track: &mut Value, from: f64, to: f64) -> Result<(), SessionError> {
    let ratio = to / from;
    if let Some(clips) = track.get_mut("audioClips").and_then(Value::as_array_mut) {
        for clip in clips {
            if let Some(time) = clip["retainedTiming"]["startSeconds"].as_f64() {
                let beat = time * to / 60.0;
                validate_position(beat)?;
                set_number(clip, "startBeat", beat, 0.)?;
                continue;
            }
            if !keeps_time(clip) {
                continue;
            }
            scale_beats(clip, &["startBeat"], ratio)?;
            for name in ["volumeEnvelope", "panEnvelope"] {
                if let Some(points) = clip.get_mut(name).and_then(Value::as_array_mut) {
                    for point in points {
                        scale_beats(point, &["beat"], ratio)?;
                    }
                }
            }
            for (name, fields) in [
                ("adsr", &["attack", "decay", "release"][..]),
                ("loop", &["begin", "end", "offset", "duration"][..]),
                ("loopTiming", &["offset", "duration"][..]),
            ] {
                if let Some(node) = clip.get_mut(name) {
                    scale_beats(node, fields, ratio)?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn scale_beats(
    row: &mut Value,
    fields: &[&str],
    ratio: f64,
) -> Result<(), SessionError> {
    for field in fields {
        if let Some(slot) = row.get_mut(field)
            && let Some(number) = slot.as_f64()
        {
            let scaled = number * ratio;
            if !scaled.is_finite() {
                return Err(SessionError::InvalidEdit(
                    "audio position exceeds the tempo range",
                ));
            }
            if number != scaled {
                *slot = json!(scaled);
            }
        }
    }
    Ok(())
}

fn warped(clip: &Value) -> bool {
    clip["warpEnabled"]
        .as_bool()
        .unwrap_or_else(|| clip["warpEnabled"].as_i64().unwrap_or_default() != 0)
}

fn keeps_time(clip: &Value) -> bool {
    !warped(clip) && clip["retainedTiming"].is_null()
}

pub(super) fn edit_lane(
    candidate: &mut Candidate<'_>,
    tempo: bool,
    edit: impl FnOnce(&mut Value) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    let manifest = &mut candidate.manifest;
    if !tempo {
        return edit(manifest);
    }
    let from = TempoMap::from_manifest(manifest)?;
    edit(manifest)?;
    let target = super::overrides::ManualTarget::Tempo;
    if candidate
        .automation_overrides
        .is_some_and(|held| held.contains(&target))
        && !candidate.automation_resumes.contains(&target)
    {
        TempoMap::from_manifest(manifest)?;
        return Ok(());
    }
    place_starts(manifest, Some(from))
}

pub(super) fn place_starts(
    manifest: &mut Value,
    from: Option<TempoMap>,
) -> Result<(), SessionError> {
    let to = TempoMap::from_manifest(manifest)?;
    if from.as_ref() == Some(&to) {
        return Ok(());
    }
    let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    if !tracks.iter().any(|track| {
        track["audioClips"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
            || from.is_some()
                && track["takes"]
                    .as_array()
                    .is_some_and(|rows| !rows.is_empty())
    }) {
        return Ok(());
    }
    for track in tracks {
        for clip in track
            .get_mut("audioClips")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let seconds = if !clip["retainedTiming"].is_null() {
                clip["retainedTiming"]["startSeconds"]
                    .as_f64()
                    .ok_or(SessionError::MalformedField("startSeconds"))?
            } else if let Some(from) = &from
                && keeps_time(clip)
                && let Some(beat) = clip["startBeat"].as_f64()
            {
                from.seconds_at(beat)
            } else {
                continue;
            };
            let beat = to.beat_at_seconds(seconds);
            validate_position(beat)?;
            set_number(clip, "startBeat", beat, 0.)?;
        }
        if let Some(from) = &from {
            for take in track
                .get_mut("takes")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                let Some(beat) = take["originBeat"].as_f64() else {
                    continue;
                };
                let updated = to.beat_at_seconds(from.seconds_at(beat));
                validate_number(updated, -1e8, 1e8, "invalid take position after tempo edit")?;
                set_number(take, "originBeat", updated, 0.)?;
            }
        }
    }
    Ok(())
}
