// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
/// Strata publishes its bar here, in quarter beats (Strata.cpp 334).
const STRATA_BAR: usize = 32;

/// A project with Strata as an insert, in an Audio Rack, in an Instrument Rack and in a
/// Drum Rack pad of an Instrument Rack chain.
fn project(transport: Value) -> ProjectDocument {
    let strata = || Child {
        kind: 15,
        ..Child::default()
    };
    let rack = |kind, instrument| {
        let mut rack = RackState::empty(kind);
        rack.chains.push(Chain {
            instrument,
            effects: vec![strata()],
            ..Chain::default()
        });
        rack
    };
    let synth = || Child {
        kind: 6,
        ..Child::default()
    };
    let (doc, audio) = ProjectDocument::new()
        .with_plugin_state(&rack(RackKind::Audio, Child::default()).encode().unwrap())
        .unwrap();
    let (doc, instrument) = doc
        .with_plugin_state(&rack(RackKind::Instrument, synth()).encode().unwrap())
        .unwrap();
    doc.with_manifest(json!({
        "formatVersion": 39, "transport": transport,
        "session": {"launchQuant": 0, "scenes": [{"index": 0, "sigNum": 7, "sigDen": 8}]},
        "tracks": [
            {"type": 0, "devices": [
                {"builtinKind": 15}, {"builtinKind": 5, "state": audio}
            ]},
            {"type": 1, "instrument": {"kind": 3, "state": instrument},
             "midiClips": [{"startBeat": 0, "lengthBeats": 64, "notes": [
                {"pitch": 60, "start": 0, "length": 60, "velocity": 0.75}
             ]}],
             "sessionSlots": [{"scene": 0, "lengthBeats": 4, "notes": []}]}
        ]
    }))
    .unwrap()
}

/// The bar each Strata counts after `beats` at 120 BPM.
fn bars(transport: Value, beats: usize, scene: bool) -> Vec<f32> {
    let mut renderer = Renderer::prepare(&project(transport), RATE).unwrap();
    let mut observers: Vec<_> = renderer
        .observe_effects()
        .into_iter()
        .filter_map(|effect| effect.observer)
        .collect();
    for rack in renderer.observe_racks() {
        observers.extend(rack.readback.effect(0, 0).cloned());
    }
    assert_eq!(observers.len(), 3);
    if scene {
        renderer.queue_scene_with_arrangement(0, false).unwrap();
    }
    let mut block = [[0.0; 2]; 512];
    for _ in 0..(beats * 24_000).div_ceil(block.len()) + 1 {
        renderer.process(&mut block);
    }
    observers
        .iter()
        .map(|observer| {
            let mut scope = [0.0; 35];
            assert_eq!(observer.read_scope(&mut scope), scope.len());
            scope[STRATA_BAR]
        })
        .collect()
}

/// Strata.cpp 57 and 114: the bar of the looper is the numerator in quarter beats, for any
/// denominator, while other synced devices count 4n/d.
#[test]
fn strata_counts_its_bar_by_the_numerator_everywhere() {
    for (numerator, denominator) in [(4, 4), (6, 8), (7, 8), (3, 2)] {
        let base = json!({
            "bpm": 120, "timeSigNumerator": numerator, "timeSigDenominator": denominator
        });
        let expected = vec![numerator as f32; 3];
        assert_eq!(bars(base, 0, false), expected, "{numerator}/{denominator}");
    }
    // Transport.cpp 82: a marker leads the base from its bar.
    let marked = json!({"bpm": 120, "meterMarkers": [
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 1, "numerator": 6, "denominator": 8}
    ]});
    assert_eq!(bars(marked.clone(), 0, false), [4.0; 3]);
    assert_eq!(bars(marked.clone(), 5, false), [6.0; 3]);
    // EngineSessionScenes.cpp 379: a scene sets the base, which markers still lead.
    assert_eq!(bars(json!({"bpm": 120}), 1, true), [7.0; 3]);
    assert_eq!(bars(marked, 5, true), [6.0; 3]);
}
