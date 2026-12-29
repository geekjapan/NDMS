// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use ndms_realtime::{CountInError, CountInMixer};

use super::{FIRST, GraphStamp, NodeId, ProjectDocument, RATE, Renderer, connect, json};
use super::{memory_operations, revision, silent};

struct Dropped(Arc<AtomicUsize>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.fetch_add(1, Relaxed);
    }
}

fn click(drops: &Arc<AtomicUsize>) -> Box<CountInMixer> {
    let dropped = Dropped(Arc::clone(drops));
    Box::new(move |main, cue| {
        let _keep = &dropped;
        assert!(main.iter().all(|frame| *frame == [0.0; 2]));
        main.fill([0.5, -0.5]);
        if let Some(cue) = cue {
            assert!(cue.iter().all(|frame| *frame == [0.0; 2]));
            cue.fill([-0.25, 0.25]);
        }
    })
}

fn synth() -> Renderer {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{
                "type": 1,
                "instrument": {"kind": 0},
                "midiClips": [{
                    "startBeat": 0, "lengthBeats": 2, "active": true,
                    "notes": [{"pitch": 60, "start": 0, "length": 1, "velocity": 0.8}]
                }]
            }]
        }))
        .unwrap();
    Renderer::prepare(&project, RATE).unwrap()
}

#[test]
fn f2062_recording_count_ins_apply_live_click_output_with_metronome_off() {
    use ndms_engine::ClickDestination;

    for recording in ["Arrangement", "Session"] {
        let (mut control, mut audio) = connect(synth(), FIRST);
        let mix: Box<CountInMixer> = Box::new(|main, _| main.fill([0.5, -0.25]));
        if recording == "Arrangement" {
            control
                .play_after_arrangement_count_in(FIRST, 0, 24, mix)
                .unwrap();
        } else {
            control
                .play_after_session_count_in(FIRST, 0, (0, 0), 24, mix)
                .unwrap();
        }
        let mut process = || {
            let mut samples = [f32::NAN; 4 * 8];
            assert_eq!(
                memory_operations(|| {
                    audio.process_interleaved_with_cue(
                        &mut samples,
                        4,
                        [0, 1, 2, 3],
                        |sample| sample,
                        |_, _, _, _| {},
                    );
                }),
                (0, 0)
            );
            samples
        };

        for (destination, gain, expected) in [
            (ClickDestination::Cue, 0.5, [0.0, 0.0, 0.25, -0.125]),
            (
                ClickDestination::Both,
                0.25,
                [0.125, -0.0625, 0.125, -0.0625],
            ),
            (ClickDestination::Main, 0.0, [0.0; 4]),
        ] {
            control.set_click_output(destination, gain);
            assert!(
                process().chunks_exact(4).all(|frame| frame == expected),
                "{recording} recording count-in with {destination:?} at {gain}"
            );
        }
    }
}

#[test]
fn playback_after_a_count_in_does_not_resume_a_loop_fade() {
    use ndms_engine::ClickDestination;

    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120, "metronomeOn": true,
                "loopOn": true, "loopStart": 0, "loopEnd": 1050.0 / 24_000.0}
        }))
        .unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control.set_click_output(ClickDestination::Both, 1.0);
    let mut render = |frames: usize| {
        let mut samples = vec![f32::NAN; 4 * frames];
        let counts = memory_operations(|| {
            audio.process_interleaved_with_cue(
                &mut samples,
                4,
                [0, 1, 2, 3],
                |sample| sample,
                |_, _, _, _| {},
            );
        });
        assert_eq!(counts, (0, 0));
        samples
    };
    control.play();
    // Ten frames into the fade after the first seam, Main is still far below Cue.
    let seam = render(1060);
    let last = &seam[4 * 1059..];
    assert!(last[2].abs() > 0.1 && last[0].abs() < 0.1 * last[2].abs());

    control
        .play_after_count_in(8, Box::new(|main, _| main.fill([0.0; 2])))
        .unwrap();
    let resumed = render(40);
    assert!(
        resumed[4 * 8..]
            .chunks_exact(4)
            .all(|frame| frame[0] == frame[2])
    );
    assert!(resumed[4 * 8..].iter().any(|sample| sample.abs() > 0.1));
}

