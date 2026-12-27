// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Boundary-mapping constraints follow Nota ea4778c2.

use serde_json::Value;

use crate::{
    TempoMap, TempoPoint, TimeError, nonnegative_beat,
    tempo::{MAX_LANE_BPM, MIN_LANE_BPM, MIN_POINT_GAP},
};

#[derive(Clone, Copy, Debug)]
pub struct TempoMappingPreview {
    pub seconds: f64,
    pub minimum_seconds: f64,
    pub maximum_seconds: f64,
    pub bpm_before: f64,
    pub bpm_after: f64,
}

pub struct TempoMappingCandidate {
    pub map: TempoMap,
    pub points: Vec<TempoPoint>,
}

/// A beat whose destination moves between two fixed neighbors in time.
pub struct TempoMapping {
    original: TempoMap,
    source: Vec<TempoPoint>,
    beat: f64,
    left: f64,
    right: f64,
    right_curve: f32,
}

impl TempoMapping {
    /// Pick neighboring tempo anchors. The caller supplies the next bar when
    /// there is no explicit anchor after the boundary.
    pub fn new(manifest: &Value, beat: f64, next_bar: f64) -> Result<Self, TimeError> {
        if !nonnegative_beat(beat) || beat < MIN_POINT_GAP {
            return Err(TimeError::Position);
        }
        let flat_bpm = manifest["transport"]["bpm"].as_f64().unwrap_or(120.0);
        let mut source: Vec<TempoPoint> = manifest["master"]["automation"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|lane| lane["target"].as_i64() == Some(6))
            .and_then(|lane| lane["points"].as_array())
            .map(|rows| {
                if rows.len() > 2 * TempoMap::MAX_POINTS {
                    return Err(TimeError::Tempo);
                }
                rows.iter().map(read_point).collect()
            })
            .transpose()?
            .unwrap_or_default();
        if source.is_empty() {
            if !(MIN_LANE_BPM..=MAX_LANE_BPM).contains(&flat_bpm) {
                return Err(TimeError::Tempo);
            }
            source.push(point(0.0, flat_bpm as f32, 0.0));
        }
        source.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        let original = TempoMap::from_points(&source)?;
        let left = original
            .change_beats()
            .take_while(|&anchor| anchor < beat)
            .last()
            .ok_or(TimeError::Position)?;
        let (right, right_curve) =
            if let Some(right) = original.change_beats().find(|&anchor| anchor > beat) {
                let curve = source
                    .iter()
                    .rev()
                    .find(|point| point.beat >= right && point.beat - right < MIN_POINT_GAP)
                    .ok_or(TimeError::Position)?
                    .curve as f32;
                (right, curve)
            } else {
                (next_bar, 0.0)
            };
        if !nonnegative_beat(right) || beat - left < MIN_POINT_GAP || right - beat < MIN_POINT_GAP {
            return Err(TimeError::Position);
        }
        let edit = Self {
            original,
            source,
            beat,
            left,
            right,
            right_curve,
        };
        edit.preview(edit.original.seconds_at(beat), 1)
            .ok_or(TimeError::Tempo)?;
        Ok(edit)
    }

    pub fn original(&self) -> &TempoMap {
        &self.original
    }

    pub fn source(&self) -> &[TempoPoint] {
        &self.source
    }

    /// Preview a destination in seconds. A no-op preview has no candidate.
    pub fn preview(
        &self,
        seconds: f64,
        rate: impl Into<f64>,
    ) -> Option<(TempoMappingPreview, Option<TempoMappingCandidate>)> {
        let rate = rate.into();
        if !seconds.is_finite() || !rate.is_finite() || rate <= 0.0 {
            return None;
        }
        let left_seconds = self.original.seconds_at(self.left);
        let right_seconds = self.original.seconds_at(self.right);
        let before = 60.0 * (self.beat - self.left);
        let after = 60.0 * (self.right - self.beat);
        let minimum_seconds =
            (left_seconds + before / MAX_LANE_BPM).max(right_seconds - after / MIN_LANE_BPM);
        let maximum_seconds =
            (left_seconds + before / MIN_LANE_BPM).min(right_seconds - after / MAX_LANE_BPM);
        if minimum_seconds > maximum_seconds {
            return None;
        }
        let target = seconds.clamp(minimum_seconds, maximum_seconds);
        let current = self.original.seconds_at(self.beat);
        if (target - current).abs() <= 1e-12 {
            return Some((
                TempoMappingPreview {
                    seconds: current,
                    minimum_seconds,
                    maximum_seconds,
                    bpm_before: self.original.bpm_before(self.beat),
                    bpm_after: self.original.bpm_at(self.beat),
                },
                None,
            ));
        }

        let bpm_before =
            (before / (target - left_seconds)).clamp(MIN_LANE_BPM, MAX_LANE_BPM) as f32;
        let bpm_after = (after / (right_seconds - target)).clamp(MIN_LANE_BPM, MAX_LANE_BPM) as f32;
        let mut points: Vec<_> = self
            .source
            .iter()
            .copied()
            .take_while(|p| p.beat < self.left)
            .collect();
        let left_in = if self.left == 0.0 {
            bpm_before
        } else {
            self.original.bpm_before(self.left) as f32
        };
        append_anchor(&mut points, self.left, left_in, bpm_before, 0.0);
        append_anchor(&mut points, self.beat, bpm_before, bpm_after, 0.0);
        append_anchor(
            &mut points,
            self.right,
            bpm_after,
            self.original.bpm_at(self.right) as f32,
            self.right_curve,
        );
        points.extend(
            self.source
                .iter()
                .copied()
                .filter(|p| p.beat - self.right >= MIN_POINT_GAP),
        );
        let map = TempoMap::from_points(&points).ok()?;
        if (map.seconds_at(self.right) - right_seconds).abs() > 1.0 / rate {
            return None;
        }
        Some((
            TempoMappingPreview {
                seconds: left_seconds + before / f64::from(bpm_before),
                minimum_seconds,
                maximum_seconds,
                bpm_before: f64::from(bpm_before),
                bpm_after: f64::from(bpm_after),
            },
            Some(TempoMappingCandidate { map, points }),
        ))
    }
}

fn point(beat: f64, bpm: f32, curve: f32) -> TempoPoint {
    TempoPoint {
        beat,
        bpm: f64::from(bpm),
        curve: f64::from(curve),
    }
}

fn read_point(row: &Value) -> Result<TempoPoint, TimeError> {
    let beat = row["beat"]
        .as_f64()
        .filter(|beat| beat.is_finite())
        .ok_or(TimeError::Tempo)?;
    let bpm = row["value"].as_f64().ok_or(TimeError::Tempo)? as f32;
    let curve = row["curve"].as_f64().unwrap_or(0.0) as f32;
    if !bpm.is_finite() || !curve.is_finite() {
        return Err(TimeError::Tempo);
    }
    Ok(point(
        beat.max(0.0),
        bpm.clamp(MIN_LANE_BPM as f32, MAX_LANE_BPM as f32),
        curve.clamp(-1.0, 1.0),
    ))
}

fn append_anchor(
    points: &mut Vec<TempoPoint>,
    beat: f64,
    arriving: f32,
    departing: f32,
    curve: f32,
) {
    if arriving != departing {
        points.push(point(beat, arriving, 0.0));
    }
    points.push(point(beat, departing, curve));
}
