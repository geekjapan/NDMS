// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, PublishError, SessionEventKind, SessionOutcome, connect};
use serde_json::json;

#[test]
fn newly_recorded_slot_relaunches_now_and_follows_at_its_own_quantum() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "transport": {"bpm":120},
            "session": {"launchQuant":4},
            "tracks": [{
                "type":1,"instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}]
            },{
                "type":1,"instrument":{"kind":0},
                "sessionSlots":[{"scene":1,"lengthBeats":4,"notes":[]}]
            }]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
    let mut block = [[0.0; 2]; 128];
    control.play();
    audio.process(&mut block);

    let launch = control.queue_slot_immediate(stamp, 0, 0).unwrap();
    audio.process(&mut block);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            frame: 128
        }
    );

    let follow = control.queue_landing_scene(stamp, 1, Some(8.0)).unwrap();
    audio.process(&mut block);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, follow);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Queued {
            scene: 1,
            frame: 192_000
        }
    );
    while control.snapshot().position < 192_000 {
        audio.process(&mut block);
    }
    assert_eq!(control.snapshot().pending_scene, Some(1));
    audio.process(&mut block);
    assert_eq!(control.snapshot().active_scene, Some(1));
    assert_eq!(control.snapshot().pending_scene, None);
}

#[test]
fn retake_boundary_stops_only_at_the_reserved_quantum() {
    use ndms_engine::SceneError;

    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "transport": {"bpm":120},
            "session": {"launchQuant":4},
            "tracks": [{
                "type":1,"armed":true,"instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}]
            }]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let boundary = 96_000;
    for (name, callback_frame) in [("on time", 95_992), ("cancel", 95_992), ("late", 96_008)] {
        let (mut control, mut callback) =
            connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
        control.seek(callback_frame - 8);
        control.play();
        callback.process(&mut []);
        control.queue_slot_immediate(stamp, 0, 0).unwrap();
        callback.process(&mut [[0.0; 2]; 8]);
        assert_eq!(control.snapshot().position, callback_frame);
        assert!(control.snapshot().session_slots_active);
        while control.poll_session_receipt().is_some() {}
        while control.poll_session_event().is_some() {}

        let request = control
            .queue_recording_boundary(stamp, 0, 1, Some(boundary))
            .unwrap();
        if name == "cancel" {
            control.cancel_slot_if_pending(stamp, 0, 1).unwrap();
        }
        assert!(control.recording_boundary_outcome(request).is_none());
        callback.process(&mut [[0.0; 2]; 16]);
        assert_eq!(control.poll_session_receipt().unwrap().id, request);
        let outcome = if name == "late" {
            SessionOutcome::Rejected(SceneError::RecordingBoundaryMissed)
        } else {
            SessionOutcome::SlotQueued {
                track: 0,
                scene: 1,
                frame: boundary,
            }
        };
        assert_eq!(
            control.recording_boundary_outcome(request),
            Some(outcome),
            "{name}"
        );
        let audible_stop = std::iter::from_fn(|| control.poll_session_event()).find_map(|event| {
            match event.kind {
                SessionEventKind::Transition(change) if !change.started && change.scene == 0 => {
                    Some(change.frame)
                }
                _ => None,
            }
        });
        assert_eq!(
            audible_stop,
            (name == "on time").then_some(boundary),
            "{name}"
        );
        assert_eq!(
            control.snapshot().session_slots_active,
            name != "on time",
            "{name}"
        );
    }
}

#[test]
fn hosted_attach_resumes_after_a_recording_boundary_receipt() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 1,
            "tracks": [{"type": 1, "armed": true, "instrument": {"kind": 0}}]
        }))
        .unwrap();
    let renderer = || Renderer::prepare(&project, 48_000).unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let mut block = [[0.0; 2]; 64];
    control.play();
    audio.process(&mut block);

    let request = control.queue_recording_boundary(stamp, 0, 0, None).unwrap();
    assert!(matches!(
        control.request_hosted_attach(stamp),
        Err(PublishError::Recording)
    ));
    audio.process(&mut block);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            ..
        }
    ));

    let attach = control.request_hosted_attach(stamp).unwrap();
    control.publish_hosted_attach(attach, renderer()).unwrap();
    audio.process(&mut block);
    assert!(
        std::iter::from_fn(|| control.poll_session_event()).any(|event| {
            matches!(event.kind, SessionEventKind::GraphReplaced { next, .. } if next == stamp)
        })
    );
    assert_eq!(
        control.recording_boundary_outcome(request),
        Some(receipt.outcome)
    );
}

#[test]
fn hosted_attach_cannot_interrupt_a_session_pass() {
    let project = ProjectDocument::new();
    let renderer = || Renderer::prepare(&project, 48_000).unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let attach = control.request_hosted_attach(stamp).unwrap();
    let pass = control.start_session_pass(stamp).unwrap();

    assert!(matches!(
        control.request_hosted_attach(stamp),
        Err(PublishError::Recording)
    ));
    let mut block = [[0.0; 2]; 64];
    audio.process(&mut block);
    assert_eq!(control.poll_session_receipt().unwrap().id, pass.id());
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::PassStarted { request, .. } if request == pass.id()
    ));
    assert!(matches!(
        control.publish_hosted_attach(attach, renderer()),
        Err(PublishError::Recording)
    ));
    audio.process(&mut block);
    assert!(control.poll_session_event().is_none());

    drop(pass);
    let attach = control.request_hosted_attach(stamp).unwrap();
    control.publish_hosted_attach(attach, renderer()).unwrap();
    audio.process(&mut block);
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::GraphReplaced { next, .. } if next == stamp
    ));
}