#[test]
fn rolling_capture_arms_without_restarting_audio_or_capturing_the_prefix() {
    let (mut control, mut audio) = connect(synth(), FIRST);
    let (mut reference_control, mut reference) = connect(synth(), FIRST);
    control.play();
    reference_control.play();
    let mut frames = [[0.0; 2]; 128];
    let mut expected = frames;
    audio.process(&mut frames);
    reference.process(&mut expected);

    let boundary = Arc::new(AtomicUsize::new(usize::MAX));
    let received = Arc::clone(&boundary);
    let mut capture = control
        .arm_rolling_capture(
            FIRST,
            Some((NodeId::Master, 160)),
            None,
            Box::new(move |frame| {
                received.store(frame.unwrap() as usize, Relaxed);
                true
            }),
        )
        .unwrap()
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert_eq!(boundary.load(Relaxed), usize::MAX);
    assert_eq!(capture.available_frames(), 0);

    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    reference.process(&mut expected);
    assert!(expected.iter().flatten().any(|sample| *sample != 0.0));
    assert_eq!(frames, expected);
    assert_eq!(boundary.load(Relaxed), 128);
    capture.seal();
    assert_eq!(capture.read(&mut frames), 128);
    assert_eq!(frames, expected);

    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    reference.process(&mut expected);
    assert_eq!(frames, expected);
    assert_eq!(control.snapshot().position, 384);
    assert!(control.snapshot().playing);
}

#[test]
fn rolling_capture_discards_requests_superseded_before_audio_acknowledges() {
    for change in [0, 1, 2] {
        let (mut control, mut audio) = connect(synth(), FIRST);
        control.play();
        let mut block = [[0.0; 2]; 64];
        audio.process(&mut block);
        let result = Arc::new(AtomicUsize::new(0));
        let received = Arc::clone(&result);
        let capture = control
            .arm_rolling_capture(
                FIRST,
                Some((NodeId::Master, 128)),
                None,
                Box::new(move |frame| {
                    received.store(if frame.is_some() { 1 } else { 2 }, Relaxed);
                    frame.is_some()
                }),
            )
            .unwrap()
            .unwrap();
        match change {
            0 => control.seek(200),
            1 => control.publish(revision(1), synth()).unwrap(),
            _ => control.stop(),
        }
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
        assert_eq!(result.load(Relaxed), 2);
        assert_eq!(capture.available_frames(), 0);
        assert_eq!(control.snapshot().playing, change != 2);
    }
}

#[test]
fn count_in_splits_a_device_block_and_only_captures_playback() {
    let drops = Arc::new(AtomicUsize::new(0));
    let (mut control, mut audio) = connect(synth(), FIRST);
    let (mut reference_control, mut reference_audio) = connect(synth(), FIRST);
    let mut capture = control
        .start_bus_capture(FIRST, NodeId::Master, 160)
        .unwrap();
    control.play_after_count_in(137, click(&drops)).unwrap();
    assert_eq!(control.count_in_remaining(), 137);

    let mut first = [[1.0; 2]; 8];
    assert_eq!(memory_operations(|| audio.process(&mut first)), (0, 0));
    assert_eq!(first, [[0.5, -0.5]; 8]);
    assert_eq!(control.count_in_remaining(), 129);
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);
    assert_eq!(capture.available_frames(), 0);

    let mut device = [1.0; 263 * 4];
    let mut observed = [(FIRST, 0, false, 0); 4];
    let mut index = 0;
    assert_eq!(
        memory_operations(|| audio.process_interleaved_with_cue(
            &mut device,
            4,
            [0, 1, 2, 3],
            |sample| sample,
            |stamp, position, playing, frames| {
                observed[index] = (stamp, position, playing, frames.len());
                index += 1;
            },
        )),
        (0, 0)
    );
    assert_eq!(index, 4);
    assert_eq!(
        observed,
        [
            (FIRST, 0, false, 128),
            (FIRST, 0, false, 1),
            (FIRST, 0, true, 127),
            (FIRST, 127, true, 7)
        ]
    );
    assert!(
        device[..129 * 4]
            .chunks_exact(4)
            .all(|frame| frame == [0.5, -0.5, -0.25, 0.25])
    );
    assert_eq!(control.count_in_remaining(), 0);
    assert_eq!(control.snapshot().position, 134);
    assert!(control.snapshot().playing);

    reference_control.play();
    let mut expected = [0.0; 134 * 4];
    reference_audio.process_interleaved_with_cue(
        &mut expected,
        4,
        [0, 1, 2, 3],
        |sample| sample,
        |_, _, _, _| {},
    );
    assert!(expected.iter().any(|sample| *sample != 0.0));
    assert_eq!(device[129 * 4..], expected);
    let mut recorded = [[0.0; 2]; 160];
    assert_eq!(capture.read(&mut recorded), 134);
    for (captured, frame) in recorded[..134].iter().zip(expected.chunks_exact(4)) {
        assert_eq!(captured, &frame[..2]);
    }

    let mut next = [[0.0; 2]; 4];
    assert_eq!(memory_operations(|| audio.process(&mut next)), (0, 0));
    assert_eq!(control.count_in_remaining(), 0);
    assert_eq!(control.snapshot().position, 138);
    assert_eq!(drops.load(Relaxed), 0);
    assert_eq!(control.reclaim(), 0);
    assert_eq!(drops.load(Relaxed), 1);
}

