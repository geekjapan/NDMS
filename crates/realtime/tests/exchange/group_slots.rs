// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_realtime::SessionPlayback as Live;

fn document(extra_member: serde_json::Value) -> ProjectDocument {
    let slots = [0, 1].map(|scene| {
        json!({"scene":scene,"lengthBeats":4,"loop":true,"notes":[{"pitch":60,"length":0.25}]})
    });
    let leaf =
        |group| json!({"type":1,"groupId":group,"instrument":{"kind":0},"sessionSlots":slots});
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":2,"transport":{"bpm":120},"session":{"launchQuant":1},
            "tracks":[{"type":3}, {"type":3,"groupId":0}, leaf(0), leaf(1), leaf(-1), extra_member]
        }))
        .unwrap()
}

fn slot(
    control: &mut ndms_realtime::Control,
    track: usize,
    pending: Option<usize>,
    active: Option<usize>,
) {
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotState { track: id, pending: waiting, active: playing, .. }
            if id == track && waiting == pending && playing == active
    ));
}

#[test]
fn group_slot_launch_and_stop_alter_only_the_descendants_in_one_callback_request() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);

    let launch = control.queue_slot_group(FIRST, 0, 1).unwrap();
    for track in [1, 2, 3, 4, 5] {
        control.read_slot(FIRST, track).unwrap();
    }
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert!(!control.snapshot().playing);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::SlotGroupQueued { .. }
    ));
    assert!(!control.play_after_group_launch(FIRST));
    assert!(control.snapshot().session_slots_active);
    slot(&mut control, 1, None, None);
    slot(&mut control, 2, Some(1), None);
    slot(&mut control, 3, Some(1), None);
    slot(&mut control, 4, None, None);
    slot(&mut control, 5, None, None);
    assert!(control.poll_session_receipt().is_none());
    assert!(control.play_after_group_launch(FIRST));

    control.queue_slot_immediate(FIRST, 4, 0).unwrap();
    let mut block = [[0.0; 2]; 256];
    for _ in 0..96 {
        audio.process(&mut block);
    }
    assert!(control.snapshot().playing);
    control.poll_session_receipt().unwrap();
    for track in [2, 3, 4] {
        control.read_slot(FIRST, track).unwrap();
    }
    audio.process(&mut []);
    slot(&mut control, 2, None, Some(1));
    slot(&mut control, 3, None, Some(1));
    slot(&mut control, 4, None, Some(0));

    let stop = control.stop_slot_group(FIRST, 0).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, stop);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::SlotGroupStopped { .. }
    ));
    for _ in 0..96 {
        audio.process(&mut block);
    }
    for track in [2, 3, 4] {
        control.read_slot(FIRST, track).unwrap();
    }
    audio.process(&mut []);
    slot(&mut control, 2, None, None);
    slot(&mut control, 3, None, None);
    slot(&mut control, 4, None, Some(0));
}

#[test]
fn group_slot_empty_audio_lane_does_not_block_midi_or_start_the_arrangement() {
    let doc = document(json!({"type":0, "groupId":1}));
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][4]["midiClips"] = json!([{
        "startBeat":0,"lengthBeats":4,"active":true,
        "notes":[{"pitch":72,"start":0,"length":2,"velocity":0.8}]
    }]);
    let doc = doc.with_manifest(manifest).unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control.seek(1);
    audio.process(&mut []);
    control.stop_slot_group(FIRST, 0).unwrap();
    control.queue_slot_group(FIRST, 0, 1).unwrap();
    for track in [2, 3, 4, 5] {
        control.read_slot(FIRST, track).unwrap();
    }
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotGroupStopped { .. }
    ));
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotGroupQueued { .. }
    ));
    slot(&mut control, 2, Some(1), None);
    slot(&mut control, 3, Some(1), None);
    slot(&mut control, 4, None, None);
    slot(&mut control, 5, None, None);
    assert!(control.play_after_group_launch(FIRST));
    let mut block = [[0.0; 2]; 128];
    audio.process(&mut block);
    assert!(block.iter().all(|frame| *frame == [0.0; 2]));
    assert!(control.snapshot().session_slots_active);
    control.return_to_arrangement(FIRST).unwrap();
    audio.process(&mut block);
    assert!(block.iter().flatten().any(|v| *v != 0.0));
}

