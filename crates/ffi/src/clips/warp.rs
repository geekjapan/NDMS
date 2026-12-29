// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{ops::Range, slice};

use crate::{
    NotaEngine, NotaResult, access, change,
    state::{Engine, SampleAsset},
    transport::placement::warped,
    warp_auto::{Fit, Warp},
};
use serde_json::{Value, json};

use super::arrangement::source_rate;
use super::media::source_sample;
use super::{ClipAddress, INVALID, field, finite, items, valid_slice};

impl ClipAddress {
    pub(crate) fn edit_warp(
        self,
        engine: &mut Engine,
        edit: impl FnOnce(&mut Value) -> Result<(), NotaResult>,
    ) -> Result<(), NotaResult> {
        let source = if self.slot {
            source_sample(engine, self.get(engine))
                .map(|sample| (sample.frame_count(), sample.sample_rate(), engine.bpm()))
        } else {
            None
        };
        engine.edit_manifest(|manifest| {
            let clip = self.content_mut(manifest)?;
            let before = played_geometry(clip);
            edit(clip)?;
            if played_geometry(clip) != before
                && let Some(fields) = clip.as_object_mut()
            {
                fields.remove("retainedTiming");
            }
            if self.slot {
                clip["startBeat"] = json!(0.0);
                let width = field(clip, "warpBeats", 0.0);
                let length = if warped(clip) && width > 0.0 {
                    let window = played_window(clip, width);
                    Some(window.end - window.start)
                } else {
                    source.and_then(|(total, rate, bpm)| {
                        let (_, frames) = super::effective_region(clip, total)?;
                        Some(frames as f64 / source_rate(clip, rate.into()) * bpm / 60.0)
                    })
                };
                if let Some(beats) = length.filter(|n| n.is_finite() && *n > 0.0) {
                    manifest["tracks"][self.track]["sessionSlots"][self.index]["lengthBeats"] =
                        json!(beats);
                }
            }
            Ok(())
        })
    }
}

/// What a clip plays and where. Kept timing ends as soon as an edit changes any of it
/// (retainedGeometryChanged, Track.h:142).
fn played_geometry(clip: &Value) -> (Value, [f64; 8], Vec<[f64; 2]>) {
    let numbers = [
        "startBeat",
        "sourceOffsetFrames",
        "lengthFrames",
        "pitchSemitones",
        "warpEnabled",
        "warpPlayStart",
        "warpPlayEnd",
        "warpBeats",
    ]
    .map(|key| field(clip, key, 0.0));
    let markers = items(&clip["warpMarkers"])
        .iter()
        .map(|marker| [field(marker, "src", 0.0), field(marker, "beat", 0.0)])
        .collect();
    (clip["sample"].clone(), numbers, markers)
}

/// The source region that the markers of an unwarped clip fit. The project never carries it.
const MARKED_REGION: &str = "ndmsAbiWarpRegion";

fn marked_region(clip: &Value, sample: &SampleAsset) -> Option<(f64, usize)> {
    super::effective_region(clip, sample.frame_count())
}

/// Whether the markers kept while warp is off still fit: a cut or trim since then moved the
/// region they were placed on (warpMarkersRestorable, ClipWarpOps.cpp:190).
fn markers_fit(engine: &Engine, clip: &Value) -> bool {
    items(&clip["warpMarkers"]).len() >= 2
        && field(clip, "warpBeats", 0.0) > 0.0
        && (clip[MARKED_REGION].is_null()
            || source_sample(engine, clip)
                .is_some_and(|sample| clip[MARKED_REGION] == json!(marked_region(clip, sample))))
}

/// Remember the region the markers fit before `edited` plays another one.
pub(super) fn keep_marked_region(original: &Value, edited: &mut Value, sample: &SampleAsset) {
    if !warped(original)
        && !items(&original["warpMarkers"]).is_empty()
        && original[MARKED_REGION].is_null()
    {
        edited[MARKED_REGION] = json!(marked_region(original, sample));
    }
}

fn clamp_play_window(clip: &mut Value, length: f64) {
    let authored_start = field(clip, "warpPlayStart", 0.0);
    let authored_end = field(clip, "warpPlayEnd", 0.0);
    let start = if (0.0..length).contains(&authored_start) {
        authored_start
    } else {
        0.0
    };
    let end = if authored_end > length || authored_end <= start {
        0.0
    } else {
        authored_end
    };
    let start = if end == 0.0 {
        ndms_session::warp_play_window(start, end, length).start
    } else {
        start
    };
    if start != authored_start {
        clip["warpPlayStart"] = json!(start);
    }
    if end != authored_end {
        clip["warpPlayEnd"] = json!(end);
    }
}

pub(super) fn played_window(clip: &Value, length: f64) -> Range<f64> {
    let start = field(clip, "warpPlayStart", 0.0);
    let authored_end = &clip["warpPlayEnd"];
    let end = if authored_end.is_null() {
        0.0
    } else {
        authored_end.as_f64().unwrap_or(-1.0)
    };
    if clip["loop"].is_null()
        && clip["warpSourceWindow"].is_object()
        && 0.0 <= start
        && start < end
        && end <= length
    {
        return start..end;
    }
    ndms_session::warp_play_window(start, end, length.max(0.0))
}