#[test]
fn count_in_survives_same_generation_edits_and_stops_at_transport_cancellations() {
    let drops = Arc::new(AtomicUsize::new(0));
    let (mut control, mut audio) = connect(silent(), FIRST);
    let mut output = [[1.0; 2]; 4];
    let mut render = |audio: &mut ndms_realtime::AudioEndpoint, expected| {
        assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
        assert_eq!(output, [expected; 4]);
    };
    control.play_after_count_in(9, click(&drops)).unwrap();
    render(&mut audio, [0.5, -0.5]);
    control.publish(revision(1), silent()).unwrap();
    render(&mut audio, [0.5, -0.5]);
    assert_eq!(control.count_in_remaining(), 1);
    assert_eq!(control.snapshot().stamp, revision(1));
    assert_eq!(control.snapshot().position, 0);

    control.seek(99);
    assert_eq!(control.count_in_remaining(), 0);
    render(&mut audio, [0.0; 2]);
    assert_eq!(control.snapshot().position, 99);
    assert!(!control.snapshot().playing);

    control.play_after_count_in(7, click(&drops)).unwrap();
    control.play();
    assert_eq!(control.count_in_remaining(), 0);
    render(&mut audio, [0.0; 2]);
    assert_eq!(control.snapshot().position, 103);
    assert!(control.snapshot().playing);

    control.play_after_count_in(7, click(&drops)).unwrap();
    render(&mut audio, [0.5, -0.5]);
    assert_eq!(control.snapshot().position, 103);
    control.stop();
    render(&mut audio, [0.0; 2]);
    assert_eq!(control.count_in_remaining(), 0);
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);

    control.play_after_count_in(7, click(&drops)).unwrap();
    render(&mut audio, [0.5, -0.5]);
    let generation = GraphStamp {
        generation: 2,
        revision: 0,
    };
    control.publish(generation, silent()).unwrap();
    assert_eq!(control.count_in_remaining(), 0);
    render(&mut audio, [0.0; 2]);
    assert_eq!(control.snapshot().stamp, generation);
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);
    control.reclaim();
    assert_eq!(drops.load(Relaxed), 4);
}

