// SPDX-License-Identifier: AGPL-3.0-only
// Trim and split semantics follow Nota ClipArrangementOps.cpp and ClipHelpers.h.
// MIDI loop semantics follow Nota ClipPersistenceOps.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::fs::File;
use std::path::Path;

use ndms_media::WavReader;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::audio_clock::{split_fade_beats, whole_frames};
use crate::audio_region::{
    AudioRegion, AudioSource, end_moved_timing, forget_marked_region, keep_marked_region,
    warp_markers_fit,
};
use crate::edit::{Candidate, list, object, set_number, source_id, validate_number, validate_span};
use crate::identity::{ClipIdentity, ClipPosition, items};
use crate::section_edit::shape_beats;
use crate::{
    ClipAdsr, ClipEnvelopePoint, ClipId, ClipKind, ClipLoop, ClipWarp, ClipWarpMode, Command,
    SessionError,
};

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    let source = match command {
        Command::SetAudioClipTrim { clip, .. }
        | Command::SetAudioClipWarp { clip, .. }
        | Command::SetAudioClipWarpWindow { clip, .. } => {
            let pos = position(edit, *clip, ClipKind::Audio)?;
            Some((pos, edit.clip(pos).clone()))
        }
        _ => None,
    };
    edit_clip(edit, command)?;
    if let Some((pos, original)) = source {
        end_moved_timing(&original, edit.clip_mut(pos)?);
    }
    Ok(())
}

fn edit_clip(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    use Command::*;
    match command {
        SetClipGain { clip, gain } => {
            validate_number(
                *gain,
                0.,
                f64::from(f32::MAX),
                "clip gain must be finite and nonnegative",
            )?;
            let pos = position(edit, *clip, ClipKind::Audio)?;
            set_number(edit.clip_mut(pos)?, "gain", *gain, 1.)?;
        }
        SetClipReversed { clip, reversed } => {
            let pos = position(edit, *clip, ClipKind::Audio)?;
            let clip = edit.clip_mut(pos)?;
            if clip["reversed"].as_bool().unwrap_or(false) != *reversed {
                object(clip, "audio clip")?.insert("reversed".into(), json!(reversed));
            }
        }
        SetClipPitch { clip, semitones } => {
            validate_number(
                *semitones,
                -48.,
                48.,
                "clip pitch must be from -48 to 48 semitones",
            )?;
            let pos = position(edit, *clip, ClipKind::Audio)?;
            set_number(edit.clip_mut(pos)?, "pitchSemitones", *semitones, 0.)?;
        }
        SetClipActive { clip, active } => {
            let pos = edit.clip_position(*clip)?;
            let clip = edit.clip_mut(pos)?;
            if clip["active"].as_bool().unwrap_or(true) != *active {
                object(clip, "clip")?.insert("active".into(), json!(active));
            }
        }
        SetClipLoop { clip, loop_region } => {
            let pos = edit.clip_position(*clip)?;
            set_loop(edit.clip_mut(pos)?, pos.kind, *loop_region)?;
        }
        ResizeMidiClip { clip, length_beats } => {
            let pos = position(edit, *clip, ClipKind::Midi)?;
            let clip = edit.clip_mut(pos)?;
            validate_span(clip["startBeat"].as_f64().unwrap_or(0.), *length_beats)?;
            // A right-edge resize changes playback only. Retain notes beyond
            // the edge so extending the same clip reveals them again.
            if !clip["loop"]["duration"].is_null() {
                set_number(&mut clip["loop"], "duration", *length_beats, 0.)?;
            }
            set_number(clip, "lengthBeats", *length_beats, 0.)?;
        }
        StretchMidiClip {
            clip,
            start_beat,
            length_beats,
        } => {
            let pos = position(edit, *clip, ClipKind::Midi)?;
            if pos.session {
                return Err(SessionError::InvalidEdit("expected an arrangement clip"));
            }
            stretch_midi(edit.clip_mut(pos)?, *start_beat, *length_beats)?;
        }
        TrimMidiClipStart { clip, start_beat } => {
            let pos = position(edit, *clip, ClipKind::Midi)?;
            trim_midi(edit.clip_mut(pos)?, *start_beat, None)?;
        }
        MakeMidiLoopOccurrenceUnique { clip, at_beat } => {
            make_occurrence_unique(edit, *clip, ClipKind::Midi, *at_beat)?;
        }
        MakeAudioLoopOccurrenceUnique { clip, at_beat } => {
            make_occurrence_unique(edit, *clip, ClipKind::Audio, *at_beat)?;
        }
        SetClipName { clip, name } => {
            let pos = edit.clip_position(*clip)?;
            if pos.session {
                return Err(SessionError::InvalidEdit("expected an arrangement clip"));
            }
            let clip = edit.clip_mut(pos)?;
            if clip["name"].as_str().unwrap_or("") != name {
                object(clip, "clip")?.insert("name".into(), json!(name));
            }
        }
        SetAudioClipTrim {
            clip,
            source_offset_frames,
            length_frames,
        } => {
            let pos = position(edit, *clip, ClipKind::Audio)?;
            let geometry = audio_geometry(&edit.document, edit.clip(pos))?;
            let clip = edit.clip_mut(pos)?;
            ensure_material_editable(clip)?;
            ensure_simple(clip, &["warpSourceWindow"])?;
            if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
                return Err(SessionError::InvalidEdit("warped clips use a play window"));
            }
            set_source_region(clip, *source_offset_frames, *length_frames, geometry.frames)?;
        }
        SplitMidiClipAtBeat { clip, beat } => split_midi(edit, *clip, *beat)?,
        SplitAudioClip { clip, split_frame } => split(edit, *clip, *split_frame, None)?,
        SplitAudioClipInEditor {
            clip,
            split_frame,
            fade_at_cut,
        } => split(edit, *clip, *split_frame, Some(*fade_at_cut))?,
        SplitAudioClipAtBeat {
            clip,
            beat,
            fade_at_cut,
        } => {
            split_at_beat(edit, *clip, *beat, *fade_at_cut)?;
        }
        SetClipEnvelope { clip, lane, points } => {
            use crate::ClipEnvelopeLane::{Pan, Velocity, Volume};
            let pos = edit.clip_position(*clip)?;
            if match pos.kind {
                ClipKind::Audio => *lane == Velocity,
                // A Session MIDI clip has no envelopes (ClipEditorView.cs:97).
                ClipKind::Midi => pos.session || !matches!(lane, Velocity | Volume),
            } {
                return Err(SessionError::InvalidEdit(
                    "this clip does not have that envelope",
                ));
            }
            let low = if *lane == Pan { -1.0 } else { 0.0 };
            for point in points {
                if !point.beat.is_finite()
                    || !(low..=1.0).contains(&point.value)
                    || !(-1.0..=1.0).contains(&point.curve)
                {
                    return Err(SessionError::InvalidEdit("invalid clip envelope point"));
                }
            }
            if !points.windows(2).all(|pair| pair[0].beat <= pair[1].beat) {
                return Err(SessionError::InvalidEdit(
                    "clip envelope points must be ordered",
                ));
            }
            let data = object(edit.clip_mut(pos)?, "clip")?;
            let field = lane.field();
            if points.is_empty() {
                data.remove(field);
            } else {
                let values = saved_envelope(data.get(field), points)?;
                data.insert(field.into(), Value::Array(values));
            }
        }
        SetAudioClipAdsr { clip, adsr } => {
            let pos = position(edit, *clip, ClipKind::Audio)?;
            set_adsr(edit.clip_mut(pos)?, *adsr)?;
        }
        SetAudioClipWarpMode { clip, mode } => {
            let pos = position(edit, *clip, ClipKind::Audio)?;
            let clip = edit.clip_mut(pos)?;
            ensure_material_editable(clip)?;
            if ClipWarpMode::from_clip(clip).ok() != Some(*mode) {
                object(clip, "audio clip")?.insert("warpMode".into(), json!(*mode as u8));
            }
        }
        SetAudioClipWarp { clip, warp } => {
            let pos = position(edit, *clip, ClipKind::Audio)?;
            let geometry = warp
                .as_ref()
                .map(|_| audio_geometry(&edit.document, edit.clip(pos)))
                .transpose()?;
            set_warp(
                edit.clip_mut(pos)?,
                warp.as_ref(),
                geometry.map(|geo| geo.frames),
            )?;
        }
        SetAudioClipWarpWindow {
            clip,
            warp,
            play_window: [start, end],
        } => {
            let pos = position(edit, *clip, ClipKind::Audio)?;
            let frames = audio_geometry(&edit.document, edit.clip(pos))?.frames;
            let clip = edit.clip_mut(pos)?;
            let effective_end = if *end == 0.0 { warp.beats } else { *end };
            if !start.is_finite()
                || !end.is_finite()
                || *start < 0.0
                || effective_end <= *start
                || effective_end > warp.beats
                || warp.markers.len() < 2
            {
                return Err(SessionError::InvalidEdit("invalid warp play window"));
            }
            beat(clip, "warpPlayStart", 0.0)?;
            beat(clip, "warpPlayEnd", 0.0)?;
            let start = if *end == 0.0 {
                ndms_clip::warp_play_window(*start, *end, warp.beats).start
            } else {
                *start
            };
            set_number(clip, "warpPlayStart", start, 0.0)?;
            set_number(clip, "warpPlayEnd", *end, 0.0)?;
            set_warp(clip, Some(warp), Some(frames))?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn position(
    edit: &Candidate<'_>,
    clip: ClipId,
    kind: ClipKind,
) -> Result<ClipPosition, SessionError> {
    let pos = edit.clip_position(clip)?;
    if pos.kind != kind {
        return Err(SessionError::InvalidEdit("clip has the wrong media kind"));
    }
    Ok(pos)
}

pub(crate) fn trim_arrangement(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    start: f64,
    length: f64,
) -> Result<(), SessionError> {
    validate_span(start, length)?;
    let pos = edit.clip_position(clip)?;
    match pos.kind {
        ClipKind::Midi => trim_midi(edit.clip_mut(pos)?, start, Some(length)),
        ClipKind::Audio => trim_audio(edit, pos, start, length),
    }
}

// The command carries only the three editable numbers. Keep the original
// row when editing levels or bends in place, including either side of a jump.
// For a move, unchanged neighbours may fall between the moved points.
pub(crate) fn saved_envelope(
    previous: Option<&Value>,
    points: &[ClipEnvelopePoint],
) -> Result<Vec<Value>, SessionError> {
    let previous: Vec<_> = previous
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let point = ClipEnvelopePoint {
                beat: row["beat"].as_f64().unwrap_or(0.0),
                value: row["value"].as_f64()?,
                curve: row["curve"].as_f64().unwrap_or(0.0),
            };
            Some((point, row))
        })
        .collect();
    let mut rows = vec![None; points.len()];
    if previous.len() == points.len()
        && previous
            .iter()
            .zip(points)
            .all(|((old, _), next)| old.beat == next.beat)
    {
        for (slot, (_, row)) in rows.iter_mut().zip(&previous) {
            *slot = Some(*row);
        }
    } else {
        let mut used = vec![false; previous.len()];
        let originals = previous.iter().enumerate().map(|(i, (p, _))| (*p, i));
        for (slot, found) in rows
            .iter_mut()
            .zip(ClipEnvelopePoint::match_occurrences(points, originals))
        {
            if let Some(i) = found {
                *slot = Some(previous[i].1);
                used[i] = true;
            }
        }
        let remaining = previous
            .iter()
            .zip(used)
            .filter_map(|(row, used)| (!used).then_some(row));
        let indices = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| row.is_none().then_some(i))
            .collect::<Vec<_>>();
        // A group moves together and its relative order is stable. Do not
        // attach a deleted point's extensions to a newly inserted copy.
        if previous.len() == points.len()
            && indices
                .iter()
                .zip(remaining.clone())
                .all(|(&i, (p, _))| points[i].value == p.value && points[i].curve == p.curve)
        {
            for (i, (_, row)) in indices.into_iter().zip(remaining) {
                rows[i] = Some(*row);
            }
        } else {
            // Adding a step can also straighten the preceding bend.
            let at = |beat| ClipEnvelopePoint {
                beat,
                value: 0.,
                curve: 0.,
            };
            let beats = indices
                .iter()
                .map(|&i| at(points[i].beat))
                .collect::<Vec<_>>();
            let original = remaining.map(|(p, row)| (at(p.beat), *row));
            for (i, row) in indices
                .into_iter()
                .zip(ClipEnvelopePoint::match_occurrences(&beats, original))
            {
                rows[i] = row;
            }
        }
    }
    rows.into_iter()
        .zip(points)
        .map(|(row, point)| {
            let Some(mut row) = row.cloned() else {
                return Ok(json!(point));
            };
            set_number(&mut row, "beat", point.beat, 0.)?;
            set_number(&mut row, "value", point.value, 0.)?;
            set_number(&mut row, "curve", point.curve, 0.)?;
            Ok(row)
        })
        .collect()
}

