// SPDX-License-Identifier: AGPL-3.0-only

//! The BPM field is heard while it is dragged: TempoField.cs 23 sends every step, and
//! TransportViewModel.cs 89-111 hands it to the engine at once.

use super::tempo::Gesture;
use super::tempo_follow_tests::{play_slot, slot_project};
use super::*;
use ndms_realtime::Snapshot;
use serde_json::{Value, json};
use std::time::Instant;

struct Rig {
    app: Desktop,
    ctx: Context,
}

impl Rig {
    /// A synth plays its clip from beat 32, far enough that a kept sample shows as a jump.
    fn playing(master: Value) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120}, "master":master,
                "tracks":[{"type":1,"instrument":{"kind":0},"midiClips":[
                    {"startBeat":0,"lengthBeats":64,"notes":[{"pitch":60,"length":64}]}
                ]}]
            }))
            .unwrap();
        let mut rig = Self::open(document);
        let session = &rig.app.workspace.as_ref().unwrap().session;
        rig.app.playback.connect_recording_test_clock(session);
        rig.app.playback.seek(32.0);
        rig.app.playback.play_recording_test_clock();
        rig.until("playback", |at| at.playing && at.session_beat > 32.0);
        rig
    }

    fn slot(master: Value) -> Self {
        let mut rig = Self::open(slot_project(json!({"bpm":120}), master));
        play_slot(&mut rig.app, &rig.ctx);
        rig
    }

    fn open(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        Self { app, ctx }
    }

    /// What every frame of the window does for playback.
    fn frame(&mut self) -> Snapshot {
        self.app.poll_panels(&self.ctx);
        let workspace = self.app.workspace.as_mut().unwrap();
        self.app.playback.tick(
            &self.ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            1_000.0,
            Default::default(),
            |_| {},
        );
        assert_eq!(self.app.playback.error, None);
        self.app.playback.recording_test_snapshot()
    }

    fn until(&mut self, what: &str, ready: impl Fn(&Snapshot) -> bool) -> Snapshot {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let at = self.frame();
            if ready(&at) {
                return at;
            }
            assert!(Instant::now() < deadline, "no {what}: {at:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn stamp(&self) -> Stamp {
        self.app.workspace.as_ref().unwrap().session.stamp()
    }

    fn gesture(&mut self, gesture: Option<Gesture>) {
        let stamp = self.stamp();
        self.app
            .dispatch(Action::TempoGesture(stamp, gesture), &self.ctx);
    }

    fn drag(&mut self, bpm: f64) {
        let changed = bpm != 120.0;
        self.gesture(Some(Gesture::Drag { bpm, changed }));
    }

    fn release(&mut self, bpm: f64) {
        self.gesture(Some(Gesture::Release { bpm, changed: true }));
    }

    /// The beats that the playhead may be away from where the change left it.
    fn assert_beat(&self, at: &Snapshot, from: f64, since: Instant) {
        let moved = at.session_beat - from;
        let passed = (since.elapsed().as_secs_f64() + 0.2) * 300.0 / 60.0;
        assert!((-0.3..=passed).contains(&moved), "{moved} beats away");
        assert!((self.app.playback.beat - at.session_beat).abs() < 0.5);
    }

    fn tempo_lane(&self) -> Vec<(f64, f64)> {
        let manifest = self.app.workspace.as_ref().unwrap();
        crate::song::array(&manifest.session.document().manifest()["master"]["automation"])
            .iter()
            .filter(|lane| lane["target"] == 6)
            .flat_map(|lane| crate::song::array(&lane["points"]))
            .map(|point| {
                (
                    point["beat"].as_f64().unwrap(),
                    point["value"].as_f64().unwrap(),
                )
            })
            .collect()
    }
}

fn lane(bpm: f64) -> Value {
    json!({"automation":[{"target":6,"points":[{"beat":0,"value":bpm}]}]})
}

#[test]
fn f0075_a_bpm_drag_is_heard_before_it_is_released() {
    let mut rig = Rig::playing(json!({}));
    let saved = rig.stamp();
    for bpm in [150.0, 151.0, 90.0] {
        rig.drag(bpm);
        let since = Instant::now();
        let at = rig.until("dragged tempo", |at| at.session_bpm == bpm);
        assert!(at.playing);
        // Transport.h 47-59: the sample stays, so the beat moves.
        let beat = at.position as f64 / at.sample_rate * bpm / 60.0;
        rig.assert_beat(&at, beat - 0.1, since);
        assert_eq!(rig.stamp(), saved);
    }
    rig.release(90.0);
    assert_eq!(rig.stamp().revision, saved.revision + 1);
    let at = rig.until("released tempo", |at| at.stamp.revision == 1);
    assert_eq!((at.session_bpm, at.playing), (90.0, true));
    // The whole drag is one step.
    rig.app.dispatch(Action::Undo, &rig.ctx);
    rig.until("tempo before the drag", |at| at.session_bpm == 120.0);
    let session = &rig.app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest()["transport"]["bpm"], 120);
}

