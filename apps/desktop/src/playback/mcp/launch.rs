// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, SessionEventKind};
use serde_json::json;

fn fixture() -> (ProjectSession, Control, AudioEndpoint) {
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"sceneCount":3,"transport":{"bpm":120},
                "session":{"launchQuant":1},
                "tracks":[
                    {"type":1,"instrument":{"kind":0},"sessionSlots":[
                        {"scene":0,"lengthBeats":4,"notes":[]},
                        {"scene":1,"lengthBeats":4,"quant":0.5,"legato":true,"velocityAmount":1,
                         "notes":[{"pitch":64,"length":3}]}
                    ]},
                    {"type":1,"instrument":{"kind":0},"midiClips":[{"startBeat":0,"lengthBeats":4,
                        "notes":[{"pitch":55,"length":4,"velocity":0.875}]}]}
                ]
            }))
            .unwrap(),
    );
    let (control, audio) = ndms_realtime::connect(
        Renderer::prepare(session.document(), 48_000).unwrap(),
        stamp(&session),
    );
    (session, control, audio)
}

fn slot(session: &ProjectSession, scene: usize) -> SessionAction {
    SessionAction::LaunchSlot {
        track: session.track_id(0).unwrap(),
        scene,
        velocity: 0.5,
    }
}

fn dispatch(
    control: &mut Control,
    audio: &mut AudioEndpoint,
    session: &ProjectSession,
    action: SessionAction,
) -> SessionOutcome {
    let id = enqueue(control, session, action).unwrap();
    audio.process(&mut []);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, id);
    receipt.outcome
}

#[test]
fn stopped_slot_starts_only_the_session_and_legato_switches_at_half_a_beat() {
    let (session, mut control, mut audio) = fixture();
    let target = stamp(&session);
    assert_eq!(
        dispatch(&mut control, &mut audio, &session, slot(&session, 0)),
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            frame: 0
        }
    );
    assert!(control.play_after_group_launch(target));
    let mut frames = vec![[0.; 2]; 6000];
    audio.process(&mut frames);
    assert!(control.snapshot().playing);
    assert!(frames.iter().flatten().all(|v| *v == 0.));
    assert_eq!(control.snapshot().session_beat, 0.25);
    assert_eq!(
        dispatch(&mut control, &mut audio, &session, slot(&session, 1)),
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 1,
            frame: 12000
        }
    );
    assert!(!control.play_after_group_launch(target));
    audio.process(&mut frames);
    assert!(frames.iter().flatten().all(|v| *v == 0.));
    audio.process(&mut frames[..256]);
    assert!(frames[..256].iter().flatten().any(|v| *v != 0.));
    let starts: Vec<_> = std::iter::from_fn(|| control.poll_session_event())
        .filter_map(|event| match event.kind {
            SessionEventKind::Transition(change) if change.started => {
                Some((change.scene, change.frame, change.capture))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        starts,
        [
            (0, 0, Some(ndms_engine::SlotCapture::new(0., 1.))),
            (1, 12000, Some(ndms_engine::SlotCapture::new(0.5, 0.5)))
        ]
    );
    assert_eq!(
        dispatch(
            &mut control,
            &mut audio,
            &session,
            SessionAction::BackToArrangement { track: None }
        ),
        SessionOutcome::ReturnedToArrangement
    );
    audio.process(&mut frames);
    assert!(control.snapshot().playing);
    assert!(!control.snapshot().session_slots_active);
    assert!(frames[3000..].iter().flatten().any(|v| *v != 0.));
}

#[test]
fn explicit_stop_supersedes_an_older_launch_but_allows_the_next_scene_before_the_callback() {
    let (session, mut control, mut audio) = fixture();
    let target = stamp(&session);
    control.play();
    audio.process(&mut [[0.; 2]; 64]);
    enqueue(&mut control, &session, slot(&session, 0)).unwrap();
    control.stop_at_beat(1.875);
    enqueue(
        &mut control,
        &session,
        SessionAction::LaunchScene { scene: 0 },
    )
    .unwrap();
    audio.process(&mut []);
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Superseded
    );
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Queued {
            scene: 0,
            frame: 48000
        }
    );
    assert!(control.play_after_group_launch(target));
    audio.process(&mut vec![[0.; 2]; 2999]);
    assert_eq!(control.snapshot().pending_scene, Some(0));
    audio.process(&mut [[0.; 2]; 2]);
    assert_eq!(control.snapshot().active_scene, Some(0));
    control.stop();
    audio.process(&mut []);
    assert!(!control.snapshot().playing);
    assert_eq!(
        dispatch(&mut control, &mut audio, &session, slot(&session, 1)),
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 1,
            frame: 0
        }
    );
    assert!(control.play_after_group_launch(target));
    audio.process(&mut [[0.; 2]; 64]);
    assert!(control.snapshot().session_slots_active);
}

