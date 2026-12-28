// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{Renderer, SessionTransition};
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, SessionEventKind, connect};
use serde_json::json;

const RATE: u32 = 48_000;
const FIRST: GraphStamp = GraphStamp {
    generation: 1,
    revision: 0,
};

#[test]
fn rolling_seek_keeps_the_session_slot_and_stop_releases_it() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 1,
            "transport": {"bpm": 120},
            "session": {"launchQuant": 0.01},
            "tracks": [{
                "type": 1,
                "instrument": {"kind": 10},
                "sessionSlots": [{
                    "scene": 0, "lengthBeats": 1,
                    "notes": [{"pitch": 60, "length": 0.8, "velocity": 0.75}]
                }]
            }]
        }))
        .unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&document, RATE).unwrap(), FIRST);
    control.play();
    control.queue_slot(FIRST, 0, 0).unwrap();
    let mut pcm = [[0.0; 2]; 1024];
    audio.process(&mut pcm);
    assert!(pcm.iter().flatten().any(|&sample| sample != 0.0));
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition { started: true, .. })
    ));

    control.seek(48_000);
    audio.process(&mut pcm);
    assert!(pcm.iter().flatten().any(|&sample| sample != 0.0));
    assert_eq!(control.snapshot().position, 49_024);
    assert!(control.snapshot().playing);
    assert!(control.poll_session_event().is_none());

    control.stop();
    audio.process(&mut pcm);
    assert!(pcm.iter().flatten().all(|&sample| sample == 0.0));
    assert!(!control.snapshot().playing);
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 0,
            frame: 49_024,
            started: false,
            capture: None
        })
    );
}

#[test]
fn session_pass_position_tracks_its_own_callback_and_exact_loop_wrap() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120, "loopOn": true, "loopStart": 1, "loopEnd": 2},
            "tracks": [{"type": 1}]
        }))
        .unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&document, RATE).unwrap(), FIRST);
    control.seek(47_968);
    control.play();
    audio.process(&mut [[0.0; 2]; 16]);
    assert_eq!(control.snapshot().position, 47_984);
    let first = control.start_session_pass(FIRST).unwrap();
    assert_eq!(control.snapshot().session_recording_position, None);
    audio.process(&mut [[0.0; 2]; 48]);
    assert_eq!(control.snapshot().position, 24_032);
    assert_eq!(
        control.snapshot().session_recording_position,
        Some((first.id(), 48_032))
    );
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::PassStarted { request, clock }
            if request == first.id() && clock.frame == 47_984
    ));
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Wrapped {
            end: 48_000,
            landing: 24_000
        }
    );

    let second = control.start_session_pass(FIRST).unwrap();
    assert_eq!(
        control.snapshot().session_recording_position,
        Some((first.id(), 48_032))
    );
    drop(first);
    audio.process(&mut [[0.0; 2]; 16]);
    assert_eq!(
        control.snapshot().session_recording_position,
        Some((second.id(), 24_048))
    );
}
