// SPDX-License-Identifier: AGPL-3.0-only
// Section clip slicing adapted from Nota ClipSectionOps.cpp and ClipHelpers.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod takes;

use std::collections::HashMap;

use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

use super::{END, EPSILON, Region, Remap, array, lanes, number};
use crate::clip_edit::{AudioGeometry, audio_geometry, check_region};
use crate::edit::{Candidate, object, set_number, validate_position, validate_span};
use crate::identity::{ClipIdentity, NoteId};
use crate::{ClipId, ClipKind, SessionError};

#[derive(Clone, Copy)]
struct Span {
    start: f64,
    end: f64,
    rate: Option<f64>,
}

struct Source {
    offset: f64,
    frames: u64,
    rate: f64,
}

pub(crate) struct AudioPlacement {
    span: Span,
    source: Source,
    warp: Option<(f64, f64)>,
    retained: bool,
}

struct Media<'a> {
    document: &'a ProjectDocument,
    files: HashMap<String, AudioGeometry>,
    tempo: TempoMap,
}

impl Media<'_> {
    fn geometry(&mut self, clip: &Value) -> Result<&AudioGeometry, SessionError> {
        let sample = clip["sample"]
            .as_str()
            .ok_or(SessionError::MalformedField("sample"))?;
        match self.files.entry(sample.into()) {
            std::collections::hash_map::Entry::Occupied(item) => Ok(item.into_mut()),
            std::collections::hash_map::Entry::Vacant(item) => {
                Ok(item.insert(audio_geometry(self.document, clip)?))
            }
        }
    }
}

pub(super) fn apply(
    edit: &mut Candidate<'_>,
    remap: &Remap,
    remap_takes: bool,
) -> Result<(), SessionError> {
    let mut media = Media {
        document: &edit.document,
        files: HashMap::new(),
        tempo: TempoMap::from_manifest(&edit.manifest)?,
    };
    let mut take_ids = remap_takes.then(|| takes::Identities::new(&edit.manifest));
    let Some(tracks) = edit
        .manifest
        .get_mut("tracks")
        .and_then(Value::as_array_mut)
    else {
        return Ok(());
    };
    for (track, identity) in tracks.iter_mut().zip(&mut edit.ids.0) {
        if track["frozenState"]
            .as_str()
            .is_some_and(|state| !state.is_empty())
        {
            return Err(SessionError::InvalidEdit(
                "section content cannot remap frozen track audio",
            ));
        }
        let mut copied = Vec::new();
        for kind in [ClipKind::Midi, ClipKind::Audio] {
            let field = kind.field();
            let ids = identity.clips_mut(kind);
            let clips = array(&track[field], field)?;
            if clips.is_empty() {
                continue;
            }
            let mut next_clips = Vec::with_capacity(clips.len());
            let mut next_ids = Vec::with_capacity(ids.len());
            let mut copies = Vec::new();
            for (clip, id) in clips.iter().zip(ids.iter()) {
                let start = number(clip, "startBeat", Some(0.))?;
                validate_position(start)?;
                let mut placement = None;
                let mut length = None;
                let pieces = if start >= remap.to && clip["retainedTiming"].is_null() {
                    vec![Piece::whole(start)]
                } else {
                    let span = match kind {
                        ClipKind::Midi => midi_span(clip, start)?,
                        ClipKind::Audio => {
                            placement = Some(audio_span(&mut media, clip, start, false)?);
                            placement.as_ref().unwrap().span
                        }
                    };
                    length = Some(span.end - span.start);
                    pieces(remap, span, &media.tempo)
                };

                let mut original = Some(id);
                for piece in pieces {
                    let mut row = clip.clone();
                    let mut notes = None;
                    if let Some(audio) = &placement {
                        if audio.retained && (piece.trim.is_some() || piece.shift != 0.) {
                            return Err(SessionError::InvalidEdit(
                                "section content cannot remap retained audio timing",
                            ));
                        }
                        if let Some((from, to)) = piece.trim {
                            slice_audio(&mut row, audio, &media.tempo, from, to)?;
                        }
                    } else if let Some((from, to)) = piece.trim {
                        notes = slice_midi(&mut row, id, start, from, to)?;
                    }
                    if piece.trim.is_some() || piece.shift != 0. {
                        let position = piece.start + piece.shift;
                        let length = piece.trim.map_or_else(
                            || length.expect("moved clip span was calculated"),
                            |(from, to)| to - from,
                        );
                        validate_span(position, length)?;
                        if position + length <= position {
                            return Err(SessionError::InvalidEdit(
                                "remapped clip length is not representable",
                            ));
                        }
                        set_number(&mut row, "startBeat", position, 0.)?;
                    }
                    if piece.copied {
                        object(&mut row, field)?.remove("clipSourceId");
                        copies.push(row);
                        continue;
                    }
                    let id = match (original.take(), notes) {
                        (Some(id), None) => id.clone(),
                        (previous, Some(notes)) => ClipIdentity {
                            id: previous.map_or_else(ClipId::new, |id| id.id),
                            notes,
                        },
                        (None, None) => ClipIdentity::from_clip(&row),
                    };
                    next_ids.push(id);
                    next_clips.push(row);
                }
            }
            if kind == ClipKind::Audio {
                copied.extend(next_clips.len()..next_clips.len() + copies.len());
            }
            next_ids.extend(copies.iter().map(ClipIdentity::from_clip));
            next_clips.extend(copies);
            track[field] = Value::Array(next_clips);
            *ids = next_ids;
        }
        if let Some(take_ids) = &mut take_ids {
            takes::apply(track, &mut media, remap, take_ids, &copied)?;
        }
    }
    Ok(())
}

