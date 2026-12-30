// SPDX-License-Identifier: AGPL-3.0-only
// Consolidation playback boundaries follow Nota ClipRangeOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::identity::{ClipIdentity, items};
use crate::section_edit::{ClipEnvelope, ControllerMerge, slice_controllers, slice_envelope};
use crate::{ClipKind, SessionError, TrackId};

use super::{
    Candidate, list, set_number, source_id, validate_note_expression_length, validate_span,
};

const EDGE: f64 = 1e-6;
const MAX_BEAT: f64 = 100_000_000.;
const MAX_EVENTS: usize = 1_048_576;

struct Source<'a> {
    index: usize,
    clip: &'a Value,
    active: bool,
    start: f64,
    end: f64,
    loop_timing: Option<LoopTiming>,
}

struct LoopTiming {
    begin: f64,
    period: f64,
    offset: f64,
}

/// One pass of the source: it plays from `source` at `begin` to `end` beats into the clip.
struct Pass {
    begin: f64,
    end: f64,
    source: f64,
}

impl LoopTiming {
    /// The pass containing `beat`. This is Nota's `ClipLoopRegion::occurrence`, to the last digit.
    fn pass(&self, duration: f64, beat: f64) -> Option<Pass> {
        if beat >= duration {
            return None;
        }
        let phase = self.offset.rem_euclid(self.period);
        let first_end = self.period - phase;
        if beat < first_end {
            return Some(Pass {
                begin: 0.,
                end: duration.min(first_end),
                source: self.begin + phase,
            });
        }
        let index = ((beat - first_end) / self.period).floor();
        let at = |index: f64| index.mul_add(self.period, first_end);
        let (mut begin, mut end) = (at(index), at(index + 1.));
        if begin > beat {
            (begin, end) = (at(index - 1.), begin);
        } else if end <= beat {
            (begin, end) = (end, at(index + 2.));
        }
        (begin <= beat && beat < end).then(|| Pass {
            begin,
            end: duration.min(end),
            source: self.begin,
        })
    }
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
                sources.push(Source {
                    index,
                    clip,
                    active: clip["active"]
                        .as_bool()
                        .ok_or(SessionError::MalformedField("clip.active"))?,
                    start: clip_start,
                    end: clip_end,
                    loop_timing: loop_timing(clip)?,
                });
            }
        }
        if sources.is_empty() {
            continue;
        }

        sources.sort_by(|left, right| left.start.total_cmp(&right.start));
        let merged = merge(edit, &sources, start, end)?;
        sources.sort_unstable_by_key(|source| source.index);
        let replacements = sources
            .into_iter()
            .map(|source| {
                let mut pieces = Vec::new();
                if source.start < start {
                    pieces.push(remainder(&source, source.start, start)?);
                }
                if source.end > end {
                    pieces.push(remainder(&source, end, source.end)?);
                }
                Ok((source.index, pieces))
            })
            .collect::<Result<Vec<_>, SessionError>>()?;
        let clips = list(&mut edit.manifest["tracks"][track], ClipKind::Midi.field())?;
        let identities = edit.ids.0[track].clips_mut(ClipKind::Midi);
        for (index, pieces) in replacements.into_iter().rev() {
            let new_ids = pieces
                .iter()
                .map(ClipIdentity::from_clip)
                .collect::<Vec<_>>();
            clips.splice(index..=index, pieces);
            identities.splice(index..=index, new_ids);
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
    // A deactivated clip is cut and can give its name, but it adds no sound (ClipRangeOps.cpp:517-541).
    let audible = || sources.iter().filter(|source| source.active);
    let extra = extensions(audible().next().unwrap_or(&sources[0]).clip)?;
    let mut name = None;
    let mut notes = Vec::new();
    let mut events = Vec::new();
    let mut controllers = ControllerMerge::default();
    let mut volume = Vec::new();
    let mut cursor = start;
    let has_volume = audible().any(|source| !items(&source.clip["volumeEnvelope"]).is_empty());
    let unity = |at: f64| json!({"beat":at-start,"value":1.});
    for source in sources {
        let clip = source.clip;
        if let Some(value) = clip.get("name").filter(|value| !value.is_null()) {
            let value = value
                .as_str()
                .ok_or(SessionError::MalformedField("clip.name"))?;
            if name.is_none() && !value.is_empty() {
                name = Some(value);
            }
        }
        if !source.active {
            continue;
        }
        if extensions(clip)? != extra {
            return Err(SessionError::InvalidEdit(
                "MIDI consolidation would lose differing clip metadata",
            ));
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
        let source_notes = rows(clip, "notes")?;
        let discrete = rows(clip, "events")?;
        if !rows(clip, "velocityEnvelope")?.is_empty() && source_notes.is_empty() {
            return Err(SessionError::InvalidEdit(
                "MIDI consolidation would lose a velocity envelope without notes",
            ));
        }
        let a = source.start.max(start);
        let b = source.end.min(end);
        controllers.append(clip, source.start, start, a..b)?;
        let envelope = ClipEnvelope::read(clip, "volumeEnvelope")?;
        let volume_start = a.max(cursor);
        if has_volume && b > volume_start {
            if volume_start > cursor {
                volume.extend([unity(cursor), unity(volume_start)]);
            }
            envelope.append_volume(&mut volume, source.start, start, volume_start, b);
            cursor = b;
        }
        if !source_notes.is_empty() || !discrete.is_empty() {
            append_occurrences(source, start, end, &mut notes, &mut events)?;
        }
    }

    let mut result = extra;
    result.insert("startBeat".to_owned(), json!(start));
    result.insert("lengthBeats".to_owned(), json!(end - start));
    result.insert("active".to_owned(), json!(true));
    if let Some(name) = name {
        result.insert("name".to_owned(), json!(name));
    }
    result.insert("notes".to_owned(), Value::Array(notes));
    if !events.is_empty() {
        events.sort_by(|a, b| {
            a["beat"]
                .as_f64()
                .unwrap_or(0.)
                .total_cmp(&b["beat"].as_f64().unwrap_or(0.))
        });
        result.insert("events".to_owned(), Value::Array(events));
    }
    if has_volume {
        if cursor < end {
            volume.extend([unity(cursor), unity(end)]);
        }
        result.insert("volumeEnvelope".to_owned(), Value::Array(volume));
    }
    let controllers = controllers.finish();
    if !controllers.is_empty() {
        result.insert("controllers".to_owned(), Value::Array(controllers));
    }
    Ok(Value::Object(result))
}

fn loop_timing(clip: &Value) -> Result<Option<LoopTiming>, SessionError> {
    let region = &clip["loop"];
    if region.is_null() {
        return Ok(None);
    }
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
    if !region["duration"].is_null() {
        validate_span(0., number(region, "duration", None)?)?;
    }
    Ok(Some(LoopTiming {
        begin,
        period,
        offset: number(region, "offset", Some(0.))?,
    }))
}

fn remainder(source: &Source<'_>, start: f64, end: f64) -> Result<Value, SessionError> {
    let mut clip = source.clip.clone();
    let length = end - start;
    let local_start = start - source.start;
    set_number(&mut clip, "startBeat", start, 0.)?;
    set_number(&mut clip, "lengthBeats", length, 0.)?;
    slice_envelope(&mut clip, "volumeEnvelope", local_start, end - source.start)?;
    if let Some(timing) = &source.loop_timing {
        let offset = timing.offset + local_start;
        if !offset.is_finite() {
            return Err(SessionError::InvalidEdit("clip loop offset is not finite"));
        }
        set_number(&mut clip["loop"], "offset", offset, 0.)?;
        if !clip["loop"]["duration"].is_null() {
            set_number(&mut clip["loop"], "duration", length, 0.)?;
        }
    } else {
        slice_envelope(
            &mut clip,
            "velocityEnvelope",
            local_start,
            end - source.start,
        )?;
        slice_controllers(&mut clip, local_start, end - source.start)?;
        let fields = super::object(&mut clip, "MIDI clip")?;
        fields.remove("clipSourceId");
        for (field, time) in [("notes", "start"), ("events", "beat")] {
            let Some(Value::Array(rows)) = fields.get_mut(field) else {
                continue;
            };
            let mut retained = Vec::new();
            for mut row in std::mem::take(rows) {
                let onset = number(&row, time, Some(0.))?;
                let beat = source.start + onset;
                if start == source.start && beat < end {
                    retained.push(row);
                } else if end == source.end && beat >= start {
                    set_number(&mut row, time, (onset - local_start).max(0.), 0.)?;
                    retained.push(row);
                }
            }
            *rows = retained;
        }
    }
    Ok(clip)
}

fn append_occurrences(
    source: &Source<'_>,
    start: f64,
    end: f64,
    output: &mut Vec<Value>,
    events: &mut Vec<Value>,
) -> Result<(), SessionError> {
    let notes = rows(source.clip, "notes")?;
    let discrete = rows(source.clip, "events")?;
    let length = number(source.clip, "lengthBeats", Some(0.))?;
    let clip_end = source.end.min(end);
    let range_end = clip_end - source.start;
    let has_left = source.start < start;
    let has_right = source.end > end;
    let mut cursor = (start - source.start).max(0.);
    let passes = source.loop_timing.as_ref().map_or(1., |timing| {
        ((range_end - cursor) / timing.period).ceil() + 1.
    });
    if passes * (notes.len() + discrete.len()) as f64 > MAX_EVENTS as f64 {
        return Err(SessionError::InvalidEdit(
            "MIDI consolidation exceeds event limit",
        ));
    }
    let retained = |onset: f64| {
        if source.loop_timing.is_some() {
            has_left || has_right
        } else {
            let beat = source.start + onset;
            (has_left && beat < start) || (has_right && beat >= end)
        }
    };
    let mut timed_events = Vec::with_capacity(discrete.len());
    for event in discrete {
        let beat = number(event, "beat", Some(0.))?;
        if !event.is_object() || !(0.0..=MAX_BEAT).contains(&beat) {
            return Err(SessionError::MalformedField("MIDI event"));
        }
        timed_events.push((event, beat, retained(beat)));
    }
    let velocity = ClipEnvelope::read(source.clip, "velocityEnvelope")?;
    let mut timings = Vec::with_capacity(notes.len());
    let mut seen = Vec::with_capacity(notes.len());
    for note in notes {
        let onset = number(note, "start", Some(0.))?;
        let duration = number(note, "length", None)?;
        if !(0.0..=MAX_BEAT).contains(&duration)
            || !(note["probability"].is_null() || note["probability"].as_f64() == Some(1.))
        {
            return Err(SessionError::InvalidEdit(
                "unsupported MIDI note timing or probability",
            ));
        }
        let scaled = velocity
            .gain(onset)
            .map(|gain| {
                let velocity = number(note, "velocity", Some(1.))?;
                if !(0.0..=1.0).contains(&velocity) {
                    return Err(SessionError::MalformedField("velocity"));
                }
                Ok(f64::from(velocity as f32 * gain))
            })
            .transpose()?;
        timings.push((onset, duration, scaled));
        seen.push(retained(onset));
    }
    while cursor < range_end {
        let pass = match &source.loop_timing {
            Some(timing) => timing.pass(length, cursor),
            None => Some(Pass {
                begin: 0.,
                end: length,
                source: 0.,
            }),
        };
        let Some(pass) = pass else { break };
        cursor = pass.end;
        // The order of these sums decides the last digit, which playback rounds down to a frame.
        let origin = source.start + pass.begin - pass.source;
        let source_end = pass.source + (pass.end - pass.begin);
        let pass_end = clip_end.min(source.start + pass.end);
        let low = pass.source;
        let high = low + (pass.end.min(range_end) - pass.begin);
        for (event, onset, kept) in &mut timed_events {
            let beat = source.start + pass.begin + (*onset - low);
            if !(low..=high).contains(onset)
                || beat < start
                || beat > end
                || (has_right && beat == end)
            {
                continue;
            }
            let mut moved = (*event).clone();
            set_number(&mut moved, "beat", beat - start, 0.)?;
            if events.len() + output.len() == MAX_EVENTS {
                return Err(SessionError::InvalidEdit(
                    "MIDI consolidation exceeds event limit",
                ));
            }
            events.push(moved);
            *kept = true;
        }
        for (index, (note, &(onset, duration, scaled))) in notes.iter().zip(&timings).enumerate() {
            let left = onset.max(low);
            let beat = origin + left;
            let duration = (origin + onset + duration).min(pass_end) - beat;
            // A repeat may round to just before the range, or to just before a cut whose other
            // side repeats it again.
            let edge = if source.loop_timing.is_some() {
                EDGE
            } else {
                0.
            };
            let last = if has_right { end - edge } else { end };
            if onset >= source_end || duration <= 0. || beat < start - edge || beat >= last {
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
            validate_note_expression_length(note, duration)?;
            set_number(&mut moved, "start", (beat - start).max(0.), 0.)?;
            set_number(&mut moved, "length", duration, 0.)?;
            if let Some(value) = scaled {
                set_number(&mut moved, "velocity", value, 1.)?;
            }
            if events.len() + output.len() == MAX_EVENTS {
                return Err(SessionError::InvalidEdit(
                    "MIDI consolidation exceeds event limit",
                ));
            }
            output.push(moved);
            seen[index] = true;
        }
        if source.loop_timing.is_none() {
            break;
        }
    }
    if seen.iter().any(|played| !played) || timed_events.iter().any(|(_, _, kept)| !kept) {
        return Err(SessionError::InvalidEdit(
            "MIDI consolidation would lose hidden notes or events",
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
