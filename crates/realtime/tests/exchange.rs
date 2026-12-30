// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::Path;
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use ndms_engine::{
    GraphMap, MixTarget, NodeId, Renderer, SceneError, ScopeSample, SessionTransition,
};
use ndms_project::ProjectDocument;
use ndms_realtime::{
    BusCaptureFault, BusCaptureStartError, Control, GraphStamp, PublishError, SessionEventKind,
    SessionMeter, SessionOutcome, SessionSubmitError, connect,
};
use serde_json::json;

#[path = "exchange/ahead.rs"]
mod ahead;

#[path = "exchange/click_preview.rs"]
mod click_preview;

#[path = "exchange/count_in.rs"]
mod count_in;
#[path = "exchange/count_in_tempo.rs"]
mod count_in_tempo;

#[path = "exchange/device_actions.rs"]
mod device_actions;

#[path = "exchange/edit_continuity.rs"]
mod edit_continuity;

#[path = "exchange/edit_device.rs"]
mod edit_device;
#[path = "exchange/effect_preview.rs"]
mod effect_preview;

#[path = "exchange/group_slots.rs"]
mod group_slots;

#[path = "exchange/hybrid.rs"]
mod hybrid;
#[path = "exchange/morph.rs"]
mod morph;

#[cfg(target_os = "macos")]
#[path = "exchange/hosted_attach.rs"]
mod hosted_attach;

#[path = "exchange/pan_law.rs"]
mod pan_law;

#[path = "exchange/piano_midi_preview.rs"]
mod piano_midi_preview;

#[path = "exchange/seek_tails.rs"]
mod seek_tails;
#[path = "exchange/strata.rs"]
mod strata;

#[path = "exchange/take_edit.rs"]
mod take_edit;

#[path = "exchange/take_tempo.rs"]
mod take_tempo;

#[path = "exchange/tempo_position.rs"]
mod tempo_position;
#[path = "exchange/tempo_tails.rs"]
mod tempo_tails;

#[path = "exchange/workgroup.rs"]
mod workgroup;

const RATE: u32 = 48_000;
const FIRST: GraphStamp = GraphStamp {
    generation: 1,
    revision: 0,
};

fn impulse() -> ProjectDocument {
    ProjectDocument::open(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota"),
    )
    .unwrap()
}

fn silent() -> Renderer {
    Renderer::prepare(&ProjectDocument::new(), RATE).unwrap()
}

fn revision(revision: u64) -> GraphStamp {
    GraphStamp { revision, ..FIRST }
}

fn renderer(document: &ProjectDocument) -> Renderer {
    Renderer::prepare(document, RATE).unwrap()
}

/// Publish the next version of a project whose tracks and devices keep their places.
fn publish_version(
    control: &mut Control,
    stamp: GraphStamp,
    old: &ProjectDocument,
    next: &ProjectDocument,
) {
    control
        .publish_edit(stamp, renderer(next), GraphMap::in_place(old, next))
        .unwrap();
}

#[test]
fn a_closed_endpoint_returns_the_graph_that_it_played() {
    let document = impulse();
    let (mut control, mut endpoint) = connect(renderer(&document), FIRST);
    control.play();
    for _ in 0..3 {
        endpoint.process(&mut [[0.0; 2]; 256]);
    }
    // This one arrives too late to be played.
    publish_version(&mut control, revision(1), &document, &document);
    assert!(control.take_closed_graph().is_none());
    drop(endpoint);
    let (stamp, closed) = control.take_closed_graph().unwrap();
    assert_eq!((stamp, closed.position()), (FIRST, 768));
    assert!(control.take_closed_graph().is_none());
    assert_eq!(control.reclaim(), 0);
}

fn session_renderer() -> Renderer {
    session_renderer_at(120)
}

fn session_renderer_at(bpm: u32) -> Renderer {
    renderer(&session_document(bpm))
}

fn session_document(bpm: u32) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "transport": { "bpm": bpm },
            "session": { "launchQuant": 0.01, "scenes": [{ "index": 1, "tempo": 90 }] },
            "tracks": [{
                "type": 1,
                "instrument": { "kind": 0 },
                "sessionSlots": [
                    { "scene": 0, "lengthBeats": 1, "notes": [{ "pitch": 60, "length": 0.5 }] },
                    { "scene": 1, "launchMode": 1, "lengthBeats": 1, "notes": [{ "pitch": 64, "length": 0.5 }] }
                ]
            }]
        }))
        .unwrap()
}

#[test]
fn velocity_is_forwarded_and_active_slot_position_rounds_ties_to_even() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let track = &mut manifest["tracks"][0];
    track["sessionSlots"] = json!([{
        "scene":0, "lengthBeats":0.03125, "loop":true, "velocityAmount":1.0,
        "audio":track["audioClips"][0].clone()
    }]);
    let document = source.with_manifest(manifest).unwrap();
    let mut expected = Renderer::prepare(&document, RATE).unwrap();
    expected
        .queue_slot_with_velocity(0, 0, 0.25, false)
        .unwrap();
    let mut softer = [[0.0; 2]; 300];
    expected.process(&mut softer);
    let mut unity = Renderer::prepare(&document, RATE).unwrap();
    unity.queue_slot_with_velocity(0, 0, 1.0, false).unwrap();
    let mut louder = [[0.0; 2]; 300];
    unity.process(&mut louder);
    assert_ne!(softer, louder);

    let (mut control, mut audio) = connect(Renderer::prepare(&document, RATE).unwrap(), FIRST);
    control.play();
    let invalid = control
        .queue_slot_with_velocity(FIRST, 0, 0, f32::NAN)
        .unwrap();
    let launch = control.queue_slot_with_velocity(FIRST, 0, 0, 0.25).unwrap();
    let mut pcm = [[0.0; 2]; 300];
    assert_eq!(memory_operations(|| audio.process(&mut pcm[..12])), (0, 0));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, invalid);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Rejected(SceneError::InvalidVelocity)
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            frame: 0
        }
    );

    for (frame, position_millibeats) in [(12, 0), (36, 2)] {
        if frame == 36 {
            assert_eq!(
                memory_operations(|| audio.process(&mut pcm[12..36])),
                (0, 0)
            );
        }
        let read = control.read_slot(FIRST, 0).unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, read);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::SlotState {
                track: 0,
                pending: None,
                active: Some(0),
                position_millibeats: Some(position_millibeats),
                frame,
            }
        );
    }
    assert_eq!(memory_operations(|| audio.process(&mut pcm[36..])), (0, 0));
    assert_eq!(pcm, softer);
}

#[test]
fn scene_meter_and_stop_receipts_follow_the_callback_boundary() {
    let slot = |scene| json!({"scene":scene,"lengthBeats":1,"notes":[{"pitch":60,"length":0.5}]});
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "sceneCount":2,
            "transport":{"bpm":120},
            "session":{"launchQuant":0.01,"scenes":[{"index":0,"sigNum":7,"sigDen":8}]},
            "tracks":[
                {"type":1,"instrument":{"kind":0},"sessionSlots":[slot(0)]},
                {"type":1,"instrument":{"kind":0},"sessionSlots":[slot(1)]}
            ]
        }))
        .unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    assert_eq!(control.snapshot().session_meter, None);
    control.play();
    audio.process(&mut [[0.0; 2]; 1]);
    control.queue_scene(FIRST, 0).unwrap();
    audio.process(&mut [[0.0; 2]; 239]);
    assert_eq!(control.snapshot().session_meter, None);
    let queued = control.poll_session_receipt().unwrap();
    assert_eq!(
        queued.outcome,
        SessionOutcome::Queued {
            scene: 0,
            frame: 240
        }
    );
    audio.process(&mut [[0.0; 2]; 1]);
    let meter = Some(SessionMeter {
        numerator: 7,
        denominator: 8,
    });
    assert_eq!(control.snapshot().session_meter, meter);
    let event = control.poll_session_event().unwrap();
    assert_eq!(
        event.kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 0,
            frame: 240,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        })
    );

    control.queue_slot(FIRST, 1, 1).unwrap();
    audio.process(&mut [[0.0; 2]; 240]);
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotQueued {
            track: 1,
            scene: 1,
            frame: 480
        }
    );
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 1,
            scene: 1,
            frame: 480,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        })
    );

    let stop = control.stop_scene(FIRST, 0).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 240])),
        (0, 0)
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, stop);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SceneStopped {
            scene: 0,
            frame: Some(720)
        }
    );
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 0,
            frame: 720,
            started: false,
            capture: None,
        })
    );
    assert_eq!(control.snapshot().session_meter, meter);

    let absent = control.stop_scene(FIRST, 0).unwrap();
    let stop_all = control.stop_all_session(FIRST).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 240])),
        (0, 0)
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, absent);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SceneStopped {
            scene: 0,
            frame: None
        }
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, stop_all);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SessionStopped { frame: Some(960) }
    );
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 1,
            scene: 1,
            frame: 960,
            started: false,
            capture: None,
        })
    );
    assert_eq!(control.snapshot().session_meter, meter);
    drop(audio);
    assert_eq!(control.snapshot().session_meter, None);
}

#[test]
fn session_receipts_and_transitions_report_actual_callback_state() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    control.play();
    audio.process(&mut [[0.0; 2]; 1]);

    let launch = control.queue_scene(FIRST, 0).unwrap();
    assert!(control.poll_session_receipt().is_none());
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 64])),
        (0, 0)
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert_eq!(receipt.stamp, FIRST);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Queued {
            scene: 0,
            frame: 240
        }
    );
    assert_eq!(control.snapshot().pending_scene, Some(0));
    assert_eq!(control.snapshot().pending_scene_frame, Some(240));

    let cancel = control.cancel_scene(FIRST).unwrap();
    let launch = control.queue_scene(FIRST, 1).unwrap();
    let slot = control.read_slot(FIRST, 0).unwrap();
    audio.process(&mut []);
    let cancel_receipt = control.poll_session_receipt().unwrap();
    assert_eq!(cancel_receipt.id, cancel);
    assert_eq!(
        cancel_receipt.outcome,
        SessionOutcome::Canceled { was_pending: true }
    );
    let launch_receipt = control.poll_session_receipt().unwrap();
    assert_eq!(launch_receipt.id, launch);
    assert_eq!(
        launch_receipt.outcome,
        SessionOutcome::Queued {
            scene: 1,
            frame: 240
        }
    );
    let slot_receipt = control.poll_session_receipt().unwrap();
    assert_eq!(slot_receipt.id, slot);
    assert_eq!(
        slot_receipt.outcome,
        SessionOutcome::SlotState {
            track: 0,
            pending: Some(1),
            active: None,
            position_millibeats: None,
            frame: 65,
        }
    );
    assert_eq!(control.snapshot().session_bpm, 120.0);

    let mut block = [[0.0; 2]; 192];
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    let event = control.poll_session_event().unwrap();
    assert_eq!(event.stamp, FIRST);
    assert_eq!(
        event.kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 1,
            frame: 240,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        })
    );
    assert!(block[176..].iter().flatten().any(|sample| *sample != 0.0));
    assert_eq!(control.snapshot().active_scene, Some(1));
    assert_eq!(control.snapshot().session_bpm, 90.0);
    assert!(control.poll_session_event().is_none());

    let returned = control.return_to_arrangement(FIRST).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, returned);
    assert_eq!(receipt.outcome, SessionOutcome::ReturnedToArrangement);
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 1,
            frame: 257,
            started: false,
            capture: None,
        })
    );
    assert_eq!(control.snapshot().active_scene, None);
    assert_eq!(control.snapshot().session_event_loss, 0);
}

#[test]
fn conditional_cancellation_checks_the_pending_launch_at_dispatch() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    control.play();
    audio.process(&mut [[0.0; 2]; 1]);

    control.queue_scene(FIRST, 0).unwrap();
    audio.process(&mut []);
    assert_eq!(control.snapshot().pending_scene, Some(0));
    control.poll_session_receipt().unwrap();

    control.queue_scene(FIRST, 1).unwrap();
    let replaced = control.cancel_scene_if_pending(FIRST, 0).unwrap();
    let exact = control.cancel_scene_if_pending(FIRST, 1).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    control.poll_session_receipt().unwrap();
    for (id, was_pending) in [(replaced, false), (exact, true)] {
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, id);
        assert_eq!(receipt.outcome, SessionOutcome::Canceled { was_pending });
    }
    assert_eq!(control.snapshot().pending_scene, None);

    control.queue_slot(FIRST, 0, 0).unwrap();
    audio.process(&mut []);
    control.poll_session_receipt().unwrap();
    control.queue_slot(FIRST, 0, 1).unwrap();
    let replaced = control.cancel_slot_if_pending(FIRST, 0, 0).unwrap();
    let exact = control.cancel_slot_if_pending(FIRST, 0, 1).unwrap();
    let absent = control
        .cancel_slot_if_pending(FIRST, usize::MAX, 1)
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    control.poll_session_receipt().unwrap();
    for (id, track, was_pending) in [
        (replaced, 0, false),
        (exact, 0, true),
        (absent, usize::MAX, false),
    ] {
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, id);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::SlotCanceled { track, was_pending }
        );
    }
    audio.process(&mut [[0.0; 2]; 256]);
    assert!(control.poll_session_event().is_none());
}

#[test]
fn slot_toggle_cancels_the_pending_launch_in_callback_order() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    control.play();
    audio.process(&mut [[0.0; 2]; 1]);

    let launch = control.toggle_slot(FIRST, 0, 1).unwrap();
    let cancel = control.toggle_slot(FIRST, 0, 1).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));

    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 1,
            ..
        }
    ));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, cancel);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotCanceled {
            track: 0,
            was_pending: true
        }
    );
    audio.process(&mut [[0.0; 2]; 256]);
    assert!(control.poll_session_event().is_none());
}