struct Piece {
    start: f64,
    shift: f64,
    trim: Option<(f64, f64)>,
    copied: bool,
}

impl Piece {
    const fn whole(start: f64) -> Self {
        Self {
            start,
            shift: 0.,
            trim: None,
            copied: false,
        }
    }
}

fn pieces(remap: &Remap, span: Span, tempo: &TempoMap) -> Vec<Piece> {
    let tolerance = |beat: f64| match span.rate {
        Some(rate) if beat.is_finite() => {
            (tempo.beat_at_seconds(tempo.seconds_at(beat) + 1. / rate) - beat).max(EPSILON)
        }
        _ => EPSILON,
    };
    let before = Region::new(0., remap.from, 0.);
    let after = Region::new(remap.to, END, 0.);
    let contains_copy = remap.regions.iter().any(|region| region.copied);
    let ends_before = span.end <= remap.from + tolerance(remap.from);
    if (ends_before && !contains_copy) || span.start >= remap.to - tolerance(remap.to) {
        return vec![Piece::whole(span.start)];
    }
    let mut pieces = Vec::with_capacity(4);
    if ends_before {
        pieces.push(Piece::whole(span.start));
    }
    for region in (!ends_before)
        .then_some(before)
        .into_iter()
        .chain(remap.regions.iter().copied())
        .chain(std::iter::once(after))
    {
        if region.start >= region.end
            || span.end <= region.start + tolerance(region.start)
            || span.start >= region.end - tolerance(region.end)
        {
            continue;
        }
        let from = if span.start >= region.start - tolerance(region.start) {
            span.start
        } else {
            region.start
        };
        let to = if span.end <= region.end + tolerance(region.end) {
            span.end
        } else {
            region.end
        };
        if to <= from + tolerance(from) && (from != span.start || to != span.end) {
            continue;
        }
        let trim = (from != span.start || to != span.end).then_some((from, to));
        pieces.push(Piece {
            start: from,
            shift: region.shift,
            trim,
            copied: region.copied,
        });
    }
    pieces.sort_by(|left, right| left.start.total_cmp(&right.start));
    pieces
}

fn midi_span(clip: &Value, start: f64) -> Result<Span, SessionError> {
    let length = number(clip, "lengthBeats", None)?;
    checked_span(start, length, None)
}

fn checked_span(start: f64, length: f64, rate: Option<f64>) -> Result<Span, SessionError> {
    validate_span(start, length)?;
    let end = start + length;
    if end <= start {
        return Err(SessionError::InvalidEdit("clip end must follow its start"));
    }
    Ok(Span { start, end, rate })
}

fn slice_midi(
    clip: &mut Value,
    identity: &ClipIdentity,
    start: f64,
    from: f64,
    to: f64,
) -> Result<Option<Vec<NoteId>>, SessionError> {
    let (from, to) = (from - start, to - start);
    set_number(clip, "lengthBeats", to - from, 0.)?;
    lanes::slice_envelope(clip, "volumeEnvelope", from, to)?;
    if !clip["loop"].is_null() {
        let previous = number(&clip["loop"], "offset", Some(0.))?;
        set_number(&mut clip["loop"], "offset", previous + from, 0.)?;
        if !clip["loop"]["duration"].is_null() {
            set_number(&mut clip["loop"], "duration", to - from, 0.)?;
        }
        return Ok(None);
    }
    object(clip, "MIDI clip")?.remove("clipSourceId");
    lanes::slice_envelope(clip, "velocityEnvelope", from, to)?;
    lanes::slice_controllers(clip, from, to)?;
    if let Some(events) = clip.get_mut("events").filter(|events| !events.is_null()) {
        let mut selected = Vec::new();
        for event in array(events, "events")? {
            let beat = number(event, "beat", Some(0.))?;
            if (from..to).contains(&beat) {
                let mut event = event.clone();
                set_number(&mut event, "beat", beat - from, 0.)?;
                selected.push(event);
            }
        }
        *events = Value::Array(selected);
    }
    if clip["notes"].is_null() {
        return Ok(None);
    }
    let notes = array(&clip["notes"], "notes")?;
    let mut selected = Vec::new();
    let mut ids = Vec::new();
    for (note, identity) in notes.iter().zip(&identity.notes) {
        let beat = number(note, "start", Some(0.))?;
        // A note belongs to the slice containing its original onset.
        if beat < to && (beat >= from || from == 0.) {
            let mut note = note.clone();
            set_number(&mut note, "start", beat - from, 0.)?;
            selected.push(note);
            ids.push(*identity);
        }
    }
    clip["notes"] = Value::Array(selected);
    Ok(Some(ids))
}

