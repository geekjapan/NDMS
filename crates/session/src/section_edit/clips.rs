// SPDX-License-Identifier: AGPL-3.0-only
// Section clip slicing adapted from Nota ClipSectionOps.cpp and ClipHelpers.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod takes;

use std::{borrow::Cow, collections::HashMap};

use ndms_project::ProjectDocument;
use ndms_transport::{TempoMap, TempoPoint};
use serde_json::{Value, json};

use super::{END, EPSILON, Region, Remap, array, lanes, number};
use crate::audio_clock::whole_frames;
use crate::audio_region::keep_marked_region;
use crate::clip_edit::{AudioGeometry, audio_geometry, played_frames};
use crate::edit::{Candidate, object, set_number, validate_position, validate_span};
use crate::identity::ClipIdentity;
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

/// Source geometry is validated once per sample for the whole edit.
pub struct Media<'a> {
    pub(crate) document: &'a ProjectDocument,
    files: HashMap<String, AudioGeometry>,
    tempo: TempoMap,
    playback: Option<&'a TempoMap>,
}

impl<'a> Media<'a> {
    pub fn new(document: &'a ProjectDocument, tempo: TempoMap) -> Self {
        Self {
            document,
            files: HashMap::new(),
            tempo,
            playback: None,
        }
    }

    /// A manual tempo override changes played spans without editing the saved lane.
    pub fn set_playback_clock(&mut self, clock: &'a TempoMap) {
        self.playback = Some(clock);
    }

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
    let mut media = Media::new(&edit.document, edit.audio_clock()?);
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
                        if let Some((from, to)) = piece.trim {
                            slice_audio(
                                &mut row,
                                audio,
                                &media.tempo,
                                from,
                                to,
                                AudioSlice::Section,
                            )?;
                        }
                    } else if let Some((from, to)) = piece.trim {
                        notes = slice_midi(&mut row, start, from, to, false)?.map(|indices| {
                            indices.into_iter().map(|index| id.notes[index]).collect()
                        });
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
                        // Kept timing says when the whole clip plays, so a moved or cut piece
                        // follows the project from here on. The length of a loop is not part of
                        // that (retainedGeometryChanged, Track.h:142).
                        if row["loop"].is_null() || position != start {
                            object(&mut row, field)?.remove("retainedTiming");
                        }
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

impl Media<'_> {
    /// None leaves the clip and identity unchanged. An empty vector means full replacement.
    pub fn overwrite_remainders(
        &mut self,
        clip: &Value,
        kind: ClipKind,
        start_beat: f64,
        end_beat: f64,
    ) -> Result<Option<Vec<Value>>, SessionError> {
        self.overwrite_clip(clip, kind, start_beat, end_beat, AudioSlice::Overwrite)
    }

    pub(crate) fn overwrite_comp_remainders(
        &mut self,
        clip: &Value,
        start_beat: f64,
        end_beat: f64,
    ) -> Result<Option<Vec<Value>>, SessionError> {
        self.overwrite_clip(
            clip,
            ClipKind::Audio,
            start_beat,
            end_beat,
            AudioSlice::Comp,
        )
    }

    fn overwrite_clip(
        &mut self,
        clip: &Value,
        kind: ClipKind,
        start_beat: f64,
        end_beat: f64,
        mode: AudioSlice,
    ) -> Result<Option<Vec<Value>>, SessionError> {
        checked_span(start_beat, end_beat - start_beat, None)?;
        let start = number(clip, "startBeat", Some(0.))?;
        validate_position(start)?;
        if start >= end_beat - EPSILON && clip["retainedTiming"].is_null() {
            return Ok(None);
        }
        let audio = if kind == ClipKind::Audio {
            Some(audio_span(self, clip, start, false)?)
        } else {
            None
        };
        let span = match &audio {
            Some(placement) => placement.span,
            None => midi_span(clip, start)?,
        };
        if span.end <= start_beat + EPSILON || span.start >= end_beat - EPSILON {
            return Ok(None);
        }
        let mut remainders = Vec::with_capacity(2);
        for (from, to) in [(span.start, start_beat), (end_beat, span.end)] {
            if to - from <= EPSILON {
                continue;
            }
            let mut piece = clip.clone();
            if let Some(placement) = &audio {
                if !slice_audio(&mut piece, placement, &self.tempo, from, to, mode)? {
                    continue;
                }
            } else {
                // Nota's right carve retains onsets at or after the cut even beyond the clip end.
                slice_midi(&mut piece, start, from, to, from > span.start)?;
            }
            set_number(&mut piece, "startBeat", from, 0.)?;
            remainders.push(piece);
        }
        Ok(Some(remainders))
    }
}