#[test]
fn group_slot_cancel_withdraws_only_the_matching_descendants_at_dispatch() {
    let slots = [0, 1].map(|scene| {
        json!({
            "scene": scene, "lengthBeats": 1, "notes": [{"pitch": 60, "length": 0.25}]
        })
    });
    let leaf = |group| json!({"type": 1, "groupId": group, "instrument": {"kind": 0}, "sessionSlots": slots});
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "sceneCount": 2, "session": {"launchQuant": 1},
            "tracks": [
                {"type": 3}, {"type": 3, "groupId": 0},
                leaf(0), leaf(1), leaf(1), leaf(1),
                { "type": 3 }, leaf(6), leaf(-1)
            ]
        }))
        .unwrap();
    let prepare = |doc| Renderer::prepare(doc, RATE).unwrap();
    let (mut control, mut audio) = connect(prepare(&document), FIRST);
    control.play();
    control.queue_slot_immediate(FIRST, 5, 0).unwrap();
    audio.process(&mut [[0.0; 2]; 64]);
    assert!(control.poll_session_receipt().is_some());
    assert!(control.poll_session_event().is_some());

    control.queue_scene(FIRST, 0).unwrap();
    control.queue_slot(FIRST, 4, 1).unwrap();
    control.stop_slot(FIRST, 5).unwrap();
    audio.process(&mut []);
    for _ in 0..3 {
        assert!(control.poll_session_receipt().is_some());
    }
    assert_eq!(control.snapshot().pending_scene, Some(0));

    let exact = control.cancel_slot_if_pending(FIRST, 0, 0).unwrap();
    let repeated = control.cancel_slot_if_pending(FIRST, 0, 0).unwrap();
    let leaf = control.cancel_slot_if_pending(FIRST, 8, 0).unwrap();
    for track in [2, 3, 4, 7, 8] {
        control.read_slot(FIRST, track).unwrap();
    }
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    for (id, track, was_pending) in [(exact, 0, true), (repeated, 0, false), (leaf, 8, true)] {
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, id);
        assert_eq!(receipt.stamp, FIRST);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::SlotCanceled { track, was_pending }
        );
    }
    for (track, pending, active) in [
        (2, None, None),
        (3, None, None),
        (4, Some(1), None),
        (7, Some(0), None),
        (8, None, None),
    ] {
        assert!(matches!(
            control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::SlotState { track: actual, pending: queued, active: playing, .. }
                if actual == track && queued == pending && playing == active
        ));
    }
    assert!(control.poll_session_receipt().is_none());
    assert!(control.poll_session_event().is_none());
    assert_eq!(control.snapshot().pending_scene, Some(0));
    let mut block = [[0.0; 2]; 512];
    for _ in 0..48 {
        audio.process(&mut block);
    }
    assert!(
        std::iter::from_fn(|| control.poll_session_event()).any(|event| matches!(
            event.kind,
            SessionEventKind::Transition(SessionTransition {
                track: 5,
                scene: 0,
                started: false,
                ..
            })
        ))
    );

    let queued = control.queue_slot(FIRST, 7, 1).unwrap();
    audio.process(&mut []);
    assert_eq!(control.poll_session_receipt().unwrap().id, queued);
    let stale = control.cancel_slot_if_pending(FIRST, 0, 1).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][7]["groupId"] = json!(0);
    let changed = document.with_manifest(manifest).unwrap();
    let next = revision(1);
    publish_version(&mut control, next, &document, &changed);
    control.read_slot(next, 7).unwrap();
    let current = control.cancel_slot_if_pending(next, 0, 1).unwrap();
    control.read_slot(next, 7).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, stale);
    assert_eq!(receipt.outcome, SessionOutcome::Stale);
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotState {
            track: 7,
            pending: Some(1),
            ..
        }
    ));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, current);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotCanceled {
            track: 0,
            was_pending: true
        }
    );
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotState {
            track: 7,
            pending: None,
            ..
        }
    ));
}

#[test]
fn return_track_at_dispatch_emits_only_its_transition_and_respects_stamps() {
    let track = json!({
        "type": 1,
        "instrument": { "kind": 0 },
        "sessionSlots": [{ "scene": 0, "lengthBeats": 1, "notes": [{ "pitch": 60, "length": 0.5 }] }]
    });
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "sceneCount": 1, "session": { "launchQuant": 0 },
            "tracks": [track.clone(), track]
        }))
        .unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&document, RATE).unwrap(), FIRST);
    control.queue_scene(FIRST, 0).unwrap();
    control.play();
    audio.process(&mut [[0.0; 2]; 64]);
    control.poll_session_receipt().unwrap();
    for track in [0, 1] {
        assert_eq!(
            control.poll_session_event().unwrap().kind,
            SessionEventKind::Transition(SessionTransition {
                track,
                scene: 0,
                frame: 0,
                started: true,
                capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
            })
        );
    }
    let returned = control.return_track_to_arrangement(FIRST, 0).unwrap();
    control.read_slot(FIRST, 0).unwrap();
    control.read_slot(FIRST, 1).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, returned);
    assert_eq!(receipt.outcome, SessionOutcome::TrackReturned { track: 0 });
    for (track, active) in [(0, None), (1, Some(0))] {
        assert!(matches!(
            control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::SlotState { track: actual, active: current, .. }
                if actual == track && current == active
        ));
    }
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 0,
            frame: 64,
            started: false,
            capture: None,
        })
    );
    audio.process(&mut [[0.0; 2]; 1]);
    assert!(control.poll_session_event().is_none());

    let old = [
        control.return_track_to_arrangement(FIRST, 1).unwrap(),
        control.cancel_scene_if_pending(FIRST, 0).unwrap(),
        control.cancel_slot_if_pending(FIRST, 1, 0).unwrap(),
    ];
    let next_project = GraphStamp {
        generation: FIRST.generation + 1,
        revision: 0,
    };
    control.publish(next_project, session_renderer()).unwrap();
    assert_eq!(
        control.cancel_scene_if_pending(FIRST, 0),
        Err(SessionSubmitError::Stale)
    );
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    for id in old {
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, id);
        assert_eq!(receipt.outcome, SessionOutcome::Stale);
    }
}

#[test]
fn launch_from_stopped_leaves_arrangement_silent_until_return() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    manifest["sceneCount"] = json!(1);
    manifest["session"]["launchQuant"] = json!(0.02);
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type": 1,
        "instrument": { "kind": 0 },
        "sessionSlots": [
            { "scene": 0, "lengthBeats": 1, "notes": [{ "pitch": 60, "length": 0.5 }] }
        ]
    }));
    let document = source.with_manifest(manifest).unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&document, RATE).unwrap(), FIRST);
    control.seek(1);
    audio.process(&mut []);
    control.queue_scene(FIRST, 0).unwrap();
    control.play();
    let mut output = [[0.0; 2]; 512];
    audio.process(&mut output);
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Queued {
            scene: 0,
            frame: 480
        }
    );
    assert!(output[..479].iter().all(|frame| *frame == [0.0; 2]));
    assert!(output[480..].iter().flatten().any(|sample| *sample != 0.0));
    assert_eq!(control.snapshot().active_scene, Some(0));

    control.return_to_arrangement(FIRST).unwrap();
    let mut returned = [[0.0; 2]; 4];
    audio.process(&mut returned);
    assert!(returned[0][1] < 0.0);
    assert_eq!(control.snapshot().active_scene, None);
}

#[test]
fn slot_release_and_stop_reach_their_acknowledged_frames() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    control.play();
    audio.process(&mut [[0.0; 2]; 1]);
    let queued = control.queue_slot(FIRST, 0, 1).unwrap();
    audio.process(&mut [[0.0; 2]; 256]);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, queued);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 1,
            frame: 240
        }
    );
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 1,
            frame: 240,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        })
    );

    let release = control.release_slot(FIRST, 0, 1).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 256])),
        (0, 0)
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, release);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotReleased {
            track: 0,
            scene: 1,
            frame: Some(480)
        }
    );
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 1,
            frame: 480,
            started: false,
            capture: None,
        })
    );

    control.queue_slot(FIRST, 0, 0).unwrap();
    audio.process(&mut [[0.0; 2]; 256]);
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            frame: 720
        }
    );
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 0,
            frame: 720,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        })
    );

    let stopped = control.stop_slot(FIRST, 0).unwrap();
    audio.process(&mut [[0.0; 2]; 256]);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, stopped);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotStopped {
            track: 0,
            frame: 960
        }
    );
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 0,
            frame: 960,
            started: false,
            capture: None,
        })
    );
    assert!(control.poll_session_event().is_none());
}

#[test]
fn audio_slot_capability_and_pcm_follow_the_active_graph_stamp() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    manifest["session"]["launchQuant"] = json!(0);
    let clip = manifest["tracks"][0]["audioClips"][0].clone();
    manifest["tracks"][0]["sessionSlots"] =
        json!([{ "scene": 0, "lengthBeats": 0.03125, "loop": true, "audio": clip }]);
    let document = source.with_manifest(manifest).unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&document, RATE).unwrap(), FIRST);
    assert!(control.snapshot_for(FIRST).unwrap().session_audio_available);
    control.queue_slot(FIRST, 0, 0).unwrap();
    control.play();
    let mut output = [[0.0; 2]; 1500];
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            frame: 0,
        }
    );
    assert!(output[257][0] > 0.0 && output[513][1] < 0.0);
    assert_eq!(output[..750], output[750..]);

    control.publish(revision(1), silent()).unwrap();
    assert!(control.snapshot_for(FIRST).is_none());
    audio.process(&mut []);
    assert!(
        !control
            .snapshot_for(revision(1))
            .unwrap()
            .session_audio_available
    );
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(SessionTransition {
            track: 0,
            scene: 0,
            frame: 0,
            started: true,
            capture: Some(ndms_engine::SlotCapture::new(0.0, 1.0)),
        })
    );
    let exchange = control.poll_session_event().unwrap();
    assert_eq!(exchange.stamp, FIRST);
    assert_eq!(
        exchange.kind,
        SessionEventKind::GraphReplaced {
            next: revision(1),
            frame: 1500
        }
    );
}

#[test]
fn audio_slot_length_publication_uses_the_new_loop_with_the_same_clock_and_warp() {
    const SWITCH: usize = 6_250;
    const AFTER: usize = 1_300;
    let source = impulse();
    let version = |length| {
        let mut manifest = source.manifest().clone();
        manifest["sceneCount"] = json!(2);
        let track = &mut manifest["tracks"][0];
        let mut clip = track["audioClips"][0].clone();
        clip["warpEnabled"] = json!(1);
        clip["warpBeats"] = json!(0.2);
        clip["warpMode"] = json!(3);
        track["sessionSlots"] = json!([
            {"scene":0, "lengthBeats":length, "quant":0, "loop":true, "audio":clip},
            {"scene":1, "lengthBeats":0.25, "quant":1, "loop":true, "audio":clip}
        ]);
        source.with_manifest(manifest).unwrap()
    };
    let (long, short) = (version(0.5), version(0.25));
    let mut reference = renderer(&short);
    reference.queue_slot(0, 0).unwrap();
    let mut expected = [[0.; 2]; SWITCH + AFTER];
    reference.process(&mut expected);
    assert!(expected[SWITCH..].iter().any(|frame| *frame != [0.; 2]));

    let (mut control, mut audio) = connect(renderer(&long), FIRST);
    control.play();
    control.queue_slot(FIRST, 0, 0).unwrap();
    let mut initial = [[0.; 2]; SWITCH];
    audio.process(&mut initial);
    assert!(initial[..1_300].iter().any(|frame| *frame != [0.; 2]));
    control.poll_session_receipt().unwrap();
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(change) if change.started && change.scene == 0 && change.frame == 0
    ));
    let queued = control.queue_slot(FIRST, 0, 1).unwrap();
    audio.process(&mut []);
    let launch = control.poll_session_receipt().unwrap();
    assert_eq!(launch.id, queued);
    assert_eq!(
        launch.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 1,
            frame: 24_000
        }
    );

    let stamp = revision(1);
    publish_version(&mut control, stamp, &long, &short);
    let read = control.read_slot(stamp, 0).unwrap();
    let mut actual = [[0.; 2]; AFTER];
    assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
    assert_eq!(actual, expected[SWITCH..]);
    assert!(control.snapshot_for(FIRST).is_none());
    assert!(control.snapshot_for(stamp).is_some());
    let state = control.poll_session_receipt().unwrap();
    assert_eq!(state.id, read);
    assert!(matches!(
        state.outcome,
        SessionOutcome::SlotState {
            track: 0,
            active: Some(0),
            pending: Some(1),
            position_millibeats: Some(10),
            ..
        }
    ));
    let exchange = control.poll_session_event().unwrap();
    assert_eq!(exchange.stamp, FIRST);
    assert_eq!(
        exchange.kind,
        SessionEventKind::GraphReplaced {
            next: stamp,
            frame: SWITCH as u64
        }
    );
    assert!(control.poll_session_event().is_none());

    let mut remaining = [[0.; 2]; 24_000 - SWITCH - AFTER + 1];
    audio.process(&mut remaining);
    assert!(
        std::iter::from_fn(|| control.poll_session_event()).any(|event| event.stamp == stamp
            && matches!(event.kind, SessionEventKind::Transition(change)
            if change.started && change.scene == 1 && change.frame == 24_000))
    );
}

#[test]
fn audio_slot_length_publication_keeps_an_active_streamed_slot() {
    let source = impulse();
    let version = |length| {
        let mut manifest = source.manifest().clone();
        let track = &mut manifest["tracks"][0];
        track["sessionSlots"] = json!([{
            "scene": 0, "lengthBeats": length, "quant": 0, "loop": true,
            "audio": track["audioClips"][0].clone()
        }]);
        source.with_manifest(manifest).unwrap()
    };
    let prepare = |document: &ProjectDocument| {
        let graph =
            Renderer::prepare_with_streaming(document, RATE, ndms_engine::StreamingPolicy::Disk)
                .unwrap();
        assert!(graph.has_streamed_audio());
        graph
    };
    let (long, short) = (version(0.5), version(0.25));
    let (mut control, mut audio) = connect(prepare(&long), FIRST);
    control.play();
    control.queue_slot(FIRST, 0, 0).unwrap();
    audio.process(&mut [[0.; 2]; 300]);
    control.poll_session_receipt().unwrap();
    let read = control.read_slot(FIRST, 0).unwrap();
    audio.process(&mut []);
    let state = control.poll_session_receipt().unwrap();
    assert_eq!(state.id, read);
    assert!(matches!(
        state.outcome,
        SessionOutcome::SlotState {
            active: Some(0),
            ..
        }
    ));

    // Nota plays the slot on with its new length (session/EngineSessionSlots.cpp 277-292).
    let next = revision(1);
    control
        .publish_edit(next, prepare(&short), GraphMap::in_place(&long, &short))
        .unwrap();
    let read = control.read_slot(next, 0).unwrap();
    // The callback plays the outgoing graph until the new one has read its pages.
    let mut waited = 0;
    while control.snapshot_for(next).is_none() {
        assert_eq!(
            memory_operations(|| audio.process(&mut [[0.; 2]; 16])),
            (0, 0)
        );
        std::thread::sleep(Duration::from_millis(5));
        waited += 1;
        assert!(waited < 200, "the new graph never played");
    }
    let state = control.poll_session_receipt().unwrap();
    assert_eq!(state.id, read);
    assert!(matches!(
        state.outcome,
        SessionOutcome::SlotState {
            active: Some(0),
            ..
        }
    ));
}

