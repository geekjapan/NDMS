// SPDX-License-Identifier: AGPL-3.0-only
// Consolidation playback boundaries follow Nota ClipRangeOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::identity::{ClipPosition, items};
use crate::{ClipKind, SessionError, TrackId};

use super::{Candidate, set_number, source_id, validate_note_expression_length, validate_span};

const EDGE: f64 = 1e-6;
const MAX_BEAT: f64 = 100_000_000.;
const MAX_EVENTS: usize = 1_048_576;

struct Source<'a> {
    index: usize,
    clip: &'a Value,
    start: f64,
    end: f64,
}

pub(super) fn apply(
    edit: &mut Candidate<'_>,
    tracks: &[TrackId],
    start: f64,
    end: f64,
) -> Result<(), SessionError> {
    if !start.is_finite() || !end.is_finite() {
        return Err(SessionError::InvalidEdit(
            "consolidation bounds must be finite",
        ));
    }
    let start = start.max(0.);
    validate_span(start, end - start)?;
    if end - start <= 1e-9 || end > MAX_BEAT {
        return Err(SessionError::InvalidEdit(
            "invalid MIDI consolidation range",
        ));
    }
    let tracks = tracks
        .iter()
        .map(|id| edit.track_index(*id))
        .collect::<Result<BTreeSet<_>, _>>()?;
    for track in tracks {
        edit.clip_track(track, ClipKind::Midi)?;
        let mut sources = Vec::new();
        for (index, clip) in rows(&edit.tracks()[track], "midiClips")?.iter().enumerate() {
            let clip_start = number(clip, "startBeat", Some(0.))?;
            let length = number(clip, "lengthBeats", Some(0.))?;
            validate_span(clip_start, length)?;
            let clip_end = clip_start + length;
            if clip_end > start + EDGE && clip_start < end - EDGE {
                if clip_start < start || clip_end > end {
                    return Err(SessionError::InvalidEdit(
                        "MIDI consolidation requires fully covered clips",
                    ));
                }
                sources.push(Source {
                    index,
                    clip,
                    start: clip_start,
                    end: clip_end,
                });
            }
        }
        if sources.is_empty() {
            continue;
        }

        sources.sort_by(|left, right| left.start.total_cmp(&right.start));
        let merged = merge(edit, &sources, start, end)?;
        let mut indexes: Vec<_> = sources.iter().map(|source| source.index).collect();
        indexes.sort_unstable();
        for index in indexes.into_iter().rev() {
            edit.remove_clip(ClipPosition {
                track,
                kind: ClipKind::Midi,
                index,
            })?;
        }
        edit.insert_clip(track, ClipKind::Midi, merged)?;
    }
    Ok(())
}

