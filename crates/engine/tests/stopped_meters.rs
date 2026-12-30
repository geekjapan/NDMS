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

fn instrument_rack_song(kind: i32, drum: bool) -> (Renderer, EffectObserver) {
    let mut rack = RackState::empty(if drum {
        RackKind::Drum
    } else {
        RackKind::Instrument
    });
    let mut chain = Chain {
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        effects: vec![Child {
            kind,
            ..Child::default()
        }],
        ..Chain::default()
    };
    if drum {
        chain.trigger = 60;
    }
    rack.chains = vec![chain];
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let doc = doc
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 1,
                "instrument": {
                    "kind": if drum { 4 } else { 3 },
                    "state": state
                },
                "midiClips": [{
                    "startBeat": 0.0,
                    "lengthBeats": 4.0,
                    "notes": [
                        {"pitch": 60, "start": 0.0, "length": 0.25, "velocity": 1.0}
                    ]
                }]
            }],
            "master": {}
        }))
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let observer = renderer.observe_racks()[0]
        .readback
        .effect(0, 0)
        .unwrap()
        .clone();
    // Play past the note-on so the chain reverb/delay tail is energized.
    let mut play_peak = 0.0_f32;
    for _ in 0..80 {
        let mut block = [[0.0; 2]; BLOCK];
        renderer.process(&mut block);
        for frame in block {
            play_peak = play_peak.max(frame[0].abs()).max(frame[1].abs());
        }
    }
    assert!(
        play_peak > 1e-3,
        "kind {kind} drum={drum} should play before stop (peak={play_peak})"
    );
    (renderer, observer)
}

#[test]
fn instrument_rack_reverb_and_delay_keep_ringing_after_stop() {
    // Pinned Nota RenderBlockLoop.cpp:427-445, RackInstrument.cpp:377-390, DrumRack.cpp:60-65:
    // transport Stop releases instrument voices without resetting chain effects.
    for (kind, drum) in [(2, false), (3, false), (2, true)] {
        let (mut renderer, observer) = instrument_rack_song(kind, drum);
        let mut scope = vec![0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
        let count = observer.read_scope(&mut scope);
        assert!(count > 0, "kind {kind} drum={drum} should publish scope");

        renderer.stop_with_session_changes(0, |_| {});
        assert!(
            renderer.has_live_preview(),
            "kind {kind} drum={drum} should keep ringing after stop"
        );

        let mut peak = 0.0_f32;
        for _ in 0..64 {
            let mut block = [[0.0; 2]; BLOCK];
            renderer.process_live_preview(&mut block, None);
            for frame in block {
                peak = peak.max(frame[0].abs()).max(frame[1].abs());
            }
        }
        assert!(
            peak > 1e-4,
            "kind {kind} drum={drum} tail was cut on stop (peak={peak})"
        );

        // Once the tail decays and settles, live preview stops running.
        let mut frames = 0;
        let max_frames = 40 * RATE as usize;
        while renderer.has_live_preview() && frames < max_frames {
            renderer.process_live_preview(&mut [[0.0; 2]; BLOCK], None);
            frames += BLOCK;
        }
        assert!(
            !renderer.has_live_preview(),
            "kind {kind} drum={drum} never settled after stop"
        );

        // A full seek (keep_effects = false) still clears rack chain effects.
        let (mut sought, _) = instrument_rack_song(kind, drum);
        sought.seek(0);
        let mut after_seek = [[0.0; 2]; BLOCK];
        sought.process_live_preview(&mut after_seek, None);
        let seek_peak = after_seek
            .iter()
            .flatten()
            .fold(0.0_f32, |acc, s| acc.max(s.abs()));
        assert!(
            seek_peak == 0.0,
            "kind {kind} drum={drum} seek should reset chain effects (peak={seek_peak})"
        );
    }
}