#[test]
fn session_queue_defers_future_graph_and_rejects_superseded_requests() {
    let (mut control, mut audio) = connect(silent(), FIRST);
    for number in 1..=4 {
        control.publish(revision(number), silent()).unwrap();
    }
    audio.process(&mut []);
    let old = control.queue_scene(revision(4), 0).unwrap();
    control.publish(revision(5), session_renderer()).unwrap();
    assert_eq!(
        control.queue_scene(revision(4), 0),
        Err(SessionSubmitError::Stale)
    );
    assert!(control.snapshot_for(revision(4)).is_none());
    let pending = control.queue_scene(revision(5), 0).unwrap();
    audio.process(&mut []);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, old);
    assert_eq!(receipt.outcome, SessionOutcome::Stale);
    assert!(control.poll_session_receipt().is_none());
    assert_eq!(control.snapshot().stamp, revision(4));

    assert_eq!(control.reclaim(), 4);
    control.stop();
    let valid = control.queue_scene(revision(5), 1).unwrap();
    audio.process(&mut []);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, pending);
    assert_eq!(receipt.outcome, SessionOutcome::Superseded);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, valid);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Queued { scene: 1, frame: 0 }
    );
    assert_eq!(control.snapshot().pending_scene, Some(1));
    assert!(!control.snapshot().playing);
}

#[test]
fn session_receipts_expose_engine_errors_backpressure_and_close() {
    let (mut control, mut audio) = connect(silent(), FIRST);
    let requests: Vec<_> = (0..8)
        .map(|_| control.queue_scene(FIRST, 0).unwrap())
        .collect();
    assert_eq!(control.cancel_scene(FIRST), Err(SessionSubmitError::Full));
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert_eq!(control.cancel_scene(FIRST), Err(SessionSubmitError::Full));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, requests[0]);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Rejected(SceneError::Unavailable)
    );
    let waiting = control.cancel_scene(FIRST).unwrap();
    assert_eq!(memory_operations(|| drop(audio)), (0, 0));
    for id in requests.into_iter().skip(1) {
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, id);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::Rejected(SceneError::Unavailable)
        );
    }
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, waiting);
    assert_eq!(receipt.outcome, SessionOutcome::Closed);
    assert!(control.poll_session_receipt().is_none());
    assert!(control.snapshot().closed);
    assert_eq!(control.cancel_scene(FIRST), Err(SessionSubmitError::Closed));
}

#[test]
fn lost_session_markers_are_counted_and_leave_a_sequence_gap() {
    let (mut control, mut audio) = connect(silent(), FIRST);
    let capacity = ndms_realtime::SESSION_EVENT_CAPACITY as u64;
    for number in 1..=capacity + 2 {
        control.publish(revision(number), silent()).unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
        assert_eq!(control.reclaim(), 1);
    }
    assert_eq!(control.session_event_loss(), 2);
    assert_eq!(control.snapshot().session_event_loss, 2);
    let mut last = 0;
    while let Some(event) = control.poll_session_event() {
        last = event.sequence;
    }
    assert_eq!(last, capacity);
    drop(audio);
    let closed = control.poll_session_event().unwrap();
    assert_eq!(closed.sequence, capacity + 3);
    assert_eq!(closed.stamp, revision(capacity + 2));
    assert_eq!(closed.kind, SessionEventKind::Closed { frame: 0 });
}

#[test]
fn separate_cue_uses_one_realtime_pass_and_silences_invalid_routes() {
    let doc = impulse();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["cue"] = json!(true);
    let doc = doc.with_manifest(manifest).unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    let mut output = [i16::MAX; 4 * 514];
    let convert = |sample: f32| (sample * 16_384.0) as i16;
    control.play();
    for routes in [[0, 1, 0, 3], [0, 1, 2, 4]] {
        assert_eq!(
            memory_operations(|| audio.process_interleaved_with_cue(
                &mut output,
                4,
                routes,
                convert,
                |_, _, _, _| unreachable!()
            )),
            (0, 0)
        );
        assert_eq!(output, [0; 4 * 514]);
    }
    assert_eq!(
        memory_operations(|| audio.process_interleaved_with_cue(
            &mut output,
            4,
            [2, 1, 3, 0],
            convert,
            |_, _, _, frames| frames.fill([0.0; 2])
        )),
        (0, 0)
    );
    assert_eq!(&output[257 * 4..258 * 4], &[0, 0, 0, 8192]);
    assert_eq!(&output[513 * 4..], &[-4096, 0, 0, 0]);
    assert_eq!(control.snapshot().position, 514);
}

#[test]
fn monitor_receives_premonitor_stereo_even_with_transport_stopped() {
    let (control, mut audio) = connect(silent(), FIRST);
    let mut output = [0.0; 512];
    let mut samples = 0;
    let mut invalid = false;
    assert_eq!(
        memory_operations(|| audio.process_interleaved_with_monitor(
            &mut output,
            2,
            |sample| sample,
            |stamp, position, playing, frames| {
                invalid |= stamp != FIRST || position != 0 || playing;
                invalid |= frames.iter().any(|frame| *frame != [0.0; 2]);
                samples += frames.len();
                frames.fill([0.25, f32::NAN]);
            }
        )),
        (0, 0)
    );
    assert!(!invalid);
    assert_eq!(samples, 256);
    assert!(output.chunks_exact(2).all(|frame| frame == [0.25, 0.0]));
    assert_eq!(control.snapshot().position, 0);
    assert_eq!(control.snapshot().peak, [0.0; 2]);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses the approved stock macOS AU worker specified by NDMS_TEST_HOSTED_WORKER"]
fn hosted_telemetry_identifies_an_oversized_device_callback_and_graph_retirement() {
    use std::sync::{Arc, Mutex};

    use ndms_engine::{HostedNode, PreparedHostedInsert};
    use ndms_plugins::{PlaybackConfig, PluginEvent, PluginId, start_playback_for_callback};

    let worker = std::env::var_os("NDMS_TEST_HOSTED_WORKER").expect("approved local host binary");
    let (mut plugin, effect) = start_playback_for_callback(
        PlaybackConfig {
            worker: worker.into(),
            id: PluginId::AppleLowPass,
            sample_rate: RATE,
            initial_state: None,
            timeout: Duration::from_secs(5),
        },
        128,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(event) = plugin.poll_event() {
            assert!(matches!(event, PluginEvent::Ready(_)));
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let source = impulse();
    let mut manifest = source.manifest().clone();
    manifest["tracks"][0]["devices"] =
        json!([{ "builtinKind": -1, "pluginId": PluginId::AppleLowPass.to_string() }]);
    let source = source.with_manifest(manifest).unwrap();
    let plugin = Arc::new(Mutex::new(plugin));
    let original = Arc::downgrade(&plugin);
    let insert = PreparedHostedInsert::new(HostedNode::Track(0), 0, effect, plugin).unwrap();
    let renderer = Renderer::prepare_with_hosted_inserts(&source, RATE, vec![insert]).unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    control.play();

    assert_eq!(
        memory_operations(|| audio.process_interleaved(&mut [0.0; 256], 2)),
        (0, 0)
    );
    let before = control.snapshot();
    assert_eq!(before.hosted_insert_count, 1);
    assert_eq!(before.hosted_pipeline_frames, 128);
    assert!(!before.hosted_callback_exceeds_pipeline);

    assert_eq!(
        memory_operations(|| audio.process_interleaved(&mut [0.0; 1024], 2)),
        (0, 0)
    );
    let after = control.snapshot();
    assert_eq!(after.stamp, FIRST);
    assert_eq!(after.position, 640);
    assert!(after.hosted_callback_exceeds_pipeline);
    assert!(after.hosted_underruns >= before.hosted_underruns);
    assert!(after.hosted_late_blocks >= before.hosted_late_blocks);

    control.publish(revision(1), silent()).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert_eq!(control.snapshot().hosted_insert_count, 0);
    assert!(original.upgrade().is_some());
    assert_eq!(control.reclaim(), 1);
    assert!(original.upgrade().is_none());
}

#[test]
fn hosted_attach_rejects_incompatible_active_session_without_interrupting_it() {
    use ndms_realtime::HostedAttachOutcome;

    let render = |length| {
        let document = ProjectDocument::new().with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 1,
            "tracks": [{
                "type": 1,
                "instrument": { "kind": 0 },
                "sessionSlots": [{ "scene": 0, "lengthBeats": length, "notes": [{ "pitch": 60, "length": 0.5 }] }]
            }]
        })).unwrap();
        Renderer::prepare(&document, RATE).unwrap()
    };
    let (mut control, mut audio) = connect(render(1), FIRST);
    control.play();
    control.queue_slot_immediate(FIRST, 0, 0).unwrap();
    let mut frames = [[0.0; 2]; 128];
    audio.process(&mut frames);
    let before = control.snapshot();
    assert!(before.session_slots_active);
    while control.poll_session_event().is_some() {}

    let request = control.request_hosted_attach(FIRST).unwrap();
    let receipt = control.publish_hosted_attach(request, render(2)).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    let after = control.snapshot();
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Rejected));
    assert_eq!(after.position, before.position + frames.len() as u64);
    assert!(after.session_slots_active);
    assert!(control.poll_session_event().is_none());

    let request = control.request_hosted_attach(FIRST).unwrap();
    let pending = control.publish_hosted_attach(request, render(1)).unwrap();
    drop(audio);
    assert_eq!(pending.outcome(), Some(HostedAttachOutcome::Closed));
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Rejected));
}

#[test]
fn live_faders_override_a_block_and_return_to_the_prepared_mix_without_allocating() {
    let track = MixTarget::Volume(NodeId::Track(0));
    let pan = MixTarget::Pan(NodeId::Track(0));
    let master = MixTarget::Volume(NodeId::Master);
    let doc = impulse();
    let prepare = || {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        renderer.set_mix_override(track, 0.25).unwrap();
        renderer
    };
    let mut renderer = prepare();
    let meters = renderer.observe_track_peaks();
    let mut mixer = renderer.observe_mixer_levels().unwrap();
    let mut levels = Vec::new();
    let (mut control, mut audio) = connect(renderer, FIRST);
    let mut frames = [[0.0; 2]; 576];
    control.play();
    let mut process = |control: &mut ndms_realtime::Control| {
        control.seek(0);
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        [frames[257][0], frames[513][1]]
    };
    let original = process(&mut control);
    assert!(original[0] > 0.0 && original[1] < 0.0);
    assert_eq!(meters.take(), [[0.0, 0.0]]);
    mixer.set_visible(true);
    assert_eq!(mixer.poll(&mut levels), None);
    assert!(control.preview_mix(FIRST, &[(track, 1.0), (master, 0.5)]));
    assert_eq!(process(&mut control), original.map(|v| 2.0 * v));
    assert_eq!(meters.take(), [original.map(|v| 4.0 * v.abs())]);
    assert_eq!(
        mixer.poll(&mut levels).unwrap().peak,
        original.map(|v| 2.0 * v.abs())
    );
    assert_eq!(levels[0].unwrap().peak, original.map(|v| 4.0 * v.abs()));
    assert_eq!(meters.take(), [[0.0, 0.0]]);
    assert!(control.preview_mix(FIRST, &[(pan, 1.0)]));
    let right = process(&mut control);
    assert!(right[0].abs() < 1e-7 && right[1] < original[1]);
    assert!(!control.preview_mix(FIRST, &[(track, 0.0), (pan, f32::NAN)]));
    assert!(!control.preview_mix(
        FIRST,
        &[(MixTarget::Volume(NodeId::Track(usize::MAX)), 1.0)]
    ));
    assert_eq!(process(&mut control), right);
    assert!(control.preview_mix(FIRST, &[]));
    assert_eq!(process(&mut control), original);
    assert!(control.preview_mix(FIRST, &[(track, 0.0)]));
    assert_eq!(process(&mut control), [0.0, 0.0]);
    control.publish(revision(1), prepare()).unwrap();
    assert!(!control.preview_mix(FIRST, &[(track, 0.0)]));
    assert_eq!(process(&mut control), original);
}

#[test]
fn master_pan_preview_and_readback_follow_the_automation_until_canceled() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    manifest["master"]["automation"] =
        json!([{"target": 1, "points": [{"beat": 0.0, "value": 1.0}]}]);
    let document = source.with_manifest(manifest).unwrap();
    let renderer = Renderer::prepare(&document, RATE).unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    let mut frames = [[0.0; 2]; 576];
    control.play();
    let mut process = |control: &mut ndms_realtime::Control| {
        control.seek(0);
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        (
            [frames[257][0], frames[513][1]],
            control.snapshot().master_controls,
        )
    };
    let (right, controls) = process(&mut control);
    assert_eq!(controls, [1.0, 1.0]);
    assert!(right[0].abs() < 1e-7 && right[1] < 0.0);

    let master_pan = MixTarget::Pan(NodeId::Master);
    assert!(control.preview_mix(FIRST, &[(master_pan, -1.0)]));
    let (left, controls) = process(&mut control);
    assert_eq!(controls, [-1.0, 1.0]);
    assert!(left[0] > 0.0 && left[1].abs() < 1e-7);
    assert!(!control.preview_mix(FIRST, &[(master_pan, 1.5)]));
    assert_eq!(process(&mut control), (left, controls));

    control.clear_mix_previews();
    assert_eq!(process(&mut control), (right, [1.0, 1.0]));
}

#[test]
fn f1022_master_gain_preview_applies_at_threefold_without_widening_track_gain() {
    let track = MixTarget::Volume(NodeId::Track(0));
    let master = MixTarget::Volume(NodeId::Master);
    let renderer = Renderer::prepare(&impulse(), RATE).unwrap();
    let (mut control, mut output) = connect(renderer, FIRST);
    let mut frames = [[0.0; 2]; 576];
    control.play();
    let mut process = |control: &mut ndms_realtime::Control| {
        control.seek(0);
        assert_eq!(memory_operations(|| output.process(&mut frames)), (0, 0));
        [frames[257][0], frames[513][1]]
    };
    let original = process(&mut control);
    assert!(original[0] > 0.0 && original[1] < 0.0);

    assert!(control.preview_mix(FIRST, &[(track, 0.25), (master, 3.0)]));
    let louder = original.map(|sample| 1.5 * sample);
    assert_eq!(process(&mut control), louder);
    assert_eq!(control.snapshot().master_controls[1], 3.0);
    assert!(!control.preview_mix(FIRST, &[(track, 3.0), (master, 1.0)]));
    assert!(!control.preview_mix(FIRST, &[(track, 0.0), (master, 4.01)]));
    assert_eq!(process(&mut control), louder);
    assert!(control.preview_mix(FIRST, &[]));
    assert_eq!(process(&mut control), original);
}

