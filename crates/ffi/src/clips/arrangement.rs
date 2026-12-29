// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::borrow::Cow;

use ndms_session::{AudioRegion, AudioSource, end_moved_timing, whole_frames};
use serde_json::{Value, json};

use crate::state::Engine;
use crate::transport::placement::split_fade_beats;
use crate::{NotaEngine, NotaResult, access, change};

use super::media::{region, source_sample};
use super::ranges::raise_fade;
use super::warp::{keep_marked_region, played_window};
use super::{AUDIO, ClipAddress, INVALID, MIDI, array_mut, field, finite, items, kind};

const MIN_BEATS: f64 = 0.0001;
const EPS: f64 = 0.000_001;

pub(crate) fn clip_end(engine: &Engine, kind: &str, clip: &Value) -> Option<f64> {
    let start = field(clip, "startBeat", 0.0);
    if kind == MIDI {
        return Some(start + field(clip, "lengthBeats", 0.0));
    }
    if let Some(length) = clip["loop"]["duration"].as_f64() {
        return Some(start + length);
    }
    if let Some(end) = clip["retainedTiming"]["endSeconds"].as_f64() {
        return Some(engine.beat_at_seconds(end));
    }
    if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
        let width = field(clip, "warpBeats", 0.0);
        let window = played_window(clip, width);
        return Some(start + window.end - window.start);
    }
    let sample = source_sample(engine, clip)?;
    let (_, length) = region(clip, sample)?;
    let rate = source_rate(clip, f64::from(sample.sample_rate()));
    Some(engine.beat_at_seconds(engine.seconds_at_beat(start) + length / rate))
}

/// Source frames that one second of an unwarped clip plays, with its pitch.
pub(super) fn source_rate(clip: &Value, sample_rate: f64) -> f64 {
    sample_rate * (field(clip, "pitchSemitones", 0.0) / 12.0).exp2()
}

/// A clip that keeps its own timing, as the ordinary clip that sounds the same. A range copy cuts
/// its pieces from this one (deliberately unlike audioSlice, ClipHelpers.h, which reads another
/// position than the one heard).
pub(super) fn heard_clip<'a>(
    engine: &Engine,
    kind: &str,
    clip: &'a Value,
) -> Result<Cow<'a, Value>, NotaResult> {
    if kind != AUDIO || clip["retainedTiming"].is_null() {
        return Ok(Cow::Borrowed(clip));
    }
    let frames = source_sample(engine, clip).ok_or(INVALID)?.frame_count();
    ndms_session::on_project_clock(clip, frames, engine.tempo())
        .map(Cow::Owned)
        .map_err(|_| INVALID)
}

fn shaped_value(a: &Value, b: &Value, t: f64) -> f64 {
    let k = -8.0 * field(a, "curve", 0.0);
    let t = if k.abs() < 1e-6 {
        t
    } else {
        (t * k).exp_m1() / k.exp_m1()
    };
    let left = field(a, "value", 0.0);
    left + (field(b, "value", 0.0) - left) * t
}

pub(super) fn boundary(points: &[Value], at: f64) -> Value {
    let upper = points.partition_point(|point| field(point, "beat", 0.0) <= at);
    let low = upper.saturating_sub(1);
    let mut point = points[low].clone();
    let left = field(&point, "beat", 0.0);
    if left < at
        && let Some(next) = points.get(upper)
    {
        let t = (at - left) / (field(next, "beat", 0.0) - left);
        point["value"] = json!(shaped_value(&point, next, t));
        point["curve"] = json!(field(&point, "curve", 0.0) * (1.0 - t));
    }
    point["beat"] = json!(at);
    point
}

pub(super) fn lane_slice(points: &[Value], from: f64, to: f64) -> Vec<Value> {
    if points.is_empty() {
        return Vec::new();
    }
    let mut result = vec![boundary(points, from)];
    result.extend(
        points
            .iter()
            .filter(|p| (from..to).contains(&field(p, "beat", 0.0)) && field(p, "beat", 0.0) > from)
            .cloned(),
    );
    result.push(boundary(points, to));
    for pair in 0..result.len().saturating_sub(1) {
        let (left, right) = (
            field(&result[pair], "beat", 0.0),
            field(&result[pair + 1], "beat", 0.0),
        );
        let upper = points.partition_point(|point| field(point, "beat", 0.0) <= left);
        if upper > 0 && upper < points.len() {
            let a = &points[upper - 1];
            let original_len = field(&points[upper], "beat", 0.0) - field(a, "beat", 0.0);
            result[pair]["curve"] = json!(field(a, "curve", 0.0) * (right - left) / original_len);
        }
    }
    for point in &mut result {
        point["beat"] = json!(field(point, "beat", 0.0) - from);
    }
    result
}

