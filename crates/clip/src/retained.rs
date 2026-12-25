// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_transport::{TempoMap, TempoPoint};
use serde_json::Value;
use std::ops::Range;

use crate::{ClipError, ClipTempo, finite, invalid, list, sample_value};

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