#[test]
fn device_block_keeps_position_and_reports_peaks() {
    let doc = impulse();
    let mut offline = Renderer::prepare(&doc, RATE).unwrap();
    let mut first = [[0.0; 2]; 64];
    let mut second = [[0.0; 2]; 512];
    offline.process(&mut first);
    offline.process(&mut second);
    assert!(second[257 - first.len()][0] > 0.0);
    assert!(second[513 - first.len()][1] < 0.0);

    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control.play();
    let mut small = [[0.0; 2]; 64];
    audio.process(&mut small);
    assert_eq!(small, first);

    let stamp = revision(1);
    control
        .publish(stamp, Renderer::prepare(&doc, RATE).unwrap())
        .unwrap();
    let mut large = [f32::NAN; 512 * 4 + 1];
    audio.process_interleaved(&mut large, 4);
    for (device, expected) in large.chunks_exact(4).zip(second) {
        assert_eq!(device, [expected[0], expected[1], 0.0, 0.0]);
    }
    assert_eq!(large[512 * 4], 0.0);
    let snapshot = control.snapshot();
    assert_eq!(snapshot.stamp, stamp);
    assert_eq!(snapshot.position, 576);
    assert_eq!(snapshot.sample_rate, f64::from(RATE));
    assert_eq!(
        snapshot.peak,
        second.iter().fold([0.0_f32; 2], |peak, frame| [
            peak[0].max(frame[0].abs()),
            peak[1].max(frame[1].abs()),
        ])
    );

    control.stop();
    control.seek(257);
    audio.process_interleaved(&mut large, 4);
    assert!(large.iter().all(|sample| *sample == 0.0));
    assert_eq!(control.snapshot().position, 257);
    assert!(!control.snapshot().playing);

    control.play();
    let mut mono = [0.0; 1];
    audio.process_interleaved(&mut mono, 1);
    let [left, right] = second[257 - first.len()];
    assert_eq!(mono, [left * 0.5 + right * 0.5]);
    assert_eq!(control.snapshot().position, 258);
}

#[test]
fn a_device_callback_uses_one_graph_even_when_publish_races_with_rendering() {
    let doc = impulse();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    let (rendered, rendering) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    control.play();

    std::thread::scope(|scope| {
        let thread = scope.spawn(move || {
            let mut output = [0.0; 1024 * 2];
            let mut conversions = 0;
            audio.process_interleaved_with(&mut output, 2, |sample| {
                conversions += 1;
                if conversions == 3 {
                    rendered.send(()).unwrap();
                    resumed.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                sample
            });
            assert!(output[257 * 2] > 0.0);
            assert!(output[513 * 2 + 1] < 0.0);
            audio
        });

        rendering.recv_timeout(Duration::from_secs(5)).unwrap();
        control.publish(revision(1), silent()).unwrap();
        resume.send(()).unwrap();
        let mut audio = thread.join().unwrap();
        assert_eq!(control.snapshot().stamp, FIRST);
        let mut next = [[f32::NAN; 2]; 128];
        audio.process(&mut next);
        assert_eq!(control.snapshot().stamp, revision(1));
        assert_eq!(control.snapshot().position, 1152);
        assert_eq!(next, [[0.0; 2]; 128]);
    });
}

#[test]
fn full_queues_preserve_transport_and_allow_retry() {
    let (mut control, mut audio) = connect(silent(), FIRST);
    control.play();
    let mut block = [[0.0; 2]; 64];
    audio.process(&mut block);
    assert_eq!(control.snapshot().position, 64);

    for number in 1..=4 {
        control.publish(revision(number), silent()).unwrap();
    }
    assert_eq!(
        control.publish(revision(5), silent()),
        Err(PublishError::Full)
    );
    control.stop();
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, revision(4));
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);

    control.publish(revision(5), silent()).unwrap();
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, revision(4));
    assert_eq!(control.reclaim(), 4);

    control.seek(19);
    control.play();
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, revision(5));
    assert_eq!(control.snapshot().position, 83);

    drop(audio);
    assert_eq!(control.reclaim(), 2);
    assert_eq!(
        control.publish(revision(6), silent()),
        Err(PublishError::Closed)
    );
    assert_eq!(control.snapshot().rejected, 2);
}

#[test]
fn listener_tempo_preview_keeps_launched_slots_at_their_current_beat() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    let mut frames = [[0.; 2]; 512];
    control.play();
    control.queue_slot(FIRST, 0, 0).unwrap();
    audio.process(&mut frames);
    let before = control.snapshot();
    assert!(before.session_slots_active);
    while control.poll_session_receipt().is_some() {}
    let mut beat = before.session_beat;
    for (bpm, stamp) in [(180, FIRST), (120, FIRST), (160, revision(1))] {
        if stamp == FIRST {
            control
                .publish_listener_preview(stamp, session_renderer_at(bpm), None)
                .unwrap();
        } else {
            control
                .publish_listener_tempo(stamp, session_renderer_at(bpm), None)
                .unwrap();
        }
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        let after = control.snapshot();
        beat += frames.len() as f64 * f64::from(bpm) / (60. * f64::from(RATE));
        eprintln!(
            "listener bpm={bpm} beat={} position={} peak={:?}",
            after.session_beat, after.position, after.peak
        );
        assert_eq!(after.stamp, stamp);
        assert_eq!(after.session_bpm, f64::from(bpm));
        // The slot keeps its own beats. The playhead keeps its sample, so its beat moves:
        // reference Transport.h 47-59 and RenderSessionAndMonitor.cpp 222-247.
        let playhead = after.position as f64 * f64::from(bpm) / (60. * f64::from(RATE));
        assert!((after.session_beat - playhead).abs() < 1e-9);
        assert!(after.session_slots_active);
        assert!(after.peak[0] > 1e-3);
        let read = control.read_slot(stamp, 0).unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, read);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::SlotState {
                track: 0,
                pending: None,
                active: Some(0),
                position_millibeats: Some((beat * 1000.).round() as u64),
                frame: after.position,
            }
        );
    }
    // A normal project replacement still drops the outgoing launches.
    control
        .publish_preserving_beat(revision(2), session_renderer_at(150))
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert!(!control.snapshot().session_slots_active);
    assert_eq!(control.snapshot().peak, [0.; 2]);
}

#[test]
fn listener_preview_requires_the_current_idle_graph_and_preserves_a_held_slot() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    let mut frames = [[0.; 2]; 512];
    control.play();
    control.queue_slot(FIRST, 0, 0).unwrap();
    audio.process(&mut frames);
    assert!(control.snapshot().session_slots_active);
    let song = session_document(120);
    let map = || Some(GraphMap::in_place(&song, &song));
    assert_eq!(
        control.publish_listener_preview(revision(1), session_renderer(), map()),
        Err(PublishError::Stale)
    );
    control
        .publish_listener_preview(FIRST, session_renderer(), map())
        .unwrap();
    assert_eq!(
        control.publish_listener_preview(FIRST, session_renderer(), map()),
        Err(PublishError::Stale)
    );
    assert!(control.listener_preview_pending());
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert!(!control.listener_preview_pending());
    let continued = control.snapshot();
    assert_eq!(continued.stamp, FIRST);
    assert_eq!(continued.position, 1024);
    assert!(continued.session_slots_active && continued.peak[0] > 1e-3);
    let _capture = control
        .start_bus_capture(FIRST, NodeId::Master, 4096)
        .unwrap();
    assert_eq!(
        control.publish_listener_preview(FIRST, session_renderer(), None),
        Err(PublishError::Recording)
    );
    control.publish(revision(1), session_renderer()).unwrap();
    assert_eq!(
        control.publish_listener_preview(FIRST, session_renderer(), map()),
        Err(PublishError::Stale)
    );
}

#[test]
fn generation_switch_rewinds_and_rejects_stale_graphs() {
    let (mut control, mut audio) = connect(silent(), revision(8));
    let mut block = [[0.0; 2]; 64];
    control.seek(130);
    control.play();
    audio.process(&mut block);
    assert_eq!(control.snapshot().position, 194);
    assert_eq!(
        control.publish(revision(8), silent()),
        Err(PublishError::Stale)
    );

    let next = GraphStamp {
        generation: 2,
        revision: 0,
    };
    let other_rate = Renderer::prepare(&ProjectDocument::new(), 44_100).unwrap();
    assert_eq!(
        control.publish(next, other_rate),
        Err(PublishError::SampleRateMismatch)
    );
    control.publish(next, silent()).unwrap();
    assert_eq!(
        control.publish(revision(u64::MAX), silent()),
        Err(PublishError::Stale)
    );
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, next);
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);
    assert_eq!(control.snapshot().rejected, 3);
}

#[test]
fn a_queued_new_project_silences_the_previous_graph() {
    let doc = impulse();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    for number in 1..=4 {
        control
            .publish(revision(number), Renderer::prepare(&doc, RATE).unwrap())
            .unwrap();
    }
    control.seek(257);
    audio.process(&mut []);
    assert_eq!(control.snapshot().position, 257);

    let next = GraphStamp {
        generation: 2,
        revision: 0,
    };
    control.publish(next, silent()).unwrap();
    control.play();
    let mut block = [[1.0; 2]];
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, revision(4));
    assert_eq!(control.snapshot().position, 257);
    assert_eq!(block, [[0.0; 2]]);

    assert_eq!(control.reclaim(), 4);
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, next);
    assert_eq!(control.snapshot().position, 1);
    assert!(control.snapshot().playing);
}

#[test]
fn hybrid_device_callbacks_keep_live_and_cached_pcm_exact_without_heap_operations() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let pending = manifest["tracks"][0].clone();
    let mut armed = pending.clone();
    armed["armed"] = json!(true);
    armed["pan"] = json!(-0.5);
    manifest["tracks"] = json!([pending, armed]);
    let document = source.with_manifest(manifest).unwrap();
    let mut expected = [[0.0; 2]; 512];
    Renderer::prepare(&document, RATE)
        .unwrap()
        .process_offline(&mut expected)
        .unwrap();
    assert_ne!(expected[257], [0.0; 2]);

    let mut renderer = Renderer::prepare(&document, RATE).unwrap();
    let observer = renderer
        .enable_device_hybrid(&document, 0, Default::default())
        .unwrap()
        .unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    control.play();
    let mut actual = [0.0; 2 * 512];
    assert_eq!(
        memory_operations(|| audio.process_interleaved(&mut actual, 2)),
        (0, 0)
    );
    assert_eq!(actual.as_slice(), expected.as_flattened());
    let stats = observer.stats(true);
    assert_eq!((stats.anticipative_tracks, stats.live_tracks), (1, 1));
    assert_eq!(stats.cache_misses, 0);
    assert!(stats.cache_hits > 0);
    assert_eq!(control.snapshot().position, 512);
}

#[test]
fn removing_a_sounding_track_retires_its_workers_after_the_callback() {
    // Debug builds place large graph-preparation temporaries on the control thread's stack.
    std::thread::Builder::new()
        .stack_size(4 * 1024 * 1024)
        .spawn(check_sounding_track_removal)
        .unwrap()
        .join()
        .unwrap();
}

fn check_sounding_track_removal() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    let removed = manifest["tracks"][0].clone();
    let mut kept = removed.clone();
    kept["armed"] = json!(true);
    kept["pan"] = json!(-0.25);
    manifest["tracks"] = json!([removed, kept]);
    let document = source.with_manifest(manifest.clone()).unwrap();
    let mut initial = Renderer::prepare(&document, RATE).unwrap();
    let observer = initial
        .enable_device_hybrid(&document, 0, Default::default())
        .unwrap()
        .unwrap();
    let (mut control, mut audio) = connect(initial, FIRST);
    assert_eq!(observer.stats(true).anticipative_tracks, 1);

    manifest["tracks"].as_array_mut().unwrap().remove(0);
    let edited = source.with_manifest(manifest).unwrap();
    control.play();
    let (entered, in_callback) = mpsc::sync_channel(1);
    let (resume, resume_callback) = mpsc::sync_channel(1);
    let deadline = Duration::from_secs(5);

    let (first, mut audio) = std::thread::scope(|scope| {
        let callback = scope.spawn(move || {
            let mut block = [0.0; 2 * 512];
            audio.process_interleaved_with_monitor(
                &mut block,
                2,
                |sample| sample,
                |stamp, frame, playing, frames| {
                    assert_eq!(stamp, FIRST);
                    assert!(playing);
                    if frame == 256 {
                        assert_ne!(frames[1][0], 0.0);
                        entered.send(()).unwrap();
                        resume_callback.recv_timeout(deadline).unwrap();
                    }
                },
            );
            (block, audio)
        });

        in_callback.recv_timeout(deadline).unwrap();
        assert!(observer.stats(true).active);
        control
            .publish(revision(1), Renderer::prepare(&edited, RATE).unwrap())
            .unwrap();
        assert_eq!(control.reclaim(), 0);
        assert!(observer.stats(true).active);
        resume.send(()).unwrap();
        callback.join().unwrap()
    });

    fn reference_block<const N: usize>(document: &ProjectDocument, frame: u64) -> [[f32; 2]; N] {
        let mut reference = Renderer::prepare(document, RATE).unwrap();
        reference.seek(frame);
        let mut expected = [[0.0; 2]; N];
        reference.process(&mut expected);
        expected
    }

    let expected = reference_block::<512>(&document, 0);
    assert_eq!(first.as_slice(), expected.as_flattened());
    assert_ne!(expected[257][0], 0.0);
    assert!(observer.stats(true).cache_hits > 0);
    assert_eq!(control.snapshot().stamp, FIRST);
    assert_eq!(control.snapshot().position, 512);
    assert_eq!(control.reclaim(), 0);

    let mut after_edit = [0.0; 2 * 128];
    assert_eq!(
        memory_operations(|| audio.process_interleaved(&mut after_edit, 2)),
        (0, 0)
    );
    assert_eq!(control.snapshot().stamp, revision(1));
    assert_eq!(control.snapshot().position, 640);
    let unchanged = reference_block::<128>(&document, 512);
    let expected = reference_block::<128>(&edited, 512);
    assert_ne!(expected[1][1], 0.0);
    assert_ne!(expected[1][1], unchanged[1][1]);
    assert_eq!(after_edit.as_slice(), expected.as_flattened());

    assert!(observer.stats(true).active);
    assert_eq!(control.reclaim(), 1);
    assert!(!observer.stats(true).active);
    assert_eq!(control.reclaim(), 0);
}

