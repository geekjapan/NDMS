// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Clip edges follow Nota ea4778c2 ClipArrangementOps.cpp:614-720 (resizeAudioClip).

use ndms_transport::TempoMap;
use serde_json::Value;

/// A tempo mapping leaves a clip on its own timing until the clip's geometry changes
/// (retainedGeometryChanged, Track.h:142).
pub fn end_moved_timing(original: &Value, edited: &mut Value) {
    let number = |clip: &Value, key: &str| clip[key].as_f64().unwrap_or(0.);
    let markers = |clip: &Value| -> Vec<_> {
        let rows = clip["warpMarkers"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        rows.iter()
            .map(|marker| ["beat", "src"].map(|key| number(marker, key)))
            .collect()
    };
    let moved = [
        "startBeat",
        "sourceOffsetFrames",
        "lengthFrames",
        "pitchSemitones",
        "warpEnabled",
        "warpPlayStart",
        "warpPlayEnd",
        "warpBeats",
    ]
    .iter()
    .any(|key| number(original, key) != number(edited, key))
        || original["sample"] != edited["sample"]
        || markers(original) != markers(edited);
    if moved && let Some(fields) = edited.as_object_mut() {
        fields.remove("retainedTiming");
    }
}

/// The source region, `[offset, frames]`, that the warp markers of an unwarped clip were placed
/// on. A clip holds it only while a trim or a cut has it play another region.
const MARKED_REGION: &str = "warpMarkedRegion";

fn unwarped_markers(clip: &Value) -> bool {
    clip["warpEnabled"].as_i64().unwrap_or(0) == 0
        && clip["warpMarkers"]
            .as_array()
            .is_some_and(|markers| markers.len() >= 2)
}

/// Whether the markers that an unwarped clip keeps come back when warp is turned on
/// (warpMarkersRestorable, ClipWarpOps.cpp:190).
pub fn warp_markers_fit(clip: &Value) -> bool {
    clip["warpMarkers"]
        .as_array()
        .is_some_and(|markers| markers.len() >= 2)
        && clip["warpBeats"].as_f64().unwrap_or(0.) > 0.
        && clip[MARKED_REGION].is_null()
}

/// Remember which region the markers of an unwarped clip fit when its region changes. They fit
/// again as soon as the clip plays that region (stampWarpOffRegion, ClipWarpOps.cpp:183).
pub fn keep_marked_region(clip: &mut Value, from: (f64, u64), to: (f64, u64)) {
    if !unwarped_markers(clip) {
        return;
    }
    let saved = &clip[MARKED_REGION];
    let fits = if saved.is_null() {
        from == to
    } else {
        saved[0].as_f64() == Some(to.0) && saved[1].as_u64() == Some(to.1)
    };
    if fits {
        forget_marked_region(clip);
    } else if saved.is_null() {
        clip[MARKED_REGION] = serde_json::json!([from.0, from.1]);
    }
}

/// The markers were placed anew, or warp plays them.
pub fn forget_marked_region(clip: &mut Value) {
    if let Some(fields) = clip.as_object_mut() {
        fields.remove(MARKED_REGION);
    }
}

const MIN_BEATS: f64 = 1e-4;

/// The file behind a clip that is not warped.
#[derive(Clone, Copy, Debug)]
pub struct AudioSource {
    pub frames: u64,
    /// Source frames that play in one second, with the clip's pitch.
    pub rate: f64,
    pub reversed: bool,
}

/// Where such a clip starts and which source frames it plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioRegion {
    pub start_beat: f64,
    pub offset: f64,
    pub frames: f64,
}

impl AudioRegion {
    /// Source frames that remain after a fractional offset: Nota drops the offset's fraction.
    pub fn frames_after(offset: f64, source: u64) -> f64 {
        source as f64 - offset.floor()
    }

    pub fn end_beat(&self, clock: &TempoMap, source: &AudioSource) -> f64 {
        clock.beat_at_seconds(clock.seconds_at(self.start_beat) + self.frames / source.rate)
    }

    /// Drag either edge to the requested beats, as far as the file reaches. The audio stays
    /// where it plays: a moved start keeps the fraction of its source offset.
    pub fn resize(&self, clock: &TempoMap, source: &AudioSource, start: f64, length: f64) -> Self {
        let requested_end = start + length;
        let rate = source.rate;
        let total = source.frames as f64;
        let head_seconds = clock.seconds_at(self.start_beat);
        let change = (clock.seconds_at(start) - head_seconds) * rate;
        let earlier = |frames: f64| clock.beat_at_seconds((head_seconds - frames / rate).max(0.0));
        let frames = |start: f64| {
            let end = requested_end.max(start + MIN_BEATS);
            ((clock.seconds_at(end) - clock.seconds_at(start)) * rate).round()
        };
        if source.reversed {
            // The audible head of a reversed clip is the end of its source region.
            let head = self.offset + self.frames;
            let next = (head - change).clamp(1.0, total);
            let start_beat = if head - change > total {
                earlier(total - head)
            } else {
                start
            };
            let frames = frames(start_beat).clamp(1.0, next.floor());
            Self {
                start_beat,
                offset: next - frames,
                frames,
            }
        } else {
            let offset = (self.offset + change).clamp(0.0, total - 1.0);
            let start_beat = if self.offset + change < 0.0 {
                earlier(self.offset)
            } else {
                start
            };
            Self {
                start_beat,
                offset,
                frames: frames(start_beat).clamp(1.0, Self::frames_after(offset, source.frames)),
            }
        }
    }
}