fn trim_midi(clip: &mut Value, start: f64, new_length: Option<f64>) -> Result<(), SessionError> {
    let previous_start = beat(clip, "startBeat", 0.)?;
    let previous_length = beat(clip, "lengthBeats", 0.)?;
    let delta = start - previous_start;
    let length = new_length.unwrap_or(previous_length - delta);
    validate_span(start, length)?;
    if length < 0.0001 {
        return Err(SessionError::InvalidEdit(
            "trim must leave at least 0.0001 beat",
        ));
    }
    if delta == 0. && new_length.is_none() {
        return Ok(());
    }
    if let Some(region) = clip.get_mut("loop").filter(|region| !region.is_null()) {
        shift_loop_offset(region, delta)?;
        if !region["duration"].is_null() {
            set_number(region, "duration", length, 0.)?;
        }
    } else if delta != 0. {
        for (key, time) in [
            ("notes", "start"),
            ("velocityEnvelope", "beat"),
            ("volumeEnvelope", "beat"),
            ("events", "beat"),
        ] {
            if let Some(points) = clip.get_mut(key).filter(|points| !points.is_null()) {
                let points = points
                    .as_array_mut()
                    .ok_or(SessionError::MalformedField(key))?;
                for point in points {
                    let next = beat(point, time, 0.)? - delta;
                    if !next.is_finite() {
                        return Err(SessionError::InvalidEdit(
                            "trim would overflow a source time",
                        ));
                    }
                    set_number(point, time, next, 0.)?;
                }
            }
        }
        if let Some(controllers) = clip.get_mut("controllers").filter(|value| !value.is_null()) {
            let controllers = controllers
                .as_array_mut()
                .ok_or(SessionError::MalformedField("controllers"))?;
            for curve in controllers {
                let points = curve
                    .get_mut("beats")
                    .and_then(Value::as_array_mut)
                    .ok_or(SessionError::MalformedField("controller beats"))?;
                for point in points {
                    let current = point
                        .as_f64()
                        .ok_or(SessionError::MalformedField("controller beat"))?;
                    let next = current - delta;
                    if !next.is_finite() {
                        return Err(SessionError::InvalidEdit(
                            "trim would overflow a controller beat",
                        ));
                    }
                    *point = json!(next);
                }
            }
        }
        object(clip, "midi clip")?.remove("clipSourceId");
    }
    set_number(clip, "startBeat", start, 0.)?;
    set_number(clip, "lengthBeats", length, 0.)?;
    Ok(())
}

