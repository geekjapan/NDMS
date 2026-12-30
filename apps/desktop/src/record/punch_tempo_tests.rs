// SPDX-License-Identifier: AGPL-3.0-only
// A tempo changed in a take with punch points. Nota ea4778c2 has no punch points. Its setBpm keeps
// the playhead's sample (Transport.h 47-59), or its beat under a held lane (Transport.cpp 32-46),
// and every beat on the timeline moves to its frame at the new tempo.

use super::arrangement_tests::stop_take;
use super::live_midi::tests::event;
use super::live_tempo_tests::{
    bus_project, capture, close, heard, journal, noise, review, tap, tick,
};
use super::stepped::SteppedClock;
use super::tapped_tempo_tests::{RATE, manifest, open, session};
use super::*;
use ndms_media::Audio;
use serde_json::{Value, json};

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

fn beats(frame: u64, bpm: f64) -> f64 {
    frame as f64 * bpm / 60.0 / f64::from(RATE)
}

struct Case {
    /// Beats from Record to the punch points.
    punch: [f64; 2],
    /// Transport frames at which a tempo is tapped.
    taps: &'static [(u64, f64)],
    held: bool,
    /// Whether an instrument gives the take a Session pass.
    pass: bool,
}

/// Record track 1 between two punch points at 240 BPM, and tap while it runs or waits.
fn punched_take(case: &Case) {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let source = noise(tmp.path());
    let lane = if case.held {
        json!([{"target":6,"points":[{"beat":0,"value":120,"curve":0},{"beat":32,"value":120,"curve":0}]}])
    } else {
        json!([])
    };
    let document = bus_project(tmp.path(), source.len(), 240.0, lane);
    let mut project = document.manifest().clone();
    if case.pass {
        let tracks = project["tracks"].as_array_mut().unwrap();
        tracks.push(json!({"type":1,"instrument":{"kind":0}}));
    }
    let mut app = open(document.with_manifest(project).unwrap(), &ctx, tmp.path());
    let original = manifest(&app).clone();
    app.recording.settings.punch_enabled = true;
    [
        app.recording.settings.punch_in,
        app.recording.settings.punch_out,
    ] = case.punch;
    let mut clock = SteppedClock::connect(&mut app);
    if case.held {
        let stamp = session(&app).stamp();
        app.dispatch(
            Action::TempoGesture(stamp, Some(tempo::Gesture::Set(240.0))),
            &ctx,
        );
        assert!(session(&app).tempo_overridden());
        clock.run_until(&mut app, "the held tempo", |app| {
            tick(app, &ctx);
            app.playback.recording_test_snapshot().session_bpm == 240.0
        });
    }
    app.playback.seek(4.0);
    app.playback.play_recording_test_clock();
    let until = |app: &mut Desktop, clock: &mut SteppedClock, frame: u64| {
        clock.run_until(app, "the frame", |app| {
            tick(app, &ctx);
            if let Phase::Capturing(capture) = &app.recording.phase {
                capture.wait_for_journal();
            }
            app.playback.recording_test_snapshot().position >= frame
        });
    };
    until(&mut app, &mut clock, 48_100);
    app.recording_action(RecordingAction::Start, &ctx);
    clock.run_until(&mut app, "the take", |app| {
        tick(app, &ctx);
        !capture(app).rolling_waiting()
    });
    let directory = capture(&app).directory().to_owned();

    for &(frame, tempo) in case.taps {
        until(&mut app, &mut clock, frame);
        let before_stamp = session(&app).stamp();
        let waits = capture(&app).awaiting_punch();
        tap(&mut app, &ctx, tempo);
        assert_eq!(session(&app).stamp() == before_stamp, waits);
        let when = if waits {
            " · Applies when recording starts"
        } else {
            ""
        };
        assert_eq!(
            app.notice.as_ref().unwrap().message,
            format!("Tap tempo · {tempo:.0} BPM{when}")
        );
        clock.run_until(&mut app, "the new tempo", |app| {
            tick(app, &ctx);
            let current = session(app).stamp();
            current != before_stamp
                && app.playback.recording_test_snapshot().stamp.revision == current.revision
        });
        assert!(!session(&app).tempo_overridden());
    }
    // The take ends by itself.
    clock.run_until(&mut app, "the punch-out", |app| {
        tick(app, &ctx);
        if let Phase::Capturing(capture) = &app.recording.phase {
            capture.wait_for_journal();
        }
        matches!(app.recording.phase, Phase::Review(_))
    });

    let taken = review(&app);
    assert!(taken.report.problem.is_none(), "{:?}", taken.report.problem);
    assert_eq!(taken.report.bus_dropped, 0);
    let takes = taken.recording.takes();
    assert_eq!(takes.len(), 1);
    assert_eq!(takes[0].audio[0].missing_frames, 0);
    let (begin, count) = (takes[0].start_frame, takes[0].frame_count);
    let recorded = Audio::read(&takes[0].audio[0].path).unwrap().frames;
    assert_eq!(recorded.len() as u64, count);
    let edits = journal(&directory);
    let tempos = case.taps.iter().map(|tap| tap.1).collect::<Vec<_>>();
    assert_eq!(edits.len(), tempos.len(), "{edits:?}");

    let map = session(&app).playback_tempo().unwrap();
    assert!(map.has_tempo_lane());
    let punch_out = beats(begin, 240.0) + case.punch[1] - case.punch[0];
    let last_edit = edits.last().unwrap();
    assert!(
        (begin..begin + count + 1).contains(&last_edit.0),
        "{edits:?}"
    );
    if case.held {
        close(edits[0].1, beats(edits[0].0, 240.0));
    } else {
        close(last_edit.1, map.frame_to_beat(last_edit.0, RATE));
    }
    close(last_edit.2, map.clock_bpm(last_edit.1));
    let left = if punch_out > last_edit.1 {
        (map.sample_at(punch_out, RATE) - map.sample_at(last_edit.1, RATE)).max(0.0)
    } else {
        0.0
    };
    let end = last_edit.0 + left.round() as u64;
    assert_eq!(begin + count, end, "{edits:?}");

    // Every frame that was heard between the punch points is in the take.
    for (index, frame) in recorded.iter().enumerate() {
        let at = begin + index as u64;
        let position = match edits.first().filter(|edit| case.held && edit.0 <= at) {
            Some(&(from, beat, _)) => map.sample_at(beat, RATE) + (at - from) as f64,
            None => at as f64,
        };
        let expected = heard(&source, position);
        assert!(
            (frame[0] - expected).abs() < 1e-4,
            "frame {index}: {frame:?}, expected {expected}, edits {edits:?}"
        );
    }
    let landed = manifest(&app).clone();
    let clip = &landed["tracks"][1]["audioClips"][0];
    assert_eq!(clip["lengthFrames"], count);
    let start = if case.held {
        beats(begin, 240.0)
    } else {
        map.frame_to_beat(begin, RATE)
    };
    close(number(&clip["startBeat"]), start);
    if !case.held && edits.last().unwrap().1 < punch_out {
        let stop = map.frame_to_beat(begin + count, RATE);
        assert!(
            (stop - punch_out).abs() < beats(1, *tempos.last().unwrap()),
            "{stop} {punch_out}"
        );
    }

    let undo_count = 1 + tempos.len() + usize::from(case.held);
    for _ in 0..undo_count {
        app.dispatch(Action::Undo, &ctx);
        assert!(manifest(&app)["tracks"][1]["audioClips"].is_null());
    }
    assert_eq!(manifest(&app), &original);
    for _ in 0..undo_count {
        app.dispatch(Action::Redo, &ctx);
    }
    assert_eq!(manifest(&app), &landed);
}

