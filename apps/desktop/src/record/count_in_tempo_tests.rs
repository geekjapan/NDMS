// SPDX-License-Identifier: AGPL-3.0-only
// A tempo changed in a take's count-in. Nota ea4778c2 keeps the beats that are left and clicks on
// at the new speed (RenderSessionAndMonitor.cpp 636-664). The take starts where the playhead
// stands (Transport.h 47-59), and a key keeps the beat it was played on (RenderLiveMidi.cpp
// 417-419).

use super::arrangement_tests::stop_take;
use super::live_midi::MidiTake;
use super::live_tempo_tests::{capture, close, journal, review, tap, tick};
use super::stepped::SteppedClock;
use super::tapped_tempo_tests::{RATE, bpm, manifest, open, session};
use super::*;
use eframe::egui::{Event, Key, RawInput};
use serde_json::{Value, json};
use std::{cell::RefCell, time::Instant};

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

/// An armed instrument at 120 BPM, which gives the take a Session pass.
fn instrument() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "sceneCount":1,
            "tracks":[{"type":1,"armed":true,"instrument":{"kind":0}}]
        }))
        .unwrap()
}

/// Count in one bar to beat 4.
fn count_in(app: &mut Desktop, ctx: &Context) {
    app.recording.settings.count_in_bars = 1;
    app.playback.beat = 4.0;
    app.recording_action(RecordingAction::Start, ctx);
    assert!(app.playback.slot_count_pending());
}

/// A clock that a test steps, with the playhead and its input on beat 4.
fn connect(app: &mut Desktop) -> SteppedClock {
    let mut clock = SteppedClock::connect(app);
    app.playback.seek(4.0);
    clock.step();
    clock
}

fn key(app: &mut Desktop, ctx: &Context, key: Key, pressed: bool) {
    let event = Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Default::default(),
    };
    let input = RawInput {
        events: vec![event],
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| app.typing_input(ctx));
}

