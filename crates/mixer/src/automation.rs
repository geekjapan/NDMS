// SPDX-License-Identifier: AGPL-3.0-only
// Breakpoint interpolation adapted from Nota AutomationLane.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Parameter;

const BEAT_TOLERANCE: f64 = 1e-10;
const AUTOMATION_GRID: u64 = 64;
const SAMPLE_TOLERANCE: f64 = 1e-7;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Point {
    pub beat: f64,
    pub value: f32,
    /// Shape of the segment beginning at this point, in -1..=1.
    #[serde(default)]
    pub curve: f32,
}

#[derive(Debug, Error, PartialEq)]
pub enum AutomationError {
    #[error("automation values and beats must be finite")]
    NonFinite,
    #[error("automation curve must be in -1..=1")]
    PointOutOfRange,
    #[error("automation target is absent from the prepared graph")]
    UnknownTarget,
}

#[derive(Clone, Debug, Default)]
pub struct Automation {
    points: Vec<Point>,
}

impl Automation {
    pub fn new(points: Vec<Point>) -> Result<Self, AutomationError> {
        let mut lane = Self { points };
        for point in &lane.points {
            validate(*point)?;
        }
        lane.points
            .sort_by(|a, b| a.beat.partial_cmp(&b.beat).unwrap());
        Ok(lane)
    }

    /// Record on the control thread. A write at the same beat replaces its point.
    pub fn record(&mut self, point: Point) -> Result<(), AutomationError> {
        validate(point)?;
        let next = self
            .points
            .partition_point(|other| other.beat <= point.beat);
        if next > 0 && self.points[next - 1].beat == point.beat {
            self.points[next - 1] = point;
        } else {
            self.points.insert(next, point);
        }
        Ok(())
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }

    pub fn value_at(&self, beat: f64) -> f32 {
        // The tempo map and its inverse can differ by a few ulps at a jump.
        let next = self
            .points
            .partition_point(|point| point.beat <= beat + BEAT_TOLERANCE);
        match next {
            0 => self.points.first().map_or(0.0, |point| point.value),
            next if next == self.points.len() => self.points[next - 1].value,
            next => {
                let left = self.points[next - 1];
                let right = self.points[next];
                let t = (beat - left.beat).max(0.0) * (1.0 / (right.beat - left.beat));
                let k = -f64::from(left.curve) * 8.0;
                let shaped = if k.abs() < 1e-6 {
                    t
                } else {
                    (k * t).exp_m1() * (1.0 / k.exp_m1())
                };
                let delta = right.value - left.value;
                let delta = if delta.is_finite() {
                    f64::from(delta)
                } else {
                    f64::from(right.value) - f64::from(left.value)
                };
                (f64::from(left.value) + delta * shaped) as f32
            }
        }
    }

    /// Sample on Nota's absolute song grid, splitting at an exact authored breakpoint.
    pub fn sample_piece(
        &self,
        frame: u64,
        beat: f64,
        beat_at: impl FnOnce(u64) -> f64,
        sample_at: impl FnOnce(f64) -> f64,
        span: &mut usize,
    ) -> f32 {
        let next = self
            .points
            .partition_point(|point| point.beat <= beat + BEAT_TOLERANCE);
        let next_point = self.points.get(next);
        if let Some(point) = next_point {
            let distance = sample_at(point.beat) - frame as f64 - SAMPLE_TOLERANCE;
            *span = (*span).min(distance.ceil().max(1.0) as usize);
        }
        match (
            next.checked_sub(1).map(|index| &self.points[index]),
            next_point,
        ) {
            (Some(previous), Some(next)) if previous.value != next.value => {
                let step = frame % AUTOMATION_GRID;
                *span = (*span).min((AUTOMATION_GRID - step) as usize);
                self.value_at(previous.beat.max(beat_at(frame - step)))
            }
            (Some(previous), _) => previous.value,
            (None, Some(next)) => next.value,
            (None, None) => 0.0,
        }
    }

    /// First frame of the piece that `sample_piece` ends after `frame`.
    pub fn piece_start(&self, frame: u64, beat: f64, sample_at: impl FnOnce(f64) -> f64) -> u64 {
        let next = self
            .points
            .partition_point(|point| point.beat <= beat + BEAT_TOLERANCE);
        let Some(previous) = next.checked_sub(1).map(|index| &self.points[index]) else {
            return 0;
        };
        let breakpoint = (sample_at(previous.beat) - SAMPLE_TOLERANCE)
            .ceil()
            .max(0.0) as u64;
        let ramps = self
            .points
            .get(next)
            .is_some_and(|next| next.value != previous.value);
        let grid = if ramps {
            frame - frame % AUTOMATION_GRID
        } else {
            0
        };
        breakpoint.max(grid).min(frame)
    }

    pub(crate) fn is_active(&self) -> bool {
        !self.points.is_empty()
    }
}

fn validate(point: Point) -> Result<(), AutomationError> {
    if !point.beat.is_finite() || !point.value.is_finite() || !point.curve.is_finite() {
        return Err(AutomationError::NonFinite);
    }
    if !(-1.0..=1.0).contains(&point.curve) {
        return Err(AutomationError::PointOutOfRange);
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) struct Control {
    pub base: f32,
    pub manual: Option<f32>,
    pub preview: Option<f32>,
    pub curve: Automation,
}

impl Control {
    pub(crate) fn new(base: f32) -> Self {
        Self {
            base,
            manual: None,
            preview: None,
            curve: Automation::default(),
        }
    }

    pub(crate) fn at(&self, beat: f64) -> f32 {
        self.preview.or(self.manual).unwrap_or_else(|| {
            if self.curve.is_active() {
                self.curve.value_at(beat)
            } else {
                self.base
            }
        })
    }

    pub(crate) fn is_automated(&self) -> bool {
        self.preview.is_none() && self.manual.is_none() && self.curve.is_active()
    }
}

#[derive(Debug)]
pub(crate) enum ParameterTarget {
    Builtin(usize),
    Plugin(String),
}

#[derive(Debug)]
pub(crate) struct ParameterLane {
    pub child: Option<(usize, usize)>,
    pub target: ParameterTarget,
    pub curve: Automation,
}

impl ParameterLane {
    pub fn parameter(&self) -> Parameter<'_> {
        match &self.target {
            ParameterTarget::Builtin(index) => Parameter::Builtin(*index),
            ParameterTarget::Plugin(id) => Parameter::Plugin(id),
        }
    }
}

impl crate::Mixer {
    pub fn swap_effect_automation(
        &mut self,
        effect: crate::EffectId,
        child: Option<(usize, usize)>,
        parameter: usize,
        curve: &mut Automation,
    ) -> bool {
        let Some(lane) = self.graph.stages.iter_mut().find_map(|stage| {
            let crate::graph::Operation::Effect { id, lanes } = &mut stage.operation else {
                return None;
            };
            if *id != effect {
                return None;
            }
            lanes.iter_mut().find(|lane| {
                lane.child == child && lane.parameter() == Parameter::Builtin(parameter)
            })
        }) else {
            return false;
        };
        std::mem::swap(&mut lane.curve, curve);
        true
    }
}