#[test]
fn queued_count_ins_are_latest_wins_and_close_reclaims_pending_mixers() {
    let drops = Arc::new(AtomicUsize::new(0));
    let (mut control, mut audio) = connect(silent(), FIRST);
    for frames in 1..=4 {
        control.play_after_count_in(frames, click(&drops)).unwrap();
    }
    assert_eq!(
        control.play_after_count_in(5, click(&drops)),
        Err(CountInError::Full)
    );
    assert_eq!(drops.load(Relaxed), 1);
    assert_eq!(control.count_in_remaining(), 4);

    let mut pcm = [1.0; 8];
    assert_eq!(
        memory_operations(|| audio.process_interleaved(&mut pcm, 2)),
        (0, 0)
    );
    assert_eq!(pcm, [0.5, -0.5, 0.5, -0.5, 0.5, -0.5, 0.5, -0.5]);
    assert_eq!(control.count_in_remaining(), 0);
    assert_eq!(control.snapshot().position, 0);
    assert_eq!(drops.load(Relaxed), 1);
    assert_eq!(control.reclaim(), 0);
    assert_eq!(drops.load(Relaxed), 5);

    assert_eq!(
        memory_operations(|| audio.process_interleaved(&mut pcm, 2)),
        (0, 0)
    );
    assert_eq!(pcm, [0.0; 8]);
    assert_eq!(control.snapshot().position, 4);

    control.play_after_count_in(0, click(&drops)).unwrap();
    assert_eq!(drops.load(Relaxed), 6);
    control.play_after_count_in(7, click(&drops)).unwrap();
    control.play_after_count_in(8, click(&drops)).unwrap();
    assert_eq!(memory_operations(|| drop(audio)), (0, 0));
    assert_eq!(control.count_in_remaining(), 0);
    assert_eq!(drops.load(Relaxed), 6);
    assert_eq!(control.reclaim(), 1);
    assert_eq!(drops.load(Relaxed), 8);
    assert_eq!(
        control.play_after_count_in(1, click(&drops)),
        Err(CountInError::Closed)
    );
}

#[test]
fn session_count_in_drops_canceled_and_superseded_launches_without_callback_heap_activity() {
    let drops = Arc::new(AtomicUsize::new(0));
    let (mut control, mut audio) = connect(synth(), FIRST);
    control
        .play_after_session_count_in(FIRST, 0, (0, 0), 3, click(&drops))
        .unwrap();
    control.stop();
    let mut buffer = [[1.0; 2]; 8];
    assert_eq!(memory_operations(|| audio.process(&mut buffer)), (0, 0));
    assert_eq!(buffer, [[0.0; 2]; 8]);
    assert!(!control.snapshot().playing);

    control
        .play_after_session_count_in(FIRST, 0, (0, 0), 0, click(&drops))
        .unwrap();
    audio.process(&mut []);
    assert!(!control.snapshot().playing);
    assert!(control.count_in_pending());
    control.seek(16);
    assert_eq!(memory_operations(|| audio.process(&mut buffer)), (0, 0));
    assert!(!control.snapshot().playing);
    assert_eq!(control.snapshot().position, 16);

    control
        .play_after_session_count_in(FIRST, 16, (0, 0), 3, click(&drops))
        .unwrap();
    control.publish(revision(1), synth()).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut buffer)), (0, 0));
    assert!(!control.snapshot().playing);
    assert_eq!(control.snapshot().position, 16);
    assert_eq!(buffer, [[0.0; 2]; 8]);
    control.reclaim();
    assert_eq!(drops.load(Relaxed), 3);

    control
        .play_after_session_count_in(revision(1), 16, (0, 0), 0, click(&drops))
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut buffer)), (0, 0));
    assert!(control.snapshot().playing);
    assert_eq!(control.snapshot().position, 24);
}

#[test]
fn session_count_in_monitors_live_notes_while_the_playhead_waits() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let (mut control, mut audio) = connect(synth(), FIRST);
    control
        .play_after_session_count_in(FIRST, 0, (0, 0), 1024, Box::new(|_, _| {}))
        .unwrap();
    control
        .enqueue_live_midi(
            FIRST,
            &[LiveMidiEvent::new(MidiWireEvent {
                track: 0,
                frame_offset: 0,
                role: 0,
                channel: 0,
                kind: LiveMidiKind::NoteOn {
                    note_id: 1 << 63,
                    pitch: 64,
                    velocity: 0.8,
                },
            })],
        )
        .unwrap();
    let mut prefix = [[0.; 2]; 256];
    assert_eq!(memory_operations(|| audio.process(&mut prefix)), (0, 0));
    assert!(prefix.iter().any(|frame| frame[0].abs() > 0.001));
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);
    assert_eq!(control.count_in_remaining(), 768);
}

