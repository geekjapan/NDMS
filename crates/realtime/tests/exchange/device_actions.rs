// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{
    BuiltinDeviceAction, BuiltinDeviceOutcome, DeviceAction, EffectId, EffectTarget, NodeId,
};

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
fn sampler_lfo_and_peak_follow_playback_without_callback_allocations() {
    let mut pcm = silent().render(4096, 128).unwrap();
    pcm.frames.fill([0.25, -0.25]);
    let asset = ndms_project::PreparedAudio::stage(pcm.into(), 2).unwrap();
    let manifest = json!({"formatVersion":39, "tracks":[{
        "type":1, "instrument":{"kind":1,"sampler":{"sample":asset.path(),"root":60}},
        "midiClips":[{"startBeat":0,"lengthBeats":2,
            "notes":[{"pitch":60,"start":0,"length":1.5,"velocity":0.9}]}]
    }]});
    let doc = ProjectDocument::new()
        .with_prepared_audio_asset(asset)
        .unwrap()
        .with_manifest(manifest)
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let reader = renderer.observe_instruments().unwrap().unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    let lfo = || reader.lfo_playback(0, 0, 0).unwrap();
    let mut values = [0.; 16];
    assert_eq!(lfo().phase, -1.);
    control.play();
    let mut block = [[0.; 2]; 128];
    let mut previous = 0.;
    for _ in 0..4 {
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        let live = lfo();
        assert!(live.phase > previous);
        assert!((live.value - (std::f32::consts::TAU * live.phase).sin()).abs() < 1e-6);
        previous = live.phase;
        assert_eq!(reader.scope(0, &mut values), 10);
        assert!(values[6] > 0.);
        assert_eq!(reader.scope(0, &mut values), 10);
        assert_eq!(values[6], 0.);
        assert_eq!(lfo().phase, previous);
    }
    control.stop();
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    assert_eq!(lfo().phase, -1.);
}

#[test]
fn dropping_device_permission_only_withdraws_the_reviewed_request() {
    let (mut control, mut audio) = connect(renderer(), FIRST);
    let first = control.submit_device_action(FIRST, clear_delay(3)).unwrap();
    let pending = control.device_action_permit(first);
    drop(pending);
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert_eq!(
        control.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Superseded
    );
    let second = control.submit_device_action(FIRST, clear_delay(3)).unwrap();
    let previous = control.device_action_permit(second);
    audio.process(&mut []);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, second);
    let last = control.submit_device_action(FIRST, clear_delay(3)).unwrap();
    drop(previous);
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, last);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::DeviceAction {
            result: BuiltinDeviceOutcome::Applied,
            ..
        }
    ));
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
    for mapped in [false, true] {
        strata_tempo_graph_keeps_the_playing_loop_and_retires_the_replacement_off_audio_on(mapped);
    }
}

fn strata_tempo_graph_keeps_the_playing_loop_and_retires_the_replacement_off_audio_on(
    mapped: bool,
) {
    let mut state = Vec::new();
    for header in [1_i32, RATE as i32, 128, 1, 1, 0, 0, 0] {
        state.extend(header.to_le_bytes());
    }
    for sample in [0.25_f32; 256] {
        state.extend(sample.to_le_bytes());
    }
    let (project, path) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let song = |bpm| {
        project
            .with_manifest(json!({
                "formatVersion":39,
                "transport":{"bpm":bpm},
                "tracks":[{"type":0,"devices":[{"builtinKind":15,"state":path}]}]
            }))
            .unwrap()
    };
    let prepare = |bpm, rate| Renderer::prepare(&song(bpm), rate).unwrap();
    let effect = EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    };
    let mut initial = prepare(120, RATE);
    let mut observer = initial.observe_effects().remove(0).observer.unwrap();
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
        control.publish_strata_tempo(revision(2), prepare(150, RATE), (FIRST, effect), None),
        Err(PublishError::Stale)
    );
    let wrong_effect = EffectId {
        slot: Some(1),
        ..effect
    };
    assert_eq!(
        control.publish_strata_tempo(revision(1), prepare(150, RATE), (FIRST, wrong_effect), None),
        Err(PublishError::Stale)
    );
    assert_eq!(
        control.publish_strata_tempo(revision(1), prepare(150, RATE * 2), (FIRST, effect), None),
        Err(PublishError::SampleRateMismatch)
    );
    let before = control.snapshot().session_beat;
    control.publish_applied_revision(revision(1)).unwrap();
    let map = mapped.then(|| GraphMap::in_place(&song(120), &song(150)));
    let mut next = prepare(150, RATE);
    if mapped {
        // The app observes every graph, and its readers follow the running loop.
        let next = next.observe_effects().remove(0).observer.unwrap();
        next.follow(&observer);
        observer = next;
    }
    control
        .publish_strata_tempo(revision(2), next, (revision(1), effect), map)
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

