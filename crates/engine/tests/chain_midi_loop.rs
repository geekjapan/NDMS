// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::json;

#[test]
fn chain_length_keeps_the_scheduled_release_across_an_arrangement_wrap() {
    const RATE: u32 = 48_000;
    const SEAM: usize = 48_000;

    let render = |inside_rack: bool, block: usize| {
        let mut document = ProjectDocument::new();
        let mut track = json!({
            "type": 1, "instrument": {"kind": 0},
            "midiClips": [{"startBeat": 0., "lengthBeats": 3., "notes": [
                {"pitch": 60, "start": 1.9, "length": 0.6, "velocity": 0.8}
            ]}]
        });
        if inside_rack {
            let mut rack = RackState::empty(RackKind::Instrument);
            rack.chains.push(Chain {
                instrument: Child {
                    kind: 0,
                    ..Child::default()
                },
                midi: vec![Child {
                    kind: 3,
                    ..Child::default()
                }],
                ..Chain::default()
            });
            let (staged, reference) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
            document = staged;
            track["instrument"] = json!({"kind": 3, "state": reference});
        } else {
            track["midiEffects"] = json!([{"kind": 3}]);
        }
        let document = document
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm":120., "loopOn":true, "loopStart":0., "loopEnd":2.},
                "tracks":[track],
            }))
            .unwrap();
        let mut renderer = Renderer::prepare(&document, RATE).unwrap();
        let mut pcm = vec![[0.; 2]; SEAM + 36_000];
        for frames in pcm.chunks_mut(block) {
            renderer.process_offline(frames).unwrap();
        }
        let head = pcm[SEAM..SEAM + 512]
            .iter()
            .flatten()
            .map(|frame| frame.abs())
            .fold(0., f32::max);
        assert!(head > 0.01, "Length must outlast the seam, got {head}");
        let tail = pcm[SEAM + 35_000..]
            .iter()
            .flatten()
            .map(|frame| frame.abs())
            .fold(0., f32::max);
        assert!(tail < 1e-5, "Length release must not hang, got {tail}");
        pcm
    };

    let track = render(false, 512);
    for block in [512, 127] {
        let rack = render(true, block);
        let difference = track
            .iter()
            .flatten()
            .zip(rack.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0., f32::max);
        assert!(difference < 1e-5, "maximum PCM error {difference}");
    }
}