fn shift_loop_offset(region: &mut Value, delta: f64) -> Result<(), SessionError> {
    let offset = beat(region, "offset", 0.)? + delta;
    if !offset.is_finite() {
        return Err(SessionError::InvalidEdit("clip loop offset is not finite"));
    }
    set_number(region, "offset", offset, 0.)
}

fn trim_audio(
    edit: &mut Candidate<'_>,
    pos: ClipPosition,
    start: f64,
    length: f64,
) -> Result<(), SessionError> {
    let original = edit.clip(pos).clone();
    let clip = &original;
    // A kept clip is seen where its timing puts it, so refuse one that cannot be read.
    shape_beats(clip, length)?;
    let clock = edit.audio_clock()?;
    // Such a clip stays at its own seconds, so a held tempo moves it from the saved beat.
    let previous_start = match clip["retainedTiming"]["startSeconds"].as_f64() {
        Some(seconds) => clock.beat_at_seconds(seconds),
        None => beat(clip, "startBeat", 0.)?,
    };
    let delta = start - previous_start;

    if !clip["loop"].is_null() {
        let region = &clip["loop"];
        let begin = beat(region, "begin", 0.)?;
        validate_span(begin, beat(region, "end", 0.)? - begin)?;
        let clip = edit.clip_mut(pos)?;
        shift_loop_offset(&mut clip["loop"], delta)?;
        if !clip["loopTiming"].is_null() {
            shift_loop_offset(&mut clip["loopTiming"], delta)?;
        }
        set_number(&mut clip["loop"], "duration", length, 0.)?;
    } else {
        ensure_simple(clip, &["loopTiming"])?;
        let geometry = audio_geometry(&edit.document, clip)?;
        let (offset, frames) = source_region(clip, geometry.frames)?;
        let reversed = match &clip["reversed"] {
            Value::Null => false,
            Value::Bool(reversed) => *reversed,
            _ => return Err(SessionError::MalformedField("reversed")),
        };
        let warped = match &clip["warpEnabled"] {
            Value::Null => false,
            Value::Number(enabled) if enabled.is_i64() => enabled.as_i64() != Some(0),
            _ => return Err(SessionError::MalformedField("warpEnabled")),
        };
        if warped {
            let (begin, end, total) =
                crate::session_slots::warped_audio_window(clip, Some(geometry.frames))?;
            let (begin, end) = if reversed {
                let end = end - delta;
                (end - length, end)
            } else {
                let begin = begin + delta;
                (begin, begin + length)
            };
            let [first, last] = warp_bounds(clip, total)?;
            let minimum = total.min(1e-4);
            let rounding = 8. * f64::EPSILON * previous_start.max(start).max(total).max(1.);
            if begin < -rounding || end > total + rounding || end - begin < minimum - rounding {
                return Err(SessionError::InvalidEdit(
                    "trim must stay within the warp span",
                ));
            }
            // Dragging back to the cut returns to it exactly.
            let settle = |beat: f64, cut: f64| {
                if (beat - cut).abs() <= rounding {
                    cut
                } else {
                    beat
                }
            };
            let (begin, end) = (settle(begin, first), settle(end, last));
            let begin = begin.clamp(0., total - minimum);
            let end = end.clamp((begin + minimum).min(total), total);
            validate_span(begin, end - begin)?;
            let clip = edit.clip_mut(pos)?;
            set_number(clip, "warpPlayStart", begin, 0.)?;
            set_number(clip, "warpPlayEnd", end, 0.)?;
            // A half that reaches past the clip it was cut from stretches its source anew.
            if !plays_split_window(clip, total)? {
                object(clip, "audio clip")?.remove("warpSourceWindow");
            }
        } else {
            ensure_simple(clip, &["warpSourceWindow"])?;
            let source = AudioSource {
                frames: geometry.frames,
                rate: f64::from(geometry.sample_rate)
                    * (beat(clip, "pitchSemitones", 0.)? / 12.).exp2(),
                reversed,
            };
            let wanted = ((clock.seconds_at(start + length) - clock.seconds_at(start))
                * source.rate)
                .round();
            if !wanted.is_finite() || wanted < 1. {
                return Err(SessionError::InvalidEdit(
                    "trim must span at least one source frame",
                ));
            }
            let region = AudioRegion {
                start_beat: previous_start,
                offset,
                frames: frames as f64,
            }
            .resize(&clock, &source, start, length);
            if (region.start_beat - start).abs() > 1e-9 || region.frames < wanted {
                return Err(SessionError::InvalidEdit(OUTSIDE_SOURCE));
            }
            let clip = edit.clip_mut(pos)?;
            set_source_region(clip, region.offset, region.frames as u64, geometry.frames)?;
        }
    }
    let clip = edit.clip_mut(pos)?;
    end_moved_timing(&original, clip);
    // A clip that is still on its own timing did not move, so it keeps its saved beat too.
    if delta.abs() >= 1e-9 || clip["retainedTiming"].is_null() {
        set_number(clip, "startBeat", start, 0.)?;
        end_moved_timing(&original, clip);
    }
    Ok(())
}

pub(crate) fn source_region(clip: &Value, available: u64) -> Result<(f64, u64), SessionError> {
    let offset = beat(clip, "sourceOffsetFrames", 0.)?;
    let length = match &clip["lengthFrames"] {
        Value::Null => 0,
        value => value
            .as_i64()
            .ok_or(SessionError::MalformedField("lengthFrames"))?
            .max(0) as u64,
    };
    Ok((offset, played_frames(offset, length, available)?))
}

fn beat(value: &Value, field: &'static str, default: f64) -> Result<f64, SessionError> {
    match value.get(field).filter(|value| !value.is_null()) {
        None if value.is_object() => Ok(default),
        Some(value) => value
            .as_f64()
            .filter(|beat| beat.is_finite())
            .ok_or(SessionError::MalformedField(field)),
        None => Err(SessionError::MalformedField(field)),
    }
}

