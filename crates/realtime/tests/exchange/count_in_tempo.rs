// SPDX-License-Identifier: AGPL-3.0-only
// Reference Nota ea4778c2: a count-in keeps the beats that are left when the tempo changes
// (RenderSessionAndMonitor.cpp 636-664), and the take still starts where the playhead stands
// (Transport.h 47-67).

use super::*;
use ndms_realtime::{CountInClock, CountInMixer, SessionEventKind};

const BLOCK: usize = 100;
/// Beat 4 at 120 BPM.
const START: u64 = 96_000;

fn song(bpm: u32) -> Renderer {
    renderer(bpm, json!([]))
}

fn renderer(bpm: u32, automation: serde_json::Value) -> Renderer {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 1,
            "transport": { "bpm": bpm },
            "master": { "automation": automation },
            "tracks": [{
                "type": 1,
                "instrument": { "kind": 0 },
                "midiClips": [{ "startBeat": 0, "lengthBeats": 64, "notes": [
                    { "pitch": 48, "start": 0, "length": 64 }
                ]}]
            }]
        }))
        .unwrap();
    Renderer::prepare(&document, RATE).unwrap()
}

fn beats(frames: u64, bpm: u32) -> f64 {
    frames as f64 * f64::from(bpm) / (60. * f64::from(RATE))
}

/// Fills the count-in with a level that the transport never plays.
fn click() -> Box<CountInMixer> {
    Box::new(|main, _| main.fill([0.5, -0.5]))
}

fn clicked(block: &[[f32; 2]]) -> usize {
    block.iter().take_while(|frame| frame[0] == 0.5).count()
}

#[test]
fn a_tempo_change_in_a_count_in_keeps_the_beats_that_are_left() {
    // The count-in at 120 BPM, the tempos that arrive after so many frames, and the frame where
    // the take then starts.
    for (frames, changes, expected) in [
        (1_000, &[(200, 150)][..], 200 + 640),
        (1_000, &[(200, 60)], 200 + 1_600),
        (1_000, &[(200, 150), (400, 90)], 400 + 733),
        (1_000, &[(900, 121), (900, 120), (900, 300)], 900 + 40),
        // Less than half a frame is left, so the take starts with the new graph.
        (201, &[(200, 480)], 200),
        // The count-in ran out on a block boundary, before the pass could open.
        (1_000, &[(1_000, 60)], 1_000),
    ] {
        let clock = CountInClock::new(frames);
        let (mut control, mut audio) = connect(song(120), FIRST);
        let mut bus = control
            .start_bus_capture(FIRST, NodeId::Master, 1 << 15)
            .unwrap();
        let pass = control
            .arm_arrangement_take(FIRST, START, clock.clone(), click(), true)
            .unwrap()
            .unwrap();
        assert!(!clock.started());
        // The callback has to pick the count-in up before a graph may change its speed.
        assert!(matches!(
            control.publish_take_tempo(revision(1), song(150), None),
            Err(ndms_realtime::PublishError::Recording)
        ));
        let mut played = Vec::new();
        let mut run = |audio: &mut ndms_realtime::AudioEndpoint, frames: usize| {
            for _ in (0..frames).step_by(BLOCK) {
                let mut block = [[0.; 2]; BLOCK];
                assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
                played.extend_from_slice(&block);
            }
            played.len()
        };
        let mut done = 0;
        for (index, &(at, bpm)) in changes.iter().enumerate() {
            done = run(&mut audio, at - done);
            assert!(clock.started() && control.count_in_pending());
            control
                .publish_take_tempo(revision(1 + index as u64), song(bpm), None)
                .unwrap();
            if changes.get(index + 1).is_some_and(|next| next.0 == at) {
                assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
            }
        }
        run(&mut audio, 3_000 - done);
        let bpm = changes.last().unwrap().1;
        assert!(!control.count_in_pending());
        assert_eq!(clock.frames(), expected, "{changes:?}");
        assert_eq!(clicked(&played) as u64, expected, "{changes:?}");
        // Every edit reports the stopped playhead, then the pass opens on the same frame.
        for (index, &(_, bpm)) in changes.iter().enumerate() {
            let event = control.poll_session_event().unwrap();
            let SessionEventKind::TakeTempo { next, frame, clock } = event.kind else {
                panic!("{event:?}");
            };
            assert_eq!((next, frame), (revision(1 + index as u64), START));
            assert_eq!(clock.frame, START);
            assert_eq!(clock.bpm(), f64::from(bpm));
            assert!((clock.beat() - beats(START, bpm)).abs() < 1e-9);
        }
        let event = control.poll_session_event().unwrap();
        let SessionEventKind::PassStarted { request, clock } = event.kind else {
            panic!("{event:?}");
        };
        assert_eq!(
            (event.stamp, request, clock.frame),
            (FIRST, pass.id(), START)
        );
        assert_eq!(clock.bpm(), f64::from(bpm));
        assert!((clock.beat() - beats(START, bpm)).abs() < 1e-9);
        assert_eq!(control.poll_session_event(), None);

        let rolled = 3_000 - expected;
        let snapshot = control.snapshot();
        assert_eq!(snapshot.position, START + rolled);
        assert_eq!(snapshot.stamp, revision(changes.len() as u64));
        assert_eq!(
            snapshot.session_recording_position,
            Some((pass.id(), START + rolled))
        );
        let mut recorded = vec![[0.; 2]; 4_000];
        assert_eq!(bus.read(&mut recorded) as u64, rolled);
        assert_eq!((bus.fault(), bus.dropped_frames()), (None, 0));
        assert_eq!(recorded[..rolled as usize], played[expected as usize..]);
    }
}