/// Nota's Strata takes the tempo from the transport and nothing else (Strata.cpp:61-63).
#[test]
fn strata_records_and_plays_on_while_the_playhead_moves() {
    let ramp = |frame: usize| frame as f32 / RATE as f32;
    let mut pcm = silent().render(RATE as usize, 128).unwrap();
    for (frame, sample) in pcm.frames.iter_mut().enumerate() {
        *sample = [ramp(frame), -ramp(frame)];
    }
    let asset = ndms_project::PreparedAudio::stage(pcm.into(), 2).unwrap();
    let manifest = json!({"formatVersion":39, "transport":{"bpm":120}, "tracks":[{
        "type":0,
        "audioClips":[{"sample":asset.path(),"startBeat":0}],
        "devices":[{"builtinKind":15,"params":[100,0,1,0,0,0,0,0]}]
    }]});
    let doc = ProjectDocument::new()
        .with_prepared_audio_asset(asset)
        .unwrap()
        .with_manifest(manifest)
        .unwrap();
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let observer = renderer.observe_effects().remove(0).observer.unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    let press = |control: &mut ndms_realtime::Control, id| {
        let action = BuiltinDeviceAction::Audio {
            effect: EffectId {
                node: NodeId::Track(0),
                slot: Some(0),
            },
            kind: 15,
            action: DeviceAction {
                id,
                index: 0,
                value: 0.0,
            },
        };
        control.submit_device_action(FIRST, action).unwrap()
    };
    let mut run = |frames| {
        let mut block = vec![[0.0; 2]; frames];
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        block
    };
    let applied = |control: &mut ndms_realtime::Control, id| {
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(receipt.id, id);
        assert!(matches!(
            receipt.outcome,
            SessionOutcome::DeviceAction { live: true, .. }
        ));
    };
    // A press reaches the processor even when the playhead moves before the next callback.
    control.play();
    let record = press(&mut control, 0);
    control.seek(1_000);
    run(100);
    applied(&mut control, record);
    control.seek(5_000);
    run(60);
    assert!(observer.strata_status().unwrap().recording);
    control.seek(200);
    run(40);
    let close = press(&mut control, 2);
    control.seek(300);
    run(50);
    applied(&mut control, close);

    let bytes = observer.read_strata_loop(usize::MAX).unwrap();
    let samples = bytes[bytes.len() - 200 * 8..]
        .chunks_exact(8)
        .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()))
        .collect::<Vec<_>>();
    let taken = (1_000..1_100).chain(5_000..5_060).chain(200..240);
    assert_eq!(samples, taken.map(ramp).collect::<Vec<_>>());

    // The closed loop keeps its phase and stays audible past the end of the clip.
    let mut scope = [0.0; 35];
    observer.read_scope(&mut scope);
    assert_eq!((scope[0], scope[2]), (2.0, 50.0 / 200.0));
    control.seek(u64::from(RATE) + 9_000);
    assert!(run(30).iter().all(|frame| frame[0] > 0.0));
    observer.read_scope(&mut scope);
    assert_eq!((scope[0], scope[2]), (2.0, 80.0 / 200.0));
}

#[test]
fn a_held_layer_gain_ends_when_a_tempo_graph_takes_over_the_loop() {
    for mapped in [false, true] {
        a_held_layer_gain_ends_when_a_tempo_graph_takes_over_the_loop_on(mapped);
    }
}