fn wait(app: &mut Desktop, ctx: &Context, what: &str, done: impl Fn(&mut Desktop) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !done(app) {
        tick(app, ctx);
        assert!(
            Instant::now() < deadline,
            "{what}: {:?} {:?}",
            app.recording.message,
            app.playback.error
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait_beats_left(app: &mut Desktop, ctx: &Context, left: f64) {
    wait(app, ctx, "the count-in", |app| {
        let frames = app
            .playback
            .recording_preview_control()
            .unwrap()
            .count_in_remaining();
        frames as f64 * bpm(app) / 60.0 / f64::from(RATE) <= left
    });
}

/// The keys in the journal: whether pressed, pitch, frame, and frames before the take.
fn keys(directory: &Path) -> Vec<(bool, u64, u64, Option<u64>)> {
    std::fs::read_to_string(directory.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|event| {
            let midi = event.get("Midi")?;
            let kind = &midi["kind"];
            let (on, key) = match (kind.get("NoteOn"), kind.get("Off")) {
                (Some(key), _) => (true, key),
                (_, Some(key)) => (false, key),
                _ => return None,
            };
            Some((
                on,
                key[1].as_u64()?,
                midi["frame"].as_u64()?,
                midi["pickup_frames"].as_u64(),
            ))
        })
        .collect()
}

#[test]
fn f0148_a_tap_in_the_count_in_keeps_its_beats_and_the_keys_on_theirs() {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(instrument(), &ctx, tmp.path());
    let original = manifest(&app).clone();
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    count_in(&mut app, &ctx);
    let directory = capture(&app).directory().to_owned();

    // A is played before the tap, S is held over it, and D is held into the take.
    wait_beats_left(&mut app, &ctx, 3.7);
    key(&mut app, &ctx, Key::A, true);
    wait_beats_left(&mut app, &ctx, 3.4);
    key(&mut app, &ctx, Key::A, false);
    key(&mut app, &ctx, Key::S, true);
    wait_beats_left(&mut app, &ctx, 3.0);
    tap(&mut app, &ctx, 240.0);
    assert_eq!(bpm(&app), 240.0, "the tap waited for the take to start");
    assert_eq!(app.notice.as_ref().unwrap().message, "Tap tempo · 240 BPM");
    // The playhead keeps its sample, 96,000, which is beat 8 now.
    wait(&mut app, &ctx, "the new tempo", |app| {
        app.playback.recording_test_snapshot().session_bpm == 240.0
    });
    assert!(capture(&app).count_in_waiting());
    let clock = app.playback.recording_test_snapshot();
    assert_eq!((clock.position, clock.playing), (96_000, false));
    close(clock.session_beat, 8.0);
    close(app.playback.beat, 8.0);
    wait_beats_left(&mut app, &ctx, 1.5);
    key(&mut app, &ctx, Key::S, false);
    key(&mut app, &ctx, Key::D, true);
    // The writer shows a key within a few milliseconds.
    let live = RefCell::new(Vec::new());
    wait(&mut app, &ctx, "the keys", |app| {
        let tempo = session(app).playback_tempo().unwrap();
        let takes = capture(app).arrangement_midi_previews(session(app), &tempo);
        *live.borrow_mut() = takes.iter().flat_map(MidiTake::note_spans).collect();
        live.borrow().len() == 3
    });
    let live = live.into_inner();

    wait(&mut app, &ctx, "the take", |app| {
        !capture(app).count_in_waiting()
            && app.playback.recording_test_snapshot().session_beat >= 9.0
    });
    key(&mut app, &ctx, Key::D, false);
    wait(&mut app, &ctx, "the end", |app| {
        app.playback.recording_test_snapshot().session_beat >= 9.5
    });
    stop_take(&mut app, &ctx);
    let taken = review(&app);
    assert!(taken.report.problem.is_none(), "{:?}", taken.report.problem);
    let take = &taken.recording.takes()[0];
    assert_eq!(take.start_frame, 96_000);
    assert_eq!(journal(&directory), [(96_000, 8.0, 240.0)]);

    // The callback changes the speed within the beat after the tap. Every key is as far from the
    // take as the clicks that were left when it was played.
    let events = std::fs::read_to_string(directory.join("events.jsonl")).unwrap();
    let left = (events.lines())
        .find_map(|line| {
            serde_json::from_str::<Value>(line).unwrap()["ProjectTempo"]["count_in"].as_u64()
        })
        .unwrap();
    assert!((48_000..=72_000).contains(&left), "{left}");
    let keys = keys(&directory);
    let pressed = |on, pitch| {
        let &(.., frame, before) = keys
            .iter()
            .find(|key| (key.0, key.1) == (on, pitch))
            .unwrap();
        match before {
            Some(before) if before > left => 4.0 - before as f64 / 24_000.0,
            Some(before) => 8.0 - before as f64 / 24_000.0,
            None => frame as f64 / 12_000.0,
        }
    };
    let expected = [60, 62, 64].map(|pitch| (pressed(true, pitch), pressed(false, pitch)));
    for ((from, to), beats) in expected.iter().zip([(0.3, 0.6), (0.6, 6.5), (6.5, 9.0)]) {
        // The keys were played late by a few milliseconds. The playhead that the test waits for is
        // up to a block, 0.1 beats, ahead of the input once the take runs.
        assert!(
            (beats.0 - 0.1..beats.0 + 0.4).contains(from),
            "{expected:?}"
        );
        assert!((beats.1 - 0.1..beats.1 + 0.4).contains(to), "{expected:?}");
    }
    let clip = &manifest(&app)["tracks"][0]["midiClips"][0];
    close(number(&clip["startBeat"]), expected[0].0);
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 3, "{notes:?}");
    for (pitch, (from, to)) in [60, 62, 64].into_iter().zip(expected) {
        let note = notes.iter().find(|note| note["pitch"] == pitch).unwrap();
        close(number(&clip["startBeat"]) + number(&note["start"]), from);
        close(number(&note["length"]), to - from);
    }
    // The notes were on the same beats while the count-in ran.
    for (shown, (from, to)) in live.iter().zip(&expected[..2]) {
        close(shown.0, *from);
        close(shown.1, *to);
    }
    close(live[2].0, expected[2].0);

    app.dispatch(Action::Undo, &ctx);
    assert_eq!(bpm(&app), 240.0);
    assert!(manifest(&app)["tracks"][0]["midiClips"].is_null());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &original);
}

#[test]
fn f0148_taps_in_the_count_in_move_the_start_on_the_sample() {
    // Beats left at each tap, its tempo, and the clicks that the take then waits for.
    for taps in [
        vec![(2.5, 60.0)],
        vec![(3.0, 240.0), (1.5, 90.0)],
        vec![(3.5, 200.0), (3.0, 60.0), (2.0, 300.0)],
    ] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = open(instrument(), &ctx, tmp.path());
        let mut clock = connect(&mut app);
        count_in(&mut app, &ctx);
        let directory = capture(&app).directory().to_owned();
        let remaining = |app: &mut Desktop| {
            app.playback
                .recording_preview_control()
                .unwrap()
                .count_in_remaining()
        };
        let (mut frames, mut tempo) = (96_000.0, 120.0);
        for &(beats, next) in &taps {
            clock.run_until(&mut app, "the tap", |app| {
                tick(app, &ctx);
                remaining(app) as f64 * tempo / 60.0 / f64::from(RATE) <= beats
            });
            let left = remaining(&mut app) as f64;
            tap(&mut app, &ctx, next);
            assert_eq!(bpm(&app), next);
            app.playback.wait_for_prepared_graph();
            tick(&mut app, &ctx);
            // Nothing played while the graph was prepared, so the next block has the new speed.
            clock.step();
            let after = remaining(&mut app) as f64;
            let expected = left * tempo / next - 512.0;
            assert!((after - expected).abs() <= 1.0, "{after} != {expected}");
            frames = frames - left + left * tempo / next;
            tempo = next;
            let readout = app.playback.count_in_readout().unwrap();
            let sounding = (after * tempo / 60.0 / f64::from(RATE)).ceil();
            assert_eq!(readout, format!("\u{2212}1.{}", 5.0 - sounding));
        }
        clock.run_until(&mut app, "the take", |app| {
            tick(app, &ctx);
            !capture(app).count_in_waiting()
        });
        for _ in 0..8 {
            clock.step();
            tick(&mut app, &ctx);
        }
        assert_eq!(app.playback.recording_test_snapshot().session_bpm, tempo);
        assert!(!capture(&app).stopping());
        assert!(capture(&app).report().problem.is_none());
        stop_take(&mut app, &ctx);
        let edits = journal(&directory);
        assert_eq!(edits.len(), taps.len());
        for (edit, (_, bpm)) in edits.iter().zip(&taps) {
            assert_eq!(edit.0, 96_000);
            close(edit.1, 96_000.0 * bpm / 60.0 / f64::from(RATE));
        }
        assert!(frames > 0.0);
    }
}

