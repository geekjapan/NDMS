// SPDX-License-Identifier: AGPL-3.0-only

use super::{FIRST, RATE, memory_operations, revision, silent};
use ndms_engine::Renderer;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_realtime::{AudioEndpoint, GraphStamp, connect};
use serde_json::{Value, json};
use std::sync::Arc;

const TRACK_RAMP: usize = 480;
const FIRST_CALLBACK: usize = 319;
const LEAD_IN: usize = 256;

fn project(mut tracks: Value, master_pan: f32) -> ProjectDocument {
    tracks[0]["type"] = json!(0);
    let mut pcm = silent().render(4096, 128).unwrap();
    pcm.frames.fill([0.0, 0.5]);
    let source = PreparedAudio::stage(Arc::new(pcm), 2).unwrap();
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "mixer": {"panLaw": "balance"},
            "tracks": tracks,
            "master": {"pan": master_pan}
        }))
        .unwrap();
    project.with_prepared_audio_clip(0, source, 0.0).unwrap().0
}

fn law(document: &ProjectDocument, name: &str) -> ProjectDocument {
    let mut manifest = document.manifest().clone();
    manifest["mixer"]["panLaw"] = json!(name);
    document.with_manifest(manifest).unwrap()
}

fn prepare(document: &ProjectDocument) -> Renderer {
    Renderer::prepare(document, RATE).unwrap()
}

fn process(endpoint: &mut AudioEndpoint, pcm: &mut [[f32; 2]]) {
    assert_eq!(
        memory_operations(|| endpoint.process_interleaved(pcm.as_flattened_mut(), 2)),
        (0, 0)
    );
}

fn check(label: &str, pcm: &[[f32; 2]], expected: impl Fn(usize) -> [f32; 2]) {
    for (index, actual) in pcm.iter().enumerate() {
        let want = expected(index);
        assert!(
            actual.iter().zip(want).all(|(a, b)| (a - b).abs() <= 1e-6),
            "{label} frame {index}: {actual:?} != {want:?}"
        );
    }
}

#[test]
fn live_pan_law_follows_track_return_group_and_master_timing() {
    let root_half = std::f32::consts::FRAC_1_SQRT_2;
    for (strip, tracks, master_pan, balance, stereo, ramp_frames) in [
        (
            "track",
            json!([{"pan": -1}]),
            0.0,
            [0.0, 0.0],
            [0.25, 0.0],
            TRACK_RAMP,
        ),
        (
            "return",
            json!([{"mainOutput": -1, "sends": [1.0]}, {"type": 2, "returnIndex": 0, "pan": -1}]),
            0.0,
            [0.0, 0.0],
            [0.25 * root_half, 0.0],
            TRACK_RAMP,
        ),
        (
            "group",
            json!([{"groupId": 1}, {"type": 3, "pan": -0.5}]),
            0.0,
            [0.0, 0.25 * root_half],
            [0.0, 0.25 * root_half],
            TRACK_RAMP,
        ),
        (
            "master",
            json!([{}]),
            -1.0,
            [0.0, 0.0],
            [0.25, 0.0],
            FIRST_CALLBACK,
        ),
    ] {
        let document = project(tracks, master_pan);
        let changed = law(&document, "stereo");
        let (mut control, mut endpoint) = connect(prepare(&document), FIRST);
        control.play();
        let mut lead = [[0.0; 2]; LEAD_IN];
        process(&mut endpoint, &mut lead);
        check(strip, &lead[144..], |_| balance);

        control
            .publish_routing_edit(revision(1), prepare(&changed))
            .unwrap();
        let mut pcm = [[0.0; 2]; 512];
        process(&mut endpoint, &mut pcm[..FIRST_CALLBACK]);
        process(&mut endpoint, &mut pcm[FIRST_CALLBACK..]);
        assert_eq!(control.snapshot().stamp, revision(1));
        assert_eq!(control.snapshot().position, (LEAD_IN + pcm.len()) as u64);
        check(strip, &pcm, |index| {
            let elapsed = index + usize::from(strip == "master");
            let ratio = (elapsed as f32 / ramp_frames as f32).min(1.0);
            std::array::from_fn(|ch| balance[ch] + (stereo[ch] - balance[ch]) * ratio)
        });

        let offline = prepare(&changed).render(512, 73).unwrap();
        check(strip, &offline.frames[144..], |_| stereo);

        if strip == "master" {
            control
                .publish_routing_edit(revision(2), prepare(&document))
                .unwrap();
            control.seek(1000);
            process(&mut endpoint, &mut pcm);
            assert_eq!(control.snapshot().position, 1512);
            check("master after seek", &pcm, |_| balance);
        }
    }
}

#[test]
fn live_pan_law_keeps_its_position_through_reroute_and_reversal() {
    let balance = project(
        json!([
            {"mainOutput": -1, "sends": [1.0, 0.0]},
            {"type": 2, "returnIndex": 0, "pan": -1},
            {"type": 2, "returnIndex": 1, "pan": -1, "volume": 0.5}
        ]),
        0.0,
    );
    let stereo = law(&balance, "stereo");
    let mut manifest = stereo.manifest().clone();
    manifest["tracks"][0]["sends"] = json!([0.0, 1.0]);
    let rerouted = stereo.with_manifest(manifest).unwrap();
    let (mut control, mut endpoint) = connect(prepare(&balance), FIRST);
    control.play();
    process(&mut endpoint, &mut [[0.0; 2]; LEAD_IN]);

    let mut pcm = [[0.0; 2]; 512];
    let gain = 0.25 * std::f32::consts::FRAC_1_SQRT_2;
    control
        .publish_routing_edit(revision(1), prepare(&stereo))
        .unwrap();
    process(&mut endpoint, &mut pcm[..120]);
    check("first return", &pcm[..120], |i| {
        [gain * i as f32 / TRACK_RAMP as f32, 0.0]
    });

    control
        .publish_routing_edit(revision(2), prepare(&rerouted))
        .unwrap();
    process(&mut endpoint, &mut pcm[..120]);
    check("second return", &pcm[..120], |i| {
        [0.5 * gain * (120 + i) as f32 / TRACK_RAMP as f32, 0.0]
    });

    let reversed = law(&rerouted, "balance");
    control
        .publish_routing_edit(revision(3), prepare(&reversed))
        .unwrap();
    process(&mut endpoint, &mut pcm);
    check("reverse", &pcm, |i| {
        [
            0.5 * gain * 240_usize.saturating_sub(i) as f32 / TRACK_RAMP as f32,
            0.0,
        ]
    });
    assert_eq!(
        control.snapshot().position,
        (LEAD_IN + 240 + pcm.len()) as u64
    );

    let next = GraphStamp {
        generation: 2,
        revision: 0,
    };
    control
        .publish_routing_edit(next, prepare(&rerouted))
        .unwrap();
    control.play();
    process(&mut endpoint, &mut pcm);
    assert_eq!(control.snapshot().stamp, next);
    assert_eq!(control.snapshot().position, 512);
    check("new project", &pcm[144..], |_| [0.5 * gain, 0.0]);
}
