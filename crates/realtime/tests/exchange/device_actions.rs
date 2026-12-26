// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{BuiltinDeviceAction, BuiltinDeviceOutcome, DeviceAction, EffectId, NodeId};

use super::*;

fn renderer() -> Renderer {
    Renderer::prepare(
        &ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "tracks": [{
                    "type": 1,
                    "instrument": {"kind": 0},
                    "midiEffects": [{"kind": 0}],
                    "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": [
                        {"pitch": 60, "start": 0, "length": 3, "velocity": 0.75}
                    ]}]
                }],
                "master": {"devices": [{"builtinKind": 3}]}
            }))
            .unwrap(),
        RATE,
    )
    .unwrap()
}

fn clear_delay(kind: u32) -> BuiltinDeviceAction {
    BuiltinDeviceAction::Audio {
        effect: EffectId {
            node: NodeId::Master,
            slot: Some(0),
        },
        kind,
        action: DeviceAction {
            id: 0,
            index: 0,
            value: 0.0,
        },
    }
}

#[test]
fn builtin_actions_acknowledge_stopped_processing_and_reject_stale_or_wrong_targets() {
    let (mut control, mut audio) = connect(renderer(), FIRST);
    let requested = control.submit_device_action(FIRST, clear_delay(3)).unwrap();
    assert!(control.poll_session_receipt().is_none());
    assert_eq!(
        control.submit_device_action(FIRST, clear_delay(3)),
        Err(SessionSubmitError::Full)
    );
    let mut output = [[1.0; 2]; 128];
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(output, [[0.0; 2]; 128]);
    assert_eq!(control.snapshot().position, 0);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(
        (receipt.id, receipt.outcome),
        (
            requested,
            SessionOutcome::DeviceAction {
                live: false,
                result: BuiltinDeviceOutcome::Applied
            }
        )
    );

    control.submit_device_action(FIRST, clear_delay(2)).unwrap();
    audio.process(&mut []);
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::DeviceAction {
            live: false,
            result: BuiltinDeviceOutcome::Unsupported
        }
    );

    let cancelled = control.submit_device_action(FIRST, clear_delay(3)).unwrap();
    control.cancel_device_action(cancelled);
    audio.process(&mut []);
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Superseded
    );

    control.submit_device_action(FIRST, clear_delay(3)).unwrap();
    control.publish(revision(1), renderer()).unwrap();
    audio.process(&mut []);
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Stale
    );
    assert_eq!(
        control.submit_device_action(FIRST, clear_delay(3)),
        Err(SessionSubmitError::Stale)
    );
}

#[test]
fn builtin_actions_reanchor_live_arp_at_the_next_block() {
    let mut renderer = renderer();
    let observer = renderer.observe_midi_effects().remove(0).observer;
    let (mut control, mut audio) = connect(renderer, FIRST);
    control.play();
    let mut output = [[0.0; 2]; 128];
    for _ in 0..110 {
        audio.process(&mut output);
    }
    let mut scope = [0.0; 16];
    assert!(observer.scope(&mut scope) >= 4);
    assert!(scope[0] >= 1.0, "{scope:?}");
    control
        .submit_device_action(FIRST, BuiltinDeviceAction::RestartArp { track: 0, slot: 0 })
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::DeviceAction {
            live: true,
            result: BuiltinDeviceOutcome::Applied
        }
    );
    assert!(observer.scope(&mut scope) >= 4);
    assert_eq!(scope[0], 0.0);
}

#[test]
fn builtin_actions_clear_the_delay_history_at_the_acknowledged_boundary() {
    let (mut control, mut audio) = connect(renderer(), FIRST);
    let (mut baseline_control, mut baseline) = connect(renderer(), FIRST);
    control.play();
    baseline_control.play();
    let mut actual = [[0.0; 2]; 128];
    let mut expected = [[0.0; 2]; 128];
    for _ in 0..180 {
        audio.process(&mut actual);
        baseline.process(&mut expected);
        assert_eq!(actual, expected);
    }
    control.submit_device_action(FIRST, clear_delay(3)).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
    baseline.process(&mut expected);
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::DeviceAction {
            live: true,
            result: BuiltinDeviceOutcome::Applied
        }
    );
    assert_ne!(actual, expected);
}
