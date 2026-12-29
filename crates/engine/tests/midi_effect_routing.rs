// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::json;

#[test]
fn arpeggiator_cc_reaches_flat_and_nested_inserts_after_the_correct_midi_pass() {
    let dir = tempfile::tempdir().unwrap();
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            kind: 4,
            ..Child::default()
        }],
        ..Chain::default()
    });
    std::fs::create_dir(dir.path().join("plugin-states")).unwrap();
    std::fs::write(
        dir.path().join("plugin-states/rack.bin"),
        rack.encode().unwrap(),
    )
    .unwrap();
    let kind = MidiEffectKind::Arpeggiator;
    let mut params: Vec<_> = (0..kind.param_count())
        .map(|i| kind.param(i).unwrap().default)
        .collect();
    params[109] = 127.0;
    for (name, kind) in [
        ("midi", RackKind::Midi),
        ("instrument", RackKind::Instrument),
    ] {
        let mut state = RackState::empty(kind);
        state.thru = false;
        state.chains.push(Chain {
            instrument: if kind == RackKind::Instrument {
                Child {
                    kind: 0,
                    ..Child::default()
                }
            } else {
                Child::default()
            },
            midi: vec![Child {
                kind: 0,
                params: params.clone(),
                ..Child::default()
            }],
            ..Chain::default()
        });
        std::fs::write(
            dir.path().join(format!("plugin-states/{name}.bin")),
            state.encode().unwrap(),
        )
        .unwrap();
    }
    let manifest = json!({
        "formatVersion":39,
        "transport":{"bpm":120},
        "tracks":[{
            "type":1,
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":61,"start":0,"length":0.5,"velocity":1}
            ]}],
            "midiEffects":[{"kind":0,"params":params,"ccDestDevice":0,"ccDestParam":7,"ccDepth":0.25}],
            "devices":[{"builtinKind":4}]
        }]
    });
    std::fs::write(dir.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(dir.path()).unwrap();
    for (host, nested) in [
        (None, false),
        (None, true),
        (Some(-1000), true),
        (Some(-1), false),
    ] {
        let mut manifest = doc.manifest().clone();
        if nested {
            manifest["tracks"][0]["devices"][0] =
                json!({"builtinKind":5,"state":"plugin-states/rack.bin"});
            let arp = &mut manifest["tracks"][0]["midiEffects"][0];
            arp["ccDestChain"] = json!(0);
            arp["ccDestSlot"] = json!(0);
        }
        if let Some(host) = host {
            let track = &mut manifest["tracks"][0];
            track["midiEffects"] = if host == -1000 {
                json!([{"kind":6,"state":"plugin-states/midi.bin"}])
            } else {
                track["instrument"] = json!({"kind":3,"state":"plugin-states/instrument.bin"});
                json!([])
            };
            let child = nested.then_some(0);
            track["nestedCcRoutes"] = json!([{
                "host":host,"chain":0,"index":0,"destDevice":0,"destChain":child,"destSlot":child,
                "param":7,"depth":0.25
            }]);
        }
        let dry = doc.with_manifest(manifest.clone()).unwrap();
        if host.is_some() {
            manifest["tracks"][0]["nestedCcRoutes"][0]["depth"] = json!(0.75);
        } else {
            manifest["tracks"][0]["midiEffects"][0]["ccDepth"] = json!(0.75);
        }
        let wet = doc.with_manifest(manifest).unwrap();
        let dry = Renderer::prepare(&dry, 48_000)
            .unwrap()
            .render(256, 128)
            .unwrap()
            .frames;
        let mut renderer = Renderer::prepare(&wet, 48_000).unwrap();
        let mut processed = [[0.0; 2]; 256];
        for block in processed.chunks_mut(128) {
            renderer.process(block);
        }
        assert!(!renderer.faulted());
        assert!(dry.iter().any(|frame| frame[0].abs() > 1e-4));
        for (frame, (dry, wet)) in dry.iter().zip(processed).enumerate() {
            let left = if host == Some(-1) && frame < 128 {
                dry[0]
            } else {
                -dry[0]
            };
            assert_eq!(
                [left, dry[1]],
                wet,
                "CC source {host:?}, nested target {nested}"
            );
        }
    }
}

