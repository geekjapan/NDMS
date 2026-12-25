// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, connect};
use serde_json::json;

const RATE: u32 = 48_000;
const FIRST: GraphStamp = GraphStamp {
    generation: 1,
    revision: 0,
};

fn clock(bpm: f64) -> Renderer {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(bpm);
    Renderer::prepare(&document.with_manifest(manifest).unwrap(), RATE).unwrap()
}

#[test]
fn changing_the_tempo_preserves_the_beat_at_graph_swap() {
    let (mut control, mut audio) = connect(clock(120.0), FIRST);
    control.seek_beat(2.0);
    control.play();
    audio.process(&mut [[0.0; 2]; 480]);
    control
        .publish_preserving_beat(
            GraphStamp {
                revision: 1,
                ..FIRST
            },
            clock(60.0),
        )
        .unwrap();
    audio.process(&mut [[0.0; 2]; 480]);
    let snapshot = control.snapshot();
    assert_eq!(snapshot.position, 97_440);
    assert!((snapshot.session_beat - 2.03).abs() < 1e-12);
    assert_eq!(snapshot.session_bpm, 60.0);
    assert!(snapshot.playing);
}

#[test]
fn a_queued_beat_seek_uses_the_replacement_graphs_tempo() {
    let (mut control, mut audio) = connect(clock(120.0), FIRST);
    control.seek_beat(3.0);
    control
        .publish_preserving_beat(
            GraphStamp {
                revision: 1,
                ..FIRST
            },
            clock(60.0),
        )
        .unwrap();
    control.play();
    audio.process(&mut [[0.0; 2]; 480]);
    let snapshot = control.snapshot();
    assert_eq!(snapshot.position, 144_480);
    assert!((snapshot.session_beat - 3.01).abs() < 1e-12);
}
