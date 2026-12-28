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
fn hosted_attach_activates_prepared_midi_observers_without_callback_heap_activity() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tempo":120,
            "tracks":[{
                "type":1,"instrument":{"kind":0},
                "midiEffects":[{"kind":5},{"kind":0}],
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":0,"length":0.5,"velocity":1.0},
                    {"pitch":64,"start":0.008,"length":0.5,"velocity":1.0}
                ]}]
            }]
        }))
        .unwrap();
    let prepare = || Renderer::prepare(&document, RATE).unwrap();
    let (mut control, mut audio) = connect(prepare(), FIRST);
    control.play();
    let mut output = [[0.0; 2]; 128];
    audio.process(&mut output);

    let mut next = prepare();
    let readers = next.observe_midi_effects();
    let request = control.request_hosted_attach(FIRST).unwrap();
    let receipt = control.publish_hosted_attach(request, next).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(
        receipt.outcome(),
        Some(ndms_realtime::HostedAttachOutcome::Applied)
    );
    assert_eq!(readers[0].observer.last_in(), 64);
    let mut scope = [0.0; 36];
    assert_eq!(readers[1].observer.scope(&mut scope), 6);
    assert_eq!(scope[2], 2.0);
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

#[test]
fn strata_tempo_graph_keeps_the_playing_loop_and_retires_the_replacement_off_audio() {
    let mut state = Vec::new();
    for header in [1_i32, RATE as i32, 128, 1, 1, 0, 0, 0] {
        state.extend(header.to_le_bytes());
    }
    for sample in [0.25_f32; 256] {
        state.extend(sample.to_le_bytes());
    }
    let (project, path) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let prepare = |bpm, rate| {
        let doc = project
            .with_manifest(json!({
                "formatVersion":39,
                "transport":{"bpm":bpm},
                "tracks":[{"type":0,"devices":[{"builtinKind":15,"state":path}]}]
            }))
            .unwrap();
        Renderer::prepare(&doc, rate).unwrap()
    };
    let effect = EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    };
    let mut initial = prepare(120, RATE);
    let observer = initial.observe_effects().remove(0).observer.unwrap();
    let (mut control, mut audio) = connect(initial, FIRST);
    control.play();
    control
        .submit_device_action(
            FIRST,
            BuiltinDeviceAction::Audio {
                effect,
                kind: 15,
                action: DeviceAction {
                    id: 2,
                    index: 0,
                    value: 0.0,
                },
            },
        )
        .unwrap();
    let mut first = [[0.0; 2]; 31];
    audio.process(&mut first);
    assert!(first.iter().any(|frame| frame[0] > 0.0));
    let mut scope = [0.0; 35];
    assert_eq!(observer.read_scope(&mut scope), scope.len());
    let instance = scope[34];
    assert_eq!(scope[2], 31.0 / 128.0);

    assert_eq!(
        control.publish_strata_tempo(revision(2), prepare(150, RATE), FIRST, effect),
        Err(PublishError::Stale)
    );
    let wrong_effect = EffectId {
        slot: Some(1),
        ..effect
    };
    assert_eq!(
        control.publish_strata_tempo(revision(1), prepare(150, RATE), FIRST, wrong_effect),
        Err(PublishError::Stale)
    );
    assert_eq!(
        control.publish_strata_tempo(revision(1), prepare(150, RATE * 2), FIRST, effect),
        Err(PublishError::SampleRateMismatch)
    );
    let before = control.snapshot().session_beat;
    control.publish_applied_revision(revision(1)).unwrap();
    control
        .publish_strata_tempo(revision(2), prepare(150, RATE), revision(1), effect)
        .unwrap();
    control.publish_applied_revision(revision(3)).unwrap();
    let mut next = [[0.0; 2]; 17];
    assert_eq!(memory_operations(|| audio.process(&mut next)), (0, 0));
    assert_eq!(next, [first[0]; 17]);
    assert_eq!(observer.read_scope(&mut scope), scope.len());
    assert_eq!(scope[0], 2.0);
    assert_eq!(scope[2], 48.0 / 128.0);
    assert_eq!(scope[34], instance);
    let after = control.snapshot();
    assert_eq!(after.stamp, revision(3));
    assert_eq!(after.session_bpm, 150.0);
    assert!(after.session_beat >= before && after.session_beat < before + 0.01);
    assert_eq!(control.reclaim(), 1);
}

