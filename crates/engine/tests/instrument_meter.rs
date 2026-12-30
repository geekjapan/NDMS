// SPDX-License-Identifier: AGPL-3.0-only
//! The signature of a launched scene reaches every instrument, wherever it sits
//! (EngineSessionScenes.cpp:379, RenderHelpers.h:305 and RackInstrument.h:51 at ea4778c2).

use ndms_engine::Renderer;
use ndms_instruments::{PENDULUM_SCOPE_VALUES, PendulumSnapshot};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const PENDULUM: i32 = 8;

fn chain(kind: i32, payload: Payload) -> Chain {
    Chain {
        instrument: Child {
            kind,
            payload,
            ..Child::default()
        },
        trigger: 60,
        ..Chain::default()
    }
}

/// How many sixteenths a Pendulum counts in a bar: on a track, in a rack, in a nested drum pad.
fn sixteenths(markers: Value) -> [usize; 3] {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(chain(PENDULUM, Child::default().payload));
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(chain(PENDULUM, Child::default().payload));
    rack.chains
        .push(chain(4, Payload::Bytes(drum.encode().unwrap())));
    let (doc, path) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let slots = json!([{"scene":0,"lengthBeats":16,"notes":[{"pitch":60,"length":16}]}]);
    let doc = doc
        .with_manifest(json!({
            "formatVersion":39,
            "sceneCount":1,
            "transport":{"bpm":120,"meterMarkers":markers},
            "session":{"launchQuant":0,"scenes":[{"index":0,"sigNum":7,"sigDen":8}]},
            "tracks":[
                {"type":1,"instrument":{"kind":PENDULUM},"sessionSlots":slots},
                {"type":1,"instrument":{"kind":3,"state":path},"sessionSlots":slots}
            ]
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let track = renderer.observe_instruments().unwrap().unwrap();
    let racks = renderer.observe_instrument_racks();
    assert_eq!(racks.len(), 2);
    renderer.queue_scene_with_arrangement(0, false).unwrap();
    renderer.process(&mut [[0.0; 2]; 4096]);
    let count = |read: &dyn Fn(&mut [f32]) -> usize| {
        let mut values = [0.0; PENDULUM_SCOPE_VALUES];
        let filled = read(&mut values);
        let bar = PendulumSnapshot::read(&values[..filled]).unwrap().bar;
        bar.unwrap().step_count
    };
    [
        count(&|values| track.scope(0, values)),
        count(&|values| racks[0].readback.instrument_scope(0, values)),
        count(&|values| racks[1].readback.instrument_scope(0, values)),
    ]
}

#[test]
fn scene_signature_reaches_instruments_unless_the_song_has_markers() {
    assert_eq!(sixteenths(json!([])), [14; 3]);
    let three = json!([{"bar":0,"numerator":3,"denominator":4}]);
    assert_eq!(sixteenths(three), [12; 3]);
}