fn set_loop(
    clip: &mut Value,
    kind: ClipKind,
    settings: Option<ClipLoop>,
) -> Result<(), SessionError> {
    if let Some(settings) = settings {
        // setArrangementClipLoop (ClipPersistenceOps.cpp:447): any finite offset, and the
        // timing kept from a cut or a recording stays with the clip.
        validate_span(settings.begin, settings.end - settings.begin)?;
        validate_number(
            settings.offset,
            f64::MIN,
            f64::MAX,
            "clip loop offset must be finite",
        )?;
        if let Some(duration) = settings.duration {
            validate_span(0., duration)?;
        } else if kind == ClipKind::Audio {
            return Err(SessionError::InvalidEdit("audio loops need a duration"));
        }
        let clip = object(clip, "clip")?;
        let region = clip.entry("loop").or_insert_with(|| json!({}));
        if region.is_null() {
            *region = json!({});
        }
        // The editor recognises an authored loop by both endpoints, even
        // when it starts at zero.
        set_number(region, "begin", settings.begin, -1.)?;
        set_number(region, "end", settings.end, 0.)?;
        set_number(region, "offset", settings.offset, 0.)?;
        if let Some(duration) = settings.duration {
            set_number(region, "duration", duration, 0.)?;
        } else {
            object(region, "clip loop")?.remove("duration");
        }
    } else {
        if let Some(region) = clip.get("loop").filter(|region| !region.is_null()) {
            let region = region
                .as_object()
                .ok_or(SessionError::MalformedField("loop"))?;
            if region
                .keys()
                .any(|key| !matches!(key.as_str(), "begin" | "end" | "offset" | "duration"))
            {
                return Err(SessionError::InvalidEdit(
                    "cannot remove loop with unknown settings",
                ));
            }
        }
        if !clip["loop"].is_null() {
            let clip = object(clip, "clip")?;
            clip.remove("loop");
            clip.remove("loopTiming");
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) struct AudioGeometry {
    pub(crate) frames: u64,
    pub(crate) sample_rate: u32,
}

pub(crate) fn audio_geometry(
    document: &ProjectDocument,
    clip: &Value,
) -> Result<AudioGeometry, SessionError> {
    let sample = clip["sample"]
        .as_str()
        .ok_or(SessionError::MalformedField("sample"))?;
    let path = document.resolve_sample(sample)?;
    // Reuse an exact playback grant, otherwise validate the WAV without retaining its PCM.
    let (frames, sample_rate) = match retained_extent(document, &path) {
        Some(extent) => extent,
        None => {
            let mut reader = WavReader::open(File::open(path)?)?;
            reader.validate_samples()?;
            (reader.len() as u64, reader.sample_rate())
        }
    };
    if frames == 0 {
        return Err(SessionError::InvalidEdit("audio file contains no frames"));
    }
    Ok(AudioGeometry {
        frames,
        sample_rate,
    })
}

/// The length and rate of a sample that the document holds for playback.
pub(crate) fn retained_extent(document: &ProjectDocument, path: &Path) -> Option<(u64, u32)> {
    if let Some((audio, _)) = document.resident_sample(path) {
        return Some((audio.frames.len() as u64, audio.sample_rate));
    }
    let audio = document.streamed_sample(path)?;
    Some((audio.frames as u64, audio.sample_rate))
}

/// The length and rate of a sample in the project, without checking its data.
pub fn sample_extent(document: &ProjectDocument, sample: &str) -> Option<(u64, u32)> {
    let path = document.resolve_sample(sample).ok()?;
    retained_extent(document, &path).or_else(|| {
        let reader = WavReader::open(File::open(path).ok()?).ok()?;
        Some((reader.len() as u64, reader.sample_rate()))
    })
}

fn ensure_simple(clip: &Value, fields: &[&str]) -> Result<(), SessionError> {
    if fields.iter().any(|field| !clip[*field].is_null()) {
        return Err(SessionError::InvalidEdit(
            "this edit would invalidate existing clip timing or take references",
        ));
    }
    Ok(())
}

fn ensure_source_geometry_editable(clip: &Value, preserves_adsr: bool) -> Result<(), SessionError> {
    if !preserves_adsr {
        ensure_simple(clip, &["adsr"])?;
    }
    ensure_simple(
        clip,
        &[
            "loop",
            "loopTiming",
            "retainedTiming",
            "volumeEnvelope",
            "panEnvelope",
        ],
    )?;
    if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
        return Err(SessionError::InvalidEdit(
            "trim and split source frames only for unwarped clips",
        ));
    }
    Ok(())
}

const OUTSIDE_SOURCE: &str = "source trim must stay within the audio file";

pub(crate) fn check_region(offset: f64, length: u64, available: u64) -> Result<(), SessionError> {
    if !offset.is_finite()
        || offset < 0.
        || offset >= available as f64
        || length > i64::MAX as u64
        || offset + length as f64 > available as f64
    {
        return Err(SessionError::InvalidEdit(OUTSIDE_SOURCE));
    }
    Ok(())
}

/// The source frames a saved region plays. They count from the integer source index, even for a
/// fractional start; no length, or one past the file, plays to its end (Track.cpp:73).
pub(crate) fn played_frames(offset: f64, length: u64, available: u64) -> Result<u64, SessionError> {
    check_region(offset.floor(), 0, available)?;
    let rest = available - offset as u64;
    Ok(if length == 0 { rest } else { length.min(rest) })
}

fn set_source_region(
    clip: &mut Value,
    offset: f64,
    length: u64,
    available: u64,
) -> Result<(), SessionError> {
    check_region(offset.floor(), length, available)?;
    let effective = if length == 0 {
        available - offset as u64
    } else {
        length
    };
    let previous = source_region(clip, available)?;
    if previous == (offset, effective) {
        return Ok(());
    }
    ensure_known_markers(clip)?;
    keep_marked_region(clip, previous, (offset, effective));
    set_number(clip, "sourceOffsetFrames", offset, 0.)?;
    if clip["lengthFrames"].as_u64().unwrap_or(0) != length {
        object(clip, "audio clip")?.insert("lengthFrames".into(), json!(length));
    }
    Ok(())
}

fn stretch_midi(clip: &mut Value, start: f64, length: f64) -> Result<(), SessionError> {
    validate_span(start, length)?;
    let previous = beat(clip, "lengthBeats", 0.)?;
    validate_span(0., previous)?;
    if source_id(clip)?.is_some() || !clip["loop"].is_null() || length < previous.min(0.0001) {
        return Err(SessionError::InvalidEdit(
            "stretch requires an independent non-looped MIDI clip",
        ));
    }
    let ratio = length / previous;
    let scale = |point: &mut Value| -> Result<(), SessionError> {
        let scaled = point
            .as_f64()
            .map(|n| n * ratio)
            .filter(|n| n.is_finite())
            .ok_or(SessionError::InvalidEdit("invalid MIDI time"))?;
        *point = json!(scaled);
        Ok(())
    };
    for (field, time) in [
        ("notes", "start"),
        ("events", "beat"),
        ("velocityEnvelope", "beat"),
        ("volumeEnvelope", "beat"),
    ] {
        if clip[field].is_null() {
            continue;
        }
        for item in list(clip, field)? {
            if let Some(value) = item.get_mut(time) {
                scale(value)?;
            }
            if field == "notes" {
                scale(
                    item.get_mut("length")
                        .ok_or(SessionError::MalformedField("length"))?,
                )?;
                if let Some(mpe) = item.get_mut("mpe").filter(|v| !v.is_null()) {
                    for field in crate::edit::NOTE_EXPRESSION_TIME_FIELDS {
                        if field == "bendRoute" || mpe[field].is_null() {
                            continue;
                        }
                        let points = list(mpe, field)?;
                        if points.len() % 2 != 0 {
                            return Err(SessionError::MalformedField("note expression"));
                        }
                        for beat in points.iter_mut().step_by(2) {
                            scale(beat)?;
                        }
                    }
                }
            }
        }
    }
    if !clip["controllers"].is_null() {
        for curve in list(clip, "controllers")? {
            if !curve["beats"].is_null() {
                for time in list(curve, "beats")? {
                    scale(time)?;
                }
            }
        }
    }
    set_number(clip, "startBeat", start, 0.)?;
    set_number(clip, "lengthBeats", length, 0.)
}

fn split_midi(edit: &mut Candidate<'_>, clip: ClipId, at: f64) -> Result<(), SessionError> {
    let pos = position(edit, clip, ClipKind::Midi)?;
    let source = edit.clip(pos);
    let mut media = crate::SessionMedia::new(&edit.document, edit.audio_clock()?);
    let span = media
        .arrangement_clip(source, ClipKind::Midi, f64::INFINITY)?
        .ok_or(SessionError::InvalidEdit("clip has no played region"))?;
    if pos.session || !(at > span.start + 1e-6 && at < span.end - 1e-6) {
        return Err(SessionError::InvalidEdit(
            "split must be inside an arrangement clip",
        ));
    }
    let (left, first) = media.arrangement_slice(source, &span, span.start, at, true)?;
    let (right, rest) = media.arrangement_slice(source, &span, at, span.end, true)?;
    // Each onset belongs to one half. Loops repeat the source in both halves,
    // so only the original placement can retain its note identities.
    let mut next = ClipIdentity::from_clip(&right);
    if let (Some(first), Some(rest)) = (first, rest) {
        let notes = &mut edit.ids.clip_mut(pos).notes;
        next.notes = rest.into_iter().map(|i| notes[i]).collect();
        *notes = first.into_iter().map(|i| notes[i]).collect();
    }
    let clips = list(&mut edit.manifest["tracks"][pos.track], "midiClips")?;
    clips.splice(pos.index..=pos.index, [left, right]);
    edit.ids.0[pos.track].midi.insert(pos.index + 1, next);
    Ok(())
}

fn split(
    edit: &mut Candidate<'_>,
    id: ClipId,
    split_frame: u64,
    editor_fade: Option<bool>,
) -> Result<(), SessionError> {
    let pos = position(edit, id, ClipKind::Audio)?;
    let original = edit.clip(pos);
    ensure_source_geometry_editable(original, editor_fade.is_some())?;
    let geometry = audio_geometry(&edit.document, edit.clip(pos))?;
    let offset = original["sourceOffsetFrames"].as_f64().unwrap_or(0.);
    let length = original["lengthFrames"].as_u64().unwrap_or(0);
    let length = played_frames(offset, length, geometry.frames)?;
    if split_frame == 0 || split_frame >= length {
        return Err(SessionError::InvalidEdit("split must be inside the clip"));
    }
    let start = original["startBeat"].as_f64().unwrap_or(0.);
    let pitch = original["pitchSemitones"].as_f64().unwrap_or(0.);
    let clock = edit.audio_clock()?;
    let sample_rate = f64::from(geometry.sample_rate);
    let speed = (pitch / 12.).exp2();
    let start_seconds = clock.seconds_at(start);
    let elapsed = split_frame as f64 / sample_rate / speed;
    let beat = clock.beat_at_seconds(start_seconds + elapsed);
    if !beat.is_finite() || beat <= start {
        return Err(SessionError::InvalidEdit(
            "split does not produce a positive clip span",
        ));
    }
    let split_adsr = editor_fade.map(|enabled| {
        let end = clock.beat_at_seconds(start_seconds + length as f64 / sample_rate / speed);
        let fade = if enabled {
            split_fade_beats(&edit.manifest)
        } else {
            0.0
        };
        (fade, end)
    });
    ensure_known_markers(original)?;
    let right_length = length - split_frame;
    let whole = (offset, length);
    let reversed = original["reversed"].as_bool().unwrap_or(false);
    let mut right = original.clone();
    right["startBeat"] = json!(beat);
    if !reversed {
        right["sourceOffsetFrames"] = json!(offset + split_frame as f64);
    }
    right["lengthFrames"] = json!(right_length);
    let edges = original["joinedEdges"].as_u64().unwrap_or(0);
    right["joinedEdges"] = json!(1 | (edges & 2));
    object(&mut right, "audio clip")?.remove("clipSourceId");
    let left = edit.clip_mut(pos)?;
    if reversed {
        left["sourceOffsetFrames"] = json!(offset + right_length as f64);
    }
    left["lengthFrames"] = json!(split_frame);
    left["joinedEdges"] = json!(2 | (edges & 1));
    object(left, "audio clip")?.remove("clipSourceId");
    keep_marked_region(left, whole, source_region(left, geometry.frames)?);
    let half = source_region(&right, geometry.frames)?;
    keep_marked_region(&mut right, whole, half);
    if let Some((fade, end)) = split_adsr {
        set_cut_adsr(left, fade, beat - start, false)?;
        set_cut_adsr(&mut right, fade, end - beat, true)?;
    }
    edit.insert_clip(pos.track, ClipKind::Audio, right)
}

fn split_at_beat(
    edit: &mut Candidate<'_>,
    id: ClipId,
    beat: f64,
    fade_at_cut: bool,
) -> Result<(), SessionError> {
    let pos = position(edit, id, ClipKind::Audio)?;
    let original = edit.clip(pos);
    if !beat.is_finite() {
        return Err(SessionError::InvalidEdit("split must be inside the clip"));
    }
    let clock = edit.audio_clock()?;
    if ensure_source_geometry_editable(original, true).is_ok() {
        let start = original["startBeat"].as_f64().unwrap_or(0.0);
        let seconds = clock.seconds_at(beat) - clock.seconds_at(start);
        let rate = f64::from(audio_geometry(&edit.document, original)?.sample_rate);
        let speed = (original["pitchSemitones"].as_f64().unwrap_or(0.0) / 12.0).exp2();
        return split(
            edit,
            id,
            whole_frames(seconds * rate * speed),
            Some(fade_at_cut),
        );
    }
    let fade = if fade_at_cut {
        split_fade_beats(&edit.manifest)
    } else {
        0.0
    };
    let mut media = crate::SessionMedia::new(&edit.document, clock);
    let span = media
        .arrangement_clip(original, ClipKind::Audio, f64::INFINITY)?
        .ok_or(SessionError::InvalidEdit("clip has no played region"))?;
    if !(beat > span.start + 1e-6 && beat < span.end - 1e-6) {
        return Err(SessionError::InvalidEdit("split must be inside the clip"));
    }
    if original["warpEnabled"].as_i64().unwrap_or(0) == 0 && original["loop"].is_null() {
        ensure_known_markers(original)?;
    }
    let (mut left, _) = media.arrangement_slice(original, &span, span.start, beat, true)?;
    let (mut right, _) = media.arrangement_slice(original, &span, beat, span.end, true)?;
    // Both halves of a loop keep reading the whole clip's ADSR.
    if original["loop"].is_null() {
        let length = shape_beats(&left, beat - span.start)?;
        set_cut_adsr(&mut left, fade, length, false)?;
        let length = shape_beats(&right, span.end - beat)?;
        set_cut_adsr(&mut right, fade, length, true)?;
    }
    *edit.clip_mut(pos)? = left;
    edit.insert_clip(pos.track, ClipKind::Audio, right)
}

fn set_cut_adsr(
    clip: &mut Value,
    fade: f64,
    length: f64,
    new_head: bool,
) -> Result<(), SessionError> {
    let (stage, curve, reserved) = if new_head {
        (
            "attack",
            "attackCurve",
            clip["adsr"]["release"].as_f64().unwrap_or(0.0),
        )
    } else {
        (
            "release",
            "releaseCurve",
            clip["adsr"]["attack"].as_f64().unwrap_or(0.0)
                + clip["adsr"]["decay"].as_f64().unwrap_or(0.0),
        )
    };
    // Match Nota's split edge cap in played beats, leaving room for the retained ADSR.
    let fade = if length > 1e-9 && fade > 1e-9 {
        fade.min(length * 0.5).min((length - reserved).max(0.0))
    } else {
        0.0
    };
    if clip["adsr"].is_null() {
        if fade <= 1e-12 {
            return Ok(());
        }
        clip["adsr"] = json!({});
    }
    let adsr = &mut clip["adsr"];
    if new_head {
        set_number(adsr, "decay", 0.0, 0.0)?;
        set_number(adsr, "decayCurve", 0.0, 0.0)?;
    }
    set_number(adsr, stage, if fade > 1e-12 { fade } else { 0.0 }, 0.0)?;
    set_number(adsr, curve, 0.0, 0.0)
}

fn set_adsr(clip: &mut Value, adsr: ClipAdsr) -> Result<(), SessionError> {
    validate_number(
        adsr.sustain,
        0.0,
        1.0,
        "ADSR sustain must be between 0 and 1",
    )?;
    let stages = [
        ("attack", "attackCurve", adsr.attack, adsr.attack_curve),
        ("decay", "decayCurve", adsr.decay, adsr.decay_curve),
        ("release", "releaseCurve", adsr.release, adsr.release_curve),
    ];
    for (_, _, length, curve) in stages {
        validate_number(
            length,
            0.0,
            f64::MAX,
            "ADSR stage lengths must be finite and nonnegative",
        )?;
        validate_number(curve, -1.0, 1.0, "ADSR curves must be between -1 and 1")?;
    }
    validate_number(
        adsr.attack + adsr.decay,
        0.0,
        f64::MAX,
        "ADSR attack and decay must fit a finite span",
    )?;

    let mut updated = clip["adsr"].clone();
    if updated.is_null() {
        updated = json!({});
    }
    set_number(&mut updated, "sustain", adsr.sustain, 1.0)?;
    for (time_key, curve_key, length, curve) in stages {
        set_number(&mut updated, time_key, length, 0.0)?;
        set_number(
            &mut updated,
            curve_key,
            if length == 0.0 { 0.0 } else { curve },
            0.0,
        )?;
    }
    let identity =
        adsr.attack == 0.0 && adsr.decay == 0.0 && adsr.release == 0.0 && adsr.sustain == 1.0;
    let data = object(clip, "audio clip")?;
    if identity
        && object(&mut updated, "adsr")?.keys().all(|key| {
            key == "sustain"
                || stages
                    .iter()
                    .any(|(time, curve, _, _)| key == time || key == curve)
        })
    {
        data.remove("adsr");
    } else if data.get("adsr") != Some(&updated) {
        data.insert("adsr".into(), updated);
    }
    Ok(())
}

const WARP_TIMING_FIELDS: &[&str] = &["loop", "loopTiming", "warpSourceWindow"];

pub fn audio_warp_editable(clip: &Value) -> bool {
    WARP_TIMING_FIELDS
        .iter()
        .all(|field| clip[*field].is_null())
}

impl ClipLoop {
    /// Audio loops repeat material over an independent arrangement duration.
    pub fn audio(clip: &Value) -> Option<Self> {
        let region = &clip["loop"];
        let begin = beat(region, "begin", 0.).ok()?;
        let end = beat(region, "end", 0.).ok()?;
        let duration = beat(region, "duration", 0.).ok()?;
        (begin >= 0. && end > begin && duration > 0.).then_some(Self {
            begin,
            end,
            duration: Some(duration),
            offset: beat(region, "offset", 0.).ok()?,
        })
    }
}

fn ensure_material_editable(clip: &Value) -> Result<(), SessionError> {
    if clip["loop"].is_null() {
        return ensure_simple(clip, &["loopTiming"]);
    }
    if ClipLoop::audio(clip).is_none() {
        return Err(SessionError::MalformedField("loop"));
    }
    let timing = &clip["loopTiming"];
    if !timing.is_null() {
        beat(timing, "offset", 0.)?;
        if beat(timing, "duration", 0.)? <= 0. {
            return Err(SessionError::MalformedField("loopTiming"));
        }
    }
    ensure_simple(clip, &["warpSourceWindow"])
}

fn warp_bounds(clip: &Value, total: f64) -> Result<[f64; 2], SessionError> {
    let retained = &clip["warpSourceWindow"];
    if retained.is_null() {
        return Ok([0., total]);
    }
    let first = beat(retained, "playStart", -1.)?;
    let last = beat(retained, "playEnd", -1.)?;
    validate_span(first, last - first)?;
    if last > total || beat(retained, "startBeat", -1.)? < 0. {
        return Err(SessionError::MalformedField("warpSourceWindow"));
    }
    Ok([first, last])
}

impl ClipWarp {
    /// Whether the warp of `total` beats takes edits. A split half does, over its whole source.
    pub fn editable(clip: &Value, total: f64) -> bool {
        ensure_material_editable(clip).is_ok() && warp_bounds(clip, total).is_ok()
    }
}

fn plays_split_window(clip: &Value, total: f64) -> Result<bool, SessionError> {
    let [first, last] = warp_bounds(clip, total)?;
    let begin = beat(clip, "warpPlayStart", 0.)?;
    let end = beat(clip, "warpPlayEnd", 0.)?;
    let end = if end == 0. { total } else { end };
    Ok(first <= begin && end <= last)
}

impl ClipWarpMode {
    pub fn from_clip(clip: &Value) -> Result<Self, SessionError> {
        if clip["warpMode"].is_null() {
            // A saved warp without a mode loads as Beats (ProjectModel.cs:539). Other clips start
            // in Complex (Track.h:87).
            return Ok(if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
                Self::Beats
            } else {
                Self::Complex
            });
        }
        clip["warpMode"]
            .as_u64()
            .and_then(|code| usize::try_from(code).ok())
            .and_then(|code| Self::ALL.get(code).copied())
            .ok_or(SessionError::MalformedField("warpMode"))
    }
}

