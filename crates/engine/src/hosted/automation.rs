// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mixer::{Automation, Point};
use ndms_plugins::{BLOCK_FRAMES, ParameterEvent, ParameterTiming, PluginInfo, wire::MAX_EVENTS};
use ndms_transport::TempoMap;
use serde_json::Value;

/// Compiled curves and their breakpoint frames use the same absolute clock as the mixer.
pub(super) struct AutomationLanes {
    lanes: Vec<Lane>,
    timing: ParameterTiming,
    rate: f64,
}

struct Lane {
    id: u32,
    points: Vec<f64>,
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
    pub(super) fn empty(rate: f64) -> Self {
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
        let parameter = |id| info.parameters.iter().find(|parameter| parameter.id == id);
        let curves = ndms_plugins::automation::compile_for_render(
            owner,
            slot,
            info.descriptor.id,
            info.parameter_timing == ParameterTiming::SampleOffset,
            |id| parameter(id).is_some(),
            |beat| tempo.playback_sample_at(beat, info.sample_rate),
        )?;
        let mut lanes = Vec::with_capacity(curves.len());
        for curve in curves {
            let parameter = parameter(curve.id)?;
            let breakpoints = curve
                .points
                .iter()
                .map(|point| tempo.playback_sample_at(point.beat, info.sample_rate) - 1e-7)
                .collect();
            let points = curve
                .points
                .into_iter()
                .map(|point| Point {
                    beat: point.beat,
                    value: point.value,
                    curve: point.curve,
                })
                .collect();
            lanes.push(Lane {
                id: curve.id,
                points: breakpoints,
                curve: Automation::new(points).ok()?,
                min: f64::from(parameter.min),
                span: f64::from(parameter.max) - f64::from(parameter.min),
            });
        }
        Some(Self {
            lanes,
            timing: info.parameter_timing,
            rate: info.sample_rate,
        })
    }

    pub(super) fn controls(&self, id: u32) -> bool {
        self.lanes.iter().any(|lane| lane.id == id)
    }

    /// Hands a control over to a cable, which is applied after the lanes.
    pub(super) fn release(&mut self, id: u32) {
        self.lanes.retain(|lane| lane.id != id);
    }

    pub(super) fn takes_offsets(&self) -> bool {
        self.timing == ParameterTiming::SampleOffset
    }

    /// How many events other sources may add to the tile that starts at `frame`.
    pub(super) fn room(&self, phase: f64, frame: u64) -> usize {
        let used: usize = match self.timing {
            ParameterTiming::BlockStart => self.lanes.len(),
            ParameterTiming::SampleOffset => self
                .lanes
                .iter()
                .map(|lane| {
                    let before = |end: u64| {
                        lane.points
                            .partition_point(|&point| (point - phase).ceil() < end as f64)
                    };
                    // Each lane also sends its value at the tile start and on the frame grid.
                    2 + before(frame.saturating_add(BLOCK_FRAMES as u64)) - before(frame)
                })
                .sum(),
        };
        MAX_EVENTS.saturating_sub(used)
    }

    pub(super) fn spare_block_start_events(&self) -> usize {
        match self.timing {
            ParameterTiming::BlockStart => MAX_EVENTS - self.lanes.len(),
            ParameterTiming::SampleOffset if self.lanes.is_empty() => MAX_EVENTS,
            ParameterTiming::SampleOffset => 0,
        }
    }

    pub(super) fn append(
        &self,
        tempo: &TempoMap,
        phase: f64,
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
            if offset != 0
                && !grid
                && lane
                    .points
                    .binary_search_by_key(&frame, |&point| (point - phase).ceil() as u64)
                    .is_err()
            {
                continue;
            }
            let Some(event) = output.get_mut(*count) else {
                return false;
            };
            let beat = *beat.get_or_insert_with(|| {
                tempo.playback_beat_at_sample(frame as f64 + phase, self.rate)
            });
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

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_plugins::{ParameterInfo, PluginDescriptor, PluginId};
    use serde_json::json;

    #[test]
    fn hosted_automation_compiles_stable_ids_into_normalized_sample_offset_events() {
        let mut info = PluginInfo {
            descriptor: PluginDescriptor {
                sidechain: None,
                id: PluginId::Vst2(77),
                name: "Synthetic EQ".into(),
                vendor: None,
                category: None,
                version: 1,
                instrument: false,
            },
            sample_rate: 48_000.0,
            latency_frames: 0,
            supports_offline_info: false,
            parameter_timing: ParameterTiming::SampleOffset,
            instrument: false,
            parameters: vec![
                ParameterInfo {
                    id: 41,
                    name: "Cutoff".into(),
                    min: 100.0,
                    max: 500.0,
                    default: 200.0,
                },
                ParameterInfo {
                    id: 9,
                    name: "Resonance".into(),
                    min: -2.0,
                    max: 5.0,
                    default: 0.0,
                },
            ],
        };
        let owner = json!({"automation":[
            {"target":3,"deviceIndex":2,"paramIndex":-1,"pluginParamId":"vst2-p41","points":[
                {"beat":0.0,"value":0.25},{"beat":0.5,"value":0.75}
            ]},
            {"target":3,"deviceIndex":3,"paramIndex":-1,"pluginParamId":"9","points":[
                {"beat":0.0,"value":0.5}
            ]}
        ]});
        let tempo = TempoMap::constant(120.0).unwrap();
        info.parameters.reverse();
        let lane = AutomationLanes::bind(&owner, Some(2), &info, &tempo).unwrap();
        let mut events = [ParameterEvent::default(); MAX_EVENTS];
        let mut count = 0;
        assert!(lane.append(&tempo, 0.0, 0, 0, &mut events, &mut count));
        assert!(lane.append(&tempo, 0.0, 12_000, 32, &mut events, &mut count));
        assert_eq!(count, 2);
        assert_eq!(
            (events[0].id, events[0].frame_offset, events[0].value),
            (41, 0, 200.0)
        );
        assert_eq!(
            (events[1].id, events[1].frame_offset, events[1].value),
            (41, 32, 400.0)
        );
        let legacy = AutomationLanes::bind(&owner, Some(3), &info, &tempo).unwrap();
        assert!(legacy.append(&tempo, 0.0, 0, 0, &mut events, &mut count));
        assert_eq!(events[2].id, 9);
        info.parameters.retain(|parameter| parameter.id != 41);
        let orphan = AutomationLanes::bind(&owner, Some(2), &info, &tempo).unwrap();
        assert!(orphan.append(&tempo, 0.0, 0, 0, &mut events, &mut count));
        assert_eq!(count, 3);
    }
}