#[test]
fn f0075_a_bpm_drag_that_ends_without_a_release_gives_the_tempo_back() {
    let mut rig = Rig::playing(json!({}));
    let saved = rig.stamp();
    rig.drag(150.0);
    rig.until("dragged tempo", |at| at.session_bpm == 150.0);
    // Escape and a lost focus end the field's drag without a release.
    rig.gesture(None);
    let at = rig.until("saved tempo", |at| at.session_bpm == 120.0);
    assert!(at.playing);
    assert_eq!(rig.stamp(), saved);
}

#[test]
fn f0075_a_bpm_drag_takes_the_tempo_over_from_the_lane_at_the_same_beat() {
    let mut rig = Rig::playing(lane(100.0));
    let before = rig.until("the lane", |at| at.session_bpm == 100.0);
    let since = Instant::now();
    rig.drag(60.0);
    let at = rig.until("dragged tempo", |at| at.session_bpm == 60.0);
    // Transport.cpp 28-46: a hand over keeps the beat.
    rig.assert_beat(&at, before.session_beat, since);
    rig.release(60.0);
    let at = rig.until("released tempo", |at| at.stamp.revision == 1);
    assert_eq!(at.session_bpm, 60.0);
    rig.assert_beat(&at, before.session_beat, since);
    assert_eq!(rig.tempo_lane(), [(0.0, 100.0)]);
}

#[test]
fn f0075_a_steady_bpm_drag_is_heard_while_the_pointer_still_moves() {
    let mut rig = Rig::playing(json!({}));
    let deadline = Instant::now() + Duration::from_secs(10);
    // A new value every frame, faster than a graph is ready.
    for step in 0.. {
        rig.drag(130.0 + f64::from(step % 100));
        if rig.frame().session_bpm != 120.0 {
            break;
        }
        assert!(Instant::now() < deadline, "the drag was never heard");
        std::thread::sleep(Duration::from_micros(200));
    }
}

#[test]
fn f0075_a_bpm_drag_keeps_a_launched_session_slot() {
    for master in [json!({}), lane(120.0)] {
        let mut rig = Rig::slot(master);
        for bpm in [150.0, 90.0] {
            rig.drag(bpm);
            let at = rig.until("dragged tempo", |at| at.session_bpm == bpm);
            assert!(at.playing && at.session_slots_active, "{at:?}");
        }
        rig.release(90.0);
        let at = rig.until("released tempo", |at| at.stamp.revision == 1);
        assert!(at.session_slots_active, "{at:?}");
        assert_eq!(at.session_bpm, 90.0);
    }
}

/// EngineAutomationWrite.cpp 187-189 asks only for a rolling transport, and 91-93 holds the tempo
/// by hand while it is written, so the beat stays.
#[test]
fn f0075_a_recorded_bpm_drag_is_heard_and_written_while_session_or_arrangement_plays() {
    for session in [false, true] {
        for master in [json!({}), lane(120.0)] {
            let mut rig = if session {
                Rig::slot(master)
            } else {
                Rig::playing(master)
            };
            rig.app.dispatch(Action::ToggleTempoRecording, &rig.ctx);
            let before = rig.frame();
            let since = Instant::now();
            let mut beats = Vec::new();
            for bpm in [150.0, 90.0] {
                rig.drag(bpm);
                let at = rig.until("written tempo", |at| at.session_bpm == bpm);
                rig.assert_beat(&at, before.session_beat, since);
                assert_eq!(at.session_slots_active, session);
                beats.push(at.session_beat);
            }
            assert_eq!(rig.stamp().revision, 0);
            rig.release(90.0);
            assert_eq!(rig.stamp().revision, 1, "session {session}");
            let at = rig.until("the lane", |at| at.stamp.revision == 1);
            assert!(at.playing);
            assert_eq!(at.session_slots_active, session, "{at:?}");
            assert_eq!(at.session_bpm, 90.0);
            rig.assert_beat(&at, before.session_beat, since);
            let lane = rig.tempo_lane();
            assert!(lane.iter().any(|&(beat, bpm)| bpm == 150.0
                && (before.session_beat - 0.1..beats[0]).contains(&beat)));
            assert!(
                lane.iter()
                    .any(|&(beat, bpm)| bpm == 90.0 && (beats[0] - 0.1..beats[1]).contains(&beat))
            );
        }
    }
}

/// The condition of EngineAutomationWrite.cpp 187-189 holds for every target.
#[test]
fn f0075_a_controller_writes_its_lane_while_a_session_slot_plays() {
    let mut rig = Rig::slot(json!({}));
    rig.app.dispatch(Action::ToggleTempoRecording, &rig.ctx);
    let track = rig.app.workspace.as_ref().unwrap().session.track_id(0);
    let command = ndms_session::Command::SetVolume {
        track: track.unwrap(),
        value: 0.25,
    };
    let from = rig.frame();
    assert!(from.session_slots_active, "{from:?}");
    let moved = Action::ControllerCommands(vec![command]);
    rig.app.dispatch(moved, &rig.ctx);
    rig.until("a later beat", |at| {
        at.session_beat > from.session_beat + 0.1
    });
    rig.app.dispatch(Action::Stop, &rig.ctx);
    let session = &rig.app.workspace.as_ref().unwrap().session;
    let lanes = &session.document().manifest()["tracks"][0]["automation"];
    let points = crate::song::array(&lanes[0]["points"]);
    assert_eq!(lanes[0]["target"].as_i64().unwrap_or(0), 0, "{lanes}");
    let last = points.last().expect("a written lane");
    assert_eq!(last["value"], 0.25);
    assert!(last["beat"].as_f64().unwrap() > from.session_beat);
}