fn ensure_known_markers(clip: &Value) -> Result<(), SessionError> {
    let old_markers = match &clip["warpMarkers"] {
        Value::Null => return Ok(()),
        Value::Array(markers) => markers,
        _ => return Err(SessionError::MalformedField("warpMarkers")),
    };
    if old_markers.iter().any(|marker| {
        marker.as_object().is_none_or(|marker| {
            marker
                .keys()
                .any(|key| !matches!(key.as_str(), "beat" | "src"))
        })
    }) {
        return Err(SessionError::InvalidEdit(
            "cannot replace warp markers with unknown settings",
        ));
    }
    Ok(())
}

pub(super) fn set_warp(
    clip: &mut Value,
    warp: Option<&ClipWarp>,
    source_frames: Option<u64>,
) -> Result<(), SessionError> {
    ensure_material_editable(clip)?;
    let enabled = clip["warpEnabled"].as_i64().unwrap_or(0) != 0;
    let mode = ClipWarpMode::from_clip(clip)? as u8;
    let Some(warp) = warp else {
        if enabled {
            let data = object(clip, "audio clip")?;
            data.insert("warpEnabled".into(), json!(0));
            data.insert("warpMode".into(), json!(mode));
            data.remove("warpSourceWindow");
        }
        return Ok(());
    };
    validate_span(0., warp.beats)?;
    let maximum = source_frames.expect("enabled warp validates the sample") as f64;
    let valid_pair = |pair: &[crate::WarpMarker]| {
        pair[0].beat < pair[1].beat && pair[0].source_frame < pair[1].source_frame
    };
    if !warp.markers.is_empty()
        && (warp.markers.len() < 2
            || warp
                .markers
                .first()
                .is_none_or(|marker| !marker.beat.is_finite() || marker.beat < 0.)
            || warp
                .markers
                .last()
                .is_none_or(|marker| marker.beat != warp.beats)
            || !warp.markers.windows(2).all(valid_pair)
            || warp.markers.iter().any(|mark| {
                !mark.source_frame.is_finite()
                    || mark.source_frame < 0.
                    // A region that starts inside a frame ends less than one past the file.
                    || mark.source_frame >= maximum + 1.0
            }))
    {
        return Err(SessionError::InvalidEdit(
            "warp markers must strictly increase within the clip and sample",
        ));
    }
    let same_markers = !warp.markers.is_empty()
        && clip["warpMarkers"].as_array().is_some_and(|previous| {
            previous.len() == warp.markers.len()
                && previous.iter().zip(&warp.markers).all(|(old, mark)| {
                    old["src"].as_f64() == Some(mark.source_frame)
                        && old["beat"].as_f64() == Some(mark.beat)
                })
        });
    if !enabled && !same_markers && !warp_markers_fit(clip) {
        // The kept markers belong to a region that the clip no longer plays, with their trim.
        let data = object(clip, "audio clip")?;
        data.remove("warpPlayStart");
        data.remove("warpPlayEnd");
    }
    if clip
        .get("warpPlayEnd")
        .and_then(Value::as_f64)
        .is_some_and(|end| end > warp.beats)
    {
        return Err(SessionError::InvalidEdit(
            "warp length would invalidate its retained trim",
        ));
    }
    // A split half shares the stretch made before the cut, as in Nota's reuseWarpCache, until
    // its markers change or it plays more than the uncut clip did.
    if !(enabled && same_markers && plays_split_window(clip, warp.beats)?) {
        object(clip, "audio clip")?.remove("warpSourceWindow");
    }
    if enabled && same_markers {
        return Ok(());
    }
    if !same_markers {
        ensure_known_markers(clip)?;
    }
    forget_marked_region(clip);
    let data = object(clip, "audio clip")?;
    data.insert("warpEnabled".into(), json!(1));
    data.insert("warpMode".into(), json!(mode));
    data.insert("warpBeats".into(), json!(warp.beats));
    if !same_markers && (!warp.markers.is_empty() || data.contains_key("warpMarkers")) {
        data.insert(
            "warpMarkers".into(),
            Value::Array(
                warp.markers
                    .iter()
                    .map(|m| json!({"beat":m.beat,"src":m.source_frame}))
                    .collect(),
            ),
        );
    }
    Ok(())
}

