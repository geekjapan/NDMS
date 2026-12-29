// SPDX-License-Identifier: AGPL-3.0-only
//! A cable drives a plug-in instrument as it drives a built-in one: EngineCvTopology.cpp:72 and
//! RenderRoutingPlan.cpp:187-192 choose the control, EngineModulationApply.cpp:23-45 the value.

use ndms_plugins::{ParameterEvent, ParameterInfo, ParameterTiming, PluginDescriptor};
use ndms_racks::{Chain, Child, HostedInstrumentAddress, RackKind, RackState};
use serde_json::json;

use super::{diagnostics::TraceSink, rack::Target, *};
use crate::StreamingPolicy;

const RATE: u32 = 48_000;
const PLUGIN: PluginId = PluginId::Vst3([7; 16]);

fn info(timing: ParameterTiming) -> PluginInfo {
    let parameter = |id, min, max, default| ParameterInfo {
        id,
        name: format!("Control {id}"),
        min,
        max,
        default,
    };
    PluginInfo {
        descriptor: PluginDescriptor {
            id: PLUGIN,
            name: "Synthetic".into(),
            instrument: true,
            vendor: None,
            category: None,
            version: 1,
            sidechain: None,
        },
        instrument: true,
        sample_rate: f64::from(RATE),
        latency_frames: 0,
        parameter_timing: timing,
        supports_offline_info: false,
        // Native IDs differ from the saved position, and native ranges from 0 to 1.
        parameters: vec![
            parameter(901, 0.0, 1.0, 0.5),
            parameter(17, -10.0, 30.0, 0.0),
        ],
    }
}

fn sink(timing: ParameterTiming) -> TraceSink {
    let mut sink = TraceSink::default();
    sink.plugin_info = Some(info(timing));
    sink
}

/// Track 0 plays the plug-in, alone or as the only chain of a rack.
fn song(rack: bool, links: serde_json::Value, automation: serde_json::Value) -> ProjectDocument {
    let mut project = ProjectDocument::new();
    let instrument = if rack {
        let mut state = RackState::empty(RackKind::Instrument);
        state.chains = vec![Chain {
            instrument: Child {
                plugin_id: PLUGIN.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }];
        let (next, reference) = project.with_plugin_state(&state.encode().unwrap()).unwrap();
        project = next;
        json!({"kind":3, "state":reference})
    } else {
        json!({"kind":-1, "pluginId":PLUGIN.to_string()})
    };
    project
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[
                {"type":1, "instrument":instrument, "automation":automation,
                 "modulators":[{"id":1,"kind":4,"depth":1.0},{"id":2,"kind":0,"rate":7.0,"depth":1.0}],
                 "cvLinks":links},
                {"type":1, "instrument":{"kind":6}, "modulators":[{"id":2,"kind":0,"rate":7.0,"depth":1.0}],
                 "cvLinks":[{"source":2,"targetKind":1,"device":-1,"param":16,"base":0.5,"depth":0.5}]}
            ]
        }))
        .unwrap()
}

fn cable(rack: bool, source: i32, param: usize, base: f64, depth: f64) -> serde_json::Value {
    let mut link = json!({
        "source":source, "targetKind":1, "device":-1, "param":param, "base":base, "depth":depth
    });
    if rack {
        link["targetChain"] = json!(0);
        link["targetSlot"] = json!(-1);
    }
    link
}

fn prepare(doc: &ProjectDocument, rack: bool, host: Host, identity: &Arc<()>) -> Renderer {
    let insert = PreparedHostedInsert {
        binding: Binding {
            insert: EffectId {
                node: NodeId::Track(0),
                slot: None,
            },
            plugin: PLUGIN,
            rate: f64::from(RATE),
            latency: BLOCK_FRAMES,
        },
        rack: rack.then_some(Target::Instrument(HostedInstrumentAddress {
            drum: None,
            chain: 0,
        })),
        host,
        identity: Some(identity.clone()),
    };
    let hosts = HostedInserts::bind(doc, f64::from(RATE), vec![insert]).unwrap();
    Renderer::prepare_hosted(
        doc,
        RATE,
        hosts,
        &Default::default(),
        StreamingPolicy::Memory,
        [],
    )
    .unwrap()
}

fn play(renderer: &mut Renderer, frames: usize, block: usize) {
    for _ in 0..frames / block {
        renderer.process(&mut vec![[0.0; 2]; block]);
    }
}

fn events(sink: &TraceSink) -> Vec<Vec<(u32, u32, f32)>> {
    let blocks = sink.parameters.lock().unwrap();
    let row = |event: &ParameterEvent| (event.id, event.frame_offset, event.value);
    blocks
        .iter()
        .map(|block| block.iter().map(row).collect())
        .collect()
}