#[test]
fn stop_during_a_device_callback_precedes_endpoint_close() {
    let mut renderer = Renderer::prepare(&impulse(), RATE).unwrap();
    renderer.seek(256);
    let (mut control, mut audio) = connect(renderer, FIRST);
    control.play();
    let (entered, in_callback) = mpsc::sync_channel(1);
    let (stopping, stop_requested) = mpsc::sync_channel(1);
    let (silent, stopped) = mpsc::sync_channel(1);
    let (closing, close_requested) = mpsc::sync_channel(1);
    let timeout = Duration::from_secs(5);

    std::thread::scope(|scope| {
        let device = scope.spawn(move || {
            let mut block = [0.0; 2 * 128];
            audio.process_interleaved_with_monitor(
                &mut block,
                2,
                |sample| sample,
                |stamp, frame, playing, frames| {
                    assert_eq!(stamp, FIRST);
                    assert_eq!(frame, 256);
                    assert!(playing);
                    assert_ne!(frames[1][0], 0.0);
                    entered.send(()).unwrap();
                    stop_requested.recv_timeout(timeout).unwrap();
                },
            );
            assert_ne!(block[2], 0.0);
            assert_eq!(
                memory_operations(|| audio.process_interleaved(&mut block, 2)),
                (0, 0)
            );
            assert_eq!(block, [0.0; 2 * 128]);
            silent.send(()).unwrap();
            close_requested.recv_timeout(timeout).unwrap();
            assert_eq!(memory_operations(|| drop(audio)), (0, 0));
        });

        in_callback.recv_timeout(timeout).unwrap();
        assert!(!control.snapshot().closed);
        control.stop();
        stopping.send(()).unwrap();

        stopped.recv_timeout(timeout).unwrap();
        let snapshot = control.snapshot();
        assert!(!snapshot.playing);
        assert_eq!(snapshot.position, 0);
        assert!(!snapshot.closed);
        assert_eq!(control.reclaim(), 0);
        closing.send(()).unwrap();
        device.join().unwrap();
    });

    assert!(control.snapshot().closed);
    assert_eq!(control.reclaim(), 1);
    assert_eq!(control.reclaim(), 0);
}

#[test]
fn control_and_audio_threads_exchange_a_thousand_graphs() {
    let doc = impulse();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    let (stop, stopped) = mpsc::channel::<()>();
    let audio_thread = std::thread::spawn(move || {
        let mut block = [[0.0; 2]; 128];
        while stopped.try_recv() == Err(TryRecvError::Empty) {
            assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
            assert!(block.iter().flatten().all(|sample| sample.is_finite()));
            std::thread::yield_now();
        }
        assert_eq!(memory_operations(|| drop(audio)), (0, 0));
    });

    control.play();
    let mut dropped = 0;
    let mut last_position = 0;
    for number in 1..=1000 {
        let stamp = revision(number);
        let renderer = Renderer::prepare(&doc, RATE).unwrap();
        control.publish(stamp, renderer).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = control.snapshot();
            if snapshot.stamp == stamp {
                assert!(snapshot.position > last_position);
                assert!(snapshot.playing);
                last_position = snapshot.position;
                break;
            }
            assert!(
                Instant::now() < deadline,
                "revision {number} did not activate"
            );
            std::thread::yield_now();
        }
        dropped += control.reclaim();
    }

    control.stop();
    let deadline = Instant::now() + Duration::from_secs(5);
    while control.snapshot().playing {
        assert!(Instant::now() < deadline, "stop did not reach the callback");
        std::thread::yield_now();
    }
    assert_eq!(control.snapshot().position, 0);

    stop.send(()).unwrap();
    audio_thread.join().unwrap();
    assert_eq!(dropped + control.reclaim(), 1001);
    assert_eq!(control.snapshot().rejected, 0);
}

thread_local! {
    static MEMORY_OPERATIONS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

fn memory_operations(run: impl FnOnce()) -> (usize, usize) {
    MEMORY_OPERATIONS.set(Some((0, 0)));
    run();
    MEMORY_OPERATIONS.replace(None).unwrap()
}

struct MeteredAllocator;

#[global_allocator]
static ALLOCATOR: MeteredAllocator = MeteredAllocator;

fn count(allocations: usize, frees: usize) {
    let _ = MEMORY_OPERATIONS.try_with(|counter| {
        if let Some((old_allocations, old_frees)) = counter.get() {
            counter.set(Some((old_allocations + allocations, old_frees + frees)));
        }
    });
}

// SAFETY: Each operation delegates to System with the exact original arguments.
unsafe impl GlobalAlloc for MeteredAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(1, 0);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(0, 1);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(1, 1);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[test]
fn republishing_modulators_keeps_scope_history_without_callback_allocations() {
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["master"]["modulators"] = json!([
        {"kind": 4, "id": 1, "depth": 0.75},
        {"kind": 6, "id": 2, "inputA": 1}
    ]);
    let prepare = |manifest| {
        let document = ProjectDocument::new().with_manifest(manifest).unwrap();
        Renderer::prepare(&document, RATE).unwrap()
    };
    let first = prepare(manifest.clone());
    let old_scope = first.modulator_observers().remove(1).scope.unwrap();
    let (mut control, mut audio) = connect(first, FIRST);
    control.play();
    let mut block = [[0.0; 2]; 128];
    for _ in 0..3 {
        audio.process(&mut block);
    }
    let mut samples = [ScopeSample::default(); 8];
    assert_eq!(old_scope.read(&mut samples), 3);
    assert!(samples[..3].iter().all(|sample| sample.value == 0.75));

    manifest["master"]["modulators"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": 0, "id": 3}));
    let mut replacement = prepare(manifest.clone());
    assert!(replacement.bind_scope_history(NodeId::Master, 2, old_scope.clone()));
    let scope = replacement.modulator_observers().remove(1).scope.unwrap();
    control.publish(revision(1), replacement).unwrap();
    assert_eq!(scope.read(&mut samples), 3);
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    assert_eq!(scope.read(&mut samples), 4);
    assert!(samples[..4].iter().all(|sample| sample.value == 0.75));

    // Nota has no code that clears a Scope, so a seek adds to its trace (Modulation.h 114-119 and
    // EngineModulationApply.cpp 242-245).
    control.seek(0);
    audio.process(&mut block);
    assert_eq!(scope.read(&mut samples), 5);
    assert!(samples[..5].iter().all(|sample| sample.value == 0.75));

    let fresh = prepare(manifest);
    let fresh_scope = fresh.modulator_observers().remove(1).scope.unwrap();
    let generation = GraphStamp {
        generation: FIRST.generation + 1,
        revision: 0,
    };
    control.publish(generation, fresh).unwrap();
    assert_eq!(fresh_scope.read(&mut samples), 0);
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, generation);
    assert_eq!(scope.read(&mut samples), 5);
    assert_eq!(fresh_scope.read(&mut samples), 1);
}

#[test]
fn recording_bus_copies_track_and_master_pcm_without_callback_memory_operations() {
    let document = impulse();
    let make_renderer = || {
        let mut renderer = Renderer::prepare(&document, RATE).unwrap();
        renderer.seek(256);
        renderer
    };
    let (mut control, mut audio) = connect(make_renderer(), FIRST);
    let mut capture = control
        .start_bus_capture(FIRST, NodeId::Track(0), 128)
        .unwrap();

    let mut output = [[0.0; 2]; 128];
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(capture.available_frames(), 0);

    let mut renderer = make_renderer();
    let mut expected_track = [[0.0; 2]; 128];
    let mut expected_master = [[0.0; 2]; 128];
    renderer
        .process_device_observed(
            &mut expected_master,
            None,
            |node, frame, pcm| {
                if node == NodeId::Track(0) {
                    let frame = frame as usize - 256;
                    expected_track[frame..frame + pcm.len()].copy_from_slice(pcm);
                }
            },
            |_| {},
        )
        .unwrap();
    assert!(expected_track.iter().flatten().any(|sample| *sample != 0.0));
    assert!(
        expected_master
            .iter()
            .flatten()
            .any(|sample| *sample != 0.0)
    );

    control.play();
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(capture.available_frames(), output.len());
    capture.seal();
    assert_eq!(capture.read(&mut output), 128);
    assert_eq!(output, expected_track);

    let mut master = control
        .start_bus_capture(FIRST, NodeId::Master, 128)
        .unwrap();
    control.seek(256);
    let mut interleaved = [0.0; 4 * 128];
    assert_eq!(
        memory_operations(|| audio.process_interleaved_with_cue(
            &mut interleaved,
            4,
            [0, 1, 2, 3],
            |sample| sample,
            |_, _, _, output| output.fill([0.5; 2])
        )),
        (0, 0)
    );
    assert_eq!(capture.available_frames(), 0);
    assert!(
        interleaved
            .chunks_exact(4)
            .all(|frame| frame[..2] == [0.5; 2])
    );
    assert_eq!(master.read(&mut output), 128);
    assert_eq!(output, expected_master);
    drop(master);
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
}

#[test]
fn recording_bus_retains_a_128_frame_gap_before_later_audio() {
    let mut renderer = Renderer::prepare(&impulse(), RATE).unwrap();
    renderer.seek(256);
    let (mut control, mut audio) = connect(renderer, FIRST);
    let mut capture = control
        .start_bus_capture(FIRST, NodeId::Master, 128)
        .unwrap();
    control.play();

    let mut prefix = [[0.0; 2]; 128];
    assert_eq!(memory_operations(|| audio.process(&mut prefix)), (0, 0));
    assert!(prefix.iter().flatten().any(|sample| *sample != 0.0));
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 128])),
        (0, 0)
    );
    assert_eq!(capture.fault(), None);

    let mut saved = [[1.0; 2]; 384];
    assert_eq!(capture.read(&mut saved[..160]), 160);
    control.seek(256);
    let mut later = [[0.0; 2]; 128];
    assert_eq!(memory_operations(|| audio.process(&mut later)), (0, 0));
    assert_eq!(capture.read(&mut saved[160..]), 224);
    assert_eq!(saved[..128], prefix);
    assert_eq!(saved[128..256], [[0.0; 2]; 128]);
    assert!(later.iter().flatten().any(|sample| *sample != 0.0));
    assert_eq!(saved[256..], later);
    assert_eq!(capture.dropped_frames(), 128);
    assert_eq!(capture.available_frames(), 0);
}

#[test]
fn recording_bus_keeps_prefix_on_overflow_graph_change_and_output_close() {
    let document = impulse();
    let make_renderer = || {
        let mut renderer = Renderer::prepare(&document, RATE).unwrap();
        renderer.seek(256);
        renderer
    };
    let (mut control, mut audio) = connect(make_renderer(), FIRST);
    let mut capture = control.start_bus_capture(FIRST, NodeId::Master, 5).unwrap();
    assert!(matches!(
        control.start_bus_capture(FIRST, NodeId::Master, 5),
        Err(BusCaptureStartError::Busy)
    ));
    let mut playback = [[0.0; 2]; 128];
    control.play();
    assert_eq!(memory_operations(|| audio.process(&mut playback)), (0, 0));
    assert_eq!(capture.fault(), None);
    assert!(matches!(
        control.start_bus_capture(FIRST, NodeId::Master, 5),
        Err(BusCaptureStartError::Busy)
    ));
    capture.seal();
    let mut saved = [[1.0; 2]; 256];
    assert_eq!(capture.read(&mut saved), 128);
    assert_eq!(saved[..5], playback[..5]);
    assert!(saved[..5].iter().flatten().any(|sample| *sample != 0.0));
    assert_eq!(saved[5..128], [[0.0; 2]; 123]);
    assert_eq!(saved[128..], [[1.0; 2]; 128]);
    assert_eq!(capture.dropped_frames(), 123);

    let mut capture = control
        .start_bus_capture(FIRST, NodeId::Master, 256)
        .unwrap();
    control.seek(256);
    audio.process(&mut playback);
    let next = GraphStamp {
        generation: FIRST.generation + 1,
        revision: 0,
    };
    control.publish(next, make_renderer()).unwrap();
    assert!(matches!(
        control.start_bus_capture(FIRST, NodeId::Master, 5),
        Err(BusCaptureStartError::Stale)
    ));
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 128])),
        (0, 0)
    );
    assert_eq!(capture.fault(), Some(BusCaptureFault::GraphChanged));
    assert_eq!(capture.read(&mut saved), 128);
    assert_eq!(saved[..128], playback);

    let capture = control
        .start_bus_capture(next, NodeId::Master, 256)
        .unwrap();
    drop(audio);
    assert_eq!(capture.fault(), Some(BusCaptureFault::OutputClosed));
}

#[test]
fn session_readiness_survives_snapshot_publication_and_closing() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    audio.process(&mut [[0.0; 2]; 1]);
    let current = control.snapshot_for(FIRST).unwrap();
    assert!(current.session_available);
    assert_eq!(current.scene_readiness, Ok(()));

    let looped = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":1,
            "tracks":[{"type":1, "instrument":{"kind":0}, "sessionSlots":[
                {"scene":0,"lengthBeats":1,"notes":[{"pitch":60,"length":0.5}]}
            ]}],
            // A scene that sets a tempo starts inside the loop (EngineSession.cpp 238-298).
            "session":{"scenes":[{"index":0,"tempo":90}]},
            "transport":{"loopOn":true,"loopStart":0,"loopEnd":1}
        }))
        .unwrap();
    control
        .publish(revision(1), Renderer::prepare(&looped, RATE).unwrap())
        .unwrap();
    assert!(control.snapshot_for(revision(1)).is_none());
    audio.process(&mut [[0.0; 2]; 1]);
    let current = control.snapshot_for(revision(1)).unwrap();
    assert!(current.session_available);
    assert_eq!(current.scene_readiness, Ok(()));
    control.play();
    let launch = control.queue_slot(revision(1), 0, 0).unwrap();
    let mut block = [[0.; 2]; 256];
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            frame: 0
        }
    );
    assert!(block.iter().flatten().any(|sample| sample.abs() > 1e-5));
    drop(audio);
    assert_eq!(
        control.snapshot().scene_readiness,
        Err(SceneError::Unavailable)
    );
}

#[test]
fn capture_active_slots_snapshots_at_dispatch_and_rejects_stale_requests() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    control.play();
    control.queue_slot(FIRST, 0, 0).unwrap();
    audio.process(&mut [[0.0; 2]; 240]);
    assert!(control.poll_session_receipt().is_some());
    assert!(control.poll_session_event().is_some());

    let request = control.capture_active_slots(FIRST).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 32])),
        (0, 0)
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::ActiveSlotsCaptured { frame: 240 }
    );
    let event = control.poll_session_event().unwrap();
    let SessionEventKind::Transition(transition) = event.kind else {
        panic!("missing active slot state: {event:?}");
    };
    assert_eq!(
        (transition.track, transition.scene, transition.frame),
        (0, 0, 240)
    );
    let capture = transition.capture.unwrap();
    assert!((capture.phase() - 0.01).abs() < 1e-9);
    assert_eq!(capture.gain(), 1.0);
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::ActiveSlotSnapshot { frame: 240 }
    );

    let stale = control.capture_active_slots(FIRST).unwrap();
    control.seek(0);
    audio.process(&mut [[0.0; 2]; 32]);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, stale);
    assert_eq!(receipt.outcome, SessionOutcome::Superseded);
    while let Some(event) = control.poll_session_event() {
        assert!(!matches!(
            event.kind,
            SessionEventKind::ActiveSlotSnapshot { .. }
        ));
    }
}

