// SPDX-License-Identifier: AGPL-3.0-only
//! A cable drives a plug-in as it drives a built-in device: EngineCvTopology.cpp:70-86 and
//! RenderRoutingPlan.cpp:187-192 choose the control, EngineModulationApply.cpp:23-45 the value.

use ndms_plugins::{ParameterEvent, ParameterInfo, ParameterTiming, PluginDescriptor};
use ndms_racks::{Chain, Child, HostedEffectAddress, HostedInstrumentAddress, RackKind, RackState};
use serde_json::json;

use super::{diagnostics::TraceSink, rack::Target, *};
use crate::StreamingPolicy;

const RATE: u32 = 48_000;
const PLUGIN: PluginId = PluginId::Vst3([7; 16]);

/// Where the plug-in stands in the song.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Place {
    Instrument,
    ChainInstrument,
    Effect,
    MasterEffect,
    /// In a chain of an audio rack on the track.
    RackEffect,
    /// After the instrument in a chain of an instrument rack.
    InstrumentRackEffect,
}

use Place::*;

const PLACES: [Place; 6] = [
    Instrument,
    ChainInstrument,
    Effect,
    MasterEffect,
    RackEffect,
    InstrumentRackEffect,
];

impl Place {
    fn is_instrument(self) -> bool {
        matches!(self, Instrument | ChainInstrument)
    }

    fn insert(self) -> EffectId {
        EffectId {
            node: match self {
                MasterEffect => NodeId::Master,
                _ => NodeId::Track(0),
            },
            slot: matches!(self, Effect | MasterEffect | RackEffect).then_some(0),
        }
    }

    fn target(self) -> Option<Target> {
        let (drum, chain) = (None, 0);
        match self {
            ChainInstrument => Some(Target::Instrument(HostedInstrumentAddress { drum, chain })),
            RackEffect | InstrumentRackEffect => Some(Target::Effect(HostedEffectAddress {
                drum,
                chain,
                slot: 0,
            })),
            Instrument | Effect | MasterEffect => None,
        }
    }

    /// The device index, and the slot inside the chain of a rack.
    fn address(self) -> (i32, Option<i32>) {
        match self {
            Instrument => (-1, None),
            ChainInstrument => (-1, Some(-1)),
            Effect | MasterEffect => (0, None),
            RackEffect => (0, Some(0)),
            InstrumentRackEffect => (-1, Some(0)),
        }
    }
}

fn info(timing: ParameterTiming, place: Place) -> PluginInfo {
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
            instrument: place.is_instrument(),
            vendor: None,
            category: None,
            version: 1,
            sidechain: None,
        },
        instrument: place.is_instrument(),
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

fn sink(timing: ParameterTiming, place: Place) -> TraceSink {
    let mut sink = TraceSink::default();
    sink.plugin_info = Some(info(timing, place));
    sink
}

/// Track 0 owns the modulators and, unless the plug-in is on the Master, the plug-in.
fn song(place: Place, links: serde_json::Value, automation: serde_json::Value) -> ProjectDocument {
    let mut project = ProjectDocument::new();
    let plugin = || Child {
        plugin_id: PLUGIN.to_string(),
        ..Default::default()
    };
    let effect = || Child {
        kind: -1,
        ..plugin()
    };
    let chain = match place {
        ChainInstrument => Some(Chain {
            instrument: plugin(),
            ..Default::default()
        }),
        RackEffect => Some(Chain {
            effects: vec![effect()],
            ..Default::default()
        }),
        InstrumentRackEffect => Some(Chain {
            instrument: Child {
                kind: 6,
                ..Default::default()
            },
            effects: vec![effect()],
            ..Default::default()
        }),
        Instrument | Effect | MasterEffect => None,
    };
    let state = chain.map(|chain| {
        let mut state = RackState::empty(match place {
            RackEffect => RackKind::Audio,
            _ => RackKind::Instrument,
        });
        state.chains = vec![chain];
        let (next, reference) = project.with_plugin_state(&state.encode().unwrap()).unwrap();
        project = next;
        reference
    });
    let instrument = match place {
        Instrument => json!({"kind":-1, "pluginId":PLUGIN.to_string()}),
        ChainInstrument | InstrumentRackEffect => json!({"kind":3, "state":state}),
        _ => json!({"kind":6}),
    };
    let devices = match place {
        Effect | MasterEffect => json!([{"builtinKind":-1, "pluginId":PLUGIN.to_string()}]),
        RackEffect => json!([{"builtinKind":5, "state":state}]),
        _ => json!([]),
    };
    let mut manifest = json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[
            {"type":1, "instrument":instrument,
             "modulators":[{"id":1,"kind":4,"depth":1.0},{"id":2,"kind":0,"rate":7.0,"depth":1.0}],
             "cvLinks":links},
            {"type":1, "instrument":{"kind":6}, "modulators":[{"id":2,"kind":0,"rate":7.0,"depth":1.0}],
             "cvLinks":[{"source":2,"targetKind":1,"device":-1,"param":16,"base":0.5,"depth":0.5}]}
        ],
        "master":{}
    });
    let owner = match place {
        MasterEffect => &mut manifest["master"],
        _ => &mut manifest["tracks"][0],
    };
    owner["devices"] = devices;
    owner["automation"] = automation;
    project.with_manifest(manifest).unwrap()
}

