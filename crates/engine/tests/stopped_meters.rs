// SPDX-License-Identifier: AGPL-3.0-only
// Nota runs a stopped strip until its devices sleep, at most 30 s
// (RenderGraphContext.h:38-47, RenderGraphWaves.cpp:319-330, RenderTypes.h:43-44).

use std::sync::Arc;

use ndms_effects::EffectObserver;
use ndms_engine::Renderer;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, RackKind, RackState};
use serde_json::json;

const RATE: u32 = 48_000;
const BLOCK: usize = 256;
const TONE: usize = 375 * BLOCK;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Track,
    Master,
    Rack,
}

fn song(kind: i32, place: Place) -> (Renderer, EffectObserver) {
    let tone = (0..TONE)
        .map(|n| [0.25 * (std::f32::consts::TAU * (n % 48) as f32 / 48.0).sin(); 2])
        .collect();
    let clip = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: RATE,
            frames: tone,
        }),
        2,
    )
    .unwrap();
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains = vec![Chain {
        effects: vec![Child {
            kind,
            ..Child::default()
        }],
        ..Chain::default()
    }];
    let (doc, state) = ProjectDocument::new()
        .with_prepared_audio_asset(clip.clone())
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut track = json!({"type":0,"audioClips":[
        {"sample":clip.path(),"startBeat":0,"lengthFrames":TONE}]});
    let mut master = json!({});
    match place {
        Place::Track => track["devices"] = json!([{"builtinKind":kind}]),
        Place::Master => master["devices"] = json!([{"builtinKind":kind}]),
        Place::Rack => track["devices"] = json!([{"builtinKind":5,"state":state}]),
    }
    let doc = doc
        .with_manifest(json!({"formatVersion":39,"tracks":[track],"master":master}))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let observer = if place == Place::Rack {
        renderer.observe_racks()[0]
            .readback
            .effect(0, 0)
            .unwrap()
            .clone()
    } else {
        renderer.observe_effects()[0].observer.clone().unwrap()
    };
    for _ in 0..TONE / BLOCK {
        renderer.process(&mut [[0.0; 2]; BLOCK]);
    }
    (renderer, observer)
}

/// The meters that follow the audio. `timed` slots and the spectrum follow the wall clock.
fn read(timed: &[usize], observer: &EffectObserver) -> Vec<f32> {
    let mut scope = vec![0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
    let count = observer.read_scope(&mut scope);
    scope.truncate(count.min(20));
    for &slot in timed {
        scope[slot] = 0.0;
    }
    scope
}

#[test]
fn meters_fall_after_a_stop_as_they_do_over_silence() {
    // Compressor, Utility, Crush, Ceiling and Level: the level that falls, its reading when
    // the device may sleep, and the timed slots (CPU load, Crush's analysis).
    // Level holds its 3 s average when it sleeps, as in Nota (AutoGain.h:93-95).
    let devices: [(i32, usize, f32, &[usize]); 5] = [
        (1, 0, 2e-5, &[11]),
        (4, 0, 2e-5, &[2]),
        (12, 0, -100.0, &[11, 12, 14]),
        (14, 0, -100.0, &[]),
        (18, 2, -69.0, &[]),
    ];
    for (kind, level, silent, timed) in devices {
        for place in [Place::Track, Place::Master, Place::Rack] {
            let (mut playing, rolling) = song(kind, place);
            let (mut stopped, parked) = song(kind, place);
            let before = read(timed, &parked);
            assert_eq!(before, read(timed, &rolling), "kind {kind} on {place:?}");
            stopped.stop_with_session_changes(0, |_| {});
            for block in 0..1_200 {
                let mut expected = [[0.0; 2]; BLOCK];
                let mut audio = [[1.0; 2]; BLOCK];
                playing.process(&mut expected);
                stopped.process_live_preview(&mut audio, None);
                let same = audio
                    .iter()
                    .flatten()
                    .zip(expected.iter().flatten())
                    .all(|(actual, expected)| (actual - expected).abs() < 1e-4);
                assert!(same, "kind {kind} on {place:?} differs in block {block}");
                if stopped.has_live_preview() {
                    let (parked, rolling) = (read(timed, &parked), read(timed, &rolling));
                    assert_eq!(parked, rolling, "kind {kind} on {place:?}, block {block}");
                }
            }
            let after = read(timed, &parked)[level];
            assert!(
                before[level] > silent && after < silent,
                "kind {kind}: {after}"
            );
            assert_eq!(stopped.position(), 0);
        }
    }
}

#[test]
fn a_stopped_strip_sleeps_once_its_devices_do() {
    // Utility sleeps after 4 s. Lens never does, so Nota's 30 s limit ends it.
    for (kind, seconds) in [(4, 4..6), (22, 29..32)] {
        for place in [Place::Track, Place::Master, Place::Rack] {
            let (mut renderer, _) = song(kind, place);
            renderer.stop_with_session_changes(0, |_| {});
            let mut frames = 0;
            while renderer.has_live_preview() && frames < 40 * RATE as usize {
                renderer.process_live_preview(&mut [[0.0; 2]; BLOCK], None);
                frames += BLOCK;
            }
            assert!(
                seconds.contains(&(frames / RATE as usize)),
                "kind {kind} on {place:?} ran for {frames} frames"
            );
        }
    }
}