#[test]
fn f0140_a_punched_take_ends_on_its_punch_out_beat_at_a_slower_tempo() {
    for pass in [false, true] {
        punched_take(&Case {
            punch: [0.5, 4.5],
            taps: &[(72_000, 150.0)],
            held: false,
            pass,
        });
    }
}

#[test]
fn f0140_a_punched_take_ends_early_at_a_faster_tempo() {
    // At 300 BPM the second tap puts the playhead past the punch-out beat.
    for taps in [&[(72_000, 300.0)][..], &[(90_000, 300.0)]] {
        punched_take(&Case {
            punch: [0.5, 4.5],
            taps,
            held: false,
            pass: true,
        });
    }
}

#[test]
fn f0140_every_tap_moves_the_punch_out_again() {
    punched_take(&Case {
        punch: [0.5, 4.5],
        taps: &[(72_000, 150.0), (100_000, 200.0)],
        held: false,
        pass: false,
    });
}

#[test]
fn f0140_a_punched_take_keeps_its_beats_under_a_held_tempo() {
    punched_take(&Case {
        punch: [0.5, 4.5],
        taps: &[(72_000, 150.0)],
        held: true,
        pass: true,
    });
}

#[test]
fn f0140_a_tap_before_the_punch_in_waits_for_it() {
    punched_take(&Case {
        punch: [2.0, 6.0],
        taps: &[(60_000, 200.0)],
        held: false,
        pass: true,
    });
}