fn audio_span(
    media: &mut Media<'_>,
    clip: &Value,
    start: f64,
    virtual_origin: bool,
) -> Result<AudioPlacement, SessionError> {
    let geometry = *media.geometry(clip)?;
    audio_placement(clip, &geometry, &media.tempo, start, virtual_origin)
}

pub(crate) fn audio_placement(
    clip: &Value,
    geometry: &AudioGeometry,
    tempo: &TempoMap,
    start: f64,
    virtual_origin: bool,
) -> Result<AudioPlacement, SessionError> {
    let offset = number(clip, "sourceOffsetFrames", Some(0.))?;
    let frames = if clip["lengthFrames"].is_null() {
        0
    } else {
        clip["lengthFrames"]
            .as_i64()
            .ok_or(SessionError::MalformedField("lengthFrames"))?
            .max(0) as u64
    };
    check_region(offset, frames, geometry.frames)?;
    let frames = if frames == 0 {
        geometry.frames - offset as u64
    } else {
        frames
    };
    let ratio = (number(clip, "pitchSemitones", Some(0.))? / 12.).exp2();
    let rate = f64::from(geometry.sample_rate) * ratio;
    if !rate.is_finite() || rate <= 0. {
        return Err(SessionError::InvalidEdit("invalid audio clip pitch"));
    }
    let source = Source {
        offset,
        frames,
        rate,
    };
    let warp = warp_window(clip)?;
    let retained = &clip["retainedTiming"];
    let start = if retained.is_null() {
        start
    } else {
        tempo.beat_at_seconds(number(retained, "startSeconds", None)?)
    };
    let duration = if !clip["loop"].is_null() {
        number(&clip["loop"], "duration", None)?
    } else if !retained.is_null() {
        let end = number(retained, "endSeconds", None)?;
        tempo.beat_at_seconds(end) - start
    } else if let Some((from, to)) = warp {
        to - from
    } else {
        tempo.beat_at_seconds(tempo.seconds_at(start) + frames as f64 / rate) - start
    };
    let span = if virtual_origin && start < 0.0 && start.is_finite() {
        checked_span(0.0, duration, Some(rate))?;
        Span {
            start,
            end: start + duration,
            rate: Some(rate),
        }
    } else {
        checked_span(start, duration, Some(rate))?
    };
    Ok(AudioPlacement {
        span,
        source,
        warp,
        retained: !retained.is_null(),
    })
}

impl AudioPlacement {
    pub(crate) fn start(&self) -> f64 {
        self.span.start
    }

    pub(crate) fn end(&self) -> f64 {
        self.span.end
    }

    pub(crate) fn remainder(
        &self,
        original: &Value,
        tempo: &TempoMap,
        from: f64,
        to: f64,
    ) -> Result<Value, SessionError> {
        if self.retained {
            return Err(SessionError::InvalidEdit(
                "consolidation cannot trim retained audio timing",
            ));
        }
        let mut piece = original.clone();
        slice_audio(&mut piece, self, tempo, from, to)?;
        set_number(&mut piece, "startBeat", from, 0.)?;
        Ok(piece)
    }
}

/// Slice the placed repetitions of a Session audio slot with the same source geometry
/// and edge treatment as Arrangement sections.
pub fn slice_session_audio(
    document: &ProjectDocument,
    tempo: &TempoMap,
    slot: &Value,
    placements: impl IntoIterator<Item = (f64, f64, f64)>,
) -> Result<Vec<Value>, SessionError> {
    let mut media = Media {
        document,
        files: HashMap::new(),
        tempo: tempo.clone(),
    };
    let mut pieces = Vec::new();
    for (origin, start, stop) in placements {
        let audio = audio_span(&mut media, slot, origin, true)?;
        let from = start.max(audio.span.start);
        let to = stop.min(audio.span.end);
        if to - from <= EPSILON
            || audio.span.rate.is_some_and(|rate| {
                audio.warp.is_none() && (tempo.seconds_at(to) - tempo.seconds_at(from)) * rate < 1.0
            })
        {
            continue;
        }
        let mut piece = slot.clone();
        slice_audio(&mut piece, &audio, tempo, from, to)?;
        piece["startBeat"] = json!(from);
        // The saved-recording boundary requires the asset's explicit nonzero extent.
        if piece["lengthFrames"].as_u64().unwrap_or(0) == 0 {
            piece["lengthFrames"] = json!(audio.source.frames);
        }
        pieces.push(piece);
    }
    Ok(pieces)
}

