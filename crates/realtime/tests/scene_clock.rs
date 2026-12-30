// SPDX-License-Identifier: AGPL-3.0-only
//! The transport reports a scene's tempo and signature once, when they take effect
//! (Nota ea4778c2: EngineSession.cpp 238-298, EngineSessionScenes.cpp 362-388).

use ndms_engine::{Renderer, SessionMeter};
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp, SceneClock, connect};
use serde_json::json;

const BEAT: usize = 24_000;
const FIRST: GraphStamp = GraphStamp {
    generation: 1,
    revision: 0,
};
const SEVEN_EIGHT: SessionMeter = SessionMeter {
    numerator: 7,
    denominator: 8,
};
const THREE_FOUR: SessionMeter = SessionMeter {
    numerator: 3,
    denominator: 4,
};

fn renderer() -> Renderer {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 4,
            "transport": {"bpm": 120},
            "session": {"launchQuant": 4, "scenes": [
                {"index": 0, "tempo": 90, "sigNum": 7, "sigDen": 8},
                {"index": 1, "sigNum": 3, "sigDen": 4, "follow": true, "followBeats": 4},
                {"index": 2, "tempo": 140}
            ]},
            "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                {"scene": 0, "lengthBeats": 4, "notes": []},
                {"scene": 1, "lengthBeats": 4, "notes": []},
                {"scene": 2, "lengthBeats": 4, "notes": []}
            ]}]
        }))
        .unwrap();
    Renderer::prepare(&document, 48_000).unwrap()
}

fn play(audio: &mut AudioEndpoint, frames: usize) {
    let mut buffer = [[0.0; 2]; 480];
    for _ in 0..frames / 480 {
        audio.process(&mut buffer);
    }
}

fn started() -> (Control, AudioEndpoint) {
    let (mut control, mut audio) = connect(renderer(), FIRST);
    control.play();
    play(&mut audio, 480);
    (control, audio)
}

#[test]
fn a_running_transport_reports_a_scene_at_its_boundary_once() {
    let (mut control, mut audio) = started();
    control.queue_scene(FIRST, 0).unwrap();
    play(&mut audio, 3 * BEAT);
    assert_eq!(control.take_scene_clock(), None);
    play(&mut audio, BEAT);
    assert_eq!(
        control.take_scene_clock(),
        Some(SceneClock {
            bpm: Some(90.0),
            meter: Some(SEVEN_EIGHT),
        })
    );
    assert_eq!(control.take_scene_clock(), None);
    play(&mut audio, 4 * BEAT);
    assert_eq!(control.take_scene_clock(), None);
}

#[test]
fn a_cancelled_scene_reports_nothing() {
    let (mut control, mut audio) = started();
    control.queue_scene(FIRST, 0).unwrap();
    play(&mut audio, BEAT);
    control.cancel_scene_if_pending(FIRST, 0).unwrap();
    play(&mut audio, 8 * BEAT);
    assert_eq!(control.take_scene_clock(), None);
}

#[test]
fn a_stopped_transport_takes_the_scene_clock_at_once() {
    let (mut control, mut audio) = connect(renderer(), FIRST);
    control.queue_scene(FIRST, 0).unwrap();
    control.play();
    play(&mut audio, 480);
    assert_eq!(
        control.take_scene_clock(),
        Some(SceneClock {
            bpm: Some(90.0),
            meter: Some(SEVEN_EIGHT),
        })
    );
}

/// A scene that is followed before the reader polls keeps the value the next one leaves alone.
#[test]
fn a_follow_reports_both_scenes_to_a_late_reader() {
    let (mut control, mut audio) = started();
    control.queue_scene(FIRST, 1).unwrap();
    play(&mut audio, 9 * BEAT);
    assert_eq!(
        control.take_scene_clock(),
        Some(SceneClock {
            bpm: Some(140.0),
            meter: Some(THREE_FOUR),
        })
    );
    // Only the values that changed since the last read are reported again.
    control.queue_scene(FIRST, 1).unwrap();
    play(&mut audio, 4 * BEAT);
    assert_eq!(
        control.take_scene_clock(),
        Some(SceneClock {
            bpm: None,
            meter: Some(THREE_FOUR),
        })
    );
}