fn a_held_layer_gain_ends_when_a_tempo_graph_takes_over_the_loop_on(mapped: bool) {
    let mut state = Vec::new();
    for header in [1_i32, RATE as i32, 128, 1, 1, 0, 0, 0] {
        state.extend(header.to_le_bytes());
    }
    for sample in [0.25_f32; 256] {
        state.extend(sample.to_le_bytes());
    }
    let (project, path) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let song = |bpm| {
        let manifest = json!({
            "formatVersion":39,
            "transport":{"bpm":bpm},
            "tracks":[{"type":0,"devices":[{"builtinKind":15,"state":path}]}]
        });
        project.with_manifest(manifest).unwrap()
    };
    let prepare = |bpm| Renderer::prepare(&song(bpm), RATE).unwrap();
    let effect = EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    };
    let renderer = prepare(120);
    // Strata's eight parameters come first, then the gains of its layers.
    let (layer, range) = renderer
        .effect_parameter_previews()
        .map(|(_, index, range)| (index, range))
        .find(|(index, _)| *index >= 8)
        .unwrap();
    assert_eq!(range, -24.0..=12.0);
    let (mut control, mut audio) = connect(renderer, FIRST);
    control.play();
    let play = BuiltinDeviceAction::Audio {
        effect,
        kind: 15,
        action: DeviceAction {
            id: 2,
            index: 0,
            value: 0.0,
        },
    };
    control.submit_device_action(FIRST, play).unwrap();
    let mut block = || {
        let mut frames = [[0.0; 2]; 16];
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        frames[15][0]
    };
    let own = block();
    let touch = |gain| (EffectTarget::Insert(effect), layer, gain);
    assert!(control.preview_effect_parameters(FIRST, &[touch(-6.0)]));
    let held = block();
    assert!((held / own - 10.0_f32.powf(-0.3)).abs() < 1e-5);

    control.publish_applied_revision(revision(1)).unwrap();
    let map = mapped.then(|| GraphMap::in_place(&song(120), &song(150)));
    control
        .publish_strata_tempo(revision(2), prepare(150), (revision(1), effect), map)
        .unwrap();
    assert_eq!(block(), own);
    assert!(control.preview_effect_parameters(revision(2), &[touch(-6.0)]));
    assert_eq!(block(), held);
    assert!(control.preview_effect_parameters(revision(2), &[]));
    assert_eq!(block(), own);
}

#[test]
fn strata_tempo_continues_concurrent_strata_and_session_pcm_at_the_same_sample() {
    for mapped in [false, true] {
        strata_tempo_continues_concurrent_strata_and_session_pcm_at_the_same_sample_on(mapped);
    }
}

fn strata_tempo_continues_concurrent_strata_and_session_pcm_at_the_same_sample_on(mapped: bool) {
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
    let song = |bpm| {
        let mut manifest = manifest.clone();
        manifest["transport"]["bpm"] = json!(bpm);
        project.with_manifest(manifest).unwrap()
    };
    let prepare = |bpm| Renderer::prepare(&song(bpm), RATE).unwrap();
    let effects = [0, 1].map(|track| EffectId {
        node: NodeId::Track(track),
        slot: Some(0),
    });
    let mut initial = prepare(120);
    let mut observers = initial.observe_effects();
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

    let map = mapped.then(|| GraphMap::in_place(&song(120), &song(150)));
    let mut next = prepare(150);
    if mapped {
        // The app observes every graph, and its readers follow the running loops.
        let next = next.observe_effects();
        for (next, old) in next.iter().zip(&observers) {
            (next.observer.as_ref().unwrap()).follow(old.observer.as_ref().unwrap());
        }
        observers = next;
    }
    control
        .publish_strata_tempo(revision(1), next, (FIRST, effects[0]), map)
        .unwrap();
    let mut next = [[0.0; 2]; 17];
    assert_eq!(memory_operations(|| audio.process(&mut next)), (0, 0));
    assert_eq!(next, [expected; 17]);
    let after = control.snapshot();
    assert_eq!(after.stamp, revision(1));
    assert!(after.session_slots_active);
    assert_eq!(after.session_bpm, 150.0);
    // The playhead keeps its sample, so its beat moves: reference Transport.h 47-59.
    assert_eq!(after.position, before.position + 17);
    assert_eq!(after.position, 619);
    assert!((after.session_beat - 619.0 / 19_200.0).abs() < 1e-12);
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
            frame: 619,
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
    for mapped in [false, true] {
        strata_tempo_handoff_keeps_a_long_streamed_session_slot_audible_on(mapped);
    }
}

