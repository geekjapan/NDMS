// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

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
