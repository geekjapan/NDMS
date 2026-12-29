// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::AtomicBool;

use ndms_engine::Renderer;
use ndms_export::{ExportOptions, bounce_range, export_mix, freeze_track};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::json;

const RATE: u32 = 48_000;

fn project(rack_arp: bool) -> ProjectDocument {
    let mut rack = RackState::empty(RackKind::Midi);
    rack.thru = false;
    rack.chains.push(Chain {
        midi: vec![
            Child {
                kind: 4,
                ..Child::default()
            },
            Child {
                kind: 0,
                params: vec![5., 1., 8., 0.5],
                ..Child::default()
            },
        ],
        ..Chain::default()
    });
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = json!({"formatVersion":39, "transport":{"bpm":120},
    "tracks":[{"type":1, "instrument":{"kind":11}, "devices":[{"builtinKind":4}],
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
            {"pitch":61,"start":777./24000.,"length":0.81,"velocity":0.85}
        ]}],
        "midiEffects":[{"kind":3,"params":[1,1,1,25]}],
        "automation":[{"target":4,"deviceIndex":0,"paramIndex":3,
            "points":[{"beat":0,"value":349.}]}]
    }]});
    if rack_arp {
        let track = &mut manifest["tracks"][0];
        track["midiEffects"] = json!([{"kind":2},{"kind":6,"state":state}]);
        track["nestedCcRoutes"] = json!([{"host":-1001,"chain":0,"index":1,
                "destDevice":0,"param":7,"depth":1.}]);
        let lane = |parameter, start: f32, end: f32| {
            json!({
                "target":4,"deviceIndex":-1001,"chain":0,"slot":-1001,"paramIndex":parameter,
                "points":[{"beat":0,"value":start},{"beat":0.24,"value":end}]
            })
        };
        track["automation"] = json!([lane(0, 6., 7.), lane(3, 0.9, 1.15), lane(111, 0., 127.)]);
    }
    doc.with_manifest(manifest).unwrap()
}

fn same(actual: &[[f32; 2]], expected: &[[f32; 2]], label: &str) {
    assert_eq!(actual.len(), expected.len(), "{label}");
    let difference = actual.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(difference, None, "{label}");
}

fn check_render(rack_arp: bool) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("automation.nota");
    ndms_storage::save_as(&project(rack_arp), &path).unwrap();
    let doc = ProjectDocument::open(&path).unwrap();
    let range = 4079..15791;
    let mut player = Renderer::prepare(&doc, RATE).unwrap();
    let mut main = vec![[0.; 2]; range.end];
    let mut tap = main.clone();
    for (out, pre) in main.chunks_mut(193).zip(tap.chunks_mut(193)) {
        player.process_track_tap(out, 0, pre).unwrap();
    }
    assert!(tap[range.clone()].iter().any(|f| f[0].abs() > 0.01));
    for i in 0..doc.manifest()["tracks"][0]["automation"]
        .as_array()
        .unwrap()
        .len()
    {
        let mut dry = doc.manifest().clone();
        dry["tracks"][0]["automation"][i]["suppressRead"] = json!(true);
        let dry = doc.with_manifest(dry).unwrap();
        let audio = Renderer::prepare(&dry, RATE)
            .unwrap()
            .render(range.end, 193)
            .unwrap();
        assert!(
            audio.frames[range.clone()] != main[range.clone()],
            "inaudible lane {i}"
        );
    }
    // Starting in the middle chases the held note, as in Nota RenderBlockLoop.
    // It is a new attack, so compare two jumps to the same position.
    let seek = |block| {
        let mut seeked = Renderer::prepare(&doc, RATE).unwrap();
        seeked.seek(range.start as u64);
        let mut pcm = vec![[0.; 2]; range.len()];
        let mut tap = pcm.clone();
        for (chunk, pre) in pcm.chunks_mut(block).zip(tap.chunks_mut(block)) {
            seeked.process_track_tap(chunk, 0, pre).unwrap();
        }
        assert!(pcm.iter().any(|f| f[0].abs() > 0.01));
        (pcm, tap)
    };
    let sought = seek(193);
    let other = seek(47);
    same(&sought.0, &other.0, "note chase");
    same(&sought.1, &other.1, "note chase before the fader");
    let cancel = AtomicBool::new(false);
    let selection = range.start as u64..range.end as u64;
    for block_size in [113, 32768] {
        let wav = root.path().join(format!("mix-{block_size}.wav"));
        export_mix(
            &doc,
            &wav,
            &ExportOptions {
                block_size,
                range: Some(selection.clone()),
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        // A range export and a bounce seek to their start (AudioExporter.cs 173-175, TrackFreezer.cs 107-112).
        same(&Audio::read(&wav).unwrap().frames, &sought.0, "WAV");
    }
    let frozen = freeze_track(&doc, 0, selection.end, RATE, &cancel).unwrap();
    same(&frozen.audio().frames[..range.end], &tap, "freeze");
    let bounce = bounce_range(&doc, 0, selection, RATE, &cancel).unwrap();
    same(&bounce.frames, &sought.1, "bounce");
}

#[test]
fn saved_length_lane_reaches_wav_freeze_and_bounce() {
    check_render(false);
}

#[test]
fn saved_midi_rack_arp_lanes_reach_wav_freeze_and_bounce() {
    check_render(true);
}