fn strata_tempo_handoff_keeps_a_long_streamed_session_slot_audible_on(mapped: bool) {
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
    let song = |bpm| {
        doc.with_manifest(json!({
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
        .unwrap()
    };
    let prepare =
        |bpm| Renderer::prepare_with_streaming(&song(bpm), RATE, StreamingPolicy::Disk).unwrap();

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
    let map = mapped.then(|| GraphMap::in_place(&song(120), &song(150)));
    control
        .publish_strata_tempo(revision(1), new, (FIRST, effect), map)
        .unwrap();

    for _ in 0..64 {
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let mut output = [[0.0; 2]; 17];
        assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
        let state = control.snapshot();
        let start = state.position as usize - output.len();
        // The slot keeps its own beat, and one beat at 150 BPM is 0.8 of the frames at 120:
        // reference RenderSessionAndMonitor.cpp 222-247. The playhead stays on its sample.
        let start = if state.stamp == revision(1) {
            start - (start as f64 * 0.2).round() as usize
        } else {
            start
        };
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

#[test]
fn same_stamp_attach_waits_for_long_session_streams_and_leaves_cold_graphs_dry() {
    use ndms_engine::StreamingPolicy;
    use ndms_realtime::HostedAttachOutcome;
    use std::fs;

    let dir = std::env::temp_dir().join(format!("ndms-attach-stream-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let path = dir.join("synthetic.wav");
    let mut pcm = silent().render(200_000, 256).unwrap();
    for (frame, channels) in pcm.frames.iter_mut().enumerate() {
        *channels = [(1 + frame % 251) as f32 / 512.0, 0.25];
    }
    pcm.write_wav(&path).unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&dir, &path)
        .unwrap()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "sceneCount": 1,
            "session": {"launchQuant": 0},
            "tracks": [{"type": 0, "volume": 1, "sessionSlots": [{
                "scene": 0, "lengthBeats": 8.0, "loop": false,
                "audio": {"sample": path, "lengthFrames": pcm.frames.len()}
            }]}]
        }))
        .unwrap();
    let prepare = || Renderer::prepare_with_streaming(&doc, RATE, StreamingPolicy::Disk).unwrap();
    for cancelled in [false, true] {
        let mut old = prepare();
        old.queue_slot_with_arrangement(0, 0, false).unwrap();
        old.render(143_555, 256).unwrap();
        assert_eq!(old.active_slot(0), Some(0));
        let new = prepare();
        let streaming = new.streaming_observer();
        if cancelled {
            new.stream_cancellation().unwrap().cancel();
        }
        let (mut control, mut audio) = connect(old, FIRST);
        control.play();
        let request = control.request_hosted_attach(FIRST).unwrap();
        let receipt = control.publish_hosted_attach(request, new).unwrap();
        let capture = control
            .start_bus_capture(FIRST, NodeId::Master, 1_024)
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(1);
        let mut position = 143_555;
        let mut release_capture = true;
        loop {
            let mut output = [[0.0; 2]; 129];
            assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
            let state = control.snapshot();
            assert!(state.session_slots_active);
            let expected = &pcm.frames[position..position + output.len()];
            let pan = std::f32::consts::FRAC_1_SQRT_2;
            for (actual, expected) in output.iter().zip(expected) {
                assert!(
                    (actual[0] - expected[0] * pan).abs() < 1e-6
                        && (actual[1] - expected[1] * pan).abs() < 1e-6,
                    "Session PCM discontinuity at frame {position}: {actual:?}"
                );
            }
            position += output.len();
            assert_eq!(state.position, position as u64);
            if release_capture {
                assert_eq!(receipt.outcome(), None);
                capture.seal();
                release_capture = false;
            }
            if let Some(outcome) = receipt.outcome() {
                assert_eq!(
                    outcome,
                    if cancelled {
                        HostedAttachOutcome::Rejected
                    } else {
                        HostedAttachOutcome::Applied
                    }
                );
                break;
            }
            assert!(Instant::now() < deadline, "attach did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(streaming.stats().rt_underruns, 0);
        assert_eq!(control.reclaim(), 1);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn streamed_arrangement_attach_waits_for_seek_and_loop_wrap_pages() {
    use ndms_engine::StreamingPolicy;
    use ndms_realtime::HostedAttachOutcome;
    use std::fs;

    const FAR: u64 = 143_555;
    const LOOP_START: u64 = 92_781;
    const LOOP_END: u64 = FAR + 32;
    let dir = std::env::temp_dir().join(format!("ndms-attach-arrangement-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let path = dir.join("synthetic.wav");
    let mut pcm = silent().render(200_000, 256).unwrap();
    for (frame, channels) in pcm.frames.iter_mut().enumerate() {
        *channels = [(1 + frame % 251) as f32 / 512.0, 0.25];
    }
    pcm.write_wav(&path).unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&dir, &path)
        .unwrap();
    for looped in [false, true] {
        let doc = doc
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {
                    "bpm": 120, "loopOn": looped,
                    "loopStart": LOOP_START as f64 / 24_000.0,
                    "loopEnd": LOOP_END as f64 / 24_000.0
                },
                "tracks": [{"type": 0, "volume": 1, "audioClips": [{
                    "sample": path, "startBeat": 0, "lengthFrames": pcm.frames.len()
                }]}]
            }))
            .unwrap();
        let prepare =
            || Renderer::prepare_with_streaming(&doc, RATE, StreamingPolicy::Disk).unwrap();
        if !looped {
            let mut paused = prepare();
            paused.seek(FAR);
            paused.preload_streaming_at(FAR).unwrap();
            let (mut control, mut audio) = connect(paused, FIRST);
            let candidate = prepare();
            let readback = candidate.streaming_observer();
            let disk = candidate.stream_cancellation().unwrap();
            let attach = control.request_hosted_attach(FIRST).unwrap();
            let receipt = control.publish_hosted_attach(attach, candidate).unwrap();
            let mut block = [[0.0; 2]; 129];
            audio.process(&mut block);
            assert_eq!(control.snapshot().position, FAR);
            let deadline = Instant::now() + Duration::from_secs(1);
            while receipt.outcome().is_none() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
                audio.process(&mut block);
            }
            assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
            disk.cancel();
            control.play();
            assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
            for (actual, sample) in block.iter().zip(&pcm.frames[FAR as usize..]) {
                assert_eq!(*actual, sample.map(|v| v * std::f32::consts::FRAC_1_SQRT_2));
            }
            assert_eq!(readback.stats().rt_underruns, 0);
        }
        let mut old = prepare();
        let next = prepare();
        old.preload_streaming_at(0).unwrap();
        old.preload_streaming_at(FAR).unwrap();
        if looped {
            old.seek(FAR);
        }
        let streaming = next.streaming_observer();
        let (mut control, mut audio) = connect(old, FIRST);
        control.play();
        let request = control.request_hosted_attach(FIRST).unwrap();
        let receipt = control.publish_hosted_attach(request, next).unwrap();
        if !looped {
            control.seek(FAR);
        }

        let mut position = FAR;
        let mut faded_in = 72;
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut first = true;
        loop {
            let mut output = [[0.0; 2]; 129];
            assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
            for actual in output {
                // Nota fades Main over 72 frames on each side of a seam
                // (RenderBlockLoop.cpp 81-86, 645-661).
                let gain = |distance: u64| {
                    (0.5 - 0.5 * (std::f64::consts::PI * distance as f64 / 73.0).cos()) as f32
                };
                let mut level = std::f32::consts::FRAC_1_SQRT_2;
                if looped && LOOP_END - position <= 72 {
                    level *= gain(LOOP_END - position);
                }
                if faded_in < 72 {
                    faded_in += 1;
                    level *= gain(faded_in);
                }
                let expected = pcm.frames[position as usize].map(|value| value * level);
                for (actual, expected) in actual.into_iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() < 1e-6,
                        "loop={looped}, frame {position}: {actual} vs {expected}"
                    );
                }
                position += 1;
                if looped && position == LOOP_END {
                    position = LOOP_START;
                    faded_in = 0;
                }
            }
            assert_eq!(control.snapshot().position, position);
            if first {
                assert_eq!(receipt.outcome(), None);
                first = false;
            } else if let Some(outcome) = receipt.outcome() {
                assert_eq!(outcome, HostedAttachOutcome::Applied);
                break;
            }
            assert!(Instant::now() < deadline, "streamed attach did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(streaming.stats().rt_underruns, 0);
        assert_eq!(control.reclaim(), 1);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stopped_attach_waits_for_the_full_device_buffer_and_empty_polls_do_not_expire_it() {
    use ndms_engine::StreamingPolicy;
    use ndms_realtime::HostedAttachOutcome;
    use std::fs;

    // At 128x a continuous block needs pages 10..17. The wrap needs 14..15 and 0..5.
    let dir = std::env::temp_dir().join(format!("ndms-attach-fast-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let path = dir.join("fast.wav");
    let mut pcm = silent().render(200_000, 256).unwrap();
    for (index, frame) in pcm.frames.iter_mut().enumerate() {
        *frame = [(index % 127 + 1) as f32 / 256.0, 0.25];
    }
    pcm.write_wav(&path).unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(&dir, &path)
        .unwrap()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":0,"volume":1,"audioClips":[{
                "sample":path, "startBeat":0, "lengthFrames":pcm.frames.len(), "pitchSemitones":84
            }]}]
        }))
        .unwrap();

    for (at, looped) in [(896_u64, true), (640, false)] {
        let mut manifest = doc.manifest().clone();
        manifest["transport"] = json!({
            "bpm":120, "loopOn":looped, "loopStart":0., "loopEnd":1024. / 24_000.
        });
        let song = doc.with_manifest(manifest).unwrap();
        let mut reference = Renderer::prepare(&song, RATE).unwrap();
        reference.seek(at);
        let mut expected = [[0.0; 2]; 512];
        reference.process(&mut expected);
        assert!(expected[511][1] > 0.0);
        let prepare =
            || Renderer::prepare_with_streaming(&song, RATE, StreamingPolicy::Disk).unwrap();
        let mut paused = prepare();
        paused.seek(at);
        let (mut control, mut audio) = connect(paused, FIRST);
        let candidate = prepare();
        if !looped {
            candidate.preload_streaming_at(at).unwrap();
        }
        let disk = candidate.stream_cancellation().unwrap();
        let readback = candidate.streaming_observer();
        let attach = control.request_hosted_attach(FIRST).unwrap();
        let receipt = control.publish_hosted_attach(attach, candidate).unwrap();
        let mut block = [[0.0; 2]; 512];
        if !looped {
            for _ in 0..64 {
                assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
                assert_eq!(
                    receipt.outcome(),
                    None,
                    "an empty poll cannot determine the upcoming buffer size"
                );
            }
        }
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        assert_eq!(
            receipt.outcome(),
            None,
            "the complete buffer was not resident"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while receipt.outcome().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            audio.process(&mut block);
        }
        assert_eq!(
            receipt.outcome(),
            Some(HostedAttachOutcome::Applied),
            "looped={looped}"
        );
        assert_eq!(control.snapshot().position, at);
        disk.cancel();
        control.play();
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        assert_eq!(readback.stats().rt_underruns, 0);
        assert_eq!(block, expected);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn attach_and_fold_in_one_callback_report_the_snapshot_revision() {
    let (mut control, mut audio) = connect(silent(), FIRST);
    let request = control.request_hosted_attach(FIRST).unwrap();
    let receipt = control.publish_hosted_attach(request, silent()).unwrap();
    control.publish_device_fold(revision(1)).unwrap();
    audio.process(&mut [[0.0; 2]; 64]);
    assert_eq!(
        receipt.outcome(),
        Some(ndms_realtime::HostedAttachOutcome::Applied)
    );
    let event = control.poll_session_event().unwrap();
    assert_eq!(event.stamp, control.snapshot().stamp);
    assert!(matches!(
        event.kind,
        SessionEventKind::GraphReplaced { next, .. } if next == revision(1)
    ));
}

#[test]
fn held_attach_keeps_the_folded_revision_in_the_session_boundary() {
    let (mut control, mut audio) = connect(silent(), FIRST);
    control.play();
    let request = control.request_hosted_attach(FIRST).unwrap();
    let receipt = control.publish_hosted_attach(request, silent()).unwrap();
    let capture = control
        .start_bus_capture(FIRST, NodeId::Master, 256)
        .unwrap();
    control.publish_device_fold(revision(1)).unwrap();
    let mut output = [[0.0; 2]; 128];
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(control.snapshot().stamp, revision(1));
    assert_eq!(receipt.outcome(), None);

    capture.seal();
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(
        receipt.outcome(),
        Some(ndms_realtime::HostedAttachOutcome::Applied)
    );
    assert_eq!(control.snapshot().stamp, revision(1));
    let event = control.poll_session_event().unwrap();
    assert_eq!(event.stamp, revision(1));
    assert!(matches!(
        event.kind,
        SessionEventKind::GraphReplaced { next, .. } if next == event.stamp
    ));
}

#[test]
fn withdrawn_attach_does_not_publish_and_does_not_block_a_newer_graph() {
    use ndms_realtime::HostedAttachOutcome;

    let (mut control, mut audio) = connect(silent(), FIRST);
    control.play();
    let request = control.request_hosted_attach(FIRST).unwrap();
    let receipt = control.publish_hosted_attach(request, silent()).unwrap();
    assert!(receipt.withdraw());
    let empty = ProjectDocument::new();
    publish_version(&mut control, revision(1), &empty, &empty);

    let mut output = [[0.0; 2]; 128];
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Withdrawn));
    let state = control.snapshot();
    assert_eq!(state.stamp, revision(1));
    assert_eq!(state.position, 128);
    assert!(state.playing);
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::GraphReplaced { next, .. } if next == revision(1)
    ));
    assert!(control.poll_session_event().is_none());
    assert_eq!(control.reclaim(), 2);
}