#[test]
fn muting_another_track_keeps_delayed_audio_and_its_compensation() {
    let doc = impulse();
    let version = |mute| {
        let mut m = doc.manifest().clone();
        let dry = m["tracks"][0].clone();
        let mut wet = dry.clone();
        wet["devices"] = json!([{"builtinKind":27, "params":[0,0,0,0,0,0,0,0]}]);
        m["tracks"] = json!([dry, wet, {"type":0, "mute":mute}]);
        doc.with_manifest(m).unwrap()
    };
    let (heard, muted) = (version(false), version(true));
    let mut uninterrupted = renderer(&heard);
    assert_eq!(uninterrupted.main_latency(), 1024);
    let (mut control, mut audio) = connect(renderer(&heard), FIRST);
    control.play();
    let mut peak = 0.0_f32;
    for block in 0..8 {
        if block == 3 {
            publish_version(&mut control, revision(1), &heard, &muted);
        }
        let mut expected = [[0.0; 2]; 256];
        let mut actual = [[0.0; 2]; 256];
        uninterrupted.process(&mut expected);
        assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
        for (a, b) in actual.iter().flatten().zip(expected.iter().flatten()) {
            peak = peak.max(b.abs());
            assert_eq!(a, b, "block {block}");
        }
    }
    assert!(peak > 0.1);
}

#[test]
fn same_generation_gate_publication_keeps_session_phase_without_callback_heap_work() {
    let prepared = |mute, length, mapped| {
        let empty = ProjectDocument::new();
        let mut manifest = empty.manifest().clone();
        manifest["sceneCount"] = json!(1);
        manifest["session"] = json!({"launchQuant":0});
        manifest["tracks"] = json!([{
            "type":1,"mute":mute,"instrument":{"kind":0},
            "sessionSlots":[{"scene":0,"lengthBeats":length,"velocityAmount":1.0,
                "notes":[{"pitch":60,"length":0.01},
                    {"pitch":62,"start":0.016,"length":0.01,"articulation":1}]}]
        }]);
        if mapped {
            manifest["tracks"][0]["articulationMap"] = json!({
                "version":1,"format":"nota-articulation-map",
                "articulations":[{"id":1,"actions":[{"kind":"keyswitch","data1":24,"data2":1}]}]
            });
        }
        empty.with_manifest(manifest).unwrap()
    };
    let mut current = prepared(false, 1.0, false);
    let (mut control, mut audio) = connect(renderer(&current), FIRST);
    control.play();
    control.queue_slot_with_velocity(FIRST, 0, 0, 0.6).unwrap();
    audio.process(&mut [[0.0; 2]; 240]);
    while control.poll_session_receipt().is_some() {}
    while control.poll_session_event().is_some() {}

    for ((revision, frames), expected) in [((1, 80), 240), ((2, 32), 320), ((3, 80), 352)] {
        let stamp = GraphStamp { revision, ..FIRST };
        let next = prepared(revision == 1, 1.0, revision == 3);
        publish_version(&mut control, stamp, &current, &next);
        current = next;
        let request = control.capture_active_slots(stamp).unwrap();
        assert_eq!(
            memory_operations(|| audio.process(&mut [[0.0; 2]; 80][..frames])),
            (0, 0)
        );
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, request);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::ActiveSlotsCaptured { frame: expected }
        );
        let capture = std::iter::from_fn(|| control.poll_session_event())
            .find_map(|event| {
                if let SessionEventKind::Transition(change) = event.kind {
                    assert_eq!((change.track, change.scene, change.frame), (0, 0, expected));
                    change.capture
                } else {
                    None
                }
            })
            .unwrap();
        assert!((capture.phase() - expected as f64 / 24_000.0).abs() < 1e-9);
        assert!((capture.gain() - 0.6).abs() < 1e-6);
    }

    // A slot plays on with another length, as Nota only sets the number on it
    // (session/EngineSessionSlots.cpp 277-292, `setSessionSlotLength`).
    let stamp = revision(4);
    publish_version(&mut control, stamp, &current, &prepared(false, 2.0, false));
    control.capture_active_slots(stamp).unwrap();
    audio.process(&mut [[0.0; 2]; 32]);
    let capture = std::iter::from_fn(|| control.poll_session_event())
        .find_map(|event| match event.kind {
            SessionEventKind::Transition(change) => {
                assert_eq!((change.track, change.scene, change.frame), (0, 0, 432));
                change.capture
            }
            _ => None,
        })
        .unwrap();
    assert!((capture.phase() - 432.0 / 24_000.0).abs() < 1e-9);
    assert!((capture.gain() - 0.6).abs() < 1e-6);
}

#[test]
fn session_publication_keeps_overlapping_notes_on_an_unchanged_external_route() {
    use ndms_engine::{ExternalMidiEvent, ExternalMidiOutput, MidiEventKind};
    use std::sync::Arc;

    struct MidiSink(rtrb::Producer<Option<ExternalMidiEvent>>, Arc<()>);

    impl ExternalMidiOutput for MidiSink {
        fn submit(&mut self, events: &[ExternalMidiEvent], _: f64) {
            for &event in events {
                if matches!(
                    event.kind,
                    MidiEventKind::NoteOn { .. } | MidiEventKind::NoteOff { .. }
                ) {
                    self.0.push(Some(event)).unwrap();
                }
            }
        }

        fn route_identity(&self) -> Option<*const ()> {
            Some(Arc::as_ptr(&self.1))
        }

        fn flush(&mut self) {
            self.0.push(None).unwrap();
        }
    }

    let route = Arc::new(());
    let version = |unrelated| {
        let source = |length| {
            json!({
                "type":1, "instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":1,
                    "notes":[{"pitch":60,"length":length,"velocity":0.8}]}]
            })
        };
        let mut chord = source(0.02);
        chord["midiEffects"] = json!([{"kind":1,"params":[4,7,11,0,0,0,3]}]);
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "sceneCount":1, "session":{"launchQuant":0},
                "transport":{"bpm":120},
                "tracks":[source(0.01),chord,
                    {"type":1,"instrument":{"kind":19},"midiFromTracks":[0,1]},
                    unrelated]
            }))
            .unwrap()
    };
    let prepare = |document: &ProjectDocument, sink| {
        let mut renderer = renderer(document);
        assert!(renderer.connect_external_midi(2, Box::new(MidiSink(sink, Arc::clone(&route)))));
        renderer
    };
    let before = version(json!({"type":0}));
    for edited in [
        json!({"type":0,"mainOutput":-1}),
        json!({"type":0,"mute":true}),
    ] {
        let (sender, mut old_events) = rtrb::RingBuffer::new(16);
        let (mut control, mut audio) = connect(prepare(&before, sender), FIRST);
        let mut frames = [[0.0; 2]; 256];
        control.play();
        control.queue_slot(FIRST, 0, 0).unwrap();
        control.queue_slot(FIRST, 1, 0).unwrap();
        assert_eq!(
            memory_operations(|| audio.process(&mut frames[..120])),
            (0, 0)
        );
        let presses = [
            old_events.pop().unwrap().unwrap(),
            old_events.pop().unwrap().unwrap(),
        ];
        assert!(old_events.is_empty());
        for (track, event) in presses.iter().enumerate() {
            assert_eq!(event.track, track);
            assert!(matches!(
                event.kind,
                MidiEventKind::NoteOn {
                    pitch: 60,
                    velocity,
                    ..
                } if velocity > 0.0
            ));
        }

        let (sender, mut new_events) = rtrb::RingBuffer::new(16);
        let after = version(edited);
        control
            .publish_edit(
                revision(1),
                prepare(&after, sender),
                GraphMap::in_place(&before, &after),
            )
            .unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        assert!(old_events.is_empty());
        let mut presses = presses.to_vec();
        for pitch in [64, 67] {
            let on = new_events.pop().unwrap().unwrap();
            assert_eq!(on.track, 1);
            assert!(
                matches!(on.kind, MidiEventKind::NoteOn { pitch: key, velocity, .. } if key == pitch && velocity > 0.0)
            );
            presses.push(on);
        }
        assert!(
            new_events.is_empty(),
            "no release before the last source ends"
        );

        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        let on = new_events.pop().unwrap().unwrap();
        assert_eq!(on.track, 1);
        assert!(matches!(
            on.kind,
            MidiEventKind::NoteOn {
                pitch: 71,
                velocity,
                ..
            } if velocity > 0.0
        ));
        presses.push(on);
        for press in presses {
            let off = new_events.pop().unwrap().unwrap();
            let MidiEventKind::NoteOn { note_id, pitch, .. } = press.kind else {
                unreachable!();
            };
            assert_eq!(off.track, press.track);
            assert!(
                matches!(off.kind, MidiEventKind::NoteOff { note_id: id, pitch: key, .. } if id == note_id && key == pitch)
            );
        }
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        assert!(new_events.is_empty());
    }
}

#[test]
fn scene_snapshot_tags_only_active_slots_at_one_boundary_without_allocating() {
    let tracks = (0..2)
        .map(|track| {
            let slots = [0, 1].map(|scene| json!({
            "scene":scene, "lengthBeats":1, "notes":[{"pitch":60 + track + scene,"length":0.25}]
        }));
            json!({"type":1,"instrument":{"kind":0},"sessionSlots":slots})
        })
        .collect::<Vec<_>>();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":2,"session":{"launchQuant":1},"tracks":tracks
        }))
        .unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&document, RATE).unwrap(), FIRST);
    control.play();
    control.queue_slot_immediate(FIRST, 0, 0).unwrap();
    control.queue_slot_immediate(FIRST, 1, 1).unwrap();
    audio.process(&mut [[0.0; 2]; 64]);
    while control.poll_session_receipt().is_some() {}
    while control.poll_session_event().is_some() {}

    control.queue_slot(FIRST, 0, 1).unwrap();
    let request = control.snapshot_active_scene(FIRST).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 32])),
        (0, 0)
    );
    assert!(control.poll_session_receipt().is_some());
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SceneSnapshot {
            frame: 64,
            count: 2
        }
    );
    for (track, scene) in [(0, 0), (1, 1)] {
        let event = control.poll_session_event().unwrap();
        assert_eq!(event.stamp, FIRST);
        assert_eq!(
            event.kind,
            SessionEventKind::SceneClip {
                request,
                track,
                scene
            }
        );
    }
    assert!(control.poll_session_event().is_none());

    let mut full = None;
    let pairs = ndms_realtime::SESSION_EVENT_CAPACITY / 2;
    for index in 0..=pairs {
        let queued = if index + 1 == pairs {
            // Two events remain for active clips, but no room for the queued slot.
            control.snapshot_session_launches(FIRST).unwrap()
        } else {
            control.snapshot_active_scene(FIRST).unwrap()
        };
        audio.process(&mut [[0.0; 2]; 1]);
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, queued);
        if receipt.outcome == SessionOutcome::SceneSnapshotFull {
            full = Some(queued);
            break;
        }
        assert!(matches!(
            receipt.outcome,
            SessionOutcome::SceneSnapshot { count: 2, .. }
        ));
    }
    let rejected = full.expect("bounded snapshot queue reaches capacity");
    assert_eq!(control.session_event_loss(), 0);
    while let Some(event) = control.poll_session_event() {
        let SessionEventKind::SceneClip { request, .. } = event.kind else {
            panic!("unexpected Session event: {event:?}");
        };
        assert_ne!(request, rejected);
    }

    let stale = control.snapshot_active_scene(FIRST).unwrap();
    control.seek(0);
    audio.process(&mut [[0.0; 2]; 32]);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, stale);
    assert_eq!(receipt.outcome, SessionOutcome::Superseded);
    while let Some(event) = control.poll_session_event() {
        assert!(!matches!(event.kind, SessionEventKind::SceneClip { .. }));
    }
}

#[test]
fn stopped_audio_tail_survives_clip_edits_and_a_seek() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind": 2}]);
    let document = source.with_manifest(manifest.clone()).unwrap();
    let prepare = |doc| Renderer::prepare(doc, RATE).unwrap();
    let (mut control, mut audio) = connect(prepare(&document), FIRST);
    let (mut reference_control, mut reference) = connect(prepare(&document), FIRST);
    let mut output = [[0.0; 2]; 512];
    let mut expected = output;
    for (control, audio) in [
        (&mut control, &mut audio),
        (&mut reference_control, &mut reference),
    ] {
        control.play();
        assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
        control.stop_at_beat(0.25);
    }

    manifest["tracks"][0]["audioClips"][0]["gain"] = json!(0.5);
    let edited = source.with_manifest(manifest).unwrap();
    publish_version(&mut control, revision(1), &document, &edited);
    let mut heard_tail = false;
    for _ in 0..16 {
        assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
        reference.process(&mut expected);
        assert_eq!(output, expected);
        heard_tail |= output.iter().flatten().any(|sample| sample.abs() > 1e-4);
    }
    assert!(heard_tail);
    assert_eq!(control.snapshot().position, RATE as u64 / 8);
    assert!(!control.snapshot().playing);

    // A seek only moves the playhead. No effect is told of it, so the reverb rings on
    // (Nota RenderLiveMidi.cpp 343-348 and RenderBlockLoop.cpp 443-447).
    control.seek(0);
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    reference.process(&mut expected);
    assert_eq!(output, expected);
    assert!(output.iter().flatten().any(|sample| *sample != 0.0));
    assert_eq!(control.snapshot().position, 0);
}

