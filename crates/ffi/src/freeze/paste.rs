// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement overwrite behavior adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    ffi::{CStr, c_char},
    ops::Range,
    path::Path,
};

use ndms_media::Audio;
use ndms_session::whole_frames;
use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, state::Engine};

use super::MAX_FRAMES;

const EPSILON: f64 = 1e-6;

/// # Safety
/// For positive frames, interleaved must point to that many readable stereo frames.
/// A non-null name must be a readable, NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_paste_audio_frames(
    engine: *mut NotaEngine,
    track: i32,
    interleaved: *const f32,
    frames: i64,
    at: f64,
    name: *const c_char,
) -> i32 {
    let Ok(frames) = usize::try_from(frames) else {
        return -1;
    };
    if !(1..=MAX_FRAMES).contains(&frames)
        || interleaved.is_null()
        || !interleaved.is_aligned()
        || !at.is_finite()
    {
        return -1;
    }
    let name = if name.is_null() {
        ""
    } else {
        let Ok(value) = (unsafe { CStr::from_ptr(name) }).to_str() else {
            return -1;
        };
        value
    };
    let pcm = unsafe { std::slice::from_raw_parts(interleaved.cast::<[f32; 2]>(), frames) };
    access(engine, -1, -1, |engine| {
        paste(engine, track, pcm, at.max(0.0), name).unwrap_or(-1)
    })
}

fn paste(
    engine: &mut Engine,
    id: i32,
    pcm: &[[f32; 2]],
    start: f64,
    name: &str,
) -> Result<i32, NotaResult> {
    let index = engine.track_index(id).ok_or(NotaResult::InvalidArg)?;
    let track = &engine.document().manifest()["tracks"][index];
    if track["type"].as_i64().unwrap_or(0) != 0
        || start > 1e8
        || pcm.as_flattened().iter().any(|sample| !sample.is_finite())
    {
        return Err(NotaResult::InvalidArg);
    }
    // Generated WAV assets require an integer sample rate.
    let rate = super::valid_rate(engine.sample_rate())
        .filter(|rate| rate.fract() == 0.0)
        .ok_or(NotaResult::InvalidArg)?;
    let end = engine.beat_at_seconds(engine.seconds_at_beat(start) + pcm.len() as f64 / rate);
    if !end.is_finite() || end <= start || end > 1e8 {
        return Err(NotaResult::InvalidArg);
    }
    let mut remaining = Vec::new();
    if let Some(clips) = track["audioClips"].as_array() {
        remaining
            .try_reserve(clips.len() + 2)
            .map_err(|_| NotaResult::Unknown)?;
        for clip in clips {
            let extent = Clip::read(engine, clip)?;
            if extent.beats.end <= start + EPSILON || extent.beats.start >= end - EPSILON {
                remaining.push(clip.clone());
                continue;
            }
            if start > extent.beats.start + EPSILON
                && let Some(left) = extent.slice(engine, clip, extent.beats.start..start)?
            {
                remaining.push(left);
            }
            if end < extent.beats.end - EPSILON
                && let Some(right) = extent.slice(engine, clip, end..extent.beats.end)?
            {
                remaining.push(right);
            }
        }
    }
    let inserted = i32::try_from(remaining.len()).map_err(|_| NotaResult::InvalidArg)?;
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(pcm.len())
        .map_err(|_| NotaResult::Unknown)?;
    samples.extend_from_slice(pcm);
    let audio = Audio {
        sample_rate: rate as u32,
        frames: samples,
    };
    engine.edit_with_generated_audio(&audio, 2, |manifest, asset| {
        let path = asset.path.to_str().ok_or(NotaResult::InvalidArg)?;
        remaining.push(json!({
            "sample": path,
            "startBeat": start,
            "sourceOffsetFrames": 0.0,
            "lengthFrames": pcm.len(),
            "active": true,
            "name": name
        }));
        manifest["tracks"][index]["audioClips"] = Value::Array(remaining);
        Ok(())
    })?;
    Ok(inserted)
}

enum Timing {
    Source {
        offset: f64,
        frames: f64,
        per_second: f64,
    },
    Warp(Range<f64>),
    Loop,
    Retained,
}

struct Clip {
    beats: Range<f64>,
    timing: Timing,
    reversed: bool,
}

impl Clip {
    fn read(engine: &Engine, clip: &Value) -> Result<Self, NotaResult> {
        let start = field(clip, "startBeat", 0.0);
        let reversed = clip["reversed"].as_bool().unwrap_or(false);
        let warped = clip["warpEnabled"].as_i64().unwrap_or(0) != 0
            && clip["warpMarkers"].as_array().is_some_and(|m| m.len() >= 2);
        let warp_beats = field(clip, "warpBeats", 0.0);
        let (end, timing) = if let Some(looped) = clip.get("loop").filter(|v| v.is_object()) {
            (start + field(looped, "duration", 0.0), Timing::Loop)
        } else if let Some(retained) = clip.get("retainedTiming").filter(|v| v.is_object()) {
            let seconds = field(retained, "endSeconds", 0.0) - field(retained, "startSeconds", 0.0);
            (
                engine.beat_at_seconds(engine.seconds_at_beat(start) + seconds),
                Timing::Retained,
            )
        } else if warped && warp_beats > 0.0 {
            let head = field(clip, "warpPlayStart", 0.0);
            let tail = field(clip, "warpPlayEnd", 0.0);
            let tail = if tail > 0.0 { tail } else { warp_beats };
            (start + tail - head, Timing::Warp(head..tail))
        } else {
            let source = clip["sample"].as_str().ok_or(NotaResult::InvalidArg)?;
            let asset = engine
                .sample_by_path(Path::new(source))
                .ok_or(NotaResult::InvalidArg)?;
            let offset = field(clip, "sourceOffsetFrames", 0.0);
            let remaining = (asset.frame_count() as f64 - offset).max(0.0);
            let frames = clip["lengthFrames"]
                .as_i64()
                .filter(|length| *length > 0)
                .map_or(remaining, |length| remaining.min(length as f64));
            let pitch = field(clip, "pitchSemitones", 0.0);
            let per_second = f64::from(asset.sample_rate()) * (pitch / 12.0).exp2();
            if !per_second.is_finite() || per_second <= 0.0 {
                return Err(NotaResult::InvalidArg);
            }
            (
                engine.beat_at_seconds(engine.seconds_at_beat(start) + frames / per_second),
                Timing::Source {
                    offset,
                    frames,
                    per_second,
                },
            )
        };
        if !start.is_finite() || !end.is_finite() || end < start {
            return Err(NotaResult::InvalidArg);
        }
        Ok(Self {
            beats: start..end,
            timing,
            reversed,
        })
    }

