// SPDX-License-Identifier: AGPL-3.0-only
// Nested device lanes follow Nota EngineAutomation.cpp (resolveNested and
// addNestedAutomationLane) at ea4778c2.

use super::*;

const UTILITY: i32 = 4;
const GAIN: usize = 0;
const SWAP: usize = 8;

/// One synth followed by two Utility effects, either in the track's own rack
/// (outer is None) or in a Drum Rack held by chain 0 of an Instrument Rack.
fn song(
    folder: &Path,
    (kind, nested): (RackKind, bool),
    saved_gain: Option<f32>,
    lanes: Value,
) -> ProjectDocument {
    let mut rack = RackState::empty(if nested { RackKind::Drum } else { kind });
    let utility = |gain: f32| Child {
        kind: UTILITY,
        params: vec![gain],
        ..Default::default()
    };
    rack.chains.push(Chain {
        trigger: if rack.kind == RackKind::Drum { 60 } else { -1 },
        instrument: Child {
            kind: 0,
            ..Default::default()
        },
        effects: vec![utility(0.), utility(saved_gain.unwrap_or(0.))],
        ..Default::default()
    });
    if nested {
        let mut root = RackState::empty(RackKind::Instrument);
        root.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(rack)),
                ..Default::default()
            },
            ..Default::default()
        });
        rack = root;
    }
    let code = if rack.kind == RackKind::Drum { 4 } else { 3 };
    let mut track = instrument(code, "rack.bin", json!([note(60, 110, 0, 24_000)]));
    track["midiClips"][0]["lengthBeats"] = json!(2);
    track["automation"] = lanes;
    project(
        folder,
        json!([track]),
        &[("rack.bin", &rack.encode().unwrap())],
    )
}

fn lane(host: i64, parameter: usize, points: Value) -> Value {
    json!([{"target":2,"deviceIndex":host,"chain":0,"slot":1,"paramIndex":parameter,"points":points}])
}

fn routes() -> [(RackKind, bool, i64); 3] {
    [
        (RackKind::Instrument, false, -1),
        (RackKind::Drum, false, -1),
        (RackKind::Instrument, true, -100_000),
    ]
}

#[test]
fn a_built_in_effect_lane_plays_at_its_own_scale_inside_every_instrument_rack() {
    for (kind, nested, host) in routes() {
        let folder = tempfile::tempdir().unwrap();
        let song = |saved, lanes| song(folder.path(), (kind, nested), saved, lanes);
        let plain = tap(&song(None, json!([])), 0, 9600, 128);
        let quiet = tap(&song(Some(-18.), json!([])), 0, 9600, 128);
        let level = |pcm: &[[f32; 2]]| pcm.iter().flatten().fold(0_f32, |a, x| a.max(x.abs()));
        assert!(level(&plain[4800..]) > 0.01);
        assert!(level(&quiet[4800..]) < level(&plain[4800..]) * 0.2);

        // A lane holds decibels, not a normalized 0 to 1 position.
        let held = song(None, lane(host, GAIN, json!([{"beat":0,"value":-18.0}])));
        let pcm = tap(&held, 0, 9600, 128);
        let error = pcm[4800..]
            .iter()
            .flatten()
            .zip(quiet[4800..].iter().flatten())
            .fold(0_f32, |a, (x, y)| a.max((x - y).abs()));
        assert!(error < 1e-6, "{kind:?} nested {nested}: {error}");
        assert_eq!(pcm, tap(&held, 0, 9600, 73));

        // Its step lands on the authored sample in live and exported audio.
        let step = 4801. / FPB;
        let polarity = song(
            None,
            lane(
                host,
                SWAP,
                json!([{"beat":0,"value":0},{"beat":step,"value":0},{"beat":step,"value":1}]),
            ),
        );
        let pcm = tap(&polarity, 0, 9600, 128);
        assert_eq!(pcm[..4801], plain[..4801]);
        assert_eq!(pcm[4801..], {
            let mut flipped = plain[4801..].to_vec();
            for frame in &mut flipped {
                frame[1] = -frame[1];
            }
            flipped
        });
        let mut exported = Renderer::prepare(&polarity, RATE).unwrap();
        let mut signal = vec![[0.; 2]; 9600];
        let mut main = signal.clone();
        for (main, signal) in main.chunks_mut(512).zip(signal.chunks_mut(512)) {
            exported.process_offline_track_tap(main, 0, signal).unwrap();
        }
        assert_eq!(signal, pcm);
    }
}

#[test]
fn suppressed_and_unavailable_rack_effect_lanes_leave_the_song_playable() {
    let folder = tempfile::tempdir().unwrap();
    let song = |lanes| song(folder.path(), (RackKind::Instrument, false), None, lanes);
    let plain = tap(&song(json!([])), 0, 4800, 128);
    let mut suppressed = lane(-1, GAIN, json!([{"beat":0,"value":-18.0}]));
    suppressed[0]["suppressRead"] = json!(true);
    let mut gone = lane(-1, GAIN, json!([{"beat":0,"value":-18.0}]));
    gone[0]["slot"] = json!(7);
    for lanes in [suppressed, gone] {
        assert_eq!(tap(&song(lanes), 0, 4800, 128), plain);
    }
    // A Utility has no such parameter, so the saved lane is skipped and leaves playback intact.
    let doc = song(lane(-1, 4000, json!([{"beat":0,"value":0.0}])));
    let renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.skipped_controls().len(), 1);
    assert!(
        renderer.skipped_controls()[0].contains("automation was skipped"),
        "{:?}",
        renderer.skipped_controls()
    );
    assert_eq!(tap(&doc, 0, 4800, 128), plain);
}

#[test]
fn removing_a_rack_effect_lane_restores_the_saved_value_without_a_restart() {
    let folder = tempfile::tempdir().unwrap();
    let make = |lanes: Value| {
        let doc = song(folder.path(), (RackKind::Instrument, false), None, lanes);
        let renderer = Renderer::prepare(&doc, RATE).unwrap();
        (doc, renderer)
    };
    let (auto_doc, mut automated) = make(lane(-1, GAIN, json!([{"beat":0,"value":-60.0}])));
    let (restored_doc, mut restored) = make(json!([]));
    let (_, mut reference) = make(json!([]));
    let mut first = [[0.; 2]; 4800];
    let (mut a, mut b) = (first, first);
    reference.process(&mut b);
    reference.process(&mut b);
    automated.process(&mut first);
    let map = ndms_engine::GraphMap::in_place(&auto_doc, &restored_doc);
    assert!(restored.continue_from(&mut automated, &map));
    restored.process(&mut a);
    let error = a[2400..]
        .iter()
        .flatten()
        .zip(b[2400..].iter().flatten())
        .fold(0_f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(b[2400..].iter().flatten().any(|x| x.abs() > 0.01));
    assert!(error < 1e-4, "error after lane removal: {error}");
}
