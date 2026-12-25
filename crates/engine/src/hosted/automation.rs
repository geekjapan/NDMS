// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mixer::{Automation, Point};
use ndms_plugins::{BLOCK_FRAMES, ParameterEvent, ParameterTiming, PluginInfo, wire::MAX_EVENTS};
use ndms_transport::TempoMap;
use serde_json::Value;

const MAX_POINTS: usize = 65_536;

/// Compiled curves and their breakpoint frames use the same absolute clock as the mixer.
pub(super) struct AutomationLanes {
    lanes: Vec<Lane>,
    timing: ParameterTiming,
    rate: u32,
}

struct Lane {
    id: u32,
    points: Vec<u64>,
    curve: Automation,
    min: f64,
    span: f64,
}

pub(super) fn instrument_lane(lane: &Value) -> bool {
    lane["target"].as_i64() == Some(3)
        && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
        && lane["points"]
            .as_array()
            .is_some_and(|points| !points.is_empty())
}

impl AutomationLanes {
    pub(super) fn empty(rate: u32) -> Self {
        Self {
            lanes: Vec::new(),
            timing: ParameterTiming::SampleOffset,
            rate,
        }
    }

    pub(super) fn bind(
        owner: &Value,
        slot: Option<usize>,
        info: &PluginInfo,
        tempo: &TempoMap,
    ) -> Option<Self> {
        let mut lanes: Vec<Lane> = Vec::new();
        let mut all_breakpoints = Vec::new();
        for lane in owner["automation"].as_array().into_iter().flatten() {
            let index = lane["deviceIndex"].as_i64().unwrap_or(-1);
            let addressed = match slot {
                Some(slot) => index == slot as i64,
                None => index == -1,
            };
            if !addressed || !matches!(lane["target"].as_i64(), Some(2 | 3)) {
                continue;
            }
            let points = lane["points"].as_array()?;
            if points.is_empty() {
                continue;
            }
            if lane["target"].as_i64() != Some(3)
                || !lane["chain"].is_null()
                || !lane["slot"].is_null()
                || lanes.len() >= MAX_EVENTS
                || all_breakpoints.len().checked_add(points.len())? > MAX_POINTS
            {
                return None;
            }
            let id: u32 = lane["pluginParamId"].as_str()?.parse().ok()?;
            let parameter = info
                .parameters
                .iter()
                .find(|parameter| parameter.id == id)?;
            if lanes.iter().any(|lane| lane.id == id) {
                return None;
            }
            let points: Vec<Point> = serde_json::from_value(lane["points"].clone()).ok()?;
            if points.iter().any(|point| {
                point.beat < 0.0
                    || !(0.0..=1.0).contains(&point.value)
                    || !tempo.sample_at(point.beat, info.sample_rate).is_finite()
            }) || points.windows(2).any(|pair| pair[0].beat >= pair[1].beat)
            {
                return None;
            }
            let curve = Automation::new(points).ok()?;
            let mut points: Vec<_> = curve
                .points()
                .iter()
                .map(|point| (tempo.sample_at(point.beat, info.sample_rate) - 1e-7).ceil() as u64)
                .collect();
            points.dedup();
            all_breakpoints.extend_from_slice(&points);
            lanes.push(Lane {
                id,
                points,
                curve,
                min: f64::from(parameter.min),
                span: f64::from(parameter.max) - f64::from(parameter.min),
            });
        }
        if info.parameter_timing == ParameterTiming::SampleOffset {
            all_breakpoints.sort_unstable();
            let mut first = 0;
            for (last, frame) in all_breakpoints.iter().enumerate() {
                while frame - all_breakpoints[first] >= BLOCK_FRAMES as u64 {
                    first += 1;
                }
                if 2 * lanes.len() + last + 1 - first > MAX_EVENTS {
                    return None;
                }
            }
        }
        Some(Self {
            lanes,
            timing: info.parameter_timing,
            rate: info.sample_rate,
        })
    }

    pub(super) fn append(
        &self,
        tempo: &TempoMap,
        frame: u64,
        offset: usize,
        output: &mut [ParameterEvent; MAX_EVENTS],
        count: &mut usize,
    ) -> bool {
        if self.lanes.is_empty() || (offset != 0 && self.timing == ParameterTiming::BlockStart) {
            return true;
        }
        let mut beat = None;
        for lane in &self.lanes {
            let grid = self.timing == ParameterTiming::SampleOffset
                && frame.is_multiple_of(BLOCK_FRAMES as u64);
            if offset != 0 && !grid && lane.points.binary_search(&frame).is_err() {
                continue;
            }
            let Some(event) = output.get_mut(*count) else {
                return false;
            };
            let beat = *beat.get_or_insert_with(|| tempo.frame_to_beat(frame, self.rate));
            *event = ParameterEvent {
                id: lane.id,
                frame_offset: offset as u32,
                value: (lane.min + lane.span * f64::from(lane.curve.value_at(beat))) as f32,
            };
            *count += 1;
        }
        true
    }
}