fn cable(place: Place, source: i32, param: usize, base: f64, depth: f64) -> serde_json::Value {
    let (device, slot) = place.address();
    let mut link = json!({
        "source":source, "targetKind":i32::from(place.is_instrument()), "device":device,
        "param":param, "base":base, "depth":depth
    });
    if place == MasterEffect {
        link["targetTrack"] = json!(-2);
    }
    if let Some(slot) = slot {
        link["targetChain"] = json!(0);
        link["targetSlot"] = json!(slot);
    }
    link
}

fn prepare(doc: &ProjectDocument, place: Place, host: Host, identity: &Arc<()>) -> Renderer {
    let insert = PreparedHostedInsert {
        binding: Binding {
            insert: place.insert(),
            plugin: PLUGIN,
            rate: f64::from(RATE),
            latency: BLOCK_FRAMES,
        },
        rack: place.target(),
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
fn a_cable_sends_a_plugin_the_native_value_at_each_control_tick() {
    for place in PLACES {
        for timing in [ParameterTiming::BlockStart, ParameterTiming::SampleOffset] {
            // The Macro modulator is 1, so Add with depth 0.25 lands at 0.5 + 0.25.
            let links = json!([cable(place, 1, 1, 0.5, 0.25), cable(place, 2, 0, 0.5, 0.5)]);
            let trace = sink(timing, place);
            let mut renderer = prepare(
                &song(place, links, json!([])),
                place,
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
            let trace = sink(timing, place);
            let links = json!([cable(place, 1, 1, 0.5, 0.25), cable(place, 2, 0, 0.5, 0.5)]);
            let song = song(place, links, json!([]));
            let mut renderer = prepare(&song, place, Host::Trace(trace.clone()), &Arc::new(()));
            play(&mut renderer, 12_800, 100);
            assert_eq!(events(&trace), sent, "{place:?}");
        }
    }
}

#[test]
fn a_cable_replaces_the_lane_of_its_own_control_only() {
    // EngineModulation renders a cable after the arrangement's lanes, so the cable is heard.
    for place in PLACES {
        let lane = |id: &str, value: f64| {
            let (device, slot) = place.address();
            let mut lane = json!({"target":3, "deviceIndex":device, "paramIndex":-1,
                "pluginParamId":id, "points":[{"beat":0.0,"value":value}]});
            if let Some(slot) = slot {
                lane["chain"] = json!(0);
                lane["slot"] = json!(slot);
            }
            lane
        };
        let trace = sink(ParameterTiming::SampleOffset, place);
        let mut renderer = prepare(
            &song(
                place,
                json!([cable(place, 1, 1, 0.5, 0.25)]),
                json!([lane("17", 0.125), lane("901", 0.25)]),
            ),
            place,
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
    for place in PLACES {
        let identity = Arc::new(());
        let trace = sink(ParameterTiming::SampleOffset, place);
        let both = json!([
            cable(place, 1, 1, 0.25, 0.5),
            cable(place, 1, 0, 0.75, -0.5)
        ]);
        let mut old = prepare(
            &song(place, both, json!([])),
            place,
            Host::Trace(trace.clone()),
            &identity,
        );
        play(&mut old, 100, 100);
        assert_eq!(events(&trace), [[(17, 0, 20.0), (901, 0, 0.25)]]);

        let one = json!([cable(place, 1, 0, 0.75, -0.5)]);
        let pending = || Host::Pending(Arc::new(info(ParameterTiming::SampleOffset, place)));
        let mut next = prepare(&song(place, one, json!([])), place, pending(), &identity);
        assert!(next.continue_hosted_attach_from(&mut old, true));
        play(&mut next, 64, 64);
        play(&mut next, 64, 64);
        let sent = events(&trace);
        assert_eq!(sent.len(), 3);
        let mut after: Vec<_> = sent[1..].iter().flatten().map(|e| (e.0, e.2)).collect();
        after.sort_by_key(|event| event.0);
        assert_eq!(after, [(17, 0.0), (901, 0.25)]);

        let mut last = prepare(
            &song(place, json!([]), json!([])),
            place,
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
    for place in PLACES {
        let trace = sink(ParameterTiming::SampleOffset, place);
        let links = json!([cable(place, 1, 2, 0.5, 0.25), cable(place, 1, 1, 0.5, 0.25)]);
        let mut renderer = prepare(
            &song(place, links, json!([])),
            place,
            Host::Trace(trace.clone()),
            &Arc::new(()),
        );
        play(&mut renderer, 64, 64);
        assert_eq!(events(&trace), [[(17, 0, 20.0)]]);
    }
}

#[test]
fn a_cable_from_a_plugin_effect_stays_silent_and_the_song_plays() {
    for place in [Effect, RackEffect] {
        let (device, slot) = place.address();
        let mut link = json!({"sourceKind":1, "sourceDevice":device, "sourceParam":0,
            "targetKind":0, "device":1, "param":0, "base":0.25, "depth":0.5});
        if let Some(slot) = slot {
            link["sourceChain"] = json!(0);
            link["sourceSlot"] = json!(slot);
        }
        let project = song(place, json!([link]), json!([]));
        let mut manifest = project.manifest().clone();
        manifest["tracks"][0]["devices"]
            .as_array_mut()
            .unwrap()
            .push(json!({"builtinKind":4}));
        let trace = sink(ParameterTiming::SampleOffset, place);
        let mut renderer = prepare(
            &project.with_manifest(manifest).unwrap(),
            place,
            Host::Trace(trace.clone()),
            &Arc::new(()),
        );
        assert!(
            renderer
                .cv_parameter_observers()
                .all(|target| target.track == 1)
        );
        play(&mut renderer, 64, 64);
        assert_eq!(events(&trace), [[]; 1], "{place:?}");
    }
}