#[test]
fn group_slot_stop_or_cancel_before_ack_cannot_start_playback() {
    let doc = document(json!({"type":0, "groupId":1}));
    for action in 0..4 {
        let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
        control.queue_slot_group(FIRST, 0, 1).unwrap();
        if action == 3 {
            audio.process(&mut []);
        }
        match action {
            0 | 3 => control.cancel_slot_if_pending(FIRST, 0, 1),
            1 => control.stop_slot_group(FIRST, 0),
            _ => control.stop_all_session(FIRST),
        }
        .unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
        assert!(matches!(
            control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::SlotGroupQueued { .. }
        ));
        assert!(!control.play_after_group_launch(FIRST));
        control.poll_session_receipt().unwrap();
        assert!(!control.play_after_group_launch(FIRST));
        audio.process(&mut [[0.0; 2]; 128]);
        assert!(!control.snapshot().playing);
        assert!(!control.snapshot().session_slots_active);
    }
}

#[test]
fn group_slot_rejection_preserves_prior_launches_and_never_starts_transport() {
    let doc = document(json!({"type":0,"groupId":1}));
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control.queue_slot(FIRST, 2, 0).unwrap();
    control.queue_slot_group(FIRST, 0, 2).unwrap();
    control.read_slot(FIRST, 2).unwrap();
    control.read_slot(FIRST, 3).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    control.poll_session_receipt().unwrap();
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Rejected(SceneError::InvalidScene(2))
    );
    slot(&mut control, 2, Some(0), None);
    slot(&mut control, 3, None, None);
    assert!(!control.play_after_group_launch(FIRST));
}

#[test]
fn stale_group_slots_and_receipts_cannot_change_the_new_graph_or_start_playback() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);

    control.queue_slot_group(FIRST, 0, 1).unwrap();
    control.stop_slot_group(FIRST, 0).unwrap();
    let next = revision(1);
    control
        .publish_routing_edit(next, Renderer::prepare(&doc, RATE).unwrap())
        .unwrap();
    control.read_slot(next, 2).unwrap();
    audio.process(&mut []);
    for _ in 0..2 {
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.outcome, SessionOutcome::Stale);
        assert!(!control.play_after_group_launch(next));
    }
    slot(&mut control, 2, None, None);

    control.queue_slot_group(next, 0, 9).unwrap();
    audio.process(&mut []);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Rejected(SceneError::InvalidScene(9))
    );
    assert!(!control.play_after_group_launch(next));

    control.queue_slot_group(next, 0, 1).unwrap();
    audio.process(&mut []);
    let receipt = control.poll_session_receipt().unwrap();
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::SlotGroupQueued { .. }
    ));
    control.stop();
    assert!(!control.play_after_group_launch(next));
    audio.process(&mut [[0.0; 2]; 256]);
    assert!(!control.snapshot().playing);
    control.read_slot(next, 2).unwrap();
    audio.process(&mut []);
    slot(&mut control, 2, None, None);
}

#[test]
fn a_fold_between_group_request_and_start_keeps_the_accepted_launch() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    for before_dispatch in [true, false] {
        let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
        control.queue_slot_group(FIRST, 0, 1).unwrap();
        if before_dispatch {
            control.publish_device_fold(revision(1)).unwrap();
        }
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
        let receipt = control.poll_session_receipt().unwrap();
        assert!(matches!(
            receipt.outcome,
            SessionOutcome::SlotGroupQueued { .. }
        ));
        if !before_dispatch {
            control.publish_device_fold(revision(1)).unwrap();
        }
        assert!(control.play_after_group_launch(revision(1)));
        audio.process(&mut [[0.0; 2]; 32]);
        assert!(control.snapshot().playing);
    }
}