/// Two tracks that do not follow the beat: a chord that is held, and the echoes of a short note.
fn ringing_song() -> Value {
    let notes = |length: f64| {
        json!([{"startBeat":0,"lengthBeats":64,"notes":[
            {"pitch":48,"length":length},{"pitch":55,"length":length}
        ]}])
    };
    json!({
        "formatVersion":39, "transport":{"bpm":120}, "master":{"devices":[{"builtinKind":2}]},
        "tracks":[
            {"type":1,"instrument":{"kind":0},"midiClips":notes(64.0)},
            {"type":1,"instrument":{"kind":0},"midiClips":notes(0.25),
                "devices":[{"builtinKind":2},{"builtinKind":3,"params":[0.0]}]}
        ]
    })
}

/// Nota keeps the devices and the sample of the playhead (Transport.h 47-59).
#[test]
fn f0075_voices_and_echoes_play_on_while_the_bpm_field_moves() {
    const BLOCKS: usize = 40;
    enum Step {
        Drag(f64),
        Release(f64),
        Undo(f64),
        Wait,
    }
    let play = |steps: &[Step]| {
        let song = ProjectDocument::new().with_manifest(ringing_song());
        let mut rig = Rig::open(song.unwrap());
        let session = &rig.app.workspace.as_ref().unwrap().session;
        let mut clock = rig.app.playback.connect_stepped_test_clock(session);
        rig.app.playback.play_recording_test_clock();
        let mut audio = Vec::new();
        for step in [Step::Wait].iter().chain(steps) {
            let heard = match *step {
                Step::Drag(bpm) => {
                    rig.drag(bpm);
                    bpm
                }
                Step::Release(bpm) => {
                    rig.release(bpm);
                    bpm
                }
                Step::Undo(bpm) => {
                    rig.app.dispatch(Action::Undo, &rig.ctx);
                    bpm
                }
                Step::Wait => 120.0,
            };
            rig.frame();
            rig.app.playback.wait_for_prepared_graph();
            rig.frame();
            for _ in 0..BLOCKS {
                clock.step();
                audio.extend_from_slice(clock.samples());
            }
            assert_eq!(rig.frame().session_bpm, heard);
        }
        audio
    };
    let plain = play(&[Step::Wait, Step::Wait, Step::Wait, Step::Wait]);
    let tail = &plain[plain.len() - 1024..];
    assert!(tail.iter().any(|sample| sample.abs() > 1e-3));
    let moved = play(&[
        Step::Drag(150.0),
        Step::Drag(90.0),
        Step::Release(90.0),
        Step::Undo(120.0),
    ]);
    assert_eq!(plain.iter().zip(&moved).position(|(a, b)| a != b), None);
}

/// Audio with Warp off keeps its place in seconds at every step of the drag
/// (EngineTempoPlacement.cpp 51-83), so nobody hears the tempo change.
#[test]
fn f0075_unwarped_audio_stays_in_time_while_the_bpm_field_moves() {
    let play = |steps: &[Option<f64>]| {
        let noise =
            (0..192_000_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 131_072.0);
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames: noise.map(|sample| [sample, -sample]).collect(),
        };
        let asset = ndms_project::PreparedAudio::stage(std::sync::Arc::new(audio), 2).unwrap();
        let (song, _) = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120}, "master":{},
                "tracks":[{"type":0}]
            }))
            .unwrap()
            .with_prepared_audio_clip(0, asset, 0.25)
            .unwrap();
        let mut rig = Rig::open(song);
        let session = &rig.app.workspace.as_ref().unwrap().session;
        let mut clock = rig.app.playback.connect_stepped_test_clock(session);
        rig.app.playback.play_recording_test_clock();
        let mut audio = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            match step {
                Some(bpm) if index + 1 == steps.len() => rig.release(*bpm),
                Some(bpm) => rig.drag(*bpm),
                None => {}
            }
            rig.frame();
            rig.app.playback.wait_for_prepared_graph();
            rig.frame();
            for _ in 0..40 {
                clock.step();
                audio.extend_from_slice(clock.samples());
            }
            assert_eq!(rig.frame().session_bpm, step.unwrap_or(120.0));
        }
        audio
    };
    let plain = play(&[None; 4]);
    assert!(
        plain[plain.len() - 64..]
            .iter()
            .any(|sample| *sample != 0.0)
    );
    let moved = play(&[None, Some(150.0), Some(90.0), Some(90.0)]);
    assert_eq!(plain.iter().zip(&moved).position(|(a, b)| a != b), None);
}