fn merge(
    edit: &Candidate<'_>,
    sources: &[Source<'_>],
    start: f64,
    end: f64,
) -> Result<Value, SessionError> {
    let extra = extensions(sources[0].clip)?;
    let mut name = None;
    let mut notes = Vec::new();
    for source in sources {
        let clip = source.clip;
        if extensions(clip)? != extra {
            return Err(SessionError::InvalidEdit(
                "MIDI consolidation would lose differing clip metadata",
            ));
        }
        for field in [
            "velocityEnvelope",
            "volumeEnvelope",
            "controllers",
            "events",
        ] {
            if !rows(clip, field)?.is_empty() {
                return Err(SessionError::InvalidEdit(
                    "MIDI consolidation of clips with curves or events is unavailable",
                ));
            }
        }
        if let Some(value) = clip.get("name").filter(|value| !value.is_null()) {
            let value = value
                .as_str()
                .ok_or(SessionError::MalformedField("clip.name"))?;
            if name.is_none() && !value.is_empty() {
                name = Some(value);
            }
        }
        if let Some(group) = source_id(clip)?
            && edit
                .tracks()
                .iter()
                .flat_map(|track| items(&track["midiClips"]))
                .any(|peer| {
                    peer["clipSourceId"].as_u64() == Some(group) && peer["notes"] != clip["notes"]
                })
        {
            return Err(SessionError::InvalidEdit(
                "linked MIDI sources have different notes",
            ));
        }
        let content = rows(clip, "notes")?;
        if content.is_empty() {
            continue;
        }
        if clip["active"].as_bool() != Some(true) {
            return Err(SessionError::InvalidEdit(
                "MIDI consolidation would lose notes in an inactive clip",
            ));
        }
        append_notes(source, content, start, &mut notes)?;
    }

    let mut result = extra;
    result.insert("startBeat".to_owned(), json!(start));
    result.insert("lengthBeats".to_owned(), json!(end - start));
    result.insert("active".to_owned(), json!(true));
    if let Some(name) = name {
        result.insert("name".to_owned(), json!(name));
    }
    result.insert("notes".to_owned(), Value::Array(notes));
    Ok(Value::Object(result))
}

fn append_notes(
    source: &Source<'_>,
    notes: &[Value],
    start: f64,
    output: &mut Vec<Value>,
) -> Result<(), SessionError> {
    let length = source.end - source.start;
    let region = &source.clip["loop"];
    let (begin, period, phase) = if region.is_null() {
        (0., length, 0.)
    } else {
        let begin = number(region, "begin", Some(0.))?;
        let period = number(region, "end", None)? - begin;
        validate_span(begin, period)?;
        if period < EDGE
            || region.as_object().is_none_or(|fields| {
                fields
                    .keys()
                    .any(|key| !matches!(key.as_str(), "begin" | "end" | "offset" | "duration"))
            })
        {
            return Err(SessionError::InvalidEdit("unsupported MIDI loop timing"));
        }
        (
            begin,
            period,
            number(region, "offset", Some(0.))?.rem_euclid(period),
        )
    };
    let occurrences = ((length + phase) / period).ceil();
    if occurrences * notes.len() as f64 > MAX_EVENTS as f64 {
        return Err(SessionError::InvalidEdit(
            "MIDI consolidation exceeds note limit",
        ));
    }
    let mut seen = vec![false; notes.len()];
    for occurrence in 0..occurrences as usize {
        let (offset, local, available) = if occurrence == 0 {
            (phase, 0., period - phase)
        } else {
            (
                0.,
                (occurrence - 1) as f64 * period + period - phase,
                period,
            )
        };
        if local >= length {
            break;
        }
        let low = begin + offset;
        let high = low + (length - local).min(available);
        for (index, note) in notes.iter().enumerate() {
            let onset = number(note, "start", Some(0.))?;
            let duration = number(note, "length", None)?;
            if !(0.0..=MAX_BEAT).contains(&duration)
                || !(note["probability"].is_null() || note["probability"].as_f64() == Some(1.))
            {
                return Err(SessionError::InvalidEdit(
                    "unsupported MIDI note timing or probability",
                ));
            }
            let left = onset.max(low);
            let right = (onset + duration).min(high);
            if right <= left {
                continue;
            }
            if left > onset
                && note["mpe"]
                    .as_object()
                    .is_some_and(|fields| !fields.is_empty())
            {
                return Err(SessionError::InvalidEdit(
                    "MIDI consolidation would shift the onset of a note with expression",
                ));
            }
            let mut moved = note.clone();
            let duration = right - left;
            validate_note_expression_length(note, duration)?;
            let placed = ((source.start + local) + (left - low) - start).max(0.);
            set_number(&mut moved, "start", placed, 0.)?;
            set_number(&mut moved, "length", duration, 0.)?;
            if output.len() == MAX_EVENTS {
                return Err(SessionError::InvalidEdit(
                    "MIDI consolidation exceeds note limit",
                ));
            }
            output.push(moved);
            seen[index] = true;
        }
    }
    if seen.iter().any(|played| !played) {
        return Err(SessionError::InvalidEdit(
            "MIDI consolidation would lose hidden notes",
        ));
    }
    Ok(())
}

fn extensions(clip: &Value) -> Result<Map<String, Value>, SessionError> {
    let object = clip
        .as_object()
        .ok_or(SessionError::MalformedField("MIDI clip"))?;
    Ok(object
        .iter()
        .filter(|(field, _)| {
            !matches!(
                field.as_str(),
                "loop"
                    | "clipSourceId"
                    | "name"
                    | "active"
                    | "startBeat"
                    | "lengthBeats"
                    | "notes"
                    | "velocityEnvelope"
                    | "volumeEnvelope"
                    | "controllers"
                    | "events"
            )
        })
        .map(|(field, value)| (field.clone(), value.clone()))
        .collect())
}

fn rows<'a>(value: &'a Value, field: &'static str) -> Result<&'a [Value], SessionError> {
    if value[field].is_null() {
        return Ok(&[]);
    }
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .ok_or(SessionError::MalformedField(field))
}

fn number(value: &Value, field: &'static str, default: Option<f64>) -> Result<f64, SessionError> {
    value
        .get(field)
        .and_then(Value::as_f64)
        .or_else(|| value[field].is_null().then_some(default).flatten())
        .filter(|number| number.is_finite())
        .ok_or(SessionError::MalformedField(field))
}