/// # Safety
/// The two input pointers must hold count readable, aligned doubles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_set_warp_markers(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    source: *const f64,
    beats: *const f64,
    count: i32,
) -> NotaResult {
    if count < 2 || !valid_slice(source, count as usize) || !valid_slice(beats, count as usize) {
        return INVALID;
    }
    change(engine, |e| {
        let a = ClipAddress::resolve(e, track, clip)?.audio()?;
        let source = unsafe { slice::from_raw_parts(source, count as usize) };
        let beats = unsafe { slice::from_raw_parts(beats, count as usize) };
        let mut points: Vec<_> = source.iter().copied().zip(beats.iter().copied()).collect();
        if points
            .iter()
            .any(|&(src, beat)| !src.is_finite() || src < 0.0 || !beat.is_finite() || beat < 0.0)
        {
            return Err(INVALID);
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        if points[0].1 != 0.0
            || points
                .windows(2)
                .any(|p| p[0].0 >= p[1].0 || p[0].1 >= p[1].1)
        {
            return Err(INVALID);
        }
        let length = points.last().ok_or(INVALID)?.1;
        a.edit_warp(e, |clip| {
            let fields = clip.as_object_mut().ok_or(INVALID)?;
            fields.remove("warpSourceWindow");
            fields.remove(MARKED_REGION);
            clip["warpMarkers"] = Value::Array(
                points
                    .into_iter()
                    .map(|(src, beat)| json!({ "src":src, "beat":beat }))
                    .collect(),
            );
            clip["warpBeats"] = json!(length);
            clamp_play_window(clip, length);
            Ok(())
        })
    })
}

/// # Safety
/// Each non-null output must hold cap writable, aligned doubles when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_get_warp_markers(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    source: *mut f64,
    beats: *mut f64,
    cap: i32,
) -> i32 {
    access(engine, 0, 0, |e| {
        let Ok(a) = ClipAddress::resolve(e, track, clip).and_then(ClipAddress::audio) else {
            return 0;
        };
        let clip = a.get(e);
        if !warped(clip) && !markers_fit(e, clip) {
            return 0;
        }
        let markers = items(&clip["warpMarkers"]);
        let cap = cap.max(0) as usize;
        let write_source = valid_slice(source, cap);
        let write_beats = valid_slice(beats, cap);
        for (i, mark) in markers.iter().take(cap).enumerate() {
            unsafe {
                if write_source {
                    source.add(i).write(field(mark, "src", 0.0));
                }
                if write_beats {
                    beats.add(i).write(field(mark, "beat", 0.0));
                }
            }
        }
        i32::try_from(markers.len()).unwrap_or(i32::MAX)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_warp(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    enabled: i32,
    mode: i32,
) -> NotaResult {
    change(engine, |e| {
        if mode > 5 {
            return Err(INVALID);
        }
        let a = ClipAddress::resolve(e, track, clip)?.audio()?;
        let clip = a.get(e);
        // Off is a bypass that keeps the markers. On seeds new ones only when none fit: at the
        // detected tempo, or without a pulse at the playhead's, which leaves the audio in place
        // (ClipWarpOps.cpp:781-790).
        let seed = if enabled != 0 && !warped(clip) && !markers_fit(e, clip) {
            let sample = source_sample(e, clip).ok_or(INVALID)?;
            let region = super::effective_region(clip, sample.frame_count()).ok_or(INVALID)?;
            Some(
                Fit::measure(sample, region, Warp::Uniform(0.0))
                    .unwrap_or_else(|| Fit::neutral(sample.sample_rate(), region, e.bpm())),
            )
        } else {
            None
        };
        let region = source_sample(e, clip).and_then(|sample| marked_region(clip, sample));
        a.edit_warp(e, |clip| {
            if let Some(fit) = seed {
                fit.install(clip)?;
            }
            if enabled != 0 {
                clip.as_object_mut().ok_or(INVALID)?.remove(MARKED_REGION);
            } else if warped(clip) {
                clip[MARKED_REGION] = json!(region);
            }
            clip["warpEnabled"] = json!((enabled != 0) as i32);
            if mode >= 0 {
                clip["warpMode"] = json!(mode);
            }
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_warp_length(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    beats: f64,
) -> NotaResult {
    change(engine, |e| {
        let beats = finite(beats)?.max(0.25);
        let a = ClipAddress::resolve(e, track, clip)?.audio()?;
        a.edit_warp(e, |clip| {
            if field(clip, "warpBeats", 0.0) != beats {
                clip.as_object_mut()
                    .ok_or(INVALID)?
                    .remove("warpSourceWindow");
            }
            if let Some(markers) = clip["warpMarkers"].as_array_mut()
                && let Some(mut endpoint) = markers.pop()
            {
                markers.retain(|point| field(point, "beat", 0.0) < beats);
                endpoint["beat"] = json!(beats);
                markers.push(endpoint);
            }
            clip["warpBeats"] = json!(beats);
            clamp_play_window(clip, beats);
            Ok(())
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_clip_set_warp_trim(
    engine: *mut NotaEngine,
    track: i32,
    clip: i32,
    start: f64,
    end: f64,
) -> NotaResult {
    change(engine, |e| {
        finite(start)?;
        finite(end)?;
        let a = ClipAddress::resolve(e, track, clip)?.audio()?;
        let original = a.get(e);
        let width = field(original, "warpBeats", 0.0);
        if width <= 0.0 || !warped(original) && !markers_fit(e, original) {
            return Err(INVALID);
        }
        let minimum = width.min(0.0001);
        let start = start.clamp(0.0, (width - minimum).max(0.0));
        let end = end.clamp((start + minimum).min(width), width);
        a.edit_warp(e, |clip| {
            clip["warpPlayStart"] = json!(start);
            clip["warpPlayEnd"] = json!(end);
            Ok(())
        })
    })
}