pub(crate) fn select_take(
    edit: &mut Candidate<'_>,
    track: crate::TrackId,
    selected: i32,
) -> Result<(), SessionError> {
    let track = edit.track_index(track)?;
    edit.clip_track(track, ClipKind::Audio)?;
    let data = &edit.manifest["tracks"][track];
    let takes = items(&data["takes"]);
    let take = takes
        .iter()
        .find(|take| take["id"].as_i64() == Some(i64::from(selected)))
        .ok_or(SessionError::InvalidEdit("take is not on this track"))?;
    let group = take["group"]
        .as_i64()
        .ok_or(SessionError::MalformedField("take.group"))?;
    let ids: Vec<_> = takes
        .iter()
        .filter(|take| take["group"].as_i64() == Some(group))
        .filter_map(|take| take["id"].as_i64())
        .collect();
    let mut active = items(&data["audioClips"])
        .iter()
        .enumerate()
        .filter(|(_, clip)| clip["takeId"].as_i64().is_some_and(|id| ids.contains(&id)));
    let (index, clip) = active
        .next()
        .ok_or(SessionError::InvalidEdit("take has no active section"))?;
    if active.next().is_some() || clip["joinedEdges"].as_u64().unwrap_or(0) != 0 {
        return Err(SessionError::InvalidEdit("take has a comp already"));
    }
    ensure_simple(clip, &["loop", "loopTiming"])?;
    let start = take_start(edit, take)?;
    let take = take.clone();
    let clip = object(
        edit.clip_mut(ClipPosition {
            track,
            kind: ClipKind::Audio,
            index,
            session: false,
        })?,
        "audio clip",
    )?;
    // The take plays where it was recorded, on the project's clock.
    clip.remove("retainedTiming");
    clip.insert("startBeat".into(), start);
    for (clip_key, take_key) in [
        ("takeId", "id"),
        ("sample", "sample"),
        ("sourceOffsetFrames", "sourceOffsetFrames"),
        ("lengthFrames", "lengthFrames"),
    ] {
        let value = take
            .get(take_key)
            .ok_or(SessionError::MalformedField("take"))?;
        clip.insert(clip_key.into(), value.clone());
    }
    Ok(())
}