#[test]
fn a_routing_edit_moves_an_already_held_session_voice_and_its_meter() {
    let version = |sends, length| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "sceneCount": 2,
                "transport": {"bpm": 120},
                "session": {"launchQuant": 0.0625, "scenes": [{"index": 0, "tempo": 90}, {"index": 1, "tempo": 75}]},
                "tracks": [
                    {"type": 1, "mainOutput": -1, "instrument": {"kind": 0}, "sends": sends,
                     "sessionSlots": [{"scene": 0, "lengthBeats": length, "launchMode": 1,
                                       "notes": [{"pitch": 60, "start": 0, "length": 1.0, "velocity": 0.8}]}]},
                    {"type": 2, "returnIndex": 0, "pan": -1.0},
                    {"type": 2, "returnIndex": 1, "pan": 1.0}
                ]
            }))
            .unwrap()
    };
    let (before, after) = (version([1.0, 0.0], 2.0), version([0.0, 1.0], 2.0));
    let mut left = renderer(&before);
    let left_peaks = left.observe_track_peaks();
    assert_eq!(left_peaks.take(), vec![[0.0; 2]; 3]);
    let (mut control, mut audio) = connect(left, FIRST);
    control.play();
    control.queue_scene(FIRST, 0).unwrap();
    let mut frames = [[0.0; 2]; 512];
    audio.process(&mut frames);
    let first = control.snapshot();
    assert_eq!(first.active_scene, Some(0));
    assert_eq!(first.session_bpm, 90.0);
    assert!(first.peak[0] > 0.01 && first.peak[1] < 0.0001);
    let left_levels = left_peaks.take();
    assert!(left_levels[1][0] > 0.01);
    assert_eq!(left_levels[2], [0.0; 2]);

    control.queue_scene(FIRST, 1).unwrap();
    audio.process(&mut frames[..32]);
    let pending = control.snapshot();
    assert_eq!(pending.pending_scene, Some(1));
    let mut right = renderer(&after);
    let right_peaks = right.observe_track_peaks();
    right_peaks.take();
    control
        .publish_edit(revision(1), right, GraphMap::in_place(&before, &after))
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    let moved = control.snapshot();
    assert_eq!(moved.active_scene, Some(0));
    assert_eq!(moved.pending_scene_frame, pending.pending_scene_frame);
    assert_eq!(moved.session_bpm, 90.0);
    assert_eq!(moved.position, pending.position + 512);
    assert!(moved.peak[1] > 0.01 && moved.peak[0] < 0.0001);
    let right_levels = right_peaks.take();
    assert!(right_levels[2][1] > 0.01);
    assert_eq!(right_levels[1], [0.0; 2]);

    control.cancel_scene_if_pending(revision(1), 1).unwrap();
    audio.process(&mut frames[..32]);
    let canceled = control.snapshot();
    assert_eq!(canceled.pending_scene, None);
    assert_eq!(canceled.pending_scene_frame, None);
    assert_eq!(canceled.session_bpm, 90.0);
    assert!(canceled.peak[1] > 0.01);
    let release = control.release_slot(revision(1), 0, 0).unwrap();
    for _ in 0..60 {
        audio.process(&mut frames);
    }
    let receipt = std::iter::from_fn(|| control.poll_session_receipt())
        .find(|receipt| receipt.id == release)
        .unwrap();
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::SlotReleased {
            track: 0,
            scene: 0,
            frame: Some(_),
        }
    ));
    assert_eq!(control.snapshot().peak, [0.0; 2]);

    control.queue_scene(revision(1), 0).unwrap();
    for _ in 0..6 {
        audio.process(&mut frames);
    }
    assert_eq!(control.snapshot().active_scene, Some(0));
    assert!(control.snapshot().peak[1] > 0.01);
    // Nota plays the slot on with its new length (session/EngineSessionSlots.cpp 277-292).
    let longer = version([1.0, 0.0], 3.0);
    publish_version(&mut control, revision(2), &after, &longer);
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    let resized = control.snapshot();
    assert_eq!(resized.active_scene, Some(0));
    assert_eq!(resized.session_bpm, 90.0);
    assert!(resized.peak[0] > 0.01 && resized.peak[1] < 0.0001);
}

#[test]
fn hosted_attach_keeps_the_external_midi_voice_and_its_original_destination() {
    use ndms_engine::{ExternalMidiEvent, ExternalMidiOutput, MidiEventKind};

    struct Sink(rtrb::Producer<Option<MidiEventKind>>);
    impl ExternalMidiOutput for Sink {
        fn submit(&mut self, events: &[ExternalMidiEvent], _: f64) {
            for event in events {
                if matches!(
                    event.kind,
                    MidiEventKind::NoteOn { .. } | MidiEventKind::NoteOff { .. }
                ) {
                    self.0.push(Some(event.kind)).unwrap();
                }
            }
        }

        fn flush(&mut self) {
            self.0.push(None).unwrap();
        }
    }

    let note = json!([{"pitch":60,"start":0,"length":0.02,"velocity":0.8}]);
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "sceneCount": 1, "transport": {"bpm": 120},
            "tracks": [{
                "type": 1, "instrument": {"kind": 19},
                "midiClips": [{"startBeat":0,"lengthBeats":1,"active":true,"notes":note}],
                "sessionSlots": [{"scene":0,"lengthBeats":1,"notes":note}]
            }]
        }))
        .unwrap();
    for session in [false, true] {
        let prepare = |rate| Renderer::prepare(&document, rate).unwrap();
        let (send, mut events) = rtrb::RingBuffer::new(16);
        let mut old = prepare(RATE);
        assert!(old.connect_external_midi(0, Box::new(Sink(send))));
        let (mut control, mut audio) = connect(old, FIRST);
        control.play();
        if session {
            control.queue_slot_immediate(FIRST, 0, 0).unwrap();
        }
        audio.process(&mut [[0.0; 2]; 64]);
        let Some(MidiEventKind::NoteOn {
            note_id, pitch: 60, ..
        }) = events.pop().unwrap()
        else {
            panic!("one sounding note before attach");
        };
        assert!(events.is_empty());

        let rejected = control.request_hosted_attach(FIRST).unwrap();
        assert!(matches!(
            control.publish_hosted_attach(rejected, prepare(44_100)),
            Err(PublishError::SampleRateMismatch)
        ));
        audio.process(&mut [[0.0; 2]; 32]);
        assert!(
            events.is_empty(),
            "a rejected attach must leave the note sounding"
        );

        let accepted = control.request_hosted_attach(FIRST).unwrap();
        let receipt = control
            .publish_hosted_attach(accepted, prepare(RATE))
            .unwrap();
        assert_eq!(receipt.outcome(), None);
        assert_eq!(
            memory_operations(|| audio.process(&mut [[0.0; 2]; 512])),
            (0, 0)
        );
        assert_eq!(
            receipt.outcome(),
            Some(ndms_realtime::HostedAttachOutcome::Applied)
        );
        assert!(control.snapshot().playing);
        assert_eq!(control.snapshot().stamp, FIRST);
        assert!(matches!(
            events.pop().unwrap(),
            Some(MidiEventKind::NoteOff { note_id: released, pitch: 60, .. }) if released == note_id
        ));
        assert!(
            events.is_empty(),
            "no flush or replay on the original destination"
        );
    }
}

#[test]
fn an_external_midi_cable_edit_chases_sounded_voices_and_keeps_pending_strum_time() {
    check_cable_chase(false);
}

#[test]
fn routing_keeps_the_new_scope_and_the_sounding_notes_for_a_later_cable_change() {
    check_cable_chase(true);
}

fn check_cable_chase(with_routing: bool) {
    use ndms_engine::{
        ExternalMidiEvent as MidiEvent, ExternalMidiLive, ExternalMidiOutput, MidiEventKind,
    };

    struct NoteOns(rtrb::Producer<(u64, u8)>);

    impl ExternalMidiOutput for NoteOns {
        fn submit(&mut self, _: &[MidiEvent], _: f64) {}
        fn flush(&mut self) {}

        fn submit_at(&mut self, events: &[MidiEvent], _: f64, start: u64, _: ExternalMidiLive<'_>) {
            for event in events {
                if let MidiEventKind::NoteOn {
                    pitch, velocity, ..
                } = event.kind
                    && velocity > 0.0
                {
                    self.0
                        .push((start + u64::from(event.frame_offset), pitch))
                        .unwrap();
                }
            }
        }
    }

    let version = |sources: &[usize]| {
        ProjectDocument::new().with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[
                {"type":1, "instrument":{"kind":18}, "midiEffects":[{"kind":1, "params":[4,7,11,0,0,0,30,1,0,0,0,0,0,0,0,0,1,1,1,0,0,0,0,0,0]}],
                 "midiClips":[{"startBeat":0,"lengthBeats":8,"active":true,
                               "notes":[{"pitch":60,"start":0,"length":2,"velocity":0.8}]}]},
                {"type":1, "instrument":{"kind":0}},
                {"type":1, "instrument":{"kind":19}, "midiFromTracks":sources}
            ]
        })).unwrap()
    };
    let prepare = |sources: &[usize]| {
        let mut renderer = renderer(&version(sources));
        let (tx, rx) = rtrb::RingBuffer::new(16);
        assert!(renderer.connect_external_midi(2, Box::new(NoteOns(tx))));
        let instruments = renderer.observe_instruments().unwrap().unwrap();
        (renderer, rx, instruments)
    };

    let map = |old: &[usize], next: &[usize]| GraphMap::in_place(&version(old), &version(next));
    let (before, mut silent, _) = prepare(&[]);
    let (mut control, mut audio) = connect(before, FIRST);
    let mut frames = [[0.0; 2]; 128];
    control.play();
    for _ in 0..16 {
        audio.process(&mut frames);
    }
    assert!(silent.pop().is_err());

    let mut scope = [0.0; 32];
    if with_routing {
        let (replacement, _unused, readback) = prepare(&[]);
        control
            .publish_edit(revision(1), replacement, map(&[], &[]))
            .unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        assert!(
            readback.scope(0, &mut scope) > 23 && scope[23] > -100.0,
            "replacement Twin should receive scope samples"
        );
    }
    let (connected, mut notes, instruments) = prepare(&[0, 1]);
    control
        .publish_edit(revision(2), connected, map(&[], &[0, 1]))
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    scope.fill(0.0);
    assert!(instruments.scope(0, &mut scope) > 23);
    assert!(
        scope[23] > -100.0,
        "the replacement Twin scope still receives audio"
    );
    let start = if with_routing { 2176 } else { 2048 };
    assert_eq!(notes.pop().unwrap(), (start, 60));
    assert_eq!(notes.pop().unwrap(), (start, 64));
    assert!(notes.pop().is_err());

    let (reordered, mut notes, _) = prepare(&[1, 0]);
    control
        .publish_edit(revision(3), reordered, map(&[0, 1], &[1, 0]))
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    for _ in 0..18 {
        audio.process(&mut frames);
    }
    assert_eq!(notes.pop().unwrap(), (2880, 67));
    assert_eq!(notes.pop().unwrap(), (4320, 71));
    assert!(notes.pop().is_err());
}

#[test]
fn external_route_edits_keep_accepted_note_and_pedal_releases_from_continued_graphs() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let version = |sources: [usize; 2]| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[
                    {"type":1, "instrument":{"kind":6}},
                    {"type":1, "instrument":{"kind":6}},
                    {"type":1, "instrument":{"kind":19}, "midiFromTracks":sources}
                ]
            }))
            .unwrap()
    };
    let map = |old, next| GraphMap::in_place(&version(old), &version(next));
    let prepare = |sources: [usize; 2]| {
        let mut renderer = renderer(&version(sources));
        let readback = renderer.observe_instruments().unwrap().unwrap();
        (renderer, readback)
    };
    let wire = |track, kind| {
        LiveMidiEvent::new(MidiWireEvent {
            track,
            kind,
            frame_offset: 0,
            role: 0,
            channel: 0,
        })
    };
    let (first, _) = prepare([0, 1]);
    let (mut control, mut audio) = connect(first, FIRST);
    control.play();
    for revision in (1..4).map(revision) {
        let (graph, _) = prepare([0, 1]);
        control.publish(revision, graph).unwrap();
    }
    let (last, readback) = prepare([0, 1]);
    control.publish(revision(4), last).unwrap();
    let mut frames = [[0.0; 2]; 128];
    audio.process(&mut frames);
    assert_eq!(control.snapshot().stamp, revision(4));
    let note_on = |track, pitch| {
        wire(
            track,
            LiveMidiKind::NoteOn {
                note_id: (1 << 63) | u64::from(pitch),
                pitch,
                velocity: 100.0 / 127.0,
            },
        )
    };
    let note_off = |track, pitch| {
        wire(
            track,
            LiveMidiKind::NoteOff {
                note_id: (1 << 63) | u64::from(pitch),
                pitch,
                velocity: 0,
            },
        )
    };
    let pedal = |value| {
        wire(
            1,
            LiveMidiKind::ControlChange {
                controller: 64,
                value,
            },
        )
    };
    control
        .enqueue_live_midi(revision(4), &[note_on(0, 60), note_on(1, 64), pedal(127)])
        .unwrap();
    audio.process(&mut frames);
    assert_eq!(readback.sounding_notes(0), Some([1 << 60, 0]));
    assert_eq!(readback.sounding_notes(1), Some([0, 1]));
    assert_eq!(control.delivered_controller(1, 64), Some(1.0));

    control
        .enqueue_live_midi(revision(4), &[note_off(0, 60)])
        .unwrap();
    let (second, _) = prepare([1, 0]);
    control
        .publish_edit(revision(5), second, map([0, 1], [1, 0]))
        .unwrap();
    control
        .enqueue_live_midi(revision(5), &[note_off(1, 64), pedal(0), note_on(1, 65)])
        .unwrap();
    let (third, readback) = prepare([0, 1]);
    control
        .publish_edit(revision(6), third, map([1, 0], [0, 1]))
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(control.snapshot().stamp, revision(4));
    assert_eq!(control.live_midi_stats().stale_batches, 0);
    assert_eq!(control.reclaim(), 4);
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(control.snapshot().stamp, revision(6));
    assert_eq!(readback.sounding_notes(0), Some([0; 2]));
    // Nota queues live input without a snapshot, so an edit never drops a key press
    // (recording/EngineRecordingMidi.cpp 62-80 and render/RenderLiveMidi.cpp 559).
    assert_eq!(readback.sounding_notes(1), Some([0, 1 << (65 - 64)]));
    assert_eq!(control.delivered_controller(1, 64), Some(0.0));
    assert_eq!(control.live_midi_stats().stale_batches, 0);
}

