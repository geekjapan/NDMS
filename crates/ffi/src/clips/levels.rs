// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{borrow::Cow, ops::Range};

use ndms_transport::TempoMap;
use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, access, state::SampleAsset};

use super::media::{region, source_sample};
use super::{ClipAddress, field, items, valid_slice};

fn source_at(markers: &[Value], beat: f64) -> f64 {
    let next = markers.partition_point(|m| field(m, "beat", 0.0) <= beat);
    if next == 0 {
        return field(&markers[0], "src", 0.0);
    }
    let left = &markers[next - 1];
    let source = field(left, "src", 0.0);
    let Some(right) = markers.get(next) else {
        return source;
    };
    let a = field(left, "beat", 0.0);
    let b = field(right, "beat", 0.0);
    source + (field(right, "src", 0.0) - source) * (beat - a) / (b - a)
}

/// Reuse a contiguous source window across neighboring bins without decoding the whole sample.
pub(super) struct PeakReader<'a> {
    sample: &'a SampleAsset,
    offset: usize,
    window: Cow<'a, [[f32; 2]]>,
}

impl<'a> PeakReader<'a> {
    pub(super) fn new(sample: &'a SampleAsset) -> Self {
        Self {
            sample,
            offset: 0,
            window: Cow::Borrowed(&[]),
        }
    }

    pub(super) fn levels(
        &mut self,
        frames: Range<usize>,
        channel: i32,
    ) -> Result<(f32, f32, f32), NotaResult> {
        let frame_count = self.sample.frame_count();
        if frames.end > frame_count {
            return Err(NotaResult::InvalidArg);
        }
        if frames.is_empty() {
            return Ok((0.0, 0.0, 0.0));
        }
        let mut min = 1.0_f32;
        let mut max = -1.0_f32;
        let mut energy = 0.0_f64;
        let mut start = frames.start;
        while start < frames.end {
            if start < self.offset || start >= self.offset + self.window.len() {
                const WINDOW: usize = 8192;
                let offset = start / WINDOW * WINDOW;
                let end = offset.saturating_add(WINDOW).min(frame_count);
                self.window = self.sample.pcm(offset..end)?;
                self.offset = offset;
            }
            let end = frames.end.min(self.offset + self.window.len());
            for [left, right] in &self.window[start - self.offset..end - self.offset] {
                let value = if channel & 0x200 != 0 {
                    *left
                } else if channel & 0x400 != 0 {
                    *right
                } else {
                    (left + right) * 0.5
                };
                min = min.min(value);
                max = max.max(value);
                energy += f64::from(value).powi(2);
            }
            start = end;
        }
        Ok((min, max, (energy / frames.len() as f64).sqrt() as f32))
    }
}

#[derive(Clone, Copy)]
struct Requested {
    view: i32,
    a: f64,
    b: f64,
    cap: i32,
}

fn retained_clock(clip: &Value) -> Option<TempoMap> {
    let saved = &clip["retainedTiming"];
    let bpm = saved["flatBpm"].as_f64()?;
    if items(&saved["tempoPoints"]).is_empty() {
        return None;
    }
    TempoMap::from_manifest(&json!({"transport":{"bpm":bpm},
        "master":{"automation":[{"target":6,"points":saved["tempoPoints"]}]}}))
    .ok()
}