#[test]
fn folding_preserves_an_open_bus_but_a_renderer_change_still_ends_it() {
    let (mut control, mut audio) = connect(synth(), FIRST);
    let mut tap = control
        .start_bus_capture(FIRST, NodeId::Master, 128)
        .unwrap();
    control.play();
    let mut expected = [[0.0; 2]; 96];
    for (i, frames) in expected.chunks_mut(32).enumerate() {
        if i != 0 {
            control.publish_device_fold(revision(i as u64)).unwrap();
        }
        assert_eq!(memory_operations(|| audio.process(frames)), (0, 0));
        assert_eq!(tap.fault(), None);
    }
    let mut saved = [[0.0; 2]; 96];
    assert_eq!(tap.read(&mut saved), saved.len());
    assert_eq!(saved, expected);
    control.publish(revision(3), synth()).unwrap();
    audio.process(&mut [[0.0; 2]; 1]);
    assert_eq!(
        tap.fault(),
        Some(ndms_realtime::BusCaptureFault::GraphChanged)
    );
}

#[test]
fn folding_during_recording_count_in_keeps_the_boundary_and_the_first_frame() {
    let (mut control, mut audio) = connect(synth(), FIRST);
    let drops = Arc::new(AtomicUsize::new(0));
    control.publish_device_fold(revision(1)).unwrap();
    control
        .play_after_arrangement_count_in(revision(1), 64, 40, click(&drops))
        .unwrap();
    let capture = control
        .start_bus_capture(revision(1), NodeId::Master, 128)
        .unwrap();
    let mut block = [[0.0; 2]; 32];
    audio.process(&mut block);
    assert_eq!(control.count_in_remaining(), 8);
    control.publish_device_fold(revision(2)).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    assert!(control.snapshot().playing);
    assert_eq!(control.snapshot().position, 88);
    assert_eq!(capture.available_frames(), 24);
}

#[test]
fn folding_before_rolling_capture_acknowledges_exactly_once() {
    let (mut control, mut audio) = connect(synth(), FIRST);
    control.play();
    let mut block = [[0.0; 2]; 32];
    audio.process(&mut block);
    let acknowledgements = Arc::new(AtomicUsize::new(0));
    let received = Arc::clone(&acknowledgements);
    let capture = control
        .arm_rolling_capture(
            FIRST,
            Some((NodeId::Master, 128)),
            None,
            Box::new(move |frame| {
                received.fetch_add(if frame == Some(32) { 1 } else { 100 }, Relaxed);
                true
            }),
        )
        .unwrap()
        .unwrap();
    for i in 1..=2 {
        control.publish_device_fold(revision(i)).unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    }
    assert_eq!(acknowledgements.load(Relaxed), 1);
    assert_eq!(capture.available_frames(), 64);
}

#[test]
fn stopped_take_canceling_a_scene_during_pre_roll_preserves_arrangement_tempo() {
    use ndms_realtime::SessionEventKind;
    let (mut control, mut audio) = connect(super::session_renderer(), FIRST);
    let pass = control
        .arm_arrangement_take(FIRST, 128, 64, Box::new(|_, _| {}), true)
        .unwrap()
        .unwrap();
    control.queue_scene(FIRST, 1).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.; 2]; 32])),
        (0, 0)
    );
    control.cancel_scene_if_pending(FIRST, 1).unwrap();
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.; 2]; 64])),
        (0, 0)
    );
    let snapshot = control.snapshot();
    assert_eq!(snapshot.pending_scene, None);
    assert_eq!(snapshot.position, 160);
    assert_eq!(snapshot.session_bpm, 120.);
    assert!(matches!(control.poll_session_event().unwrap().kind,
        SessionEventKind::PassStarted{request,clock} if request == pass.id() && clock.bpm() == 120. && clock.frame == 128));
    assert_eq!(control.poll_session_event(), None);
}