#[test]
fn the_shared_clock_tells_the_beats_that_were_left_at_any_frame() {
    let clock = CountInClock::new(1_000);
    let (mut control, mut audio) = connect(song(120), FIRST);
    control
        .arm_arrangement_take(FIRST, START, clock.clone(), click(), false)
        .unwrap();
    assert_eq!((clock.frames(), clock.changes()), (1_000, 0));
    audio.process(&mut [[0.; 2]; 200]);
    control
        .publish_take_tempo(revision(1), song(150), None)
        .unwrap();
    assert_eq!(clock.changes(), 0);
    audio.process(&mut [[0.; 2]; 200]);
    assert_eq!((clock.frames(), clock.changes()), (840, 1));
    assert_eq!(control.count_in_remaining(), 440);
    let change = clock.change(0).unwrap();
    assert_eq!((change.from, change.left, change.speed), (200, 800., 1.25));
    assert_eq!(clock.change(1), None);
    // A key pressed before the change is placed by the speed that it was heard at.
    for (frame, left) in [
        (0, 1_000.),
        (150, 850.),
        (200, 800.),
        (280, 700.),
        (840, 0.),
    ] {
        assert!(
            (clock.left_at(frame) - left).abs() < 1e-9,
            "{frame}: {}",
            clock.left_at(frame)
        );
    }
}

#[test]
fn a_held_tempo_moves_the_count_in_start_with_its_beat() {
    // The lane plays 2 beats at 120 and 6 at 100 BPM before beat 8.
    let start = 48_000 + 172_800;
    let lane = json!([{ "target": 6, "points": [
        { "beat": 0, "value": 120 }, { "beat": 2, "value": 120 }, { "beat": 2, "value": 100 }
    ] }]);
    let clock = CountInClock::new(1_000);
    let (mut control, mut audio) = connect(renderer(120, lane), FIRST);
    let pass = control
        .arm_arrangement_take(FIRST, start, clock.clone(), click(), true)
        .unwrap()
        .unwrap();
    audio.process(&mut [[0.; 2]; 200]);
    assert!((control.snapshot().session_beat - 8.).abs() < 1e-9);

    let mut held = song(150);
    held.hold_tempo(true);
    control.publish_take_tempo(revision(1), held, None).unwrap();
    let mut block = [[0.; 2]; 1_000];
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    // 800 frames at 100 BPM last 533 at 150.
    assert_eq!((clock.frames(), clicked(&block)), (733, 533));
    let landed = 8 * 19_200;
    let event = control.poll_session_event().unwrap();
    let SessionEventKind::TakeTempo { frame, clock, .. } = event.kind else {
        panic!("{event:?}");
    };
    assert_eq!((frame, clock.frame), (start, landed));
    assert!((clock.beat() - 8.).abs() < 1e-9);
    assert!(matches!(control.poll_session_event().unwrap().kind,
        SessionEventKind::PassStarted { request, clock }
            if request == pass.id() && clock.frame == landed && clock.bpm() == 150.));
    // The take counts on from the frame that it was armed on.
    assert_eq!(control.snapshot().position, landed + 467);
    assert_eq!(
        control.snapshot().session_recording_position,
        Some((pass.id(), start + 467))
    );
}

