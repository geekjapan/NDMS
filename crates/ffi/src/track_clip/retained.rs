// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_transport::{TempoMap, TempoPoint};
use serde_json::{Value, json};
use std::ptr;

use super::{INVALID, arrangement, index, input};
use crate::{NotaEngine, NotaResult, access, automation::NotaAutomationPoint, change};

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaRetainedAudioTiming {
    original_start_beat: f64,
    flat_bpm: f64,
    start_seconds: f64,
    end_seconds: f64,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaRetainedAudioTiming>() == 32);
    assert!(align_of::<NotaRetainedAudioTiming>() == align_of::<f64>());
    assert!(offset_of!(NotaRetainedAudioTiming, original_start_beat) == 0);
    assert!(offset_of!(NotaRetainedAudioTiming, flat_bpm) == 8);
    assert!(offset_of!(NotaRetainedAudioTiming, start_seconds) == 16);
    assert!(offset_of!(NotaRetainedAudioTiming, end_seconds) == 24);
};

/// # Safety
/// The caller supplies an aligned timing record and, when nonnull, writable space for cap points.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_get_retained_audio_timing(
    e: *const NotaEngine,
    track: i32,
    clip: i32,
    out: *mut NotaRetainedAudioTiming,
    points: *mut NotaAutomationPoint,
    cap: i32,
) -> i32 {
    if out.is_null() || !out.is_aligned() || cap < 0 || (!points.is_null() && !points.is_aligned())
    {
        return -1;
    }
    access(e, -1, -1, |e| {
        let Some(clip) = arrangement(e, track, clip, "audioClips") else {
            return -1;
        };
        let timing = &clip["retainedTiming"];
        if !timing.is_object() {
            return -1;
        }
        let get = |key| timing[key].as_f64();
        let (Some(original_start_beat), Some(flat_bpm), Some(start_seconds), Some(end_seconds)) = (
            get("originalStartBeat"),
            get("flatBpm"),
            get("startSeconds"),
            get("endSeconds"),
        ) else {
            return -1;
        };
        // SAFETY: The caller supplies storage for the timing record.
        unsafe {
            ptr::write(
                out,
                NotaRetainedAudioTiming {
                    original_start_beat,
                    flat_bpm,
                    start_seconds,
                    end_seconds,
                },
            );
        }
        let Some(rows) = timing["tempoPoints"].as_array() else {
            return 0;
        };
        if points.is_null() || cap == 0 {
            return rows.len() as i32;
        }
        let count = rows.len().min(cap as usize);
        for (i, point) in rows.iter().take(count).enumerate() {
            let point = NotaAutomationPoint {
                beat: point["beat"].as_f64().unwrap_or_default(),
                value: point["value"].as_f64().unwrap_or_default() as f32,
                curve: point["curve"].as_f64().unwrap_or_default() as f32,
            };
            // SAFETY: The caller supplies an output buffer of cap initialized or uninitialized elements.
            unsafe { ptr::write(points.add(i), point) };
        }
        count as i32
    })
}

/// # Safety
/// The caller supplies one initialized timing record and count initialized points.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_restore_retained_audio_timing(
    e: *mut NotaEngine,
    track: i32,
    clip: i32,
    timing: *const NotaRetainedAudioTiming,
    points: *const NotaAutomationPoint,
    count: i32,
) -> NotaResult {
    if count > (TempoMap::MAX_POINTS * 2) as i32 {
        return INVALID;
    }
    // SAFETY: The caller guarantees readable input of the specified size.
    let (Some(timing), Some(points)) = (unsafe { (input(timing, 1), input(points, count)) }) else {
        return INVALID;
    };
    let timing = timing[0];
    if !(0.0..=1e8).contains(&timing.original_start_beat)
        || !(1.0..=999.0).contains(&timing.flat_bpm)
        || !timing.start_seconds.is_finite()
        || timing.start_seconds < 0.0
        || !timing.end_seconds.is_finite()
        || timing.end_seconds <= timing.start_seconds
    {
        return INVALID;
    }
    let Some(points) = normalize_points(points) else {
        return INVALID;
    };
    change(e, |e| {
        arrangement(e, track, clip, "audioClips").ok_or(INVALID)?;
        let start = e.beat_at_seconds(timing.start_seconds);
        let end = e.beat_at_seconds(timing.end_seconds);
        if !start.is_finite() || !end.is_finite() || end <= start || end > 1e8 {
            return Err(INVALID);
        }
        let track = e.track_index(track).ok_or(INVALID)?;
        let index = index(clip)?;
        e.edit_live_manifest(|manifest| {
            let clip = &mut manifest["tracks"][track]["audioClips"][index];
            clip["startBeat"] = json!(start);
            clip["retainedTiming"] = json!({
                "originalStartBeat": timing.original_start_beat, "flatBpm": timing.flat_bpm,
                "startSeconds": timing.start_seconds, "endSeconds": timing.end_seconds,
                "tempoPoints": points,
            });
            Ok(())
        })
    })
}

fn normalize_points(points: &[NotaAutomationPoint]) -> Option<Vec<Value>> {
    if points.windows(2).any(|pair| pair[1].beat < pair[0].beat) {
        return None;
    }
    let mut lane = Vec::with_capacity(points.len());
    for point in points {
        if !(0.0..=1e8).contains(&point.beat)
            || !(20.0..=300.0).contains(&point.value)
            || !(-1.0..=1.0).contains(&point.curve)
        {
            return None;
        }
        lane.push(TempoPoint {
            beat: point.beat,
            bpm: point.value.into(),
            curve: point.curve.into(),
        });
    }
    if lane.is_empty() {
        return Some(Vec::new());
    }
    let map = TempoMap::from_points(&lane).ok()?;
    let mut next = lane.iter().peekable();
    let mut canonical = Vec::new();
    if lane[0].beat > 0.0 {
        canonical.push(json!({"beat": 0.0, "value": lane[0].bpm, "curve": 0.0}));
    }
    for beat in map.change_beats().filter(|&beat| beat >= lane[0].beat) {
        let first = next.next()?;
        let mut departure = first;
        while next.peek().is_some_and(|point| point.beat - beat < 1e-6) {
            departure = next.next()?;
        }
        if first.bpm != departure.bpm {
            canonical.push(json!({"beat": beat, "value": first.bpm, "curve": 0.0}));
        }
        canonical.push(json!({"beat": beat, "value": departure.bpm, "curve": departure.curve}));
    }
    Some(canonical)
}