fn take_start(edit: &Candidate<'_>, take: &Value) -> Result<Value, SessionError> {
    let origin = take["originBeat"]
        .as_f64()
        .ok_or(SessionError::MalformedField("take.originBeat"))?;
    let offset = take["sourceOffsetFrames"]
        .as_f64()
        .filter(|&offset| offset >= 0.)
        .ok_or(SessionError::MalformedField("take.sourceOffsetFrames"))?;
    if offset == 0. {
        return Ok(take["originBeat"].clone());
    }
    let sample = take["sample"]
        .as_str()
        .ok_or(SessionError::MalformedField("take.sample"))?;
    let length = take["lengthFrames"]
        .as_u64()
        .ok_or(SessionError::MalformedField("take.lengthFrames"))?;
    let wav = WavReader::open(File::open(edit.document.resolve_sample(sample)?)?)?;
    check_region(offset.floor(), length, wav.len() as u64)?;
    let clock = edit.audio_clock()?;
    // Nota AudioTake::beatAtFrame anchors source frame zero at originBeat.
    let start =
        clock.beat_at_seconds(clock.seconds_at(origin) + offset / f64::from(wav.sample_rate()));
    if !start.is_finite() {
        return Err(SessionError::InvalidEdit("take start is not representable"));
    }
    Ok(json!(start))
}

fn make_occurrence_unique(
    edit: &mut Candidate<'_>,
    id: ClipId,
    kind: ClipKind,
    at: f64,
) -> Result<(), SessionError> {
    let pos = position(edit, id, kind)?;
    if pos.session {
        return Err(SessionError::InvalidEdit("expected an arrangement clip"));
    }
    let clip = edit.clip(pos);
    let region = &clip["loop"];
    if region.is_null() {
        return Err(SessionError::InvalidEdit("clip has no loop"));
    }
    let start = beat(clip, "startBeat", 0.)?;
    let duration = match kind {
        ClipKind::Midi => beat(clip, "lengthBeats", 0.)?,
        ClipKind::Audio => beat(region, "duration", 0.)?,
    };
    validate_span(start, duration)?;
    let source_start = beat(region, "begin", 0.)?;
    let period = beat(region, "end", 0.)? - source_start;
    validate_span(source_start, period)?;
    let offset = beat(region, "offset", 0.)?;
    let (begin, end, phase) = occurrence(duration, at - start, period, offset)?;
    let before = begin > 0.;
    let after = end < duration;
    let source = source_id(clip)?;
    if !before && !after && source.is_none() {
        return Err(SessionError::InvalidEdit(
            "this loop occurrence is already independent",
        ));
    }

    let link = source.or_else(|| (before && after).then(|| edit.new_clip_source()));
    let points = match kind {
        ClipKind::Midi => envelope_points(&clip["volumeEnvelope"])?,
        // An audio piece shapes from the start of the loop it was cut from.
        ClipKind::Audio => Vec::new(),
    };
    let piece = |begin: f64, end: f64, offset: f64, link: Option<u64>| match kind {
        ClipKind::Midi => midi_loop_piece(clip, &points, start, begin, end, offset, link),
        ClipKind::Audio => audio_loop_piece(clip, start, begin, end, offset, link),
    };
    let mut pieces = Vec::with_capacity(3);
    if before {
        pieces.push(piece(0., begin, offset, link)?);
    }
    pieces.push(piece(begin, end, phase, None)?);
    if after {
        pieces.push(piece(end, duration, 0., link)?);
    }
    // Retain the original identity on the first piece. Every inserted placement and note
    // receives a fresh identity, even if its data remains linked to the original source.
    let new_ids = pieces[1..]
        .iter()
        .map(ClipIdentity::from_clip)
        .collect::<Vec<_>>();
    let clips = list(&mut edit.manifest["tracks"][pos.track], kind.field())?;
    clips.splice(pos.index..=pos.index, pieces);
    let ids = edit.ids.0[pos.track].clips_mut(kind);
    ids.splice(pos.index + 1..pos.index + 1, new_ids);
    Ok(())
}