#[test]
fn f0148_a_count_in_stopped_after_a_tap_leaves_only_the_tempo() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(instrument(), &ctx, tmp.path());
    let original = manifest(&app).clone();
    let mut clock = connect(&mut app);
    count_in(&mut app, &ctx);
    clock.run_until(&mut app, "the count-in", |app| {
        tick(app, &ctx);
        app.playback
            .recording_preview_control()
            .unwrap()
            .count_in_remaining()
            < 80_000
    });
    tap(&mut app, &ctx, 60.0);
    app.playback.wait_for_prepared_graph();
    tick(&mut app, &ctx);
    clock.step();
    tick(&mut app, &ctx);
    assert_eq!(app.playback.recording_test_snapshot().session_bpm, 60.0);
    app.recording_action(RecordingAction::Stop, &ctx);
    clock.run_until(&mut app, "the stop", |app| {
        tick(app, &ctx);
        matches!(app.recording.phase, Phase::Idle)
    });
    for _ in 0..4 {
        clock.step();
        tick(&mut app, &ctx);
    }
    let stopped = app.playback.recording_test_snapshot();
    assert!(!stopped.playing && !app.playback.slot_count_pending());
    // Stop returns to the beat where Record was pressed: reference EngineRecording.cpp 145-147.
    close(stopped.session_beat, 4.0);
    assert_eq!(bpm(&app), 60.0);
    assert!(manifest(&app)["tracks"][0]["midiClips"].is_null());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &original);
    assert!(!session(&app).can_undo());
}

#[test]
fn f0148_a_tap_before_the_first_click_waits_for_it() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(instrument(), &ctx, tmp.path());
    let mut clock = connect(&mut app);
    count_in(&mut app, &ctx);
    // The callback has not picked the count-in up.
    tap(&mut app, &ctx, 60.0);
    assert_eq!(bpm(&app), 120.0);
    assert_eq!(
        app.notice.as_ref().unwrap().message,
        "Tap tempo · 60 BPM · Applies when recording starts"
    );
    clock.step();
    tick(&mut app, &ctx);
    assert_eq!(bpm(&app), 60.0);
    app.playback.wait_for_prepared_graph();
    tick(&mut app, &ctx);
    clock.step();
    let remaining = app
        .playback
        .recording_preview_control()
        .unwrap()
        .count_in_remaining();
    assert_eq!(remaining, (96_000 - 512) * 2 - 512);
    assert!(app.playback.error.is_none(), "{:?}", app.playback.error);
    app.recording_action(RecordingAction::Stop, &ctx);
}

#[test]
fn tap_during_an_arrangement_count_in_keeps_the_flat_or_held_tempo_path() {
    for held in [false, true] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let mut document = instrument();
        if held {
            let mut manifest = document.manifest().clone();
            manifest["master"]["automation"] =
                json!([{"target":6,"points":[{"beat":0,"value":120,"curve":0}]}]);
            document = document.with_manifest(manifest).unwrap();
        }
        let mut app = open(document, &ctx, tmp.path());
        let lane = manifest(&app)["master"]["automation"].clone();
        let mut clock = connect(&mut app);
        count_in(&mut app, &ctx);
        clock.render(8);
        assert!(app.playback.slot_count_pending());
        assert!(!app.playback.recording_test_snapshot().playing);
        tap(&mut app, &ctx, 100.0);
        assert_eq!(bpm(&app), 100.0);
        assert_eq!(session(&app).tempo_overridden(), held);
        assert_eq!(manifest(&app)["master"]["automation"], lane);

        app.playback.wait_for_prepared_graph();
        tick(&mut app, &ctx);
        clock.step();
        tick(&mut app, &ctx);
        assert!(app.playback.slot_count_pending());
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        clock.run_until(&mut app, "canceling the count-in", |app| {
            tick(app, &ctx);
            matches!(app.recording.phase, Phase::Idle)
        });
        assert_eq!(bpm(&app), 100.0);
        assert_eq!(manifest(&app)["master"]["automation"], lane);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(bpm(&app), 120.0);
        assert_eq!(manifest(&app)["master"]["automation"], lane);
        assert_eq!(session(&app).tempo_overridden(), held);
    }
}