#[test]
fn reviewed_scene_and_slot_start_only_after_acceptance() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    for action in [
        Live::QueueScene(1),
        Live::QueueSlotWithVelocity {
            track: 2,
            scene: 1,
            velocity: 0.375,
        },
        Live::QueueSlotWithVelocity {
            track: 80,
            scene: 1,
            velocity: 1.0,
        },
    ] {
        let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
        let id = control
            .request_session_playback(FIRST, action, Some(0))
            .unwrap();
        assert!(!control.play_after_group_launch(FIRST));
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, id);
        let valid = !matches!(action, Live::QueueSlotWithVelocity { track: 80, .. });
        assert_eq!(
            matches!(receipt.outcome, SessionOutcome::Rejected(_)),
            !valid
        );
        assert!(!control.snapshot().playing);
        assert_eq!(control.play_after_group_launch(FIRST), valid);
        audio.process(&mut [[0.0; 2]; 64]);
        assert_eq!(control.snapshot().playing, valid);
        assert!(!control.play_after_group_launch(FIRST));
    }
}

#[test]
fn reviewed_launch_rejects_an_unobserved_slot_transition() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control.queue_slot_immediate(FIRST, 2, 1).unwrap();
    control.play();
    audio.process(&mut [[0.0; 2]; 128]);
    control.poll_session_receipt().unwrap();
    assert_eq!(control.snapshot().active_scene, None);
    let launch = Live::QueueSlotWithVelocity {
        track: 2,
        scene: 1,
        velocity: 1.0,
    };
    assert!(
        control
            .request_session_playback(FIRST, Live::StopSlot(2), Some(0))
            .is_err()
    );
    assert!(
        control
            .request_session_playback(FIRST, launch, Some(0))
            .is_err()
    );
    while control.poll_session_event().is_some() {}
    assert!(
        control
            .request_session_playback(FIRST, Live::QueueScene(1), Some(1))
            .is_err()
    );
    control
        .request_session_playback(FIRST, launch, Some(0))
        .unwrap();
    audio.process(&mut []);
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotQueued { .. }
    ));
}

#[test]
fn rejected_reviewed_scene_does_not_start_looped_arrangement() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({"bpm":120,"loopOn":true,"loopStart":1,"loopEnd":2});
    manifest["session"]["scenes"] = json!([{"index":1,"tempo":90}]);
    let doc = doc.with_manifest(manifest).unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    // EngineSession.cpp 238-298 only refuses a scene that the song does not have.
    control
        .request_session_playback(FIRST, Live::QueueScene(99), Some(0))
        .unwrap();
    audio.process(&mut []);
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Rejected(_)
    ));
    assert!(!control.play_after_group_launch(FIRST));
    audio.process(&mut [[0.0; 2]; 64]);
    assert!(!control.snapshot().playing);

    let slot = Live::QueueSlotWithVelocity {
        track: 2,
        scene: 1,
        velocity: 1.0,
    };
    control
        .request_session_playback(FIRST, slot, Some(0))
        .unwrap();
    audio.process(&mut []);
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotQueued { .. }
    ));
    assert!(control.play_after_group_launch(FIRST));

    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control
        .request_session_playback(FIRST, Live::QueueScene(1), Some(0))
        .unwrap();
    audio.process(&mut []);
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Queued { scene: 1, .. }
    ));
    assert!(control.play_after_group_launch(FIRST));
}

#[test]
fn reviewed_empty_scene_advances_the_clock_unless_withdrawn() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    let mut manifest = doc.manifest().clone();
    manifest["session"]["scenes"] = json!([{"index":0,"follow":true,"followBeats":1}]);
    for track in &mut manifest["tracks"].as_array_mut().unwrap()[2..5] {
        track["sessionSlots"].as_array_mut().unwrap().remove(0);
    }
    let doc = doc.with_manifest(manifest).unwrap();
    for cancel in [false, true] {
        let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
        control.seek(1);
        audio.process(&mut []);
        while control.poll_session_event().is_some() {}
        control
            .request_session_playback(FIRST, Live::QueueScene(0), Some(0))
            .unwrap();
        if cancel {
            control.cancel_scene_if_pending(FIRST, 0).unwrap();
        }
        audio.process(&mut []);
        assert!(matches!(
            control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::Queued { .. }
        ));
        if cancel {
            assert!(matches!(
                control.poll_session_receipt().unwrap().outcome,
                SessionOutcome::Canceled { was_pending: true }
            ));
        }
        assert_eq!(control.play_after_group_launch(FIRST), !cancel);
        audio.process(&mut [[0.0; 2]; 128]);
        assert_eq!(control.snapshot().playing, !cancel);
        if !cancel {
            for _ in 0..191 {
                audio.process(&mut [[0.0; 2]; 256]);
            }
            assert_eq!(control.snapshot().active_scene, Some(1));
            assert!(control.snapshot().session_slots_active);
        }
    }
}