#[test]
fn f0140_a_punched_midi_take_cuts_a_held_key_on_the_moved_punch_out() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = super::live_midi::tests::setup(&ctx);
    app.recording.recovery_root = Some(tmp.path().to_owned());
    let original = manifest(&app).clone();
    let generation = session(&app).stamp().generation;
    // Beats 0.25 to 5 at 120 BPM.
    let span = ndms_recording::RecordingSpan {
        start: 0,
        punch_in: Some(6_000),
        punch_out: Some(120_000),
        loop_frames: None,
        project_loop: None,
    };
    let (take, mut input) =
        Capture::synthetic_midi_preview(tmp.path(), session(&app), span, &[0], true);
    app.recording.phase = Phase::Capturing(Box::new(take));
    for (frame, released) in [(12_000, false), (18_000, true)] {
        assert_eq!(input.push(generation, frame, &[event(0, released)]), 1);
    }
    let play = |app: &mut Desktop, now| {
        let Phase::Capturing(take) = &mut app.recording.phase else {
            panic!("the take ended");
        };
        take.preview_test_clock(now);
    };
    play(&mut app, 48_000);
    // Beat 2 at 120 BPM writes (2, 120) (2, 60) to the Tempo lane, so beat 5 is 144,000 frames
    // later (frame 192,000).
    tap(&mut app, &ctx, 60.0);
    assert!(session(&app).playback_tempo().unwrap().has_tempo_lane());
    assert_eq!(input.push(generation, 144_000, &[event(0, false)]), 1);
    play(&mut app, 191_999);
    app.recording_tick(&ctx);
    assert!(!capture(&app).stopping());
    play(&mut app, 192_300);
    app.recording_tick(&ctx);
    stop_take(&mut app, &ctx);

    let taken = review(&app);
    assert!(taken.report.problem.is_none(), "{:?}", taken.report.problem);
    let take = &taken.recording.takes()[0];
    assert_eq!((take.start_frame, take.frame_count), (6_000, 186_000));
    let clip = manifest(&app)["tracks"][0]["midiClips"][0].clone();
    let start = number(&clip["startBeat"]);
    let notes = (clip["notes"].as_array().unwrap().iter())
        .map(|note| {
            let from = start + number(&note["start"]);
            (from, from + number(&note["length"]))
        })
        .collect::<Vec<_>>();
    assert_eq!(notes.len(), 2, "{notes:?}");
    for (note, expected) in notes.iter().zip([(0.5, 0.75), (4.0, 5.0)]) {
        close(note.0, expected.0);
        close(note.1, expected.1);
    }
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &original);
}