fn read(
    engine: *const NotaEngine,
    track: i32,
    clip: i32,
    request: Requested,
    out: *mut f32,
    rms: *mut f32,
) -> i32 {
    let Requested { view, a, b, cap } = request;
    if cap <= 0
        || !a.is_finite()
        || !b.is_finite()
        || !valid_slice(out, 2 * cap as usize)
        || !rms.is_null() && !valid_slice(rms, cap as usize)
    {
        return 0;
    }
    access(engine, 0, 0, |e| {
        let Ok(address) = ClipAddress::resolve(e, track, clip).and_then(ClipAddress::audio) else {
            return 0;
        };
        let overview_requested = view & 0x100 != 0 || clip < -1;
        let clip = address.get(e);
        let Some(sample) = source_sample(e, clip) else {
            return 0;
        };
        let frame_count = sample.frame_count();
        let total = frame_count as f64;
        let markers = items(&clip["warpMarkers"]);
        let length = field(clip, "warpBeats", 0.0);
        let warped =
            clip["warpEnabled"].as_i64().unwrap_or(0) != 0 && markers.len() >= 2 && length > 0.0;
        let reverse = clip["reversed"].as_bool().unwrap_or(false);
        let played_start = field(clip, "warpPlayStart", 0.0);
        let played_end = clip["warpPlayEnd"]
            .as_f64()
            .filter(|v| *v > played_start)
            .unwrap_or(length);
        let view_id = view & 0xff;
        let retained = view_id == 5 || view_id == 0 && warped && clip["retainedTiming"].is_object();
        let clock = if retained { retained_clock(clip) } else { None };
        let (begin, end, bins, mirror, mapped) = match view_id {
            0 if retained => (0.0, 1.0, cap.min(2048), false, true),
            0 if warped => (played_start, played_end, cap.min(2048), reverse, true),
            0 => {
                let Some((base, frames)) = region(clip, sample).filter(|region| region.1 >= 1.0)
                else {
                    return 0;
                };
                let bins = cap.min(frames as i32);
                let stride = (frames / f64::from(bins)).floor();
                (
                    base.floor(),
                    base.floor() + stride * f64::from(bins),
                    bins,
                    reverse,
                    false,
                )
            }
            1 => {
                let bins = cap.min(total as i32);
                (
                    0.0,
                    (total / f64::from(bins)).floor() * f64::from(bins),
                    bins,
                    false,
                    false,
                )
            }
            2 if warped => (0.0, length, cap.min(2048), false, true),
            3 if warped => (
                a.clamp(0.0, length),
                b.clamp(0.0, length),
                cap.min(8192),
                false,
                true,
            ),
            4 => (
                a.clamp(0.0, total),
                b.clamp(0.0, total),
                cap.min(8192),
                false,
                false,
            ),
            5 if warped && clip["retainedTiming"].is_object() => (
                a.clamp(0.0, 1.0),
                b.clamp(0.0, 1.0),
                cap.min(8192),
                false,
                true,
            ),
            _ => return 0,
        };
        if bins <= 0 || end <= begin {
            return 0;
        }
        let stride = (end - begin) / f64::from(bins);
        let mapped_beat = |value| {
            if !retained {
                return value;
            }
            let saved = &clip["retainedTiming"];
            let start = field(saved, "startSeconds", 0.0);
            let t = start + (field(saved, "endSeconds", start) - start) * value;
            let local = clock.as_ref().map_or_else(
                || (t - start) * field(saved, "flatBpm", 120.0) / 60.0,
                |map| map.beat_at_seconds(t) - field(saved, "originalStartBeat", 0.0),
            );
            if reverse {
                played_end - local
            } else {
                played_start + local
            }
        };
        let mut peaks = PeakReader::new(sample);
        let overview = sample.overview().filter(|_| overview_requested);
        for i in 0..bins as usize {
            let (a, b) = (begin + stride * i as f64, begin + stride * (i + 1) as f64);
            let (low, high) = if mapped {
                let p = source_at(markers, mapped_beat(a)) as usize;
                let q = source_at(markers, mapped_beat(b)) as usize;
                (p.min(q), p.max(q).saturating_add(1))
            } else {
                let first = a as usize;
                (first, (b as usize).max(first + 1))
            };
            let low = low.min(frame_count);
            let high = high.min(frame_count);
            let result = if let Some(overview) = overview {
                Ok(overview.levels(low..high, view))
            } else {
                peaks.levels(low..high, view)
            };
            let Ok((min, max, energy)) = result else {
                return 0;
            };
            let index = if mirror { bins as usize - 1 - i } else { i };
            unsafe {
                out.add(2 * index).write(min);
                out.add(2 * index + 1).write(max);
                if !rms.is_null() {
                    rms.add(index).write(energy);
                }
            }
        }
        bins
    })
}

/// # Safety
/// The peak buffer requires 2*cap writable, aligned floats. A non-null RMS buffer requires cap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_get_levels(
    engine: *const NotaEngine,
    track: i32,
    clip: i32,
    view: i32,
    a: f64,
    b: f64,
    peaks: *mut f32,
    rms: *mut f32,
    cap: i32,
) -> i32 {
    read(
        engine,
        track,
        clip,
        Requested { view, a, b, cap },
        peaks,
        rms,
    )
}

macro_rules! full_view {
    ($name:ident,$view:expr) => {
        /// # Safety
        /// A non-null peak buffer requires 2*cap writable, aligned floats.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            engine: *const NotaEngine,
            track: i32,
            clip: i32,
            peaks: *mut f32,
            cap: i32,
        ) -> i32 {
            read(
                engine,
                track,
                clip,
                Requested {
                    view: $view,
                    a: 0.0,
                    b: 0.0,
                    cap,
                },
                peaks,
                std::ptr::null_mut(),
            )
        }
    };
}

full_view!(nota_clip_get_peaks, 0);
full_view!(nota_clip_get_source_peaks, 1);
full_view!(nota_clip_get_warp_full_peaks, 2);

macro_rules! partial_view {
    ($name:ident,$view:expr) => {
        /// # Safety
        /// A non-null peak buffer requires 2*cap writable, aligned floats.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(
            engine: *const NotaEngine,
            track: i32,
            clip: i32,
            a: f64,
            b: f64,
            peaks: *mut f32,
            cap: i32,
        ) -> i32 {
            read(
                engine,
                track,
                clip,
                Requested {
                    view: $view,
                    a,
                    b,
                    cap,
                },
                peaks,
                std::ptr::null_mut(),
            )
        }
    };
}

partial_view!(nota_clip_get_warp_peaks_range, 3);
partial_view!(nota_clip_get_source_peaks_range, 4);

/// # Safety
/// The peak buffer requires 2*cap writable, aligned floats. A non-null RMS buffer requires cap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_clip_retained_warp_peaks(
    engine: *const NotaEngine,
    track: i32,
    clip: i32,
    a: f64,
    b: f64,
    peaks: *mut f32,
    cap: i32,
    rms: *mut f32,
) -> i32 {
    read(
        engine,
        track,
        clip,
        Requested { view: 5, a, b, cap },
        peaks,
        rms,
    )
}
