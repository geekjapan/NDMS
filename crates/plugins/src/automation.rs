// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;

use crate::{BLOCK_FRAMES, PluginId, wire::MAX_EVENTS};

const MAX_POINTS: usize = 65_536;

#[derive(Deserialize)]
pub struct ParameterPoint {
    pub beat: f64,
    pub value: f32,
    #[serde(default)]
    pub curve: f32,
}

pub struct ParameterCurve {
    pub id: u32,
    pub points: Vec<ParameterPoint>,
    pub breakpoints: Vec<u64>,
}

/// Check parameter identities, saved points, and the playback event budget for edits.
pub fn compile(
    owner: &Value,
    slot: Option<usize>,
    plugin: PluginId,
    sample_offsets: bool,
    known_parameter: impl Fn(u32) -> bool,
    sample_at: impl Fn(f64) -> f64,
) -> Option<Vec<ParameterCurve>> {
    compile_lanes(
        owner,
        slot,
        plugin,
        sample_offsets,
        known_parameter,
        sample_at,
        false,
    )
}

/// Resolve saved lanes for rendering, omitting parameters absent from the current plugin.
pub fn compile_for_render(
    owner: &Value,
    slot: Option<usize>,
    plugin: PluginId,
    sample_offsets: bool,
    known_parameter: impl Fn(u32) -> bool,
    sample_at: impl Fn(f64) -> f64,
) -> Option<Vec<ParameterCurve>> {
    compile_lanes(
        owner,
        slot,
        plugin,
        sample_offsets,
        known_parameter,
        sample_at,
        true,
    )
}

fn compile_lanes(
    owner: &Value,
    slot: Option<usize>,
    plugin: PluginId,
    sample_offsets: bool,
    known_parameter: impl Fn(u32) -> bool,
    sample_at: impl Fn(f64) -> f64,
    allow_orphans: bool,
) -> Option<Vec<ParameterCurve>> {
    let address = slot.map_or(-1, |slot| slot as i64);
    let mut lanes = Vec::new();
    let mut ids = BTreeSet::new();
    let mut all_breakpoints = Vec::new();
    let mut validated_points = 0_usize;
    for lane in owner["automation"].as_array().into_iter().flatten() {
        if lane["deviceIndex"].as_i64().unwrap_or(-1) != address
            || !matches!(lane["target"].as_i64(), Some(2 | 3))
        {
            continue;
        }
        let points = lane["points"].as_array()?;
        if points.is_empty() {
            continue;
        }
        if lane["target"] != 3
            || !lane["chain"].is_null()
            || !lane["slot"].is_null()
            || validated_points.checked_add(points.len())? > MAX_POINTS
        {
            return None;
        }
        let id = plugin.automation_parameter_number(lane["pluginParamId"].as_str()?)?;
        let known = known_parameter(id);
        if (!known && !allow_orphans) || !ids.insert(id) {
            return None;
        }
        let points: Vec<ParameterPoint> = serde_json::from_value(lane["points"].clone()).ok()?;
        let mut previous = None;
        let mut breakpoints = Vec::with_capacity(points.len());
        for point in &points {
            if !point.beat.is_finite()
                || point.beat < 0.0
                || previous.is_some_and(|beat| beat > point.beat)
                || !(0.0..=1.0).contains(&point.value)
                || !(-1.0..=1.0).contains(&point.curve)
            {
                return None;
            }
            let sample = sample_at(point.beat);
            if !sample.is_finite() || sample >= u64::MAX as f64 {
                return None;
            }
            breakpoints.push((sample - 1e-7).ceil() as u64);
            previous = Some(point.beat);
        }
        breakpoints.dedup();
        validated_points += points.len();
        if !known {
            continue;
        }
        if lanes.len() >= MAX_EVENTS {
            return None;
        }
        all_breakpoints.extend_from_slice(&breakpoints);
        lanes.push(ParameterCurve {
            id,
            points,
            breakpoints,
        });
    }
    if sample_offsets {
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
    Some(lanes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn point_limit_counts_saved_points_before_frame_rounding_and_orphan_filtering() {
        let points = (0..MAX_POINTS - 1)
            .map(|i| json!({"beat": (i + 1) as f64, "value": 0.5}))
            .collect::<Vec<_>>();
        let mut owner = json!({"automation": [
            {"target":3,"deviceIndex":0,"pluginParamId":"99","points":[
                {"beat":0.01,"value":0.0},{"beat":0.1,"value":0.2}
            ]},
            {"target":3,"deviceIndex":0,"pluginParamId":"0","points":points}
        ]});
        let render = |owner: &Value| {
            compile_for_render(
                owner,
                Some(0),
                PluginId::Vst2(1),
                false,
                |id| id == 0,
                |beat| beat * 0.5,
            )
        };
        assert!(render(&owner).is_none());
        owner["automation"][0]["points"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert_eq!(render(&owner).unwrap()[0].points.len(), MAX_POINTS - 1);
    }

    #[test]
    fn a_recorded_step_keeps_both_values_at_its_beat() {
        let compiled = |beats: [f64; 3]| {
            let points = beats.map(|beat| json!({"beat": beat, "value": 0.5}));
            compile(
                &json!({"automation": [
                    {"target": 3, "deviceIndex": 0, "pluginParamId": "0", "points": points}
                ]}),
                Some(0),
                PluginId::Vst2(1),
                true,
                |id| id == 0,
                |beat| beat * 24_000.0,
            )
        };
        let step = compiled([0.0, 2.0, 2.0]).unwrap();
        assert_eq!(step[0].points.len(), 3);
        assert_eq!(step[0].breakpoints, [0, 48_000]);
        assert!(compiled([0.0, 2.0, 1.0]).is_none());
    }
}
