// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{ops::Range, slice};

use crate::{NotaEngine, NotaResult, access, change, state::Engine, transport::placement::warped};
use serde_json::{Value, json};

use super::media::{region, source_sample};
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
            edit(clip)?;
            if self.slot {
                clip["startBeat"] = json!(0.0);
                let width = field(clip, "warpBeats", 0.0);
                let length = if warped(clip) && width > 0.0 {
                    let window = played_window(clip, width);
                    Some(window.end - window.start)
                } else {
                    source.and_then(|(total, rate, bpm)| {
                        let (_, frames) = super::effective_region(clip, total)?;
                        Some(frames as f64 / f64::from(rate) * bpm / 60.0)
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
        let sample = source_sample(e, a.get(e)).ok_or(INVALID)?;
        let source = unsafe { slice::from_raw_parts(source, count as usize) };
        let beats = unsafe { slice::from_raw_parts(beats, count as usize) };
        let mut points: Vec<_> = source.iter().copied().zip(beats.iter().copied()).collect();
        if points.iter().any(|&(src, beat)| {
            !src.is_finite()
                || src < 0.0
                || src > sample.frame_count() as f64
                || !beat.is_finite()
                || beat < 0.0
        }) {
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
            clip.as_object_mut()
                .ok_or(INVALID)?
                .remove("warpSourceWindow");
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
        let markers = items(&a.get(e)["warpMarkers"]);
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
        let no_markers = items(&clip["warpMarkers"]).is_empty();
        let seed = if enabled != 0 && no_markers {
            let sample = source_sample(e, clip).ok_or(INVALID)?;
            let (offset, frames) = region(clip, sample).ok_or(INVALID)?;
            // Nota measures the seed with samplesPerBeat, the tempo at the playhead.
            let duration = frames / f64::from(sample.sample_rate());
            let width = duration * e.bpm() / 60.0;
            let last = (offset + frames).min(sample.frame_count() as f64);
            (width.is_finite() && width > 0.0).then_some((offset, last, width))
        } else {
            None
        };
        a.edit_warp(e, |clip| {
            if let Some((offset, last, width)) = seed {
                clip.as_object_mut()
                    .ok_or(INVALID)?
                    .remove("warpSourceWindow");
                clip["warpMarkers"] = json!([{"src":offset,"beat":0.0},{"src":last,"beat":width}]);
                clip["warpBeats"] = json!(width);
                clip["warpPlayStart"] = json!(0);
                clip["warpPlayEnd"] = json!(0);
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
        if width <= 0.0 || !warped(original) && items(&original["warpMarkers"]).len() < 2 {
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