fn warp_window(clip: &Value) -> Result<Option<(f64, f64)>, SessionError> {
    if number(clip, "warpEnabled", Some(0.))? == 0. {
        return Ok(None);
    }
    let anchors = array(&clip["warpMarkers"], "warpMarkers")?;
    let total = if anchors.len() >= 2 {
        anchors
            .iter()
            .try_fold(0_f64, |max, marker| -> Result<f64, SessionError> {
                Ok(max.max(number(marker, "beat", None)?))
            })?
    } else {
        number(clip, "warpBeats", None)?
    };
    let mut from = number(clip, "warpPlayStart", Some(0.))?;
    let end = number(clip, "warpPlayEnd", Some(0.))?;
    validate_span(0., total)?;
    let to = if end <= 0. {
        from = 0.;
        total
    } else {
        let minimum = total.min(1e-4);
        from = from.clamp(0., total - minimum);
        end.clamp((from + minimum).min(total), total)
    };
    validate_span(from, to - from)?;
    Ok(Some((from, to)))
}

fn slice_audio(
    clip: &mut Value,
    audio: &AudioPlacement,
    tempo: &TempoMap,
    from: f64,
    to: f64,
) -> Result<(), SessionError> {
    let span = audio.span;
    let begin = from - span.start;
    let finish = to - span.start;
    let cut_head = from > span.start;
    let cut_tail = to < span.end;
    let edges = clip["joinedEdges"].as_u64().unwrap_or(0);
    if edges > 3 {
        return Err(SessionError::MalformedField("joinedEdges"));
    }
    if !clip["loop"].is_null() {
        let offset = number(&clip["loop"], "offset", Some(0.))?;
        set_number(&mut clip["loop"], "offset", offset + begin, 0.)?;
        set_number(&mut clip["loop"], "duration", to - from, 0.)?;
        if clip["loopTiming"].is_null() {
            clip["loopTiming"] = json!({"duration":span.end-span.start,"fades":(!edges & 3)});
        }
        let original = number(&clip["loopTiming"], "offset", Some(0.))?;
        set_number(&mut clip["loopTiming"], "offset", original + begin, 0.)?;
        return Ok(());
    }
    let reverse = clip["reversed"].as_bool().unwrap_or(false);
    if let Some((warp_begin, warp_end)) = audio.warp {
        let (head, tail) = if reverse {
            (warp_end - finish, warp_end - begin)
        } else {
            (warp_begin + begin, warp_begin + finish)
        };
        validate_span(head.max(0.), tail - head)?;
        clip["warpPlayStart"] = json!(head.max(0.));
        clip["warpPlayEnd"] = json!(tail);
    } else {
        let source = &audio.source;
        let source_start = tempo.seconds_at(span.start);
        let frame_at = |beat: f64| {
            let frames = (tempo.seconds_at(beat) - source_start) * source.rate;
            if (frames - frames.round()).abs() < 1e-7 {
                frames.round() as u64
            } else {
                frames as u64
            }
        };
        let head = if cut_head { frame_at(from) } else { 0 };
        let tail = if cut_tail {
            frame_at(to)
        } else {
            source.frames
        };
        if head >= tail || tail > source.frames {
            return Err(SessionError::InvalidEdit(
                "section boundary cannot split the source audio frames",
            ));
        }
        let offset = source.offset
            + if reverse {
                (source.frames - tail) as f64
            } else {
                head as f64
            };
        set_number(clip, "sourceOffsetFrames", offset, 0.)?;
        clip["lengthFrames"] = json!(tail - head);
    }
    object(clip, "audio clip")?.remove("clipSourceId");
    if let Some(adsr) = clip.get_mut("adsr").filter(|adsr| !adsr.is_null()) {
        if cut_head {
            for field in ["attack", "attackCurve", "decay", "decayCurve"] {
                set_number(adsr, field, 0., 0.)?;
            }
        }
        if cut_tail {
            for field in ["release", "releaseCurve"] {
                set_number(adsr, field, 0., 0.)?;
            }
        }
    }
    let clean = edges & !(u64::from(cut_head) | (u64::from(cut_tail) << 1));
    if clean != edges {
        clip["joinedEdges"] = json!(clean);
    }
    lanes::slice_envelope(clip, "volumeEnvelope", begin, finish)?;
    lanes::slice_envelope(clip, "panEnvelope", begin, finish)
}