    fn slice(
        &self,
        engine: &Engine,
        source: &Value,
        beats: Range<f64>,
    ) -> Result<Option<Value>, NotaResult> {
        let mut clip = source.clone();
        let from = beats.start - self.beats.start;
        let to = beats.end - self.beats.start;
        let head_changed = from > EPSILON;
        let tail_changed = self.beats.end - beats.end > EPSILON;
        clip["startBeat"] = json!(beats.start);
        match &self.timing {
            Timing::Source {
                offset,
                frames,
                per_second,
            } => {
                let anchor = engine.seconds_at_beat(self.beats.start);
                let cuts = |beat: f64| {
                    let elapsed = engine.seconds_at_beat(beat) - anchor;
                    (whole_frames(elapsed * per_second) as f64).min(*frames)
                };
                let first = if head_changed { cuts(beats.start) } else { 0.0 };
                let last = if tail_changed {
                    cuts(beats.end)
                } else {
                    *frames
                };
                let length = (last - first) as i64;
                if length <= 0 {
                    return Ok(None);
                }
                let kept = offset + if self.reversed { frames - last } else { first };
                clip["sourceOffsetFrames"] = json!(kept);
                clip["lengthFrames"] = json!(length);
                let whole = (*offset, *frames as u64);
                ndms_session::keep_marked_region(&mut clip, whole, (kept, length as u64));
            }
            Timing::Warp(warp) => {
                let (start, end) = if self.reversed {
                    (warp.end - to, warp.end - from)
                } else {
                    (warp.start + from, warp.start + to)
                };
                clip["warpPlayStart"] = json!(start.max(0.0));
                clip["warpPlayEnd"] = json!(end);
            }
            Timing::Loop => {
                let old = &source["loop"];
                clip["loop"]["duration"] = json!(to - from);
                if old["region"].is_object() {
                    clip["loop"]["region"]["offset"] =
                        json!(field(&old["region"], "offset", 0.0) + from);
                } else {
                    clip["loop"]["offset"] = json!(field(old, "offset", 0.0) + from);
                }
            }
            Timing::Retained => {
                return crate::clips::slice_arrangement(
                    engine,
                    "audioClips",
                    source,
                    beats.start,
                    beats.end,
                )
                .map(Some);
            }
        }
        if clip["adsr"].is_object() && !matches!(self.timing, Timing::Loop) {
            if head_changed {
                for key in ["attack", "decay", "attackCurve", "decayCurve"] {
                    clip["adsr"][key] = json!(0);
                }
            }
            if tail_changed {
                clip["adsr"]["release"] = json!(0);
                clip["adsr"]["releaseCurve"] = json!(0);
            }
        }
        for key in ["volumeEnvelope", "panEnvelope"] {
            if let Some(points) = source[key].as_array().filter(|points| !points.is_empty()) {
                clip[key] = Value::Array(slice_envelope(points, from, to));
            }
        }
        Ok(Some(clip))
    }
}

fn field(value: &Value, key: &str, fallback: f64) -> f64 {
    value[key].as_f64().unwrap_or(fallback)
}

fn slice_envelope(points: &[Value], start: f64, end: f64) -> Vec<Value> {
    let mut points = points.to_vec();
    let beat = |point: &Value| field(point, "beat", 0.0);
    points.sort_by(|left, right| beat(left).total_cmp(&beat(right)));
    let mut cuts = vec![start];
    for point in &points {
        let at = beat(point);
        if start < at && at < end && cuts.last() != Some(&at) {
            cuts.push(at);
        }
    }
    cuts.push(end);
    cuts.iter().enumerate().map(|(i, &at)| {
        let next = points.partition_point(|point| beat(point) <= at);
        let point = |at: f64, value: f64, curve: f64| json!({"beat": at - start, "value": value, "curve": curve});
        if next == 0 || next == points.len() {
            let edge = &points[next.saturating_sub(1)];
            return point(at, field(edge, "value", 0.0), 0.0);
        }
        let left = &points[next - 1];
        let right = &points[next];
        let width = beat(right) - beat(left);
        let slope = field(left, "curve", 0.0).clamp(-1.0, 1.0);
        let t = (at - beat(left)) / width;
        let x = -8.0 * slope;
        let weight = if x.abs() < 1e-6 { t } else { (x * t).exp_m1() / x.exp_m1() };
        let l = field(left, "value", 0.0);
        let r = field(right, "value", 0.0);
        let outgoing = cuts.get(i + 1).map_or(0.0, |next| slope * (next - at) / width);
        point(at, l + (r - l) * weight, outgoing)
    }).collect()
}