#[test]
fn reviewed_cancel_uses_the_complete_queue_and_rejects_replacement_before_the_callback() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control.play();
    audio.process(&mut [[0.; 2]; 1]);
    control.queue_slot_group(FIRST, 0, 1).unwrap();
    let request = control.snapshot_session_launches(FIRST).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotGroupQueued { .. }
    ));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    let SessionOutcome::LaunchSnapshot {
        count: 2,
        scene: None,
        revision,
    } = receipt.outcome
    else {
        panic!("missing nested group slots: {:?}", receipt.outcome)
    };
    for track in [2, 3] {
        assert_eq!(
            control.poll_session_event().unwrap().kind,
            SessionEventKind::QueuedClip {
                request,
                track,
                scene: 1,
                direct: true
            }
        );
    }
    assert!(control.poll_session_event().is_none());
    // The row and the track still match, but a scene now owns both requests.
    control.queue_scene(FIRST, 1).unwrap();
    for cancel in [
        Live::CancelSlotIfPending {
            track: 0,
            scene: 1,
            revision: Some(revision),
        },
        Live::CancelSceneIfPending {
            scene: 1,
            revision: Some(revision),
        },
    ] {
        control
            .request_session_playback(FIRST, cancel, Some(0))
            .unwrap();
    }
    let request = control.snapshot_session_launches(FIRST).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Queued { .. }
    ));
    for _ in 0..2 {
        assert_eq!(
            control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::Superseded
        );
    }
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    let SessionOutcome::LaunchSnapshot {
        count: 3,
        scene: Some(1),
        revision: next,
    } = receipt.outcome
    else {
        panic!("the replacement launch was lost: {:?}", receipt.outcome)
    };
    assert_ne!(revision, next);
    for track in [2, 3, 4] {
        assert_eq!(
            control.poll_session_event().unwrap().kind,
            SessionEventKind::QueuedClip {
                request,
                track,
                scene: 1,
                direct: false
            }
        );
    }
    let cancel = Live::CancelSlotIfPending {
        track: 0,
        scene: 1,
        revision: Some(next),
    };
    control
        .request_session_playback(FIRST, cancel, Some(0))
        .unwrap();
    let request = control.snapshot_session_launches(FIRST).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotCanceled {
            track: 0,
            was_pending: true
        }
    );
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::LaunchSnapshot {
            count: 1,
            scene: Some(1),
            ..
        }
    ));
    assert_eq!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::QueuedClip {
            request,
            track: 4,
            scene: 1,
            direct: false
        }
    );
    assert!(control.poll_session_event().is_none());
}

#[test]
fn stopped_group_snapshot_keeps_individual_slots_out_of_studio_scene_cancellation() {
    let doc = document(json!({"type":2,"returnIndex":0}));
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control.queue_slot_group(FIRST, 0, 1).unwrap();
    control.cancel_scene_if_pending(FIRST, 1).unwrap();
    let request = control.snapshot_session_launches(FIRST).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert!(!control.snapshot().playing);
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotGroupQueued { .. }
    ));
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Canceled { was_pending: false }
    );
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::LaunchSnapshot {
            count: 2,
            scene: None,
            ..
        }
    ));
    for track in [2, 3] {
        assert_eq!(
            control.poll_session_event().unwrap().kind,
            SessionEventKind::QueuedClip {
                request,
                track,
                scene: 1,
                direct: true
            }
        );
    }
    assert!(control.play_after_group_launch(FIRST));
}