#[test]
fn a_slot_take_starts_after_the_beats_that_were_left() {
    let clock = CountInClock::new(1_000);
    let (mut control, mut audio) = connect(song(120), FIRST);
    control
        .play_after_session_count_in(FIRST, 0, (0, 0), clock.clone(), click())
        .unwrap();
    audio.process(&mut [[0.; 2]; 200]);
    control
        .publish_take_tempo(revision(1), song(150), None)
        .unwrap();
    let mut block = [[0.; 2]; 1_000];
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    assert_eq!((clock.frames(), clicked(&block)), (840, 640));
    assert!(control.snapshot().playing);
    assert_eq!(control.snapshot().position, 360);
}

#[test]
fn a_count_in_refuses_every_other_graph_and_a_tempo_past_its_log() {
    let clock = CountInClock::new(1 << 20);
    let (mut control, mut audio) = connect(song(120), FIRST);
    control
        .arm_arrangement_take(FIRST, START, clock.clone(), click(), false)
        .unwrap();
    audio.process(&mut [[0.; 2]; 16]);
    assert!(
        control
            .publish_listener_tempo(revision(1), song(150), None)
            .is_err()
    );
    let mut next = 1;
    while clock.changes() < CountInClock::CHANGES {
        let bpm = if next % 2 == 0 { 120 } else { 150 };
        control
            .publish_take_tempo(revision(next), song(bpm), None)
            .unwrap();
        assert_eq!(
            memory_operations(|| audio.process(&mut [[0.; 2]; 16])),
            (0, 0)
        );
        control.reclaim();
        next += 1;
    }
    assert_eq!(clock.changes() as u64, next - 1);
    assert!(clock.changes() >= 128, "{}", clock.changes());
    assert!(
        control
            .publish_take_tempo(revision(next), song(90), None)
            .is_err()
    );
    audio.process(&mut [[0.; 2]; 16]);
    assert!(control.count_in_pending() && !control.snapshot().faulted);
}

#[test]
fn a_take_counted_in_past_the_loop_end_starts_from_the_loop_start() {
    let song = |bpm: u32, on: bool| {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "sceneCount": 1,
                "transport": {"bpm": bpm, "loopOn": on, "loopStart": 2, "loopEnd": 6},
                "tracks": [{"type": 1, "instrument": {"kind": 0}, "midiClips": [
                    {"startBeat": 0, "lengthBeats": 64, "notes": [
                        {"pitch": 48, "start": 0, "length": 64}
                    ]}
                ]}]
            }))
            .unwrap();
        Renderer::prepare(&document, RATE).unwrap()
    };
    // Beat 4 at 120 BPM waits on beat 8 at 240 BPM and on beat 2 at 60 BPM. The loop takes it back
    // only when the take starts: RenderBlockLoop.cpp 536-555, Transport.h 131-139.
    for (tempos, on, landing) in [
        (&[240][..], true, 24_000),
        (&[240, 60], true, START),
        (&[60, 240], true, 24_000),
        (&[240], false, START),
    ] {
        let clock = CountInClock::new(4_000);
        let (mut control, mut audio) = connect(song(120, on), FIRST);
        let pass = control
            .arm_arrangement_take(FIRST, START, clock.clone(), click(), true)
            .unwrap()
            .unwrap();
        audio.process(&mut [[0.; 2]; BLOCK]);
        for (index, &bpm) in tempos.iter().enumerate() {
            control
                .publish_take_tempo(revision(1 + index as u64), song(bpm, on), None)
                .unwrap();
            let mut block = [[0.; 2]; BLOCK];
            assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
            // The playhead waits on its sample, past the loop end or not.
            assert_eq!(control.snapshot().position, START);
        }
        let done = BLOCK * (1 + tempos.len());
        let mut rest = vec![[0.; 2]; clock.frames() as usize + 1_000 - done];
        assert_eq!(memory_operations(|| audio.process(&mut rest)), (0, 0));
        let snapshot = control.snapshot();
        assert_eq!(snapshot.position, landing + 1_000, "{tempos:?}");
        assert_eq!(
            snapshot.session_recording_position,
            Some((pass.id(), START + 1_000))
        );
        let started = std::iter::from_fn(|| control.poll_session_event()).find_map(|event| {
            match event.kind {
                SessionEventKind::PassStarted { clock, .. } => Some(clock.frame),
                SessionEventKind::Wrapped { .. } => panic!("{event:?}"),
                _ => None,
            }
        });
        assert_eq!(started, Some(landing));
    }
}
