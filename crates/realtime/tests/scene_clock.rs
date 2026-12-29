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
