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

/// A curve and the frames of its breakpoints on the tempo it plays at.
pub(crate) struct TimedCurve {
    frames: Vec<f64>,
    curve: Automation,
}

impl TimedCurve {
    pub(crate) fn new(curve: Automation, tempo: &TempoMap, rate: f64) -> Self {
        let frames = curve
            .points()
            .iter()
            .map(|point| tempo.sample_at(point.beat, rate) - 1e-7)
            .collect();
        Self { frames, curve }
    }
}

struct Lane {
    id: u32,
    timed: TimedCurve,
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
            |beat| tempo.sample_at(beat, info.sample_rate),
        )?;
        let mut lanes = Vec::with_capacity(curves.len());
        for curve in curves {
            let parameter = parameter(curve.id)?;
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
                timed: TimedCurve::new(Automation::new(points).ok()?, tempo, info.sample_rate),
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

    pub(super) fn swap_curve(&mut self, id: u32, next: &mut TimedCurve) -> bool {
        let Some(lane) = self.lanes.iter_mut().find(|lane| lane.id == id) else {
            return false;
        };
        std::mem::swap(&mut lane.timed, next);
        true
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
                        lane.timed
                            .frames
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
                    .timed
                    .frames
                    .binary_search_by_key(&frame, |&point| (point - phase).ceil() as u64)
                    .is_err()
            {
                continue;
            }
            let Some(event) = output.get_mut(*count) else {
                return false;
            };
            let beat =
                *beat.get_or_insert_with(|| tempo.beat_at_sample(frame as f64 + phase, self.rate));
            *event = ParameterEvent {
                id: lane.id,
                frame_offset: offset as u32,
                value: (lane.min + lane.span * f64::from(lane.timed.curve.value_at(beat))) as f32,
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

    #[test]
    fn lane_previews_reach_plugins_and_a_parked_transport_holds_them() {
        use super::super::{
            Binding, EffectId, Host, HostedInserts, NodeId, diagnostics::TraceSink,
        };
        use crate::{LiveMidiEvent, LiveMidiKind, MidiPreview, MidiWireEvent, Renderer};
        use ndms_project::ProjectDocument;

        const RATE: u32 = 48_000;
        let plugin = PluginId::Vst2(77);
        for (node, slot) in [
            (NodeId::Track(0), None),
            (NodeId::Track(0), Some(1)),
            (NodeId::Master, Some(0)),
        ] {
            let insert = EffectId { node, slot };
            let hosted = json!({"builtinKind":-1,"kind":-1,"pluginId":plugin.to_string()});
            let document = |points: Value| {
                let lane = json!([{"target":3,"deviceIndex":slot.map_or(-1, |slot| slot as i64),
                    "paramIndex":-1,"pluginParamId":"vst2-p41","points":points}]);
                let mut manifest = json!({"formatVersion":39,"transport":{"bpm":120},
                    "master":{}, "tracks":[{"type":1,"instrument":{"kind":0}}]});
                match (node, slot) {
                    (NodeId::Master, _) => {
                        manifest["master"] = json!({"devices":[hosted],"automation":lane});
                    }
                    (_, None) => {
                        manifest["tracks"][0]["instrument"] = hosted.clone();
                        manifest["tracks"][0]["automation"] = lane;
                    }
                    _ => {
                        manifest["tracks"][0]["devices"] = json!([{"builtinKind":4}, hosted]);
                        manifest["tracks"][0]["automation"] = lane;
                    }
                }
                ProjectDocument::new().with_manifest(manifest).unwrap()
            };
            let prepare = |document: &ProjectDocument| {
                let mut sink = TraceSink::default();
                sink.plugin_info = Some(PluginInfo {
                    descriptor: PluginDescriptor {
                        sidechain: None,
                        id: plugin,
                        name: "Synthetic".into(),
                        vendor: None,
                        category: None,
                        version: 1,
                        instrument: slot.is_none(),
                    },
                    sample_rate: f64::from(RATE),
                    latency_frames: 0,
                    supports_offline_info: false,
                    parameter_timing: ParameterTiming::SampleOffset,
                    instrument: slot.is_none(),
                    parameters: vec![ParameterInfo {
                        id: 41,
                        name: "Level".into(),
                        min: 0.0,
                        max: 1.0,
                        default: 0.0,
                    }],
                });
                let mut hosts = HostedInserts::default();
                let clock = hosts.clock(document, f64::from(RATE)).unwrap();
                hosts
                    .insert(
                        document,
                        f64::from(RATE),
                        &clock,
                        Binding {
                            insert,
                            plugin,
                            rate: f64::from(RATE),
                            latency: BLOCK_FRAMES,
                        },
                        Host::Trace(sink.clone()),
                        false,
                    )
                    .unwrap();
                let renderer = Renderer::prepare_hosted(
                    document,
                    RATE,
                    hosts,
                    &Default::default(),
                    crate::StreamingPolicy::Memory,
                    [],
                )
                .unwrap();
                (renderer, sink)
            };
            let taken = |sink: &TraceSink| {
                std::mem::take(&mut *sink.parameters.lock().unwrap())
                    .into_iter()
                    .map(|tile| {
                        tile.iter()
                            .map(|event| (event.id, event.frame_offset, event.value))
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            };

            let (mut renderer, sink) = prepare(&document(json!([{"beat":0,"value":0.25}])));
            // The edited step falls ten frames into the second tile.
            let step = (64. + 10.) / 24_000.;
            let edited = document(json!([
                {"beat":0,"value":0.5},{"beat":step,"value":0.5,"curve":0},
                {"beat":step + 1e-5,"value":0.75}
            ]));
            let mut preview =
                MidiPreview::prepare_device_automation(&edited, f64::from(RATE), None, node, 0, 41)
                    .unwrap();
            assert!(renderer.swap_midi_preview(&mut preview));
            renderer.process(&mut [[0.; 2]; 2 * BLOCK_FRAMES]);
            let heard = taken(&sink);
            assert_eq!(heard[0], [(41, 0, 0.5)], "{insert:?}");
            assert_eq!(heard[1][0], (41, 0, 0.5), "{insert:?}");
            assert_eq!(heard[1].last().unwrap().2, 0.75, "{insert:?}");
            assert!((10..=11).contains(&heard[1].last().unwrap().1), "{heard:?}");
            assert!(renderer.swap_midi_preview(&mut preview));
            renderer.process(&mut [[0.; 2]; BLOCK_FRAMES]);
            assert_eq!(taken(&sink), [[(41, 0, 0.25)]], "{insert:?}");

            // A stopped transport keeps one value while a live key plays on.
            let ramp = document(json!([{"beat":0,"value":0},{"beat":1,"value":1}]));
            let (mut renderer, sink) = prepare(&ramp);
            renderer.seek(12_000);
            renderer
                .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: LiveMidiKind::NoteOn {
                        note_id: 1,
                        pitch: 60,
                        velocity: 1.,
                    },
                })])
                .unwrap();
            for _ in 0..8 {
                renderer.process_live_preview(&mut [[0.; 2]; BLOCK_FRAMES], None);
            }
            let heard = taken(&sink);
            assert!(!heard.is_empty(), "{insert:?} never ran");
            assert!(
                heard.iter().all(|tile| *tile == [(41, 0, 0.5)]),
                "{insert:?} {heard:?}"
            );
        }
    }
}
