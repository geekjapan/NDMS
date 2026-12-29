// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Source-clock retention follows Nota's boundary tempo mapping at ea4778c2.

use ndms_transport::{MeterMap, TempoMap, TempoMapping, TempoPoint, TimeError};
use serde_json::{Value, json};

use super::{automation_owner_mut, insert_lane};
use crate::edit::{Candidate, list, validate_number, validate_position};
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
    let mut media = SessionMedia::new(&edit.document, original.clone());
    for track in edit
        .manifest
        .get_mut("tracks")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let Some(clips) = track.get_mut("audioClips").and_then(Value::as_array_mut) else {
            continue;
        };
        if clips.is_empty() {
            continue;
        }
        for clip in clips {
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
            let after = candidate.map.beat_at_seconds(original.seconds_at(before));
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
        if frozen.is_object() || frozen.as_str().is_some_and(|state| !state.is_empty()) {
            return Err(SessionError::InvalidEdit(
                "unfreeze track audio before tempo mapping",
            ));
        }
        if crate::identity::items(&track["audioClips"])
            .iter()
            .any(|clip| !clip["loop"].is_null())
        {
            return Err(SessionError::InvalidEdit(
                "render looped audio before tempo mapping",
            ));
        }
    }
    Ok(())
}

pub(crate) fn place_for_bpm(manifest: &mut Value, bpm: f64) -> Result<(), SessionError> {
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
    Ok(())
}

pub(crate) fn place_audio_clips(track: &mut Value, from: f64, to: f64) -> Result<(), SessionError> {
    let ratio = to / from;
    if let Some(clips) = track.get_mut("audioClips").and_then(Value::as_array_mut) {
        for clip in clips {
            if let Some(time) = clip["retainedTiming"]["startSeconds"].as_f64() {
                let beat = time * to / 60.0;
                validate_position(beat)?;
                crate::edit::set_number(clip, "startBeat", beat, 0.)?;
                continue;
            }
            let warped = clip["warpEnabled"]
                .as_bool()
                .unwrap_or_else(|| clip["warpEnabled"].as_i64().unwrap_or_default() != 0);
            if warped || !clip["retainedTiming"].is_null() {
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