pub(crate) struct ArrangementClip {
    pub(crate) start: f64,
    pub(crate) end: f64,
    audio: Option<AudioPlacement>,
}

impl Media<'_> {
    /// Arrangement placement from cached source geometry, without loading the sample.
    pub fn arrangement_audio_extent(
        clip: &Value,
        tempo: &TempoMap,
        source: Option<(u64, u32)>,
    ) -> Result<Option<std::ops::Range<f64>>, SessionError> {
        let start = number(clip, "startBeat", Some(0.))?;
        validate_position(start)?;
        if let Some((frames, sample_rate)) = source {
            let audio = audio_placement(
                clip,
                &AudioGeometry {
                    frames,
                    sample_rate,
                },
                tempo,
                start,
                false,
            )?;
            return Ok(Some(audio.start()..audio.end()));
        }
        let Some((start, duration)) =
            audio_timing_override(clip, tempo, start, warp_window(clip)?)?
        else {
            return Ok(None);
        };
        let span = checked_span(start, duration, None)?;
        Ok(Some(span.start..span.end))
    }

    /// A clip that keeps its own timing, as the ordinary clip that sounds the same. A copy of a
    /// range cuts its pieces from this one.
    pub(crate) fn heard_clip<'c>(
        &mut self,
        clip: &'c Value,
        kind: ClipKind,
    ) -> Result<Cow<'c, Value>, SessionError> {
        if kind != ClipKind::Audio || clip["retainedTiming"].is_null() {
            return Ok(Cow::Borrowed(clip));
        }
        let frames = self.geometry(clip)?.frames as usize;
        let tempo = self.playback.unwrap_or(&self.tempo);
        ndms_clip::on_project_clock(clip, frames, tempo)
            .map(Cow::Owned)
            .map_err(|_| SessionError::MalformedField("retainedTiming"))
    }

    pub(crate) fn arrangement_rounding_seconds(
        &self,
        slice: &Value,
        span: &ArrangementClip,
        from: f64,
        to: f64,
    ) -> f64 {
        let Some(audio) = &span.audio else {
            return 0.;
        };
        if (from == span.start && to == span.end)
            || audio.warp.is_some()
            || audio.retained
            || !slice["loop"].is_null()
        {
            return 0.;
        }
        let clock = self.playback.unwrap_or(&self.tempo);
        let rate = audio.source.rate;
        let actual_seconds = slice["lengthFrames"].as_u64().unwrap_or(0) as f64 / rate;
        let requested_seconds = clock.seconds_at(to) - clock.seconds_at(from);
        (requested_seconds - actual_seconds).clamp(0., 1. / rate)
    }

    pub(crate) fn arrangement_clip(
        &mut self,
        clip: &Value,
        kind: ClipKind,
        before: f64,
    ) -> Result<Option<ArrangementClip>, SessionError> {
        let start = number(clip, "startBeat", Some(0.))?;
        validate_position(start)?;
        if start >= before - EPSILON && clip["retainedTiming"].is_null() {
            return Ok(None);
        }
        let audio = if kind == ClipKind::Audio {
            let geometry = *self.geometry(clip)?;
            let tempo = self.playback.unwrap_or(&self.tempo);
            Some(audio_placement(clip, &geometry, tempo, start, false)?)
        } else {
            None
        };
        let span = match &audio {
            Some(audio) => audio.span,
            None => midi_span(clip, start)?,
        };
        Ok(Some(ArrangementClip {
            start: span.start,
            end: span.end,
            audio,
        }))
    }

    pub(crate) fn arrangement_slice(
        &self,
        original: &Value,
        span: &ArrangementClip,
        from: f64,
        to: f64,
        remainder: bool,
    ) -> Result<(Value, Option<Vec<usize>>), SessionError> {
        checked_span(from, to - from, None)?;
        let mut piece = original.clone();
        let mut notes = None;
        if from != span.start || to != span.end {
            if let Some(audio) = &span.audio {
                if let Some((low, high)) = audio.warp
                    && !audio.retained
                    && piece["loop"].is_null()
                    && piece["warpSourceWindow"].is_null()
                {
                    piece["warpSourceWindow"] = json!({
                        "playStart":low, "playEnd":high, "startBeat":span.start
                    });
                }
                let mode = if audio.retained {
                    AudioSlice::Overwrite
                } else {
                    AudioSlice::Section
                };
                let tempo = self.playback.unwrap_or(&self.tempo);
                if !slice_audio(&mut piece, audio, tempo, from, to, mode)? {
                    return Err(SessionError::InvalidEdit(
                        "range boundary cannot split the source audio frames",
                    ));
                }
            } else {
                notes = slice_midi(
                    &mut piece,
                    span.start,
                    from,
                    to,
                    remainder && to == span.end,
                )?;
            }
            set_number(&mut piece, "startBeat", from, 0.)?;
        }
        Ok((piece, notes))
    }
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
    start: f64,
    from: f64,
    to: f64,
    keep_late_onsets: bool,
) -> Result<Option<Vec<usize>>, SessionError> {
    // Nota's midiSlice takes the length between the timeline beats. Rebasing both ends first
    // rounds twice, and the piece can then end one bit before or after the original clip.
    let length = to - from;
    let (from, to) = (from - start, to - start);
    set_number(clip, "lengthBeats", length, 0.)?;
    lanes::slice_envelope(clip, "volumeEnvelope", from, to)?;
    if !clip["loop"].is_null() {
        let previous = number(&clip["loop"], "offset", Some(0.))?;
        set_number(&mut clip["loop"], "offset", previous + from, 0.)?;
        if !clip["loop"]["duration"].is_null() {
            set_number(&mut clip["loop"], "duration", length, 0.)?;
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
    let mut indices = Vec::new();
    for (index, note) in notes.iter().enumerate() {
        let beat = number(note, "start", Some(0.))?;
        // A note belongs to the slice containing its original onset.
        if (beat < to || keep_late_onsets) && (beat >= from || from == 0.) {
            let mut note = note.clone();
            set_number(&mut note, "start", beat - from, 0.)?;
            selected.push(note);
            indices.push(index);
        }
    }
    clip["notes"] = Value::Array(selected);
    Ok(Some(indices))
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
    let frames = played_frames(offset, frames, geometry.frames)?;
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
    let retained = !clip["retainedTiming"].is_null();
    let (start, duration) = match audio_timing_override(clip, tempo, start, warp)? {
        Some(placement) => placement,
        None => (
            start,
            tempo.beat_at_seconds(tempo.seconds_at(start) + frames as f64 / rate) - start,
        ),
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
        retained,
    })
}

fn audio_timing_override(
    clip: &Value,
    tempo: &TempoMap,
    start: f64,
    warp: Option<(f64, f64)>,
) -> Result<Option<(f64, f64)>, SessionError> {
    let retained = &clip["retainedTiming"];
    let start = if retained.is_null() {
        start
    } else {
        tempo.beat_at_seconds(number(retained, "startSeconds", None)?)
    };
    let duration = if !clip["loop"].is_null() {
        number(&clip["loop"], "duration", None)?
    } else if !retained.is_null() {
        tempo.beat_at_seconds(number(retained, "endSeconds", None)?) - start
    } else if let Some((from, to)) = warp {
        to - from
    } else {
        return Ok(None);
    };
    Ok(Some((start, duration)))
}

impl AudioPlacement {
    pub(crate) fn start(&self) -> f64 {
        self.span.start
    }

    pub(crate) fn end(&self) -> f64 {
        self.span.end
    }

    /// None when a clip on its own timing holds no whole frame between the two beats.
    pub(crate) fn remainder(
        &self,
        original: &Value,
        tempo: &TempoMap,
        from: f64,
        to: f64,
    ) -> Result<Option<Value>, SessionError> {
        let mut piece = original.clone();
        // What is left of a clip on its own timing stays on it, as an overwrite leaves it
        // (audioOverwriteRange, ClipHelpers.h:311).
        let mode = if self.retained {
            AudioSlice::Overwrite
        } else {
            AudioSlice::Section
        };
        if !slice_audio(&mut piece, self, tempo, from, to, mode)? {
            return Ok(None);
        }
        set_number(&mut piece, "startBeat", from, 0.)?;
        Ok(Some(piece))
    }
}

impl Media<'_> {
    pub(crate) fn retain_mapping_clock(
        &mut self,
        clip: &mut Value,
        next: &TempoMap,
        flat_bpm: f64,
        points: &Value,
    ) -> Result<(), SessionError> {
        let timing = &clip["retainedTiming"];
        let start_seconds = if timing.is_null() {
            let beat = number(clip, "startBeat", Some(0.0))?;
            let audio = audio_span(self, clip, beat, false)?;
            let start_seconds = self.tempo.seconds_at(audio.start());
            // A loop repeats the source window on the new grid. Its arrangement
            // duration is independent of the source clock saved with the clip.
            let end_seconds = if let Some((from, to)) = audio.warp {
                self.tempo.seconds_at(beat + (to - from))
            } else {
                start_seconds + audio.source.frames as f64 / audio.source.rate
            };
            if !start_seconds.is_finite()
                || !end_seconds.is_finite()
                || end_seconds <= start_seconds
            {
                return Err(SessionError::InvalidEdit(
                    "invalid audio duration for tempo mapping",
                ));
            }
            clip["retainedTiming"] = json!({
                "originalStartBeat": beat,
                "flatBpm": flat_bpm,
                "startSeconds": start_seconds,
                "endSeconds": end_seconds,
                "tempoPoints": points,
            });
            start_seconds
        } else {
            number(timing, "startSeconds", None)?
        };
        let beat = next.beat_at_seconds(start_seconds);
        crate::edit::validate_number(beat, 0.0, 1e8, "invalid audio position for tempo mapping")?;
        clip["startBeat"] = json!(beat);
        Ok(())
    }

    pub(crate) fn validate_played_audio(
        &mut self,
        clip: &Value,
        beats: &std::ops::Range<f64>,
    ) -> Result<(), SessionError> {
        let start = number(clip, "startBeat", None)?;
        let geometry = *self.geometry(clip)?;
        let tempo = self.playback.unwrap_or(&self.tempo);
        let audio = audio_placement(clip, &geometry, tempo, start, false)?;
        let excess = tempo.seconds_at(audio.end()) - tempo.seconds_at(beats.end);
        if (audio.start() - start).abs() > EPSILON || excess * audio.source.rate > 1.0 + EPSILON {
            return Err(SessionError::InvalidEdit(
                "recorded audio outside its launch",
            ));
        }
        Ok(())
    }

    /// Slice the placed repetitions of a Session audio slot with the same source geometry
    /// and edge treatment as Arrangement sections.
    pub fn slice_session_audio(
        &mut self,
        slot: &Value,
        placements: impl IntoIterator<Item = (f64, f64, f64)>,
    ) -> Result<Vec<Value>, SessionError> {
        let geometry = *self.geometry(slot)?;
        let tempo = self.playback.unwrap_or(&self.tempo);
        let mut pieces = Vec::new();
        for (origin, start, stop) in placements {
            let audio = audio_placement(slot, &geometry, tempo, origin, true)?;
            let from = start.max(audio.span.start);
            let to = stop.min(audio.span.end);
            if to - from <= EPSILON
                || audio.span.rate.is_some_and(|rate| {
                    audio.warp.is_none()
                        && (tempo.seconds_at(to) - tempo.seconds_at(from)) * rate < 1.0
                })
            {
                continue;
            }
            let mut piece = slot.clone();
            slice_audio(&mut piece, &audio, tempo, from, to, AudioSlice::Section)?;
            piece["startBeat"] = json!(from);
            // The saved-recording boundary requires the asset's explicit nonzero extent.
            if piece["lengthFrames"].as_u64().unwrap_or(0) == 0 {
                piece["lengthFrames"] = json!(audio.source.frames);
            }
            pieces.push(piece);
        }
        Ok(pieces)
    }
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
    let start = number(clip, "warpPlayStart", Some(0.))?;
    let end = number(clip, "warpPlayEnd", Some(0.))?;
    validate_span(0., total)?;
    let window = ndms_clip::warp_play_window(start, end, total);
    validate_span(window.start, window.end - window.start)?;
    Ok(Some((window.start, window.end)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AudioSlice {
    Section,
    Overwrite,
    Comp,
}

fn slice_audio(
    clip: &mut Value,
    audio: &AudioPlacement,
    tempo: &TempoMap,
    from: f64,
    to: f64,
    mode: AudioSlice,
) -> Result<bool, SessionError> {
    let span = audio.span;
    let mut begin = from - span.start;
    let mut finish = to - span.start;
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
        // Kept timing says when the clip starts, so a half that starts later cannot keep it
        // (retainedGeometryChanged, Track.h:142).
        if cut_head && let Some(fields) = clip.as_object_mut() {
            fields.remove("retainedTiming");
        }
        return Ok(true);
    }
    let mut source_start = tempo.seconds_at(span.start);
    let from_seconds = tempo.seconds_at(from);
    let to_seconds = tempo.seconds_at(to);
    if mode != AudioSlice::Section && audio.retained {
        source_start = number(&clip["retainedTiming"], "startSeconds", None)?;
        let original_warp = audio.warp.filter(|_| clip["warpSourceWindow"].is_null());
        (begin, finish) = slice_retained_timing(
            &mut clip["retainedTiming"],
            cut_head.then_some(from_seconds),
            cut_tail.then_some(to_seconds),
            original_warp,
        )?;
    }
    let reverse = clip["reversed"].as_bool().unwrap_or(false);
    if let Some((warp_begin, warp_end)) = audio.warp {
        let (mut head, mut tail) = if reverse {
            (warp_end - finish, warp_end - begin)
        } else {
            (warp_begin + begin, warp_begin + finish)
        };
        // An edge that is not cut stays where it was, also when kept timing ends the clip before
        // or after its material (audioCarveLeftInto and audioCarveRightInto, ClipHelpers.h).
        let (trim_head, trim_tail) = if reverse {
            (cut_tail, cut_head)
        } else {
            (cut_head, cut_tail)
        };
        if !trim_head {
            head = warp_begin;
        }
        if !trim_tail {
            tail = warp_end;
        }
        if mode != AudioSlice::Section {
            head = head.max(warp_begin);
            tail = tail.min(warp_end);
        }
        validate_span(head.max(0.), tail - head)?;
        clip["warpPlayStart"] = json!(head.max(0.));
        clip["warpPlayEnd"] = json!(tail);
    } else {
        let source = &audio.source;
        let frame_at = |seconds: f64| whole_frames((seconds - source_start) * source.rate);
        let head = if cut_head { frame_at(from_seconds) } else { 0 };
        let tail = if cut_tail {
            frame_at(to_seconds)
        } else {
            source.frames
        };
        if mode != AudioSlice::Section && head == tail {
            return Ok(false);
        }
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
        let whole = (source.offset, source.frames);
        keep_marked_region(clip, whole, (offset, tail - head));
    }
    if mode == AudioSlice::Section {
        object(clip, "audio clip")?.remove("clipSourceId");
    }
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
    lanes::slice_envelope(clip, "panEnvelope", begin, finish)?;
    Ok(true)
}

/// Beats into a retained clip at a song time, on the tempo the clip was recorded to follow.
fn retained_clock(timing: &Value) -> Result<impl Fn(f64) -> f64 + use<>, SessionError> {
    let original_beat = number(timing, "originalStartBeat", None)?;
    let start = number(timing, "startSeconds", None)?;
    let rows = array(&timing["tempoPoints"], "tempoPoints")?;
    let flat = rows.is_empty();
    let clock = if flat {
        TempoMap::constant(number(timing, "flatBpm", None)?)?
    } else {
        let points = rows
            .iter()
            .map(|point| {
                Ok(TempoPoint {
                    beat: number(point, "beat", Some(0.))?,
                    bpm: f64::from(number(point, "value", Some(0.))? as f32),
                    curve: f64::from(number(point, "curve", Some(0.))? as f32),
                })
            })
            .collect::<Result<Vec<_>, SessionError>>()?;
        TempoMap::from_points(&points)?
    };
    Ok(move |seconds| {
        if flat {
            clock.beat_at_seconds(seconds - start)
        } else {
            clock.beat_at_seconds(seconds) - original_beat
        }
    })
}

/// Length of a placed clip in the beats its ADSR and envelopes count.
pub(crate) fn shape_beats(clip: &Value, placed: f64) -> Result<f64, SessionError> {
    let timing = &clip["retainedTiming"];
    if timing.is_null() {
        return Ok(placed);
    }
    Ok(retained_clock(timing)?(number(timing, "endSeconds", None)?))
}

fn slice_retained_timing(
    timing: &mut Value,
    from: Option<f64>,
    to: Option<f64>,
    warp_source: Option<(f64, f64)>,
) -> Result<(f64, f64), SessionError> {
    let original_beat = number(timing, "originalStartBeat", None)?;
    let seconds = number(timing, "startSeconds", None)?;
    let end = number(timing, "endSeconds", None)?;
    let from = from.unwrap_or(seconds);
    let to = to.unwrap_or(end);
    if !(seconds <= from && to <= end && from < to) {
        return Err(SessionError::InvalidEdit("invalid retained audio cut"));
    }
    let local_at = retained_clock(timing)?;
    let begin = if from == seconds { 0. } else { local_at(from) };
    let finish = local_at(to);
    if let Some((a, b)) = warp_source.filter(|_| timing["warpSource"].is_null()) {
        timing["warpSource"] = json!({
            "startSeconds": seconds, "originalStartBeat": original_beat,
            "playStart": a, "playEnd": b,
        });
    }
    set_number(timing, "originalStartBeat", original_beat + begin, 0.)?;
    set_number(timing, "startSeconds", from, 0.)?;
    set_number(timing, "endSeconds", to, 0.)?;
    Ok((begin, finish))
}

#[cfg(test)]
mod overwrite_tests;