fn audio_loop_piece(
    original: &Value,
    original_start: f64,
    begin: f64,
    end: f64,
    offset: f64,
    link: Option<u64>,
) -> Result<Value, SessionError> {
    let mut clip = original.clone();
    let start = original_start + begin;
    let length = (original_start + end) - start;
    validate_span(start, length)?;
    slice_audio_loop(&mut clip, begin, length)?;
    set_number(&mut clip, "startBeat", start, 0.)?;
    set_number(&mut clip["loop"], "offset", offset, 0.)?;
    let data = object(&mut clip, "audio clip")?;
    match link {
        Some(link) => {
            data.insert("clipSourceId".into(), json!(link));
        }
        None => {
            data.remove("clipSourceId");
        }
    }
    Ok(clip)
}

/// Keeps `length` beats of the repeats from `begin` on, in beats of the clip, and the fades of
/// the whole loop (audioSlice, ClipHelpers.h:360).
pub(crate) fn slice_audio_loop(
    clip: &mut Value,
    begin: f64,
    length: f64,
) -> Result<(), SessionError> {
    let edges = clip["joinedEdges"].as_u64().unwrap_or(0);
    if edges > 3 {
        return Err(SessionError::MalformedField("joinedEdges"));
    }
    let whole = beat(&clip["loop"], "duration", 0.)?;
    let offset = beat(&clip["loop"], "offset", 0.)?;
    set_number(&mut clip["loop"], "offset", offset + begin, 0.)?;
    set_number(&mut clip["loop"], "duration", length, 0.)?;
    if clip["loopTiming"].is_null() {
        clip["loopTiming"] = json!({"duration": whole, "fades": (!edges & 3)});
    }
    let original = beat(&clip["loopTiming"], "offset", 0.)?;
    set_number(&mut clip["loopTiming"], "offset", original + begin, 0.)?;
    // Kept timing says when the clip starts, so a piece that starts later cannot keep it
    // (retainedGeometryChanged, Track.h:142).
    if begin > 0. {
        object(clip, "audio clip")?.remove("retainedTiming");
    }
    Ok(())
}

fn occurrence(
    duration: f64,
    beat: f64,
    period: f64,
    offset: f64,
) -> Result<(f64, f64, f64), SessionError> {
    let invalid = SessionError::InvalidEdit("beat does not select a loop occurrence");
    if !(0.0..duration).contains(&beat) {
        return Err(invalid);
    }
    let mut phase = offset % period;
    if phase < 0. {
        phase += period;
    }
    let first_end = period - phase;
    if beat < first_end {
        return Ok((0., first_end.min(duration), phase));
    }
    let index = ((beat - first_end) / period).floor();
    let mut begin = index.mul_add(period, first_end);
    let mut end = (index + 1.).mul_add(period, first_end);
    if begin > beat {
        end = begin;
        begin = (index - 1.).mul_add(period, first_end);
    } else if end <= beat {
        begin = end;
        end = (index + 2.).mul_add(period, first_end);
    }
    if !(begin..end).contains(&beat) {
        return Err(invalid);
    }
    Ok((begin, end.min(duration), 0.))
}

fn midi_loop_piece(
    original: &Value,
    volume: &[EnvelopePoint<'_>],
    original_start: f64,
    begin: f64,
    end: f64,
    offset: f64,
    link: Option<u64>,
) -> Result<Value, SessionError> {
    let mut clip = original.clone();
    let start = original_start + begin;
    let length = (original_start + end) - start;
    validate_span(start, length)?;
    set_number(&mut clip, "startBeat", start, 0.)?;
    set_number(&mut clip, "lengthBeats", length, 0.)?;
    set_number(&mut clip["loop"], "offset", offset, 0.)?;
    if !clip["loop"]["duration"].is_null() {
        set_number(&mut clip["loop"], "duration", length, 0.)?;
    }
    if let Some(link) = link {
        clip["clipSourceId"] = json!(link);
    } else {
        object(&mut clip, "MIDI clip")?.remove("clipSourceId");
    }
    if !volume.is_empty() {
        clip["volumeEnvelope"] = Value::Array(slice_envelope(volume, begin, end));
    }
    Ok(clip)
}

struct EnvelopePoint<'a> {
    original: &'a Value,
    beat: f64,
    value: f64,
    curve: f64,
}

fn envelope_points(envelope: &Value) -> Result<Vec<EnvelopePoint<'_>>, SessionError> {
    if envelope.is_null() {
        return Ok(Vec::new());
    }
    let points = envelope
        .as_array()
        .ok_or(SessionError::MalformedField("volumeEnvelope"))?;
    let points = points
        .iter()
        .map(|point| {
            let value = beat(point, "value", 0.)?;
            let curve = beat(point, "curve", 0.)?;
            if value.abs() > f64::from(f32::MAX) || curve.abs() > 1. {
                return Err(SessionError::MalformedField("volumeEnvelope"));
            }
            Ok(EnvelopePoint {
                original: point,
                beat: beat(point, "beat", 0.)?,
                value,
                curve,
            })
        })
        .collect::<Result<Vec<_>, SessionError>>()?;
    if !points.windows(2).all(|pair| pair[0].beat <= pair[1].beat) {
        return Err(SessionError::MalformedField("volumeEnvelope"));
    }
    Ok(points)
}

// MIDI volume follows placement time. Notes, velocity envelopes, and controllers stay
// in source time and are therefore carried in full on each loop piece.
fn slice_envelope(points: &[EnvelopePoint<'_>], begin: f64, end: f64) -> Vec<Value> {
    const EPSILON: f64 = 1e-9;
    let node = |at: f64, point: Option<&EnvelopePoint<'_>>| {
        let mut node = point.map_or_else(|| json!({}), |point| point.original.clone());
        node["beat"] = json!(at - begin);
        node["value"] = json!(point.map_or_else(
            || envelope_value(points, points.partition_point(|point| point.beat <= at), at),
            |point| point.value
        ));
        let next = points.partition_point(|point| point.beat <= at + EPSILON);
        let curve = if next > 0 && next < points.len() {
            let previous = &points[next - 1];
            let next = &points[next];
            let fraction =
                (end.min(next.beat) - at.max(previous.beat)) / (next.beat - previous.beat);
            previous.curve * fraction.clamp(0., 1.)
        } else {
            0.
        };
        node["curve"] = json!(curve);
        node
    };
    // Two points on one beat make a jump. An edge on it reads the first one, and both stay
    // inside the piece (laneSliceExact, ClipHelpers.h:133).
    let edge = |at: f64| {
        let first = points.partition_point(|point| point.beat < at);
        node(at, points.get(first).filter(|point| point.beat == at))
    };
    let interior = points
        .iter()
        .filter(|point| point.beat > begin + EPSILON && point.beat < end - EPSILON)
        .map(|point| node(point.beat, Some(point)));
    std::iter::once(edge(begin))
        .chain(interior)
        .chain(std::iter::once(edge(end)))
        .collect()
}

fn envelope_value(points: &[EnvelopePoint<'_>], upper: usize, at: f64) -> f64 {
    let previous = &points[upper.saturating_sub(1)];
    if upper == 0 || upper == points.len() || previous.beat == at {
        return previous.value;
    }
    let next = &points[upper];
    let t = (at - previous.beat) / (next.beat - previous.beat);
    let k = -8. * previous.curve;
    let t = if k.abs() < 1e-6 {
        t
    } else {
        (k * t).exp_m1() / k.exp_m1()
    };
    previous.value + (next.value - previous.value) * t
}