#[test]
fn a_cable_sends_a_plugin_instrument_the_native_value_at_each_control_tick() {
    for rack in [false, true] {
        for timing in [ParameterTiming::BlockStart, ParameterTiming::SampleOffset] {
            // The Macro modulator is 1, so Add with depth 0.25 lands at 0.5 + 0.25.
            let links = json!([cable(rack, 1, 1, 0.5, 0.25), cable(rack, 2, 0, 0.5, 0.5)]);
            let trace = sink(timing);
            let mut renderer = prepare(
                &song(rack, links, json!([])),
                rack,
                Host::Trace(trace.clone()),
                &Arc::new(()),
            );
            // The same oscillator and range on a built-in control of the other track.
            let reference = renderer
                .cv_parameter_observers()
                .find(|observer| observer.track == 1)
                .unwrap()
                .clone();
            let mut expected = Vec::new();
            for _ in 0..200 {
                play(&mut renderer, 64, 64);
                expected.push(reference.get().unwrap());
            }
            let sent = events(&trace);
            assert_eq!(sent.len(), 200);
            assert_eq!(
                sent.iter()
                    .flatten()
                    .filter(|event| event.0 == 17)
                    .collect::<Vec<_>>(),
                [&(17, 0, 20.0)],
                "a steady value is sent once"
            );
            let mut heard = f32::NAN;
            for (tile, expected) in sent.iter().zip(&expected) {
                for event in tile.iter().filter(|event| event.0 == 901) {
                    assert_eq!(event.1, 0);
                    heard = event.2;
                }
                assert!((heard - expected).abs() < 1e-6, "{heard} {expected}");
            }
            assert!(expected.iter().any(|&v| v > 0.9) && expected.iter().any(|&v| v < 0.1));

            // The callback size does not move a value.
            let trace = sink(timing);
            let links = json!([cable(rack, 1, 1, 0.5, 0.25), cable(rack, 2, 0, 0.5, 0.5)]);
            let song = song(rack, links, json!([]));
            let mut renderer = prepare(&song, rack, Host::Trace(trace.clone()), &Arc::new(()));
            play(&mut renderer, 12_800, 100);
            assert_eq!(events(&trace), sent, "rack {rack}");
        }
    }
}

#[test]
fn a_cable_replaces_the_lane_of_its_own_control_only() {
    // EngineModulation renders a cable after the arrangement's lanes, so the cable is heard.
    for rack in [false, true] {
        let lane = |id: &str, value: f64| {
            let mut lane = json!({"target":3, "deviceIndex":-1, "paramIndex":-1,
                "pluginParamId":id, "points":[{"beat":0.0,"value":value}]});
            if rack {
                lane["chain"] = json!(0);
                lane["slot"] = json!(-1);
            }
            lane
        };
        let trace = sink(ParameterTiming::SampleOffset);
        let mut renderer = prepare(
            &song(
                rack,
                json!([cable(rack, 1, 1, 0.5, 0.25)]),
                json!([lane("17", 0.125), lane("901", 0.25)]),
            ),
            rack,
            Host::Trace(trace.clone()),
            &Arc::new(()),
        );
        play(&mut renderer, 192, 64);
        let sent = events(&trace);
        let values = |id| {
            let mut values: Vec<_> = sent
                .iter()
                .flatten()
                .filter(|event| event.0 == id)
                .map(|event| event.2)
                .collect();
            values.dedup();
            values
        };
        assert_eq!((values(17), values(901)), (vec![20.0], vec![0.25]));
    }
}

#[test]
fn removing_a_cable_returns_the_running_plugin_to_the_value_it_had() {
    // EngineModulation.cpp:608-617 restores the base when a link goes away.
    for rack in [false, true] {
        let identity = Arc::new(());
        let trace = sink(ParameterTiming::SampleOffset);
        let both = json!([cable(rack, 1, 1, 0.25, 0.5), cable(rack, 1, 0, 0.75, -0.5)]);
        let mut old = prepare(
            &song(rack, both, json!([])),
            rack,
            Host::Trace(trace.clone()),
            &identity,
        );
        play(&mut old, 100, 100);
        assert_eq!(events(&trace), [[(17, 0, 20.0), (901, 0, 0.25)]]);

        let one = json!([cable(rack, 1, 0, 0.75, -0.5)]);
        let pending = || Host::Pending(Arc::new(info(ParameterTiming::SampleOffset)));
        let mut next = prepare(&song(rack, one, json!([])), rack, pending(), &identity);
        assert!(next.continue_hosted_attach_from(&mut old, true));
        play(&mut next, 64, 64);
        play(&mut next, 64, 64);
        let sent = events(&trace);
        assert_eq!(sent.len(), 3);
        let mut after: Vec<_> = sent[1..].iter().flatten().map(|e| (e.0, e.2)).collect();
        after.sort_by_key(|event| event.0);
        assert_eq!(after, [(17, 0.0), (901, 0.25)]);

        let mut last = prepare(
            &song(rack, json!([]), json!([])),
            rack,
            pending(),
            &identity,
        );
        assert!(last.continue_hosted_attach_from(&mut next, true));
        play(&mut last, 64, 64);
        play(&mut last, 64, 64);
        let sent = events(&trace);
        let after: Vec<_> = sent[3..].iter().flatten().map(|e| (e.0, e.2)).collect();
        assert_eq!(after, [(901, 0.75)]);
    }
}

#[test]
fn a_position_the_plugin_lacks_leaves_the_song_playing_without_that_cable() {
    for rack in [false, true] {
        let trace = sink(ParameterTiming::SampleOffset);
        let links = json!([cable(rack, 1, 2, 0.5, 0.25), cable(rack, 1, 1, 0.5, 0.25)]);
        let mut renderer = prepare(
            &song(rack, links, json!([])),
            rack,
            Host::Trace(trace.clone()),
            &Arc::new(()),
        );
        play(&mut renderer, 64, 64);
        assert_eq!(events(&trace), [[(17, 0, 20.0)]]);
    }
}