#[test]
fn stopped_take_and_rolling_take_keep_the_armed_stamp_through_folds() {
    use ndms_realtime::SessionEventKind;
    for rolling in [false, true] {
        let (mut control, mut audio) = connect(synth(), FIRST);
        control.publish_device_fold(revision(1)).unwrap();
        let pass = if rolling {
            control.play();
            audio.process(&mut [[0.; 2]; 16]);
            control
                .arm_rolling_take(
                    revision(1),
                    None,
                    None,
                    Box::new(|frame| frame.is_some()),
                    true,
                )
                .unwrap()
                .session
                .unwrap()
        } else {
            control
                .arm_arrangement_take(revision(1), 16, 0, Box::new(|_, _| {}), true)
                .unwrap()
                .unwrap()
        };
        control.publish_device_fold(revision(2)).unwrap();
        assert_eq!(
            memory_operations(|| audio.process(&mut [[0.; 2]; 32])),
            (0, 0)
        );
        assert_eq!(control.snapshot().stamp, revision(2));
        let event = control.poll_session_event().unwrap();
        assert_eq!(event.stamp, revision(1));
        assert!(matches!(event.kind,
            SessionEventKind::PassStarted{request,clock} if request == pass.id() && clock.frame == 16));
        assert_eq!(
            control.snapshot().session_recording_position,
            Some((pass.id(), 48))
        );
    }
}

#[test]
fn stopped_take_opens_session_only_when_arrangement_samples_begin() {
    use ndms_realtime::SessionEventKind;
    for frames in [0, 24, 48] {
        let (mut control, mut audio) = connect(synth(), FIRST);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let mix = Box::new(move |_: &mut [[f32; 2]], _: Option<&mut [[f32; 2]]>| {
            count.fetch_add(1, Relaxed);
        });
        let pass = control
            .arm_arrangement_take(FIRST, 128, frames, mix, true)
            .unwrap()
            .unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
        assert_eq!(calls.load(Relaxed), 0);
        assert_eq!(control.poll_session_event(), None);
        if frames > 0 {
            assert_eq!(
                memory_operations(|| audio.process(&mut [[0.; 2]; 24])),
                (0, 0)
            );
            assert_eq!(control.poll_session_event(), None);
        }
        assert_eq!(
            memory_operations(|| audio.process(&mut [[0.; 2]; 64])),
            (0, 0)
        );
        assert!(matches!(control.poll_session_event().unwrap().kind,
            SessionEventKind::PassStarted{request,clock} if request == pass.id() && clock.frame == 128));
        assert_eq!(
            control.snapshot().session_recording_position,
            Some((pass.id(), if frames == 48 { 168 } else { 192 }))
        );
        assert_eq!(calls.load(Relaxed), if frames == 48 { 2 } else { 1 });
        assert_eq!(control.poll_session_event(), None);
    }
}

#[test]
fn rolling_take_opens_input_and_session_at_the_same_rendered_loop_sample() {
    use ndms_realtime::SessionEventKind;
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120,"loopOn":true,"loopStart":1,"loopEnd":2},
            "tracks":[{"type":1}]
        }))
        .unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&project, RATE).unwrap(), FIRST);
    control.seek(47_952);
    control.play();
    audio.process(&mut [[0.; 2]; 16]);
    let boundary = Arc::new(AtomicUsize::new(usize::MAX));
    let received = boundary.clone();
    let take = control
        .arm_rolling_take(
            FIRST,
            None,
            None,
            Box::new(move |frame| {
                received.store(frame.unwrap() as usize, Relaxed);
                true
            }),
            true,
        )
        .unwrap();
    let pass = take.session.unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
    assert_eq!(boundary.load(Relaxed), usize::MAX);
    assert_eq!(control.snapshot().session_recording_position, None);
    assert_eq!(control.poll_session_event(), None);
    assert_eq!(
        memory_operations(|| audio.process(&mut [[0.; 2]; 64])),
        (0, 0)
    );
    assert_eq!(boundary.load(Relaxed), 47_968);
    assert_eq!(control.snapshot().position, 24_032);
    assert_eq!(
        control.snapshot().session_recording_position,
        Some((pass.id(), 48_032))
    );
    assert!(matches!(control.poll_session_event().unwrap().kind,
        SessionEventKind::PassStarted{request,clock} if request == pass.id() && clock.frame == 47_968));
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::Wrapped {
            end: 48_000,
            landing: 24_000
        }
    ));
    assert_eq!(control.poll_session_event(), None);
}