pub(crate) fn reshape_midi_time(clip: &mut Value, shift: f64, scale: f64) {
    let transform = |v: f64| (v + shift) * scale;
    if let Some(notes) = clip["notes"].as_array_mut() {
        for note in notes {
            note["start"] = json!(transform(field(note, "start", 0.0)));
            if scale != 1.0 {
                note["length"] = json!(field(note, "length", 0.0) * scale);
                if let Some(mpe) = note["mpe"].as_object_mut() {
                    for key in [
                        "bend",
                        "pressure",
                        "slide",
                        "liltVibrato",
                        "liltExpression",
                        "liltRelease",
                        "liltDrift",
                    ] {
                        if let Some(list) = mpe.get_mut(key).and_then(Value::as_array_mut) {
                            for at in list.iter_mut().step_by(2) {
                                if let Some(value) = at.as_f64() {
                                    *at = json!(value * scale);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(lanes) = clip["controllers"].as_array_mut() {
        for lane in lanes {
            if let Some(points) = lane["beats"].as_array_mut() {
                for point in points {
                    if let Some(value) = point.as_f64() {
                        *point = json!(transform(value));
                    }
                }
            }
        }
    }
    for key in ["volumeEnvelope", "velocityEnvelope", "events"] {
        if let Some(points) = clip[key].as_array_mut() {
            for point in points {
                point["beat"] = json!(transform(field(point, "beat", 0.0)));
            }
        }
    }
}

fn slice_midi_events(
    result: &mut Value,
    clip: &Value,
    from: f64,
    to: f64,
) -> Result<(), NotaResult> {
    if clip["notes"].is_array() {
        result["notes"] = Value::Array(
            items(&clip["notes"])
                .iter()
                .filter_map(|original| {
                    let start = field(original, "start", 0.0);
                    if start < from || start >= to {
                        return None;
                    }
                    let mut note = original.clone();
                    note["start"] = json!(start - from);
                    note["length"] = json!(field(original, "length", 0.0).min(to - start));
                    Some(note)
                })
                .collect(),
        );
    }
    if clip["events"].is_array() {
        result["events"] = Value::Array(
            items(&clip["events"])
                .iter()
                .filter_map(|original| {
                    let beat = field(original, "beat", 0.0);
                    if !(from..to).contains(&beat) {
                        return None;
                    }
                    let mut event = original.clone();
                    event["beat"] = json!(beat - from);
                    Some(event)
                })
                .collect(),
        );
    }
    if let Some(runs) = clip["controllers"].as_array() {
        let sliced = runs
            .iter()
            .filter_map(|run| ndms_recording::slice_controller(run, from, to).transpose())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| INVALID)?;
        result["controllers"] = Value::Array(sliced);
    }
    Ok(())
}

struct RetainedSlice {
    local_start: f64,
    local_end: f64,
    seconds_start: f64,
    seconds_end: f64,
    original_start: f64,
}

fn retained_slice(
    engine: &Engine,
    timing: &Value,
    start: f64,
    end: f64,
) -> Result<RetainedSlice, NotaResult> {
    let original_start = timing["originalStartBeat"].as_f64().ok_or(INVALID)?;
    let original_seconds = timing["startSeconds"].as_f64().ok_or(INVALID)?;
    let original_end = timing["endSeconds"].as_f64().ok_or(INVALID)?;
    if original_end <= original_seconds {
        return Err(INVALID);
    }
    let seconds_start = engine
        .seconds_at_beat(start)
        .clamp(original_seconds, original_end);
    let seconds_end = engine
        .seconds_at_beat(end)
        .clamp(original_seconds, original_end);
    if seconds_end <= seconds_start {
        return Err(INVALID);
    }
    let flat_bpm = timing["flatBpm"].as_f64().ok_or(INVALID)?;
    let points = items(&timing["tempoPoints"]);
    let (local_start, local_end) = if points.is_empty() {
        let local = |seconds| (seconds - original_seconds) * flat_bpm / 60.0;
        (local(seconds_start), local(seconds_end))
    } else {
        let points = points
            .iter()
            .map(|point| {
                Ok(ndms_transport::TempoPoint {
                    beat: point["beat"].as_f64().ok_or(INVALID)?,
                    bpm: point["value"].as_f64().ok_or(INVALID)?,
                    curve: field(point, "curve", 0.0),
                })
            })
            .collect::<Result<Vec<_>, NotaResult>>()?;
        let tempo = ndms_transport::TempoMap::from_points(&points).map_err(|_| INVALID)?;
        let local = |seconds| tempo.beat_at_seconds(seconds) - original_start;
        (local(seconds_start), local(seconds_end))
    };
    Ok(RetainedSlice {
        local_start,
        local_end,
        seconds_start,
        seconds_end,
        original_start: original_start + local_start,
    })
}

pub(crate) fn slice_clip(
    engine: &Engine,
    kind: &str,
    clip: &Value,
    start: f64,
    end: f64,
) -> Result<Value, NotaResult> {
    slice(engine, kind, clip, start, end)?.ok_or(INVALID)
}

/// `None` when the range holds less than one source frame.
fn slice(
    engine: &Engine,
    kind: &str,
    clip: &Value,
    start: f64,
    end: f64,
) -> Result<Option<Value>, NotaResult> {
    let original_start = field(clip, "startBeat", 0.0);
    let original_end = clip_end(engine, kind, clip).ok_or(INVALID)?;
    if end <= start || start < original_start - EPS || end > original_end + EPS {
        return Err(INVALID);
    }
    let mut from = start - original_start;
    let mut to = end - original_start;
    let mut result = clip.clone();
    if kind == AUDIO && start == original_start && end == original_end {
        return Ok(Some(result));
    }
    result["startBeat"] = json!(start);
    if !clip["loop"].is_null() {
        result["loop"]["offset"] = json!(field(&clip["loop"], "offset", 0.0) + from);
        if kind == AUDIO {
            result["loop"]["duration"] = json!(end - start);
            let offset = field(&clip["loopTiming"], "offset", 0.0) + from;
            let duration = field(
                &clip["loopTiming"],
                "duration",
                original_end - original_start,
            );
            let fades = clip["loopTiming"]["fades"].as_i64().unwrap_or(3);
            result["loopTiming"] = json!({"offset":offset,"duration":duration,"fades":fades});
            // Kept timing says when the clip starts, so a half that starts later cannot keep it
            // (retainedGeometryChanged, Track.h:142).
            if from != 0.0
                && let Some(fields) = result.as_object_mut()
            {
                fields.remove("retainedTiming");
            }
        }
    } else if kind == MIDI {
        slice_midi_events(&mut result, clip, from, to)?;
        result
            .as_object_mut()
            .ok_or(INVALID)?
            .remove("clipSourceId");
    } else {
        let retained = (!clip["retainedTiming"].is_null())
            .then(|| retained_slice(engine, &clip["retainedTiming"], start, end))
            .transpose()?;
        if let Some(slice) = &retained {
            from = slice.local_start;
            to = slice.local_end;
            let timing = &mut result["retainedTiming"];
            timing["originalStartBeat"] = json!(slice.original_start);
            timing["startSeconds"] = json!(slice.seconds_start);
            timing["endSeconds"] = json!(slice.seconds_end);
        }
        let reverse = clip["reversed"].as_bool().unwrap_or(false);
        if clip["warpEnabled"].as_i64().unwrap_or(0) != 0 {
            let window = played_window(clip, field(clip, "warpBeats", 0.0));
            let (first, last) = (window.start, window.end);
            if result["warpSourceWindow"].is_null() && retained.is_none() {
                result["warpSourceWindow"] = json!({
                    "playStart": first,
                    "playEnd": last,
                    "startBeat": original_start,
                });
            }
            if retained.is_some()
                && result["warpSourceWindow"].is_null()
                && result["retainedTiming"]["warpSource"].is_null()
            {
                result["retainedTiming"]["warpSource"] = json!({
                    "startSeconds": clip["retainedTiming"]["startSeconds"],
                    "originalStartBeat": clip["retainedTiming"]["originalStartBeat"],
                    "playStart": first,
                    "playEnd": last,
                });
            }
            let (a, b, keep_a, keep_b) = if reverse {
                (
                    last - to,
                    last - from,
                    end == original_end,
                    start == original_start,
                )
            } else {
                (
                    first + from,
                    first + to,
                    start == original_start,
                    end == original_end,
                )
            };
            result["warpPlayStart"] = json!(if keep_a { first } else { a.max(first) });
            result["warpPlayEnd"] = json!(if keep_b { last } else { b.min(last) });
        } else {
            let sample = source_sample(engine, clip).ok_or(INVALID)?;
            let (offset, length) = region(clip, sample).ok_or(INVALID)?;
            let rate = source_rate(clip, f64::from(sample.sample_rate()));
            let (first_second, last_second, origin_second) = retained.map_or_else(
                || {
                    (
                        engine.seconds_at_beat(start),
                        engine.seconds_at_beat(end),
                        engine.seconds_at_beat(original_start),
                    )
                },
                |slice| {
                    (
                        slice.seconds_start,
                        slice.seconds_end,
                        field(&clip["retainedTiming"], "startSeconds", 0.0),
                    )
                },
            );
            // Nota drops the fraction of a frame at each cut and measures the kept length
            // from the new head.
            let cut = |seconds: f64| whole_frames(seconds * rate) as f64;
            let head = if start > original_start + EPS {
                cut(first_second - origin_second).min(length)
            } else {
                0.0
            };
            let kept = if end < original_end - EPS {
                cut(last_second - first_second).min(length - head)
            } else {
                length - head
            };
            if kept < 1.0 {
                return Ok(None);
            }
            let dropped = if reverse { length - head - kept } else { head };
            result["sourceOffsetFrames"] = json!(offset + dropped);
            result["lengthFrames"] = json!(kept as i64);
            keep_marked_region(clip, &mut result, sample);
        }
        if result["adsr"].is_object() {
            if from > EPS {
                for key in ["attack", "attackCurve", "decay", "decayCurve"] {
                    result["adsr"][key] = json!(0);
                }
            }
            if end < original_end - EPS {
                for key in ["release", "releaseCurve"] {
                    result["adsr"][key] = json!(0);
                }
            }
        }
        let joins = result["joinedEdges"].as_i64().unwrap_or(0)
            & if from > EPS { 2 } else { 3 }
            & if end < original_end - EPS { 1 } else { 3 };
        result["joinedEdges"] = json!(joins);
    }
    if kind == MIDI {
        result["lengthBeats"] = json!(end - start);
    }
    let properties = if kind == MIDI {
        ["velocityEnvelope", "volumeEnvelope"]
    } else {
        ["volumeEnvelope", "panEnvelope"]
    };
    for key in properties {
        if !clip["loop"].is_null() && (kind == AUDIO || key == "velocityEnvelope") {
            continue;
        }
        if let Some(points) = clip[key].as_array().filter(|points| !points.is_empty()) {
            result[key] = Value::Array(lane_slice(points, from, to));
        }
    }
    Ok(Some(result))
}

pub(crate) fn overwrite(
    engine: &Engine,
    kind: &str,
    clips: &[Value],
    start: f64,
    end: f64,
) -> Result<Vec<Value>, NotaResult> {
    let mut result = Vec::new();
    for clip in clips {
        let a = field(clip, "startBeat", 0.0);
        let b = clip_end(engine, kind, clip).ok_or(INVALID)?;
        if b <= start + EPS || a >= end - EPS {
            result.push(clip.clone());
            continue;
        }
        if start > a + EPS {
            result.extend(slice(engine, kind, clip, a, start)?);
        }
        if end < b - EPS {
            result.extend(slice(engine, kind, clip, end, b)?);
        }
    }
    Ok(result)
}

fn automation_locked(engine: &Engine) -> bool {
    engine.document().manifest()["transport"]["automationLock"]
        .as_bool()
        .unwrap_or(false)
}

pub(super) fn place_clip(clip: &mut Value, start: f64) {
    if field(clip, "startBeat", 0.0) != start
        && let Some(fields) = clip.as_object_mut()
    {
        fields.remove("retainedTiming");
    }
    clip["startBeat"] = json!(start);
}

fn move_placement(
    e: &mut Engine,
    from: i32,
    clip: i32,
    to: i32,
    target: f64,
) -> Result<(), NotaResult> {
    let start = finite(target)?.max(0.0);
    let source_index = e.track_index(from).ok_or(INVALID)?;
    let dest = e.track_index(to).ok_or(INVALID)?;
    let tracks = &e.document().manifest()["tracks"];
    if kind(&tracks[source_index])? != kind(&tracks[dest])? {
        return Err(INVALID);
    }
    e.clip_clipboard.last_move_kept_device_automation = false;
    let a = ClipAddress::arrangement(e, from, clip)?;
    let manifest = e.document().manifest();
    let source = a.row(manifest);
    let destination = &manifest["tracks"][dest];
    let mut source_clips = items(&source[a.kind]).to_vec();
    let mut moved = source_clips.remove(a.index);
    let old_start = field(&moved, "startBeat", 0.0);
    let old_end = clip_end(e, a.kind, &moved).ok_or(INVALID)?;
    place_clip(&mut moved, start);
    let end = clip_end(e, a.kind, &moved).ok_or(INVALID)?;
    let mut landing = overwrite(
        e,
        a.kind,
        if a.track == dest {
            &source_clips
        } else {
            items(&destination[a.kind])
        },
        start,
        end,
    )?;
    landing.push(moved);
    let follow = !automation_locked(e) && (a.track != dest || (start - old_start).abs() > 1e-9);
    let kept = e.edit_manifest(|manifest| {
        if a.track != dest {
            manifest["tracks"][a.track][a.kind] = Value::Array(source_clips);
        }
        manifest["tracks"][dest][a.kind] = Value::Array(landing);
        if follow {
            move_automation(
                manifest, a.track, dest, old_start, old_end, start, end, false,
            )
        } else {
            Ok(false)
        }
    })?;
    e.clip_clipboard.last_move_kept_device_automation = kept;
    super::takes::leave_joins(e, a.track)?;
    super::takes::leave_joins(e, dest)
}

pub(super) fn device_layout_matches(a: &Value, b: &Value) -> bool {
    a["instrument"]["kind"] == b["instrument"]["kind"]
        && items(&a["devices"])
            .iter()
            .map(|device| &device["builtinKind"])
            .eq(items(&b["devices"])
                .iter()
                .map(|device| &device["builtinKind"]))
}

#[expect(
    clippy::too_many_arguments,
    reason = "Timeline source and destination spans are independent under tempo automation"
)]
pub(super) fn move_automation(
    manifest: &mut Value,
    from: usize,
    to: usize,
    old_start: f64,
    old_end: f64,
    start: f64,
    end: f64,
    copy: bool,
) -> Result<bool, NotaResult> {
    let same_layout =
        from == to || device_layout_matches(&manifest["tracks"][from], &manifest["tracks"][to]);
    let mut kept_device_automation = false;
    let in_range = super::clipboard::in_range;
    let target_match = |a: &Value, b: &Value| {
        [
            "target",
            "deviceIndex",
            "paramIndex",
            "pluginParamId",
            "chain",
            "slot",
            "bus",
        ]
        .iter()
        .all(|key| a[*key] == b[*key])
    };
    let lanes = items(&manifest["tracks"][from]["automation"]).to_vec();
    for lane in lanes {
        let target = lane["target"].as_i64().unwrap_or(0);
        let points = items(&lane["points"]);
        if !points
            .iter()
            .any(|point| in_range(point, old_start, old_end))
        {
            continue;
        }
        if !same_layout && !matches!(target, 0 | 1) {
            kept_device_automation |= !copy;
            continue;
        }
        let moved: Vec<_> = points
            .iter()
            .filter(|p| in_range(p, old_start, old_end))
            .cloned()
            .map(|mut p| {
                p["beat"] = json!(start + (field(&p, "beat", 0.0) - old_start));
                p
            })
            .collect();
        if !copy {
            let origin = array_mut(&mut manifest["tracks"][from], "automation")?
                .iter_mut()
                .find(|row| target_match(row, &lane))
                .ok_or(INVALID)?;
            array_mut(origin, "points")?.retain(|p| !in_range(p, old_start, old_end));
        }
        let target_lanes = array_mut(&mut manifest["tracks"][to], "automation")?;
        let index = target_lanes
            .iter()
            .position(|row| target_match(row, &lane))
            .unwrap_or(target_lanes.len());
        if index == target_lanes.len() {
            let mut new = lane;
            new["points"] = json!([]);
            target_lanes.push(new);
        }
        let points = array_mut(&mut target_lanes[index], "points")?;
        points.retain(|p| !in_range(p, start, end));
        points.extend(moved);
        points.sort_by(|a, b| field(a, "beat", 0.0).total_cmp(&field(b, "beat", 0.0)));
    }
    Ok(kept_device_automation)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_last_move_kept_device_automation(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |e| {
        i32::from(e.clip_clipboard.last_move_kept_device_automation)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_move(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    target: f64,
) -> NotaResult {
    change(engine, |e| move_placement(e, track, clip, track, target))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_move_to_track(
    engine: *mut NotaEngine,
    from: i32,
    clip: i32,
    to: i32,
    target: f64,
) -> NotaResult {
    change(engine, |e| move_placement(e, from, clip, to, target))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_delete(engine: *mut NotaEngine, track: i32, clip: i32) -> NotaResult {
    change(engine, |e| {
        let a = ClipAddress::arrangement(e, track, clip)?;
        e.edit_manifest(|m| {
            array_mut(&mut m["tracks"][a.track], a.kind)?.remove(a.index);
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_duplicate(engine: *mut NotaEngine, track: i32, clip: i32) -> i32 {
    access(engine, -1, -1, |e| {
        let result = (|| {
            let a = ClipAddress::arrangement(e, track, clip)?;
            let manifest = e.document().manifest();
            let row = a.row(manifest);
            let mut copy = a.get(e).clone();
            let old_start = field(&copy, "startBeat", 0.0);
            let start = clip_end(e, a.kind, &copy).ok_or(INVALID)?;
            place_clip(&mut copy, start);
            copy.as_object_mut().ok_or(INVALID)?.remove("clipSourceId");
            let end = clip_end(e, a.kind, &copy).ok_or(INVALID)?;
            let mut clips = overwrite(e, a.kind, items(&row[a.kind]), start, end)?;
            let index = i32::try_from(clips.len()).map_err(|_| INVALID)?;
            clips.push(copy);
            e.edit_manifest(|m| {
                m["tracks"][a.track][a.kind] = Value::Array(clips);
                move_automation(m, a.track, a.track, old_start, start, start, end, true)?;
                Ok(index)
            })
        })();
        result.unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_split(engine: *mut NotaEngine, track: i32, clip: i32, at: f64) -> i32 {
    access(engine, -1, -1, |e| {
        let result = (|| {
            finite(at)?;
            let a = ClipAddress::arrangement(e, track, clip)?;
            let original = a.get(e);
            let start = field(original, "startBeat", 0.0);
            let end = clip_end(e, a.kind, original).ok_or(INVALID)?;
            if at <= start || at >= end {
                return Err(INVALID);
            }
            let mut left = slice_clip(e, a.kind, original, start, at)?;
            let mut right = slice_clip(e, a.kind, original, at, end)?;
            if a.kind == AUDIO
                && original["loop"].is_null()
                && e.document().manifest()["transport"]["splitFades"]
                    .as_bool()
                    .unwrap_or(true)
            {
                let fade = split_fade_beats(e.document().manifest());
                raise_fade(&mut left, false, true, fade, at - start);
                raise_fade(&mut right, true, false, fade, end - at);
            }
            let index = clip.checked_add(1).ok_or(INVALID)?;
            e.edit_manifest(|m| {
                let clips = array_mut(&mut m["tracks"][a.track], a.kind)?;
                clips[a.index] = left;
                clips.insert(a.index + 1, right);
                Ok(index)
            })
        })();
        result.unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_trim(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    start: f64,
    length: f64,
) -> NotaResult {
    change(engine, |e| {
        let start = finite(start)?.max(0.0);
        let length = finite(length)?.max(MIN_BEATS);
        finite(start + length)?;
        let a = ClipAddress::resolve(e, track, clip)?;
        if a.slot && a.kind == MIDI {
            return Err(INVALID);
        }
        let current = a.get(e);
        let mut result = current.clone();
        let previous = field(current, "startBeat", 0.0);
        let delta = start - previous;
        result["startBeat"] = json!(start);
        if !result["loop"].is_null() {
            result["loop"]["offset"] = json!(field(&result["loop"], "offset", 0.0) + delta);
            if a.kind == AUDIO {
                result["loop"]["duration"] = json!(length);
                if result["loopTiming"].is_object() {
                    result["loopTiming"]["offset"] =
                        json!(field(&result["loopTiming"], "offset", 0.0) + delta);
                }
            }
        } else if a.kind == MIDI {
            if delta != 0.0 {
                result
                    .as_object_mut()
                    .ok_or(INVALID)?
                    .remove("clipSourceId");
                reshape_midi_time(&mut result, -delta, 1.0);
            }
        } else {
            // A warped clip moves its source region too, while its own window decides what plays
            // (ClipArrangementOps.cpp:473-497).
            let sample = source_sample(e, current).ok_or(INVALID)?;
            let (offset, span) = region(current, sample).ok_or(INVALID)?;
            let rate = source_rate(current, f64::from(sample.sample_rate()));
            let clock = a.source_clock(e)?;
            let frames_between = |from, to| (clock.seconds_at(to) - clock.seconds_at(from)) * rate;
            let change = frames_between(previous, start);
            let frames = frames_between(start, start + length).round().max(1.0);
            let total = sample.frame_count() as f64;
            let (offset, frames) = if current["reversed"].as_bool().unwrap_or(false) {
                let boundary = (offset + span - change).clamp(1.0, total);
                let first = (boundary - frames).max(0.0).min(boundary - 1.0);
                (first, (boundary - first).round())
            } else {
                // The length may reach past the file: only what is there plays.
                ((offset + change).clamp(0.0, total - 1.0), frames)
            };
            result["sourceOffsetFrames"] = json!(offset);
            result["lengthFrames"] = json!(frames as i64);
            keep_marked_region(current, &mut result, sample);
            end_moved_timing(current, &mut result);
            return a.edit_warp(e, |clip| {
                *clip = result;
                Ok(())
            });
        }
        if a.kind == MIDI {
            result["lengthBeats"] = json!(length);
        } else {
            end_moved_timing(a.get(e), &mut result);
        }
        e.edit_manifest(|m| {
            *a.content_mut(m)? = result;
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_stretch_midi(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    start: f64,
    length: f64,
) -> NotaResult {
    change(engine, |e| {
        let a = ClipAddress::arrangement(e, track, clip)?;
        let current = a.get(e);
        let previous = field(current, "lengthBeats", 0.0);
        if a.kind != MIDI
            || start < 0.0
            || !(start + length).is_finite()
            || previous <= 0.0
            || length < previous.min(MIN_BEATS)
            || !current["loop"].is_null()
            || current["clipSourceId"].as_u64().unwrap_or(0) != 0
        {
            return Err(INVALID);
        }
        let scale = finite(length / previous)?;
        if start == field(current, "startBeat", 0.0) && length == previous {
            return Ok(());
        }
        let mut edited = current.clone();
        edited["startBeat"] = json!(start);
        edited["lengthBeats"] = json!(length);
        let mut expressions = Vec::new();
        if scale != 1.0 {
            reshape_midi_time(&mut edited, 0.0, scale);
            // The ABI reads curves by handle. Other clips and undo retain the original handles.
            let mut copies = std::collections::HashMap::new();
            for note in edited
                .get_mut("notes")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                let Some(source) = note["ndmsAbiExprId"].as_i64().filter(|&id| id > 0) else {
                    continue;
                };
                let id = match copies.entry(source) {
                    std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let id = e
                            .note_expressions
                            .len()
                            .checked_add(expressions.len() + 1)
                            .and_then(|n| i32::try_from(n).ok())
                            .ok_or(NotaResult::Unknown)?;
                        expressions.push(crate::track_clip::expression_points(note));
                        *entry.insert(id)
                    }
                };
                note["ndmsAbiExprId"] = json!(id);
            }
        }
        e.note_expressions
            .try_reserve(expressions.len())
            .map_err(|_| NotaResult::Unknown)?;
        e.edit_manifest(|m| {
            *a.content_mut(m)? = edited;
            Ok(())
        })?;
        e.note_expressions.extend(expressions);
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_resize_audio(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    target: f64,
    length: f64,
) -> NotaResult {
    change(engine, |e| {
        let start = finite(target)?.max(0.0);
        let length = finite(length)?.max(MIN_BEATS);
        let request_end = finite(start + length)?;
        let a = ClipAddress::resolve(e, track, clip)?.audio()?;
        let original = a.get(e);
        let old_start = field(original, "startBeat", 0.0);
        let delta = start - old_start;
        let mut result = original.clone();
        result["startBeat"] = json!(start);
        if original["loop"].is_object() {
            result["loop"]["offset"] = json!(field(&original["loop"], "offset", 0.0) + delta);
            result["loop"]["duration"] = json!(length);
            if original["loopTiming"].is_object() {
                result["loopTiming"]["offset"] =
                    json!(field(&original["loopTiming"], "offset", 0.0) + delta);
            }
        } else if original["warpEnabled"].as_i64().unwrap_or(0) != 0 {
            let width = field(original, "warpBeats", 0.0);
            if width <= 0.0 {
                return Err(INVALID);
            }
            let minimum = MIN_BEATS.min(width);
            let window = played_window(original, width);
            let (first, last) = (window.start, window.end);
            let (actual, first, last) = if original["reversed"].as_bool().unwrap_or(false) {
                let new_end = (last - delta).clamp(minimum, width);
                let actual = (old_start + last - new_end).max(0.0);
                let len = (request_end - actual).max(minimum);
                (
                    actual,
                    (new_end - len).clamp(0.0, (new_end - minimum).max(0.0)),
                    new_end,
                )
            } else {
                let new_start = (first + delta).clamp(0.0, (width - minimum).max(0.0));
                let actual = (old_start + new_start - first).max(0.0);
                let len = (request_end - actual).max(minimum);
                (actual, new_start, (new_start + len).min(width))
            };
            result["startBeat"] = json!(actual);
            result["warpPlayStart"] = json!(first);
            result["warpPlayEnd"] = json!(last);
        } else {
            let sample = source_sample(e, original).ok_or(INVALID)?;
            let (offset, old_length) = region(original, sample).ok_or(INVALID)?;
            let source = AudioSource {
                frames: sample.frame_count() as u64,
                rate: source_rate(original, f64::from(sample.sample_rate())),
                reversed: original["reversed"].as_bool().unwrap_or(false),
            };
            let region = AudioRegion {
                start_beat: old_start,
                offset,
                frames: old_length,
            }
            .resize(&*a.source_clock(e)?, &source, start, length);
            result["startBeat"] = json!(region.start_beat);
            result["sourceOffsetFrames"] = json!(region.offset);
            result["lengthFrames"] = json!(region.frames as i64);
            keep_marked_region(original, &mut result, sample);
        }
        end_moved_timing(original, &mut result);
        if original["loop"].is_object() {
            return e.edit_manifest(|m| {
                *a.content_mut(m)? = result;
                Ok(())
            });
        }
        a.edit_warp(e, |clip| {
            *clip = result;
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_stretch_audio(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    start: f64,
    length: f64,
) -> NotaResult {
    change(engine, |e| {
        let a = ClipAddress::arrangement(e, track, clip)?.audio()?;
        let original = a.get(e);
        let old_start = field(original, "startBeat", 0.0);
        let old_length = clip_end(e, AUDIO, original).ok_or(INVALID)? - old_start;
        if start < 0.0
            || !(start + length).is_finite()
            || old_length <= 0.0
            || length < old_length.min(MIN_BEATS)
            || !original["loop"].is_null()
            || original["clipSourceId"].as_u64().unwrap_or(0) != 0
        {
            return Err(INVALID);
        }
        if start == old_start && (old_length - length).abs() <= 1e-12 {
            return Ok(());
        }
        let sample = source_sample(e, original).ok_or(INVALID)?;
        let (offset, frames) = region(original, sample).ok_or(INVALID)?;
        let scale = length / old_length;
        let mut clip = original.clone();
        let fields = clip.as_object_mut().ok_or(INVALID)?;
        fields.remove("retainedTiming");
        fields.remove("warpSourceWindow");
        clip["startBeat"] = json!(start);
        let width = field(original, "warpBeats", 0.0);
        let window = played_window(original, width);
        let (first, last) = (window.start, window.end);
        let enabled = original["warpEnabled"].as_i64().unwrap_or(0) != 0 && width > 0.0;
        let trimmed = enabled && (first > 0.0 || last < width);
        let warp_scale = if enabled && last > first {
            length / (last - first)
        } else {
            scale
        };
        let full = if trimmed { width * warp_scale } else { length };
        if enabled && items(&original["warpMarkers"]).len() >= 2 {
            let markers = clip["warpMarkers"].as_array_mut().ok_or(INVALID)?;
            for marker in markers.iter_mut() {
                marker["beat"] = json!(field(marker, "beat", 0.0) * warp_scale);
            }
            markers.last_mut().ok_or(INVALID)?["beat"] = json!(full);
        } else {
            // Nota marks the region's own end, up to a frame past the file (stretchAudioClip,
            // ClipArrangementOps.cpp:552).
            clip["warpMarkers"] =
                json!([{"src":offset,"beat":0.0},{"src":offset + frames,"beat":full}]);
        }
        if clip["warpMode"].is_null() {
            clip["warpMode"] = json!(3);
        }
        clip["warpEnabled"] = json!(1);
        clip["warpBeats"] = json!(full);
        clip["warpPlayStart"] = json!(if trimmed { first * warp_scale } else { 0.0 });
        clip["warpPlayEnd"] = json!(if trimmed {
            first * warp_scale + length
        } else {
            0.0
        });
        for key in ["volumeEnvelope", "panEnvelope"] {
            if let Some(points) = clip[key].as_array_mut() {
                for point in points {
                    point["beat"] = json!(field(point, "beat", 0.0) * scale);
                }
            }
        }
        e.edit_manifest(|m| {
            *a.content_mut(m)? = clip;
            Ok(())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy,
        nota_engine_render_offline_at, nota_track_add_audio_clip, nota_transport_play,
        nota_transport_seek, nota_transport_set_bpm, nota_transport_stop,
        track_clip::nota_engine_set_split_fades,
    };
    use std::{f32::consts::TAU, ffi::CString};

    fn implicit_warp_clip() -> (tempfile::TempDir, *mut NotaEngine, i32) {
        use crate::clips::warp::{nota_clip_set_warp, nota_clip_set_warp_markers};

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("pulse.wav");
        let mut frames = vec![[0.0; 2]; 512];
        frames[128] = [0.5, -0.25];
        ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(&path)
        .unwrap();
        let path = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        let engine = nota_engine_create();
        let track = nota_engine_add_audio_track(engine);
        assert_eq!(
            unsafe { nota_track_add_audio_clip(engine, track, path.as_ptr(), 3.0) },
            0
        );
        let source = [0.0, 512.0];
        let beats = [0.0, 2.5];
        assert_eq!(
            unsafe {
                nota_clip_set_warp_markers(engine, track, 0, source.as_ptr(), beats.as_ptr(), 2)
            },
            NotaResult::Ok,
        );
        assert_eq!(nota_clip_set_warp(engine, track, 0, 1, 5), NotaResult::Ok);
        set_fixture_warp_trim(engine, track, 0.75, 0.0);
        (root, engine, track)
    }

    fn set_fixture_warp_trim(engine: *mut NotaEngine, track: i32, start: f64, end: f64) {
        // Seed the saved desktop warp window, since the ABI trim setter takes explicit bounds.
        assert_eq!(
            change(engine, |engine| {
                let address = ClipAddress::arrangement(engine, track, 0)?;
                engine.edit_manifest(|manifest| {
                    let clip = address.content_mut(manifest)?;
                    clip["warpPlayStart"] = json!(start);
                    clip["warpPlayEnd"] = json!(end);
                    Ok(())
                })
            }),
            NotaResult::Ok,
        );
    }

    fn authored_warp_beats(engine: *mut NotaEngine, track: i32, clip: i32) -> [f64; 3] {
        access(engine, [f64::NAN; 3], [f64::NAN; 3], |engine| {
            let address = ClipAddress::arrangement(engine, track, clip).unwrap();
            let clip = address.get(engine);
            ["startBeat", "warpPlayStart", "warpPlayEnd"].map(|key| field(clip, key, 0.0))
        })
    }

    #[test]
    fn implicit_warp_tail_survives_length_and_marker_edits_until_start_falls_outside() {
        use crate::clips::warp::{nota_clip_set_warp_length, nota_clip_set_warp_markers};

        let (_root, engine, track) = implicit_warp_clip();
        assert_eq!(
            nota_clip_set_warp_length(engine, track, 0, 1.5),
            NotaResult::Ok
        );
        assert_eq!(authored_warp_beats(engine, track, 0), [3.0, 0.75, 0.0]);
        assert_eq!(
            nota_clip_set_warp_length(engine, track, 0, 0.5),
            NotaResult::Ok
        );
        let duplicate = nota_clip_duplicate(engine, track, 0);
        assert_eq!(duplicate, 1);
        assert_eq!(authored_warp_beats(engine, track, duplicate)[0], 3.5);
        assert_eq!(authored_warp_beats(engine, track, 0), [3.0, 0.0, 0.0]);

        assert_eq!(
            nota_clip_set_warp_length(engine, track, 0, 2.5),
            NotaResult::Ok
        );
        set_fixture_warp_trim(engine, track, 0.25, 1.5);
        let source = [0.0, 512.0];
        let beats = [0.0, 0.75];
        assert_eq!(
            unsafe {
                nota_clip_set_warp_markers(engine, track, 0, source.as_ptr(), beats.as_ptr(), 2)
            },
            NotaResult::Ok,
        );
        assert_eq!(authored_warp_beats(engine, track, 0), [3.0, 0.25, 0.0]);
        assert_eq!(
            nota_clip_set_warp_length(engine, track, 0, 1.25),
            NotaResult::Ok
        );
        assert_eq!(authored_warp_beats(engine, track, 0), [3.0, 0.25, 0.0]);
        nota_engine_destroy(engine);
    }

    #[test]
    fn implicit_warp_tail_with_stale_saved_start_can_split_at_its_played_beat() {
        use crate::clips::warp::nota_clip_set_warp_length;

        let (_root, engine, track) = implicit_warp_clip();
        assert_eq!(
            nota_clip_set_warp_length(engine, track, 0, 0.5),
            NotaResult::Ok
        );
        set_fixture_warp_trim(engine, track, 0.75, 0.0);
        assert_eq!(nota_clip_split(engine, track, 0, 3.25), 1);
        assert_eq!(authored_warp_beats(engine, track, 0), [3.0, 0.0, 0.25]);
        assert_eq!(authored_warp_beats(engine, track, 1), [3.25, 0.25, 0.5]);
        nota_engine_destroy(engine);
    }

    #[test]
    fn split_fades_are_measured_at_the_project_bpm_under_a_tempo_lane() {
        use crate::clips::ranges::nota_clips_split_range;
        use crate::clips::warp::nota_clip_set_warp_length;

        for range in [false, true] {
            let (_root, engine, track) = implicit_warp_clip();
            assert_eq!(
                nota_clip_set_warp_length(engine, track, 0, 0.5),
                NotaResult::Ok
            );
            set_fixture_warp_trim(engine, track, 0.75, 0.0);
            access(engine, (), (), |e| {
                e.edit_manifest(|m| {
                    m["transport"]["bpm"] = json!(120.0);
                    m["master"]["automation"] =
                        json!([{"target":6,"points":[{"beat":0.0,"value":60.0}]}]);
                    Ok(())
                })
                .unwrap();
            });
            if range {
                assert_eq!(
                    unsafe { nota_clips_split_range(engine, &track, 1, 3.25, 9.0) },
                    NotaResult::Ok
                );
            } else {
                assert_eq!(nota_clip_split(engine, track, 0, 3.25), 1);
            }
            // `access` swallows panics, so compare outside it.
            let fades = access(engine, [0.0; 3], [0.0; 3], |e| {
                let track = e.track_index(track).unwrap();
                let clips = &e.document().manifest()["tracks"][track]["audioClips"];
                [
                    e.tempo_at(0.0),
                    field(&clips[0]["adsr"], "release", 0.0),
                    field(&clips[1]["adsr"], "attack", 0.0),
                ]
            });
            assert_eq!(fades, [60.0, 0.008, 0.008]);
            nota_engine_destroy(engine);
        }
    }

    #[test]
    fn repeated_warp_splits_preserve_the_original_audio() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tone.wav");
        const RATE: u32 = 44_100;
        ndms_media::Audio {
            frames: (0..RATE * 2)
                .map(|frame| {
                    let phase = frame as f32 / RATE as f32 * TAU;
                    [(phase * 330.0).sin() * 0.5, (phase * 440.0).sin() * 0.5]
                })
                .collect(),
            sample_rate: RATE,
        }
        .write_wav(&path)
        .unwrap();
        let path = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        let engine = nota_engine_create();
        assert_eq!(nota_transport_set_bpm(engine, 123.0), NotaResult::Ok);
        nota_engine_set_split_fades(engine, 0);
        let track = nota_engine_add_audio_track(engine);
        let clip = unsafe {
            nota_track_add_audio_clip(engine, track, path.as_ptr(), 0.695_930_839_002_267_6)
        };
        assert_eq!(clip, 0);
        assert_eq!(
            super::super::warp::nota_clip_set_warp(engine, track, clip, 1, 3),
            NotaResult::Ok,
        );
        assert_eq!(
            super::super::warp::nota_clip_set_warp_length(engine, track, clip, 4.8),
            NotaResult::Ok,
        );
        assert_eq!(
            super::super::warp::nota_clip_set_warp_trim(
                engine,
                track,
                clip,
                0.737_077_549_354_199_1,
                2.737_077_549_354_199_2,
            ),
            NotaResult::Ok,
        );
        assert_eq!(
            super::super::nota_clip_set_reverse(engine, track, clip, 1),
            NotaResult::Ok,
        );

        let render = || {
            assert_eq!(nota_transport_seek(engine, 0.0), NotaResult::Ok);
            assert_eq!(nota_transport_play(engine), NotaResult::Ok);
            let frames = RATE as i32 * 3;
            let mut output = vec![0.0; frames as usize * 2];
            assert_eq!(
                unsafe {
                    nota_engine_render_offline_at(engine, output.as_mut_ptr(), frames, RATE as f64)
                },
                NotaResult::Ok,
            );
            assert_eq!(nota_transport_stop(engine), NotaResult::Ok);
            output
        };
        let whole = render();
        assert!(whole.iter().any(|sample| sample.abs() > 0.1));
        assert_eq!(
            nota_clip_split(engine, track, clip, 1.337_776_077_097_505_6),
            1
        );
        assert_eq!(nota_clip_split(engine, track, 1, 2.11), 2);
        let split = render();
        nota_engine_destroy(engine);
        assert_eq!(
            whole
                .iter()
                .zip(&split)
                .position(|(whole, split)| whole != split),
            None,
        );
    }
}
