// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_transport::{TempoMap, TempoPoint};
use serde_json::{Value, json};
use std::ops::Range;

use crate::{
    ClipError, ClipTempo, finite, invalid, list, sample_value, setting, source_region, warp,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct RetainedWarpSource {
    pub(crate) beat: f64,
    pub(crate) seconds: f64,
    pub(crate) from: f64,
    pub(crate) to: f64,
}

impl RetainedWarpSource {
    fn prepare(value: &Value, slice_start: f64) -> Result<Option<Self>, ClipError> {
        if value.is_null() {
            return Ok(None);
        }
        let source = Self {
            beat: finite(value, "originalStartBeat", -1.0)?,
            seconds: finite(value, "startSeconds", -1.0)?,
            from: finite(value, "playStart", -1.0)?,
            to: finite(value, "playEnd", -1.0)?,
        };
        if !(0.0..=1e8).contains(&source.beat)
            || !(0.0..=slice_start + 1e-6).contains(&source.seconds)
            || source.from < 0.0
            || source.to <= source.from
        {
            return Err(invalid("invalid retained warp source"));
        }
        Ok(Some(source))
    }
}

#[derive(Debug)]
pub(crate) struct Retained {
    pub(crate) original_start: f64,
    pub(crate) seconds: Range<f64>,
    pub(crate) clock: ClipTempo,
    pub(crate) warp_source: Option<RetainedWarpSource>,
}

impl Retained {
    pub(crate) fn prepare(value: &Value) -> Result<Option<Self>, ClipError> {
        if value.is_null() {
            return Ok(None);
        }
        if !value.is_object() {
            return Err(invalid("retainedTiming must be an object"));
        }
        let original_start = finite(value, "originalStartBeat", 0.0)?;
        let bpm = finite(value, "flatBpm", 0.0)?;
        let start = finite(value, "startSeconds", 0.0)?;
        let end = finite(value, "endSeconds", 0.0)?;
        if !(0.0..=1e8).contains(&original_start)
            || !(1.0..=999.0).contains(&bpm)
            || start < 0.0
            || end <= start
        {
            return Err(invalid("invalid retained audio timing"));
        }
        let rows = list(value, "tempoPoints")?;
        if rows.len() > TempoMap::MAX_POINTS * 2 {
            return Err(invalid("retained tempo lane is too large"));
        }
        let mut points = Vec::with_capacity(rows.len());
        let mut previous = 0.0;
        for row in rows {
            if !row.is_object() {
                return Err(invalid("invalid retained tempo point"));
            }
            let point = TempoPoint {
                beat: finite(row, "beat", 0.0)?,
                bpm: f64::from(sample_value(row, "value", 0.0)?),
                curve: f64::from(sample_value(row, "curve", 0.0)?),
            };
            if point.beat < previous
                || !(20.0..=300.0).contains(&point.bpm)
                || !(-1.0..=1.0).contains(&point.curve)
            {
                return Err(invalid("invalid retained tempo point"));
            }
            previous = point.beat;
            points.push(point);
        }
        let tempo = if points.is_empty() {
            TempoMap::constant(bpm)
        } else {
            TempoMap::from_points(&points)
        }
        .map_err(|_| invalid("invalid retained tempo lane"))?;
        Ok(Some(Self {
            original_start,
            seconds: start..end,
            clock: ClipTempo::prepare(&tempo)?,
            warp_source: RetainedWarpSource::prepare(&value["warpSource"], start)?,
        }))
    }

    pub(crate) fn shape_clock(&self) -> (&ClipTempo, f64, f64) {
        if self.clock.flat_bpm().is_some() {
            (&self.clock, 0.0, self.seconds.start)
        } else {
            (&self.clock, self.original_start, 0.0)
        }
    }
}

/// The ordinary clip that sounds like `clip` does where it plays now. A clip that keeps its own
/// timing plays at seconds of the song and counts its material on an older tempo, so nothing that
/// is cut from it and put elsewhere can carry that timing. This one follows the project instead.
/// While the tempo is steady on both clocks the two sound the same; on a curve the markers stay
/// within half a source frame. `source_frames` is the length of the whole audio file.
pub fn on_project_clock(
    clip: &Value,
    source_frames: usize,
    project: &TempoMap,
) -> Result<Value, ClipError> {
    let mut result = clip.clone();
    let Some(kept) = Retained::prepare(&clip["retainedTiming"])? else {
        return Ok(result);
    };
    let project = &ClipTempo::prepare(project)?;
    let head = project.beat_at(kept.seconds.start);
    let fields = result
        .as_object_mut()
        .ok_or_else(|| invalid("expected a clip object"))?;
    fields.remove("retainedTiming");
    fields.insert("startBeat".into(), json!(head));

    if !clip["loop"].is_null() {
        // A loop repeats on the project's grid already. Its source ran at the kept tempo, so it
        // sounds higher or lower by the ratio of the two.
        let begin = finite(&clip["loop"], "begin", 0.0)?;
        let end = finite(&clip["loop"], "end", 0.0)?;
        let turn = |clock: &ClipTempo, from: f64| {
            clock.seconds_at(from + end) - clock.seconds_at(from + begin)
        };
        let anchor = head - finite(&clip["loopTiming"], "offset", 0.0)?;
        let ratio = turn(&kept.clock, kept.original_start) / turn(project, anchor);
        if ratio.is_finite() && ratio > 0.0 && (ratio - 1.0).abs() > 1e-9 {
            let pitch = f64::from(sample_value(clip, "pitchSemitones", 0.0)?);
            result["pitchSemitones"] = json!(12.0_f64.mul_add(ratio.log2(), pitch));
        }
        return Ok(result);
    }

    // Beats that the shape counts from the clip's start, on either clock.
    let origin = kept.clock.seconds_at(kept.original_start);
    let moved = |beat: f64| {
        let elapsed = kept.clock.seconds_at(kept.original_start + beat) - origin;
        project.beat_at(kept.seconds.start + elapsed) - head
    };
    for name in ["volumeEnvelope", "panEnvelope"] {
        if let Some(points) = result[name].as_array_mut() {
            for point in points {
                point["beat"] = json!(moved(finite(point, "beat", 0.0)?));
            }
        }
    }
    if result["adsr"].is_object() {
        let stage = |name| finite(&clip["adsr"], name, 0.0);
        let (attack, decay, release) = (stage("attack")?, stage("decay")?, stage("release")?);
        let length = kept
            .clock
            .beat_at(origin + (kept.seconds.end - kept.seconds.start))
            - kept.original_start;
        for (name, from, to) in [
            ("attack", 0.0, attack),
            ("decay", attack, attack + decay),
            ("release", length - release, length),
        ] {
            result["adsr"][name] = json!(if to > from {
                moved(to) - moved(from)
            } else {
                0.0
            });
        }
    }
    if setting(clip, "warpEnabled", 0_i32)? != 0 {
        let (offset, length) = source_region(clip, source_frames)?;
        let region = offset..offset + length as f64;
        warp::follow_project(&mut result, &kept, project, region, source_frames)?;
    }
    Ok(result)
}