#[test]
fn another_project_does_not_receive_an_unread_scene_clock() {
    let (mut control, mut audio) = started();
    control.queue_scene(FIRST, 0).unwrap();
    play(&mut audio, 5 * BEAT);
    let next = GraphStamp {
        generation: 2,
        revision: 0,
    };
    control.publish(next, renderer()).unwrap();
    assert_eq!(control.take_scene_clock(), None);
    play(&mut audio, 480);
    assert_eq!(control.take_scene_clock(), None);
}

/// Sources that were prepared for the song's tempo play on at it until the project's graph has
/// the scene's, as Nota's UI thread sets it after the boundary (EngineSessionScenes.cpp 372-387).
#[test]
fn every_song_launches_a_scene_with_a_tempo_and_takes_it_with_the_next_graph() {
    let song = |bpm: f64, extra: &serde_json::Value| {
        let mut manifest = json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "transport": {"bpm": bpm},
            "session": {"launchQuant": 4, "scenes": [{"index": 0, "tempo": 60}, {"index": 1}]},
            "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                {"scene": 0, "lengthBeats": 4, "notes": [{"pitch": 60, "length": 4}]}
            ]}]
        });
        for (key, value) in extra.as_object().unwrap() {
            for (field, value) in value.as_object().unwrap() {
                let target = if key == "track" {
                    &mut manifest["tracks"][0]
                } else {
                    &mut manifest[key.as_str()]
                };
                target[field.as_str()] = value.clone();
            }
        }
        let document = ProjectDocument::new().with_manifest(manifest).unwrap();
        Renderer::prepare(&document, 48_000).unwrap()
    };
    let curve = json!([{"target": 0, "points": [{"beat": 0, "value": 0.5}]}]);
    for (name, extra) in [
        (
            "loop",
            json!({"transport": {"loopOn": true, "loopStart": 0, "loopEnd": 6}}),
        ),
        (
            "insert",
            json!({"track": {"devices": [{"builtinKind": 3}]}}),
        ),
        (
            "MIDI effect",
            json!({"track": {"midiEffects": [{"kind": 0}]}}),
        ),
        ("mix automation", json!({"track": {"automation": curve}})),
    ] {
        let (mut control, mut audio) = connect(song(120.0, &extra), FIRST);
        control.play();
        play(&mut audio, 480);
        control.queue_scene(FIRST, 0).unwrap();
        play(&mut audio, 4 * BEAT);
        let snapshot = control.snapshot();
        assert_eq!(
            (snapshot.active_scene, snapshot.session_bpm),
            (Some(0), 120.0),
            "{name}"
        );
        assert!(snapshot.session_slots_active, "{name}");
        assert_eq!(
            control.take_scene_clock(),
            Some(SceneClock {
                bpm: Some(60.0),
                meter: None,
            }),
            "{name}"
        );

        let next = GraphStamp {
            revision: 1,
            ..FIRST
        };
        control
            .publish_listener_tempo(next, song(60.0, &extra), None)
            .unwrap();
        play(&mut audio, 480);
        let snapshot = control.snapshot();
        assert_eq!(snapshot.session_bpm, 60.0, "{name}");
        // The playhead keeps its sample and lands on half the beat (Transport.h 47-59).
        assert_eq!(snapshot.position, 4 * BEAT as u64 + 960, "{name}");
        assert_eq!(snapshot.session_beat, 2.02, "{name}");
        assert!(snapshot.session_slots_active, "{name}");
        play(&mut audio, 6 * 2 * BEAT);
        let expected = if name == "loop" { 2.02 } else { 8.02 };
        assert!(
            (control.snapshot().session_beat - expected).abs() < 1e-9,
            "{name}"
        );
        assert_eq!(control.take_scene_clock(), None, "{name}");
    }
}