#[test]
fn hybrid_seeks_and_replacements_never_reuse_another_graphs_audio() {
    use std::fs;

    let dir = std::env::temp_dir().join(format!("ndms-hybrid-generation-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("synthetic.wav");
    let mut pcm = silent().render(16_384, 256).unwrap();
    for (index, frame) in pcm.frames.iter_mut().enumerate() {
        *frame = if index < 8192 {
            [0.5, -0.25]
        } else {
            [-0.25, 0.5]
        };
    }
    pcm.write_wav(&path).unwrap();
    let project = ProjectDocument::new()
        .with_sample_file(&dir, &path)
        .unwrap();
    let prepare = |gain: f32| {
        let document = project
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":0, "volume":1, "audioClips":[{
                    "sample":path, "startBeat":0, "lengthFrames":pcm.frames.len(), "gain":gain
                }]}]
            }))
            .unwrap();
        let mut renderer = Renderer::prepare(&document, RATE).unwrap();
        let observer = renderer
            .enable_device_hybrid(&document, 256, Default::default())
            .unwrap()
            .unwrap();
        (renderer, observer)
    };

    let (first, old) = prepare(1.0);
    let (mut control, mut audio) = connect(first, FIRST);
    control.play();
    let mut check = |control: &mut ndms_realtime::Control, frame: usize, gain: f32| {
        control.seek(frame as u64);
        let mut block = [[0.0; 2]; 128];
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        let expected =
            pcm.frames[frame].map(|value| value * gain * std::f32::consts::FRAC_1_SQRT_2);
        assert_eq!(block, [expected; 128]);
    };
    check(&mut control, 256, 1.0);
    check(&mut control, 8192 + 256, 1.0);
    check(&mut control, 256, 1.0);
    assert!(old.stats(true).invalidations >= 2);
    let (next, live) = prepare(0.5);
    control.publish(revision(1), next).unwrap();
    check(&mut control, 256, 0.5);
    assert_eq!(control.snapshot().stamp, revision(1));
    assert_eq!(control.reclaim(), 1);
    assert!(!old.stats(true).active);
    assert!(live.stats(true).active);

    let (queued, waiting) = prepare(0.25);
    control.publish(revision(2), queued).unwrap();
    assert!(waiting.stats(true).active);
    assert_eq!(memory_operations(|| drop(audio)), (0, 0));
    assert!(control.snapshot().closed);
    let reclaimed = control.reclaim();
    assert!(!live.stats(true).active);
    assert!(
        !waiting.stats(true).active,
        "pending worker survived output shutdown"
    );
    assert_eq!(reclaimed, 2);
    assert_eq!(control.reclaim(), 0);
    fs::remove_dir_all(dir).unwrap();
}