#[test]
fn session_clock_capture_reports_applied_tempos_and_initial_snapshot_without_allocating() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    control.play();
    audio.process(&mut [[0.; 2]; 1]);
    let first = control.start_session_pass(FIRST).unwrap();
    control.queue_scene(FIRST, 1).unwrap();
    control.cancel_scene(FIRST).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.; 2]; 255])),
        (0, 0)
    );
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::PassStarted { request, clock }
            if request == first.id() && clock.frame == 1 && clock.bpm() == 120.
    ));
    assert!(control.poll_session_event().is_none());
    assert_eq!(control.snapshot().session_bpm, 120.0);

    control.queue_scene(FIRST, 1).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.; 2]; 704])),
        (0, 0)
    );
    let change = control.poll_session_event().unwrap();
    let SessionEventKind::Tempo(tempo) = change.kind else {
        panic!("missing tempo step")
    };
    assert_eq!(change.stamp, FIRST);
    assert_eq!(tempo.frame, 480);
    // Transport.h 47-59: sample 480 at the scene's 90 BPM.
    assert!((tempo.beat() - 0.015).abs() < 1e-9);
    assert_eq!(tempo.bpm(), 90.);
    assert!(matches!(control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(t) if t.frame == 480 && t.started && t.scene == 1));
    assert!(control.poll_session_event().is_none());
    let pass = control.start_session_pass(FIRST).unwrap();
    drop(first);
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::PassStarted { request, clock }
            if request == pass.id() && clock.frame == 960 && clock.bpm() == 90.
                && (clock.beat() - 0.03).abs() < 1e-9
    ));
    assert!(matches!(control.poll_session_event().unwrap().kind,
        SessionEventKind::Transition(t) if t.frame == 960 && t.started && t.scene == 1));
    assert!(control.poll_session_event().is_none());
    assert_eq!(control.session_event_loss(), 0);
}

#[test]
fn first_callback_captures_synchronous_scene_tempo_only_for_a_live_pass() {
    for live in [true, false] {
        let (mut control, mut audio) = connect(session_renderer(), FIRST);
        control.play();
        let mut pass = Some(control.start_session_pass(FIRST).unwrap());
        if !live {
            drop(pass.take());
        }
        control.queue_scene(FIRST, 1).unwrap();
        assert_eq!(
            memory_operations(|| audio.process(&mut [[0.; 2]; 16])),
            (0, 0)
        );
        assert_eq!(control.snapshot().session_bpm, 90.);
        if live {
            assert!(matches!(
                control.poll_session_event().unwrap().kind,
                SessionEventKind::PassStarted { clock, .. } if clock.frame == 0 && clock.bpm() == 120.
            ));
            assert!(matches!(control.poll_session_event().unwrap().kind,
                SessionEventKind::Tempo(change) if change.frame == 0 && change.beat() == 0. && change.bpm() == 90.));
        }
        assert!(matches!(control.poll_session_event().unwrap().kind,
            SessionEventKind::Transition(t) if t.started && t.scene == 1));
        assert!(control.poll_session_event().is_none());
        assert_eq!(control.session_event_loss(), 0);
    }
}

#[test]
fn midi_slot_length_publication_preserves_active_phase_and_pending_launch_without_heap_work() {
    let version = |length| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "sceneCount":2,
                "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
                    {"scene":0,"quant":0,"lengthBeats":length,"notes":[{"pitch":60,"length":0.125}]},
                    {"scene":1,"quant":2,"lengthBeats":1.0,"notes":[{"pitch":64,"length":0.125}]}
                ]}]
            }))
            .unwrap()
    };
    let (long, short) = (version(0.5), version(0.25));
    let (mut control, mut audio) = connect(renderer(&long), FIRST);
    control.play();
    control.queue_slot(FIRST, 0, 0).unwrap();
    let mut pcm = [[0.; 2]; 256];
    for _ in 0..35 {
        audio.process(&mut pcm);
    }
    audio.process(&mut pcm[..40]);
    let queued = control.queue_slot(FIRST, 0, 1).unwrap();
    audio.process(&mut []);
    let outcome = std::iter::from_fn(|| control.poll_session_receipt())
        .find(|receipt| receipt.id == queued)
        .unwrap()
        .outcome;
    assert_eq!(
        outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 1,
            frame: 48_000
        }
    );

    for (number, old, next, phase) in [(1, &long, &short, 125), (2, &short, &long, 376)] {
        let stamp = revision(number);
        publish_version(&mut control, stamp, old, next);
        let request = control.read_slot(stamp, 0).unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut pcm[..24])), (0, 0));
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, request);
        assert!(matches!(receipt.outcome, SessionOutcome::SlotState {
            track:0, pending:Some(1), active:Some(0), position_millibeats:Some(actual), ..
        } if actual == phase));
    }
    for _ in 0..153 {
        audio.process(&mut pcm);
    }
    let stamp = revision(2);
    let request = control.read_slot(stamp, 0).unwrap();
    audio.process(&mut []);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::SlotState {
            track: 0,
            pending: None,
            active: Some(1),
            ..
        }
    ));
}

#[test]
fn folding_a_device_keeps_the_wet_tail_sample_exact_without_callback_heap_activity() {
    let source = impulse();
    let mut manifest = source.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind": 2}]);
    let prepare =
        |manifest| Renderer::prepare(&source.with_manifest(manifest).unwrap(), RATE).unwrap();
    let (mut control, mut audio) = connect(prepare(manifest.clone()), FIRST);
    let (mut unchanged, mut reference) = connect(prepare(manifest.clone()), FIRST);
    let mut output = [[0.0; 2]; 512];
    let mut expected = output;
    control.play();
    unchanged.play();
    audio.process(&mut output);
    reference.process(&mut expected);
    control.publish_device_fold(revision(1)).unwrap();
    let mut heard_tail = false;
    for _ in 0..16 {
        assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
        reference.process(&mut expected);
        assert_eq!(output, expected);
        heard_tail |= output.iter().flatten().any(|sample| sample.abs() > 1e-4);
    }
    assert!(heard_tail);
}

#[test]
fn hosted_attach_preserves_stopped_track_and_master_tails_without_callback_heap_activity() {
    for on_master in [false, true] {
        let source = impulse();
        let mut manifest = source.manifest().clone();
        let strip = if on_master {
            &mut manifest["master"]
        } else {
            &mut manifest["tracks"][0]
        };
        strip["devices"] = json!([{"builtinKind": 2}]);
        let document = source.with_manifest(manifest).unwrap();
        let prepare = || Renderer::prepare(&document, RATE).unwrap();
        let (mut control, mut audio) = connect(prepare(), FIRST);
        let (mut reference_control, mut reference) = connect(prepare(), FIRST);
        let mut output = [[0.0; 2]; 512];
        let mut expected = output;
        for (control, audio) in [
            (&mut control, &mut audio),
            (&mut reference_control, &mut reference),
        ] {
            control.play();
            audio.process(&mut output);
            control.stop_at_beat(0.25);
            audio.process(&mut []);
        }

        let attach = control.request_hosted_attach(FIRST).unwrap();
        let receipt = control.publish_hosted_attach(attach, prepare()).unwrap();
        let mut heard_tail = false;
        for block in 0..16 {
            assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
            reference.process(&mut expected);
            heard_tail |= expected.iter().flatten().any(|sample| sample.abs() > 1e-4);
            assert!(
                output == expected,
                "tail changed in block {block} (master {on_master})"
            );
        }
        assert_eq!(
            receipt.outcome(),
            Some(ndms_realtime::HostedAttachOutcome::Applied)
        );
        assert!(heard_tail, "reference tail was silent (master {on_master})");
        assert!(!control.snapshot().playing);
    }
}

#[test]
fn fold_and_routing_keep_arrangement_and_live_notes_without_retriggering_or_allocating() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
    let document = {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"type":1, "instrument":{"kind":0},
                    "midiEffects":[{"kind":4}],
                    "midiClips":[{"startBeat":0,"lengthBeats":8,"active":true,
                        "notes":[{"pitch":60,"start":0,"length":2,"velocity":0.8}]}]}]
            }))
            .unwrap()
    };
    let prepare = || renderer(&document);
    let wire = |kind| {
        LiveMidiEvent::new(MidiWireEvent {
            track: 0,
            kind,
            frame_offset: 0,
            role: 0,
            channel: 0,
        })
    };
    let note_id = (1 << 63) | 64;
    let press = wire(LiveMidiKind::NoteOn {
        note_id,
        pitch: 64,
        velocity: 0.75,
    });
    let release = wire(LiveMidiKind::NoteOff {
        note_id,
        pitch: 64,
        velocity: 0,
    });
    let (mut control, mut audio) = connect(prepare(), FIRST);
    let (mut unchanged, mut reference) = connect(prepare(), FIRST);
    let mut out = [[0.0; 2]; 128];
    let mut expected = out;
    for port in [&mut control, &mut unchanged] {
        port.play();
        port.enqueue_live_midi(FIRST, &[press]).unwrap();
    }
    for block in 0..450 {
        if block == 17 {
            control.publish_device_fold(revision(1)).unwrap();
        }
        if block == 31 {
            publish_version(&mut control, revision(2), &document, &document);
        }
        if block == 60 {
            control.enqueue_live_midi(revision(2), &[release]).unwrap();
            unchanged.enqueue_live_midi(FIRST, &[release]).unwrap();
        }
        assert_eq!(memory_operations(|| audio.process(&mut out)), (0, 0));
        reference.process(&mut expected);
        if block == 16 {
            assert!(expected.iter().flatten().any(|s| s.abs() > 0.01));
        }
        if let Some(frame) = out.iter().zip(expected.iter()).position(|(a, b)| a != b) {
            panic!(
                "block {block}, frame {frame}: {:?} != {:?}",
                out[frame], expected[frame]
            );
        }
    }
    assert_eq!(control.snapshot().stamp, revision(2));
}

#[test]
fn fold_preserves_queued_launch_but_cannot_skip_a_rejected_audio_edit() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    control.play();
    audio.process(&mut [[0.0; 2]; 1]);
    let launch = control.queue_scene(FIRST, 0).unwrap();
    for index in 1..=8 {
        control.publish_device_fold(revision(index)).unwrap();
    }
    assert_eq!(control.snapshot().stamp, revision(8));
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.0; 2]; 64])),
        (0, 0)
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert_eq!(receipt.stamp, FIRST);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::Queued { scene: 0, .. }
    ));
    assert_eq!(control.snapshot().pending_scene, Some(0));
    let song = session_document(120);
    for index in 9..=12 {
        publish_version(&mut control, revision(index), &song, &song);
    }
    assert_eq!(
        control.publish_edit(
            revision(13),
            session_renderer(),
            GraphMap::in_place(&song, &song)
        ),
        Err(PublishError::Full)
    );
    assert_eq!(
        control.publish_device_fold(revision(14)),
        Err(PublishError::Stale)
    );
    assert_eq!(
        control.publish_device_fold(GraphStamp {
            generation: 2,
            revision: 13
        }),
        Err(PublishError::Stale)
    );
    assert_eq!(control.snapshot().stamp, revision(8));
    audio.process(&mut [[0.0; 2]; 64]);
    assert_eq!(control.snapshot().stamp, revision(12));
    publish_version(&mut control, revision(14), &song, &song);
    let delayed = control.queue_scene(revision(14), 1).unwrap();
    control.publish_device_fold(revision(15)).unwrap();
    audio.process(&mut [[0.0; 2]; 64]);
    assert!(control.poll_session_receipt().is_none());
    assert_eq!(control.reclaim(), 4);
    // The snapshot cannot claim an enqueued sound change until the audio side receives it.
    assert_eq!(control.snapshot().stamp, revision(12));
    audio.process(&mut [[0.0; 2]; 64]);
    assert_eq!(control.snapshot().stamp, revision(15));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, delayed);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::Queued { scene: 1, .. }
    ));
    drop(audio);
    assert_eq!(
        control.publish_device_fold(revision(16)),
        Err(PublishError::Closed)
    );
}

#[test]
fn routing_at_the_exact_loop_boundary_preserves_the_pending_release() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "transport":{"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":1},
            "tracks":[{"type":1,"instrument":{"kind":0},"midiClips":[
                {"startBeat":0,"lengthBeats":4,"active":true,"notes":[
                    {"pitch":60,"start":0.5,"length":1.0,"velocity":0.9}
                ]}
            ]}]
        }))
        .unwrap();
    let prepare = || Renderer::prepare(&doc, RATE).unwrap();
    let (mut control, mut audio) = connect(prepare(), FIRST);
    let (mut unchanged, mut reference) = connect(prepare(), FIRST);
    control.play();
    unchanged.play();
    let mut out = [[0.0; 2]; 240];
    let mut expected = out;
    for _ in 0..100 {
        audio.process(&mut out);
        reference.process(&mut expected);
    }
    assert_eq!(control.snapshot().position, 0);
    assert!(out.iter().flatten().any(|s| s.abs() > 0.001));
    publish_version(&mut control, revision(1), &doc, &doc);
    for block in 0..50 {
        assert_eq!(memory_operations(|| audio.process(&mut out)), (0, 0));
        reference.process(&mut expected);
        assert!(
            out == expected,
            "different release after wrap at block {block}"
        );
    }
}

#[test]
fn folding_keeps_session_tempo_and_transitions_on_the_recording_pass() {
    let (mut control, mut audio) = connect(session_renderer(), FIRST);
    control.play();
    audio.process(&mut [[0.; 2]; 1]);
    let pass = control.start_session_pass(FIRST).unwrap();
    control.publish_device_fold(revision(1)).unwrap();
    audio.process(&mut [[0.; 2]; 255]);
    let start = control.poll_session_event().unwrap();
    assert_eq!(start.stamp, FIRST);
    assert!(matches!(start.kind,SessionEventKind::PassStarted{request,..} if request==pass.id()));
    control.queue_scene(revision(1), 1).unwrap();
    control.publish_device_fold(revision(2)).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.; 2]; 704])),
        (0, 0)
    );
    let step = control.poll_session_event().unwrap();
    assert!(
        matches!(step.kind,SessionEventKind::Tempo(tempo) if tempo.frame==480 && tempo.bpm()==90.0)
    );
    assert_eq!(step.stamp, FIRST);
    let slot = control.poll_session_event().unwrap();
    assert!(
        matches!(slot.kind,SessionEventKind::Transition(change) if change.started && change.scene==1)
    );
    assert_eq!(slot.stamp, FIRST);
    assert!(control.poll_session_event().is_none());

    let snapshot = control.snapshot_active_scene(revision(2)).unwrap();
    control.publish_device_fold(revision(3)).unwrap();
    audio.process(&mut []);
    let clip = control.poll_session_event().unwrap();
    assert!(matches!(clip.kind,SessionEventKind::SceneClip{request,..} if request==snapshot));
    assert_eq!(clip.stamp, revision(2));
    control.publish(revision(4), session_renderer()).unwrap();
    audio.process(&mut []);
    let end = control.poll_session_event().unwrap();
    assert!(matches!(end.kind, SessionEventKind::GraphReplaced{next,..} if next==revision(4)));
    assert_eq!(end.stamp, FIRST);
    control.queue_scene(revision(4), 1).unwrap();
    audio.process(&mut [[0.; 2]; 1024]);
    while let Some(event) = control.poll_session_event() {
        assert_eq!(event.stamp, revision(4));
        assert!(!matches!(event.kind, SessionEventKind::Tempo(_)));
    }
    drop(pass);
}
