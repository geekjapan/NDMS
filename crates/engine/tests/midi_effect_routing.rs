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