#[test]
fn midi_rack_step_cc_changes_only_the_addressed_audio_rack_chain() {
    let dir = tempfile::tempdir().unwrap();
    let states = dir.path().join("plugin-states");
    std::fs::create_dir(&states).unwrap();

    let mut audio_rack = RackState::empty(RackKind::Audio);
    audio_rack.chains = vec![
        Chain {
            effects: vec![Child {
                kind: 4,
                ..Child::default()
            }],
            ..Chain::default()
        };
        2
    ];
    // Unequal gains make the two possible inversion targets produce different mixes.
    audio_rack.chains[1].gain = 0.5;
    std::fs::write(states.join("audio.bin"), audio_rack.encode().unwrap()).unwrap();
    audio_rack.chains[0].effects[0].params = vec![0.0, 0.0, 100.0, 0.0, 120.0, 0.0, 0.0, 1.0];
    std::fs::write(states.join("inverted.bin"), audio_rack.encode().unwrap()).unwrap();

    let arp = MidiEffectKind::Arpeggiator;
    let params: Vec<_> = (0..arp.param_count())
        .map(|index| {
            let parameter = arp.param(index).unwrap();
            match parameter.name.as_ref() {
                "Rate" => 7.0,
                "Sync" => 1.0,
                "CC 1" => 0.0,
                "CC 2" => 127.0,
                _ => parameter.default,
            }
        })
        .collect();
    let mut midi_rack = RackState::empty(RackKind::Midi);
    midi_rack.thru = false;
    midi_rack.chains.push(Chain {
        midi: vec![Child {
            kind: 0,
            params,
            ..Child::default()
        }],
        ..Chain::default()
    });
    std::fs::write(states.join("midi.bin"), midi_rack.encode().unwrap()).unwrap();

    let mut manifest = json!({
        "formatVersion":39,
        "transport":{"bpm":120},
        "tracks":[{
            "type":1,
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":61,"start":0,"length":0.5,"velocity":1}
            ]}],
            "midiEffects":[{"kind":6,"state":"plugin-states/midi.bin"}],
            "devices":[{"builtinKind":5,"state":"plugin-states/audio.bin"}],
            "nestedCcRoutes":[{
                "host":-1000,"chain":0,"index":0,"destDevice":0,"destChain":0,"destSlot":0,
                "param":7,"depth":1.0
            }]
        }]
    });
    std::fs::write(dir.path().join("project.json"), manifest.to_string()).unwrap();
    let keyed = ProjectDocument::open(dir.path()).unwrap();
    manifest["tracks"][0]["nestedCcRoutes"] = json!([]);
    let unkeyed = keyed.with_manifest(manifest.clone()).unwrap();
    manifest["tracks"][0]["devices"][0]["state"] = json!("plugin-states/inverted.bin");
    let inverted = keyed.with_manifest(manifest).unwrap();
    let render = |document| {
        Renderer::prepare(document, 48_000)
            .unwrap()
            .render(4096, 128)
            .unwrap()
            .frames
    };

    let keyed = render(&keyed);
    let unkeyed = render(&unkeyed);
    assert!(unkeyed[..512].iter().any(|frame| frame[0].abs() > 1e-4));
    assert_eq!(keyed[..512], unkeyed[..512]);
    assert!(
        unkeyed[3200..3500]
            .iter()
            .any(|frame| frame[0].abs() > 1e-4)
    );
    let inverted = render(&inverted);
    assert_ne!(inverted[3200..3500], unkeyed[3200..3500]);
    assert_eq!(keyed[3200..3500], inverted[3200..3500]);
}

#[test]
fn automated_step_cc_changes_on_the_step_sample_for_track_and_rack_arps() {
    let arp = Child {
        kind: 0,
        params: vec![7., 1., 8., 1.],
        ..Child::default()
    };
    let mut rack = RackState::empty(RackKind::Midi);
    rack.thru = false;
    rack.chains.push(Chain {
        midi: vec![arp.clone()],
        ..Chain::default()
    });
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    for nested in [false, true] {
        let mut manifest = json!({"formatVersion":39, "transport":{"bpm":120}, "tracks":[{
            "type":1, "instrument":{"kind":0},
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":61,"start":0,"length":0.5,"velocity":1}
            ]}],
            "midiEffects":[{"kind":0,"params":arp.params,"ccDestDevice":0,"ccDestParam":7,"ccDepth":1.}],
            "devices":[{"builtinKind":4}],
            "automation":[{"target":4,"deviceIndex":0,"paramIndex":110,"points":[
                {"beat":0.,"value":0.},{"beat":0.08,"value":127.}
            ]}]
        }]});
        let track = &mut manifest["tracks"][0];
        if nested {
            track["midiEffects"] = json!([{"kind":6,"state":state}]);
            track["nestedCcRoutes"] = json!([{"host":-1000,"chain":0,"index":0,
                "destDevice":0,"param":7,"depth":1.}]);
            let lane = &mut track["automation"][0];
            lane["deviceIndex"] = json!(-1000);
            lane["slot"] = json!(-1000);
            lane["chain"] = json!(0);
        }
        let render = |manifest: &serde_json::Value, block| {
            Renderer::prepare(&doc.with_manifest(manifest.clone()).unwrap(), 48_000)
                .unwrap()
                .render(7200, block)
                .unwrap()
                .frames
        };
        let mut plain = manifest.clone();
        plain["tracks"][0]["automation"] = json!([]);
        let mut expected = render(&plain, 128);
        assert!(
            expected[2944..3000]
                .iter()
                .any(|frame| frame[0].abs() > 0.01)
        );
        for frame in &mut expected[3000..6000] {
            frame[0] = -frame[0];
        }
        for block in [128, 31, 379] {
            let actual = render(&manifest, block);
            assert_eq!(
                actual.iter().zip(&expected).position(|(a, b)| a != b),
                None,
                "rack={nested} block={block}"
            );
        }
    }
}