#[test]
fn cancellation_before_start_withdraws_the_clock_and_stop_wins_after_acceptance() {
    let (session, mut control, mut audio) = fixture();
    let track = session.track_id(0).unwrap();
    let target = stamp(&session);
    for (launch, cancel) in [
        (
            slot(&session, 0),
            SessionAction::CancelSlot { track, scene: 0 },
        ),
        (
            SessionAction::LaunchScene { scene: 1 },
            SessionAction::CancelScene { scene: 1 },
        ),
    ] {
        enqueue(&mut control, &session, launch).unwrap();
        enqueue(&mut control, &session, cancel).unwrap();
        audio.process(&mut []);
        control.poll_session_receipt().unwrap();
        assert!(matches!(
            control.poll_session_receipt().unwrap().outcome,
            SessionOutcome::SlotCanceled {
                was_pending: true,
                ..
            } | SessionOutcome::Canceled { was_pending: true }
        ));
        assert!(!control.play_after_group_launch(target));
        assert!(!control.snapshot().playing);
        assert!(!control.snapshot().session_slots_active);
        dispatch(&mut control, &mut audio, &session, launch);
        control.stop();
        assert!(!control.play_after_group_launch(target));
        audio.process(&mut [[0.; 2]; 64]);
        assert!(!control.snapshot().playing);
    }
    assert!(matches!(
        dispatch(&mut control, &mut audio, &session, slot(&session, 99)),
        SessionOutcome::Rejected(_)
    ));
    assert!(!control.play_after_group_launch(target));
}

#[test]
fn rolling_launch_keeps_arrangement_and_cancel_does_not_cut_the_active_slot() {
    let (session, mut control, mut audio) = fixture();
    let track = session.track_id(0).unwrap();
    control.play();
    audio.process(&mut [[0.; 2]; 64]);
    dispatch(&mut control, &mut audio, &session, slot(&session, 0));
    audio.process(&mut vec![[0.; 2]; 24000]);
    let mut block = [[0.; 2]; 256];
    audio.process(&mut block);
    assert!(block.iter().flatten().any(|v| *v != 0.));
    assert_eq!(
        dispatch(&mut control, &mut audio, &session, slot(&session, 1)),
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 1,
            frame: 36000
        }
    );
    for was_pending in [true, false] {
        assert_eq!(
            dispatch(
                &mut control,
                &mut audio,
                &session,
                SessionAction::CancelSlot { track, scene: 1 }
            ),
            SessionOutcome::SlotCanceled {
                track: 0,
                was_pending
            }
        );
    }
    audio.process(&mut vec![[0.; 2]; 12000]);
    control.read_slot(stamp(&session), 0).unwrap();
    audio.process(&mut []);
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotState {
            active: Some(0),
            pending: None,
            ..
        }
    ));
}

#[test]
fn idle_track_stop_cannot_turn_on_the_arrangement_at_the_next_launch() {
    let (session, mut control, mut audio) = fixture();
    let track = session.track_id(0).unwrap();
    dispatch(
        &mut control,
        &mut audio,
        &session,
        SessionAction::StopSlot { track },
    );
    assert!(!control.play_after_group_launch(stamp(&session)));
    dispatch(&mut control, &mut audio, &session, slot(&session, 0));
    assert!(control.play_after_group_launch(stamp(&session)));
    let mut frames = [[0.; 2]; 256];
    audio.process(&mut frames);
    assert!(frames.iter().flatten().all(|v| *v == 0.));
}

#[test]
fn cancelling_a_row_also_withdraws_an_individually_queued_slot_in_that_row() {
    let (session, mut control, mut audio) = fixture();
    dispatch(&mut control, &mut audio, &session, slot(&session, 1));
    for (scene, was_pending) in [(0, false), (1, true), (1, false)] {
        assert_eq!(
            dispatch(
                &mut control,
                &mut audio,
                &session,
                SessionAction::CancelScene { scene }
            ),
            SessionOutcome::Canceled { was_pending }
        );
    }
    assert!(!control.play_after_group_launch(stamp(&session)));
}