#[test]
fn strata_tempo_continues_concurrent_strata_and_session_pcm_at_the_same_beat() {
    use ndms_project::PreparedAudio;
    use std::sync::Arc;

    let mut state = Vec::new();
    for header in [1_i32, RATE as i32, 1024, 1, 1, 0, 0, 0] {
        state.extend(header.to_le_bytes());
    }
    for sample in [0.125_f32; 2048] {
        state.extend(sample.to_le_bytes());
    }
    let (project, path) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let project = project
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "sceneCount": 1,
            "session": {"launchQuant": 0},
            "tracks": [
                {"type": 0, "devices": [{"builtinKind": 15, "state": path}]},
                {"type": 0, "devices": [{"builtinKind": 15, "state": path}]},
                {"type": 0}
            ]
        }))
        .unwrap();
    let mut pcm = silent().render(4096, 128).unwrap();
    pcm.frames[128..].fill([0.0625, 0.25]);
    let source = PreparedAudio::stage(Arc::new(pcm), 2).unwrap();
    let (project, _) = project.with_prepared_audio_clip(2, source, 0.0).unwrap();
    let mut manifest = project.manifest().clone();
    let clip = manifest["tracks"][2]["audioClips"][0].clone();
    manifest["tracks"][2]["audioClips"] = json!([]);
    manifest["tracks"][2]["sessionSlots"] = json!([
        {"scene": 0, "lengthBeats": 1, "loop": true, "audio": clip}
    ]);
    let prepare = |mut manifest: serde_json::Value, bpm| {
        manifest["transport"]["bpm"] = json!(bpm);
        Renderer::prepare(&project.with_manifest(manifest).unwrap(), RATE).unwrap()
    };
    let effects = [0, 1].map(|track| EffectId {
        node: NodeId::Track(track),
        slot: Some(0),
    });
    let mut initial = prepare(manifest.clone(), 120);
    let observers = initial.observe_effects();
    let (mut control, mut audio) = connect(initial, FIRST);
    control.play();
    control.queue_slot(FIRST, 2, 0).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert!(matches!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::SlotQueued { .. }
    ));
    let mut block = [[0.0; 2]; 301];
    for effect in effects {
        let action = control
            .submit_device_action(
                FIRST,
                BuiltinDeviceAction::Audio {
                    effect,
                    kind: 15,
                    action: DeviceAction {
                        id: 2,
                        index: 0,
                        value: 0.0,
                    },
                },
            )
            .unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, action);
        assert_eq!(
            receipt.outcome,
            SessionOutcome::DeviceAction {
                live: true,
                result: BuiltinDeviceOutcome::Applied,
            }
        );
    }
    let before = control.snapshot();
    assert!(before.session_slots_active);
    let expected = block[300];
    let pan = std::f32::consts::FRAC_1_SQRT_2;
    assert!((expected[0] - 0.3125 * pan).abs() < 1e-6);
    assert!((expected[1] - 0.5 * pan).abs() < 1e-6);

    control
        .publish_strata_tempo(revision(1), prepare(manifest, 150), FIRST, effects[0])
        .unwrap();
    let mut next = [[0.0; 2]; 17];
    assert_eq!(memory_operations(|| audio.process(&mut next)), (0, 0));
    assert_eq!(next, [expected; 17]);
    let after = control.snapshot();
    assert_eq!(after.stamp, revision(1));
    assert!(after.session_slots_active);
    assert_eq!(after.session_bpm, 150.0);
    assert_eq!(after.position, 499);
    assert!((after.session_beat - before.session_beat - 17.0 / 19_200.0).abs() < 1e-12);
    let read = control.read_slot(revision(1), 2).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, read);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotState {
            track: 2,
            pending: None,
            active: Some(0),
            position_millibeats: Some(26),
            frame: 499,
        }
    );
    for (reading, frame) in observers.iter().zip([619, 318]) {
        let mut scope = [0.0; 35];
        assert_eq!(
            reading.observer.as_ref().unwrap().read_scope(&mut scope),
            scope.len()
        );
        assert_eq!(scope[2], frame as f32 / 1024.0);
    }
    assert_eq!(control.reclaim(), 1);
}

#[test]
fn strata_tempo_handoff_keeps_a_long_streamed_session_slot_audible() {
    use ndms_engine::StreamingPolicy;
    use std::fs;
    use std::path::PathBuf;

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let dir = std::env::temp_dir().join(format!("ndms-strata-stream-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let fixture = Fixture(dir.canonicalize().unwrap());
    let path = fixture.0.join("synthetic.wav");
    let mut pcm = silent().render(200_000, 256).unwrap();
    for (frame, channels) in pcm.frames.iter_mut().enumerate() {
        *channels = [(1 + frame % 251) as f32 / 512.0, 0.25];
    }
    pcm.write_wav(&path).unwrap();

    let doc = ProjectDocument::new()
        .with_sample_file(&fixture.0, &path)
        .unwrap();
    let prepare = |bpm| {
        let doc = doc
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": bpm},
                "sceneCount": 1,
                "session": {"launchQuant": 0},
                "tracks": [
                    {"type": 0, "volume": 1, "sessionSlots": [{
                        "scene": 0, "lengthBeats": 8.0, "loop": false,
                        "audio": {"sample": path, "lengthFrames": pcm.frames.len()}
                    }]},
                    {"type": 0, "devices": [{"builtinKind": 15}]}
                ]
            }))
            .unwrap();
        Renderer::prepare_with_streaming(&doc, RATE, StreamingPolicy::Disk).unwrap()
    };

    let effect = EffectId {
        node: NodeId::Track(1),
        slot: Some(0),
    };
    let mut old = prepare(120);
    old.queue_slot_with_arrangement(0, 0, false).unwrap();
    old.render(143_555, 256).unwrap();
    assert_eq!(old.active_slot(0), Some(0));
    let new = prepare(150);
    let streaming = new.streaming_observer();
    let (mut control, mut audio) = connect(old, FIRST);
    control.play();
    control
        .publish_strata_tempo(revision(1), new, FIRST, effect)
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let mut output = [[0.0; 2]; 17];
        assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
        let state = control.snapshot();
        let start = state.position as usize - output.len();
        let expected = &pcm.frames[start..start + output.len()];
        let pan = std::f32::consts::FRAC_1_SQRT_2;
        for (actual, expected) in output.iter().zip(expected) {
            assert!(
                (actual[0] - expected[0] * pan).abs() < 1e-6
                    && (actual[1] - expected[1] * pan).abs() < 1e-6,
                "streamed PCM discontinuity at frame {start} for {:?}: {actual:?}",
                state.stamp
            );
        }
        if state.stamp == revision(1) {
            assert_eq!(state.session_bpm, 150.0);
            assert!(state.session_slots_active);
            break;
        }
        assert!(Instant::now() < deadline, "tempo graph did not install");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(streaming.stats().rt_underruns, 0);
    assert_eq!(control.reclaim(), 1);
}
