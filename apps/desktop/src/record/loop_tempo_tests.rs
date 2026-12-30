// SPDX-License-Identifier: AGPL-3.0-only
// A tempo changed while a take records over the song loop. Nota ea4778c2 keeps the playhead's
// sample (Transport.h 47-59), wraps it at the loop end of the new tempo (RenderBlockLoop.cpp
// 536-555), and lays the audio laps out from the loop start (EngineRecordingAudio.cpp 344-404).

use super::arrangement_tests::stop_take;
use super::live_midi::{MidiTake, tests::event};
use super::live_tempo_tests::{bus_project, capture, close, journal, noise, review, tap, tick};
use super::stepped::SteppedClock;
use super::tapped_tempo_tests::{CENTRE, RATE, bpm, manifest, open, session};
use super::*;
use crate::studio::StudioPlayback;
use ndms_media::Audio;
use ndms_session::Command;
use serde_json::{Value, json};

const LOOP: [f64; 2] = [4.0, 8.0];

fn frames(beat: f64, bpm: f64) -> u64 {
    (beat * 60.0 * f64::from(RATE) / bpm).round() as u64
}

/// The transport position of every take frame, and the frames on which a lap starts.
fn transport(
    start: u64,
    count: usize,
    bpm: f64,
    edits: &[(u64, f64, f64)],
) -> (Vec<u64>, Vec<u64>) {
    let mut region = LOOP.map(|beat| frames(beat, bpm));
    let mut position = start;
    let (mut positions, mut laps) = (Vec::new(), vec![start]);
    let mut wrap = |position: &mut u64, region: [u64; 2], frame| {
        if *position >= region[1] {
            *position = region[0];
            laps.push(frame);
        }
    };
    for frame in start..start + count as u64 {
        wrap(&mut position, region, frame);
        if let Some(&(_, beat, bpm)) = edits.iter().find(|edit| edit.0 == frame) {
            region = LOOP.map(|beat| frames(beat, bpm));
            wrap(&mut position, region, frame);
            close(beat, position as f64 * bpm / 60.0 / f64::from(RATE));
        }
        positions.push(position);
        position += 1;
    }
    (positions, laps)
}

/// Play the current revision until the transport is on `beat`, or past it in the same lap.
fn play_until(app: &mut Desktop, ctx: &Context, clock: &mut SteppedClock, beat: f64) {
    let mut blocks = 0;
    clock.run_until(app, "the beat", |app| {
        tick(app, ctx);
        blocks += 1;
        if let Phase::Capturing(capture) = &app.recording.phase
            && blocks % 16 == 0
        {
            capture.wait_for_journal();
        }
        let playing = app.playback.recording_test_snapshot();
        playing.stamp.revision == session(app).stamp().revision
            && (beat..beat + 0.5).contains(&playing.session_beat)
    });
}

fn start(app: &mut Desktop, ctx: &Context, beat: f64) -> SteppedClock {
    let mut clock = SteppedClock::connect(app);
    app.playback.seek(beat);
    app.playback.play_recording_test_clock();
    play_until(app, ctx, &mut clock, beat);
    app.recording_action(RecordingAction::Start, ctx);
    clock.run_until(app, "the take", |app| {
        tick(app, ctx);
        capture(app).takes_tempo(session(app))
    });
    clock
}

#[test]
fn f0140_a_loop_take_follows_every_tap_and_wraps_at_the_new_loop_end() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let source = noise(tmp.path());
    let document = bus_project(tmp.path(), source.len(), 240.0, json!([]));
    let mut project = document.manifest().clone();
    project["transport"] = json!({"bpm":240.0,"loopOn":true,"loopStart":LOOP[0],"loopEnd":LOOP[1]});
    // An instrument gives the graph the Session clock that reports every wrap to the take.
    let tracks = project["tracks"].as_array_mut().unwrap();
    tracks.push(json!({"type":1,"instrument":{"kind":0}}));
    let mut app = open(document.with_manifest(project).unwrap(), &ctx, tmp.path());
    let original = manifest(&app).clone();
    let mut clock = start(&mut app, &ctx, 4.5);
    let directory = capture(&app).directory().to_owned();

    // Beat 7 at 240 BPM is beat 4.375 at 150 BPM. The playhead stays in the loop and plays its
    // new length. At 300 BPM the loop ends before every sample of the 150 BPM loop, so the
    // playhead wraps at once.
    play_until(&mut app, &ctx, &mut clock, 7.0);
    tap(&mut app, &ctx, 150.0);
    assert_eq!(bpm(&app), 150.0, "the tap waited for the take to end");
    play_until(&mut app, &ctx, &mut clock, 7.5);
    play_until(&mut app, &ctx, &mut clock, 5.0);
    tap(&mut app, &ctx, 300.0);
    assert_eq!(bpm(&app), 300.0);
    play_until(&mut app, &ctx, &mut clock, 7.0);
    play_until(&mut app, &ctx, &mut clock, 5.0);
    assert!(!capture(&app).stopping());
    stop_take(&mut app, &ctx);

    let taken = review(&app);
    assert!(taken.report.problem.is_none(), "{:?}", taken.report.problem);
    assert_eq!(taken.report.bus_dropped, 0);
    let takes = taken.recording.takes();
    let first = takes[0].start_frame;
    let recorded = (takes.iter())
        .flat_map(|take| {
            assert_eq!(take.audio[0].missing_frames, 0);
            Audio::read(&take.audio[0].path).unwrap().frames
        })
        .collect::<Vec<_>>();
    let edits = journal(&directory);
    assert_eq!(
        edits.iter().map(|edit| edit.2).collect::<Vec<_>>(),
        [150.0, 300.0]
    );
    let (positions, laps) = transport(first, recorded.len(), 240.0, &edits);
    // The second edit opens a lap of its own between two wraps.
    assert_eq!(laps.len(), 4);
    assert!(laps.contains(&edits[1].0) && !laps.contains(&edits[0].0));
    // The engine fades over 72 frames on each side of a seam.
    let faded = |frame: u64| laps[1..].iter().any(|&lap| lap.abs_diff(frame) <= 72);
    for (frame, (heard, &position)) in (first..).zip(recorded.iter().zip(&positions)) {
        let expected = source[position as usize][0] * CENTRE;
        assert!(
            faded(frame) || (heard[0] - expected).abs() < 1e-4,
            "frame {frame} at {position}: {heard:?}, expected {expected}, laps {laps:?}"
        );
    }

    // EngineRecording.cpp 201-240: the audio laps keep the 48,000 frames of the opening tempo.
    let lengths = takes
        .iter()
        .map(|take| take.frame_count)
        .collect::<Vec<_>>();
    assert_eq!(lengths[0], frames(8.0, 240.0) - first);
    assert!(
        lengths[1..lengths.len() - 1]
            .iter()
            .all(|&length| length == 48_000)
    );
    let tail = *lengths.last().unwrap();
    let beats = |frames: u64| LOOP[0] + frames as f64 * 300.0 / 60.0 / f64::from(RATE);
    let landed = manifest(&app).clone();
    let track = &landed["tracks"][1];
    close(
        number(&track["takes"][0]["originBeat"]),
        beats(first - 48_000),
    );
    close(number(&track["takes"][1]["originBeat"]), 4.0);
    close(number(&track["audioClips"][0]["startBeat"]), 4.0);
    assert_eq!(track["audioClips"][0]["lengthFrames"], tail);
    close(number(&track["audioClips"][1]["startBeat"]), beats(tail));
    assert_eq!(track["audioClips"][1]["lengthFrames"], 48_000 - tail);

    for tempo in [300.0, 150.0, 240.0] {
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(bpm(&app), tempo);
        assert!(manifest(&app)["tracks"][1]["audioClips"].is_null());
    }
    assert_eq!(manifest(&app), &original);
    for _ in 0..3 {
        app.dispatch(Action::Redo, &ctx);
    }
    assert_eq!(manifest(&app), &landed);
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap()
}

#[test]
fn f0889_a_bus_take_started_before_the_loop_is_a_loop_take() {
    // Nota ea4778c2 loops a take from every start before the loop end (EngineRuntime.h 739).
    // What sounds before the loop fills its end, so that the loop start opens the next take
    // (recording/EngineRecording.cpp 201-222).
    for rolling in [false, true] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let source = noise(tmp.path());
        let document = bus_project(tmp.path(), source.len(), 240.0, json!([]));
        let mut project = document.manifest().clone();
        project["transport"] =
            json!({"bpm":240.0,"loopOn":true,"loopStart":LOOP[0],"loopEnd":LOOP[1]});
        let mut app = open(document.with_manifest(project).unwrap(), &ctx, tmp.path());
        let original = manifest(&app).clone();
        let mut clock = if rolling {
            let mut clock = SteppedClock::connect(&mut app);
            app.playback.seek(2.0);
            app.playback.play_recording_test_clock();
            play_until(&mut app, &ctx, &mut clock, 2.0);
            app.recording_action(RecordingAction::Start, &ctx);
            clock.run_until(&mut app, "the take", |app| {
                tick(app, &ctx);
                !capture(app).rolling_waiting()
            });
            clock
        } else {
            let clock = SteppedClock::connect(&mut app);
            app.playback.seek(2.0);
            app.recording_action(RecordingAction::Start, &ctx);
            assert!(app.recording.capturing(), "{:?}", app.recording.message);
            clock
        };
        for beat in [5.0, 7.0, 5.0, 7.0, 5.0] {
            play_until(&mut app, &ctx, &mut clock, beat);
        }
        stop_take(&mut app, &ctx);

        let taken = review(&app);
        assert!(taken.report.problem.is_none(), "{:?}", taken.report.problem);
        assert_eq!(taken.report.bus_dropped, 0);
        let takes = taken.recording.takes();
        let begin = takes[0].start_frame;
        if !rolling {
            assert_eq!(begin, frames(6.0, 240.0));
        }
        let lengths = (takes.iter())
            .map(|take| (take.start_frame, take.frame_count))
            .collect::<Vec<_>>();
        let [first, whole @ .., last] = lengths.as_slice() else {
            panic!("{lengths:?}")
        };
        assert_eq!(first.0 + first.1, frames(LOOP[1], 240.0));
        assert_eq!(whole, [(48_000, 48_000); 2]);
        assert_eq!(last.0, 48_000);
        let recorded = (takes.iter())
            .flat_map(|take| {
                assert_eq!(take.audio[0].missing_frames, 0);
                Audio::read(&take.audio[0].path).unwrap().frames
            })
            .collect::<Vec<_>>();
        // The transport was one loop length earlier than the first take's place in the loop.
        let (positions, laps) = transport(begin - 48_000, recorded.len(), 240.0, &[]);
        for (frame, (heard, &position)) in recorded.iter().zip(&positions).enumerate() {
            let at = begin - 48_000 + frame as u64;
            let expected = source[position as usize][0] * CENTRE;
            // The engine fades over 72 frames on each side of a seam and of a start.
            assert!(
                laps.iter().any(|&lap| lap.abs_diff(at) <= 72)
                    || (heard[0] - expected).abs() < 1e-4,
                "frame {at} at {position}: {heard:?}, expected {expected}"
            );
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(manifest(&app), &original);
    }
}

#[test]
fn f0148_a_loop_take_counted_in_at_another_tempo_starts_and_wraps_there() {
    // The beat where Record is pressed at 240 BPM, the tapped tempos, and where the take starts.
    for (beat, tempos, landing) in [
        // Beat 4.5 is beat 2.8125 at 150 BPM. The take plays into the loop.
        (4.5, &[150.0][..], frames(4.5, 240.0)),
        // Beat 7 is beat 8.75 at 300 BPM, past the loop end, so the take starts from the loop
        // start: reference RenderBlockLoop.cpp 536-555. At 200 BPM it's in the loop again.
        (7.0, &[300.0], frames(4.0, 300.0)),
        (7.0, &[300.0, 200.0], frames(7.0, 240.0)),
    ] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let source = noise(tmp.path());
        let document = bus_project(tmp.path(), source.len(), 240.0, json!([]));
        let mut project = document.manifest().clone();
        project["transport"] =
            json!({"bpm":240.0,"loopOn":true,"loopStart":LOOP[0],"loopEnd":LOOP[1]});
        let tracks = project["tracks"].as_array_mut().unwrap();
        tracks.push(json!({"type":1,"instrument":{"kind":0}}));
        let mut app = open(document.with_manifest(project).unwrap(), &ctx, tmp.path());
        let original = manifest(&app).clone();
        let mut clock = SteppedClock::connect(&mut app);
        app.recording.settings.count_in_bars = 1;
        app.playback.seek(beat);
        clock.step(&mut app);
        app.recording_action(RecordingAction::Start, &ctx);
        let directory = capture(&app).directory().to_owned();
        for &tempo in tempos {
            clock.run_until(&mut app, "the count-in", |app| {
                tick(app, &ctx);
                capture(app).takes_tempo(session(app))
            });
            tap(&mut app, &ctx, tempo);
            assert_eq!(bpm(&app), tempo, "the tap waited for the take to start");
            clock.run_until(&mut app, "the new tempo", |app| {
                tick(app, &ctx);
                app.playback.recording_test_snapshot().session_bpm == tempo
            });
            assert!(capture(&app).count_in_waiting());
        }
        clock.run_until(&mut app, "the take", |app| {
            tick(app, &ctx);
            !capture(app).count_in_waiting()
        });
        let mut blocks = 0;
        clock.run_until(&mut app, "two laps", |app| {
            tick(app, &ctx);
            capture(app).wait_for_journal();
            blocks += 1;
            blocks > 300
        });
        stop_take(&mut app, &ctx);

        let taken = review(&app);
        assert!(taken.report.problem.is_none(), "{:?}", taken.report.problem);
        assert_eq!(taken.report.bus_dropped, 0);
        let takes = taken.recording.takes();
        let first = frames(beat, 240.0);
        assert_eq!(takes[0].start_frame, first);
        assert_eq!(takes[0].frame_count, 96_000 - first);
        let last = *tempos.last().unwrap();
        let edits = journal(&directory);
        assert_eq!(edits.len(), tempos.len());
        for (edit, &tempo) in edits.iter().zip(tempos) {
            assert_eq!((edit.0, edit.2), (first, tempo));
            close(edit.1, first as f64 * tempo / 60.0 / f64::from(RATE));
        }
        let recorded = (takes.iter())
            .flat_map(|take| {
                assert_eq!(take.audio[0].missing_frames, 0);
                Audio::read(&take.audio[0].path).unwrap().frames
            })
            .collect::<Vec<_>>();
        let [start, end] = LOOP.map(|beat| frames(beat, last));
        let (mut position, mut seam) = (landing, if landing == start { 0 } else { 1_000 });
        let mut wraps = 0;
        for (index, heard) in recorded.iter().enumerate() {
            if position == end {
                (position, seam, wraps) = (start, 0, wraps + 1);
            }
            let expected = source[position as usize][0] * CENTRE;
            // The engine fades over 72 frames on each side of a seam.
            assert!(
                seam < 72 || end - position <= 72 || (heard[0] - expected).abs() < 1e-4,
                "frame {index} at {position}: {heard:?}, expected {expected}"
            );
            position += 1;
            seam += 1;
        }
        assert!(wraps > 0, "the take never reached the loop end");

        let landed = manifest(&app).clone();
        let origin = &landed["tracks"][1]["takes"][0]["originBeat"];
        close(
            number(origin),
            LOOP[0] + (first - 48_000) as f64 * last / 60.0 / f64::from(RATE),
        );
        for tempo in tempos.iter().rev().chain(&[240.0]) {
            app.dispatch(Action::Undo, &ctx);
            assert_eq!(bpm(&app), *tempo);
            assert!(manifest(&app)["tracks"][1]["audioClips"].is_null());
        }
        assert_eq!(manifest(&app), &original);
        for _ in 0..=tempos.len() {
            app.dispatch(Action::Redo, &ctx);
        }
        assert_eq!(manifest(&app), &landed);
    }
}

/// The recorded volume steps of the first track.
fn assert_volume(app: &Desktop, expected: &[(f64, f64)]) {
    let points = manifest(app)["tracks"][0]["automation"][0]["points"]
        .as_array()
        .unwrap();
    for &(beat, value) in expected {
        let next = points.partition_point(|point| number(&point["beat"]) <= beat);
        close(number(&points[next.max(1) - 1]["value"]), value);
    }
}

/// A MIDI take over beats 0 to 4 at 120 BPM, which no output plays.
fn silent_take(root: &Path, ctx: &Context) -> (Desktop, ndms_recording::MidiInput) {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":4},
            "tracks":[{"type":1,"armed":true,"volume":1.0}]
        }))
        .unwrap();
    let mut app = open(document, ctx, root);
    let span = ndms_recording::RecordingSpan {
        start: 0,
        punch_in: None,
        punch_out: None,
        loop_frames: Some(96_000),
        project_loop: Some(ndms_recording::ProjectLoop {
            start_frame: 0,
            audio_first_frame: 0,
        }),
    };
    let (take, input) = Capture::synthetic_midi_preview(root, session(&app), span, &[0], true);
    app.recording.phase = Phase::Capturing(Box::new(take));
    (app, input)
}

fn play_input(app: &mut Desktop, now: u64) {
    let Phase::Capturing(take) = &mut app.recording.phase else {
        panic!("the take ended");
    };
    take.preview_test_clock(now);
}

#[test]
fn f0140_notes_and_automation_of_a_loop_take_follow_a_tap_into_the_next_lap() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut input) = silent_take(tmp.path(), &ctx);
    let original = manifest(&app).clone();
    let stamp = session(&app).stamp();
    let track = session(&app).track_id(0).unwrap();
    let volume = |app: &mut Desktop, value| {
        let command = Command::SetVolume { track, value };
        app.dispatch(Action::ControllerCommands(vec![command]), &ctx);
    };
    // One second at 120 BPM, then 150 BPM. The loop ends 1.6 seconds in, and every 1.6 after.
    // The second key is held over the loop end.
    for (frame, released) in [
        (12_000, false),
        (18_000, true),
        (72_000, false),
        (86_400, true),
    ] {
        assert_eq!(
            input.push(stamp.generation, frame, &[event(0, released)]),
            1
        );
    }
    play_input(&mut app, 24_000);
    volume(&mut app, 0.25);
    play_input(&mut app, 48_000);
    tap(&mut app, &ctx, 150.0);
    assert_eq!(bpm(&app), 150.0, "the tap waited for the take to end");
    close(capture(&app).parameter_position().unwrap().beat, 2.5);
    play_input(&mut app, 57_600);
    volume(&mut app, 0.5);
    play_input(&mut app, 105_600);
    volume(&mut app, 0.75);
    close(capture(&app).parameter_position().unwrap().beat, 1.5);

    let expected = [(0.5, 0.75), (3.75, 4.0), (0.0, 0.5)];
    let near = |spans: &[(f64, f64)]| {
        spans.len() == expected.len()
            && (spans.iter().zip(&expected))
                .all(|(a, b)| (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6)
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        // The journal thread shows the last release a moment later.
        let tempo = session(&app).playback_tempo().unwrap();
        let live = (capture(&app)
            .arrangement_midi_previews(session(&app), &tempo)
            .iter())
        .flat_map(MidiTake::note_spans)
        .collect::<Vec<_>>();
        if near(&live) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{live:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
    let (replay, rate, opening) = capture(&app).loop_midi_replay().unwrap();
    let replayed = replay
        .prepare(session(&app).document(), &opening.unwrap(), rate)
        .unwrap();

    // The volume stays at its last value until the take ends on beat 2.
    play_input(&mut app, 115_200);
    stop_take(&mut app, &ctx);
    let landed = manifest(&app).clone();
    let clip = &landed["tracks"][0]["midiClips"][0];
    let notes = (clip["notes"].as_array().unwrap().iter())
        .map(|note| {
            let start = number(&clip["startBeat"]) + number(&note["start"]);
            (start, start + number(&note["length"]))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        replayed.manifest()["tracks"][0]["midiClips"][0]["notes"],
        clip["notes"]
    );
    assert!(near(&notes), "{notes:?}");

    // Each lap keeps what was written while it passed.
    assert_volume(&app, &[(0.0, 0.5), (1.4, 0.5), (1.6, 0.75), (1.95, 0.75)]);
    app.recording_action(RecordingAction::SelectTake(0), &ctx);
    assert_volume(&app, &[(1.1, 0.25), (2.9, 0.25), (3.1, 0.5), (3.95, 0.5)]);
    app.recording_action(RecordingAction::SelectTake(1), &ctx);
    assert_eq!(manifest(&app), &landed);

    app.dispatch(Action::Undo, &ctx);
    assert_eq!(bpm(&app), 150.0);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &original);
}

/// A take over the song loop at 240 BPM in which a one-beat slot has just been launched.
fn slot_take(
    root: &Path,
    ctx: &Context,
    [first, last]: [f64; 2],
    lane: Value,
) -> (Desktop, SteppedClock) {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":1,
            "transport":{"bpm":240,"loopOn":true,"loopStart":first,"loopEnd":last},
            "session":{"launchQuant":0}, "master":{"automation":lane},
            "tracks":[{"type":1,"armed":true,"instrument":{"kind":0},"sessionSlots":[
                {"scene":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0.25,"length":0.1}]}
            ]}]
        }))
        .unwrap();
    let mut app = open(document, ctx, root);
    app.recording.settings.gamepad = true;
    let clock = start(&mut app, ctx, first + (last - first) / 8.0);
    let track = session(&app).track_id(0).unwrap();
    let launch = StudioPlayback::LaunchSlot { track, scene: 0 };
    app.dispatch(Action::Studio(launch), ctx);
    (app, clock)
}

/// The start, end and phase of the slot in every lap.
fn slot_spans(app: &Desktop) -> Vec<(f64, f64, f64)> {
    (app.recording.session_clips(session(app)).iter())
        .map(|clip| (clip.span.start_beat, clip.span.end_beat, clip.span.phase))
        .collect()
}

/// The take frame on which the last lap starts.
fn last_wrap(takes: &[ndms_recording::Take]) -> u64 {
    let laps = &takes[..takes.len() - 1];
    takes[0].start_frame + laps.iter().map(|take| take.frame_count).sum::<u64>()
}

/// Returns the tempo edits, which the journal holds in full once the take has ended.
fn finish_slot_take(
    app: &mut Desktop,
    ctx: &Context,
    clock: &mut SteppedClock,
) -> Vec<(u64, f64, f64)> {
    let directory = capture(app).directory().to_owned();
    app.recording_action(RecordingAction::Stop, ctx);
    // The gamepad was silent past the stop frame.
    let sampled = ndms_io::midi_host_time() + 60_000_000_000;
    clock.run_until(app, "the finished take", |app| {
        (app.recording).record_gamepad_notes(sampled, Vec::new(), false);
        app.recording_tick(ctx);
        !app.recording.capturing()
    });
    let report = &review(app).report;
    assert!(report.problem.is_none(), "{:?}", report.problem);
    journal(&directory)
}

#[test]
fn f0140_a_slot_heard_in_a_loop_take_lands_as_the_live_laps_show_it() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut clock) = slot_take(tmp.path(), &ctx, LOOP, json!([]));
    play_until(&mut app, &ctx, &mut clock, 7.0);
    tap(&mut app, &ctx, 150.0);
    play_until(&mut app, &ctx, &mut clock, 7.5);
    play_until(&mut app, &ctx, &mut clock, 5.0);
    let spans = slot_spans(&app);
    // The slot counts the beats it has played: up to the loop end, then on from its start.
    assert_eq!(spans.len(), 2, "{spans:?}");
    close(spans[0].1, 8.0);
    close(spans[1].0, 4.0);
    let launch = spans[0].0;
    let edit = finish_slot_take(&mut app, &ctx, &mut clock)[0];
    // Beats 7 to 8 at 240 BPM did not play. The playhead stayed on its sample, back on beat 4.4.
    let before = edit.0 as f64 / 12_000.0 - launch;
    let played = before + 8.0 - edit.1;
    close(spans[1].2, played);

    let mut starts = Vec::new();
    for clip in manifest(&app)["tracks"][0]["midiClips"].as_array().unwrap() {
        for note in clip["notes"].as_array().unwrap() {
            starts.push(number(&clip["startBeat"]) + number(&note["start"]));
        }
    }
    // In the last lap the slot goes on from the beats that it had played.
    let last = (starts.iter().copied())
        .filter(|start| (4.0 + 1e-6..spans[1].1).contains(start))
        .collect::<Vec<_>>();
    assert!(!last.is_empty(), "{starts:?} {spans:?}");
    for start in last {
        let phase = played + start - 4.0 - 0.25;
        assert!((phase - phase.round()).abs() < 1e-6, "{starts:?} {spans:?}");
    }
}

#[test]
fn f0140_a_slot_opens_a_lap_where_a_faster_tempo_passes_the_loop_end() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut clock) = slot_take(tmp.path(), &ctx, LOOP, json!([]));
    play_until(&mut app, &ctx, &mut clock, 7.0);
    // Beat 7 at 240 BPM is beat 8.75 at 300 BPM, so the playhead wraps on the edited frame.
    tap(&mut app, &ctx, 300.0);
    play_until(&mut app, &ctx, &mut clock, 4.5);
    let spans = slot_spans(&app);
    assert_eq!(spans.len(), 2, "{spans:?}");
    let edit = finish_slot_take(&mut app, &ctx, &mut clock)[0];
    close(edit.1, 4.0);
    // The slot has played the first lap up to the edit. That lap ends where the playhead left.
    let heard = edit.0 as f64 / 12_000.0;
    close(spans[0].1, heard * 300.0 / 240.0);
    close(spans[1].0, 4.0);
    close(spans[1].2, heard - spans[0].0);
    assert_eq!(last_wrap(review(&app).recording.takes()), edit.0);
}

#[test]
fn f0140_a_tempo_held_over_the_lane_keeps_the_beat_in_a_loop_take() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let lane = json!([{"target":6,"points":[{"beat":0,"value":240},{"beat":32,"value":240}]}]);
    let (mut app, mut clock) = slot_take(tmp.path(), &ctx, [4.0, 5.0], lane.clone());
    play_until(&mut app, &ctx, &mut clock, 4.5);
    tap(&mut app, &ctx, 60.0);
    assert!(session(&app).tempo_overridden());
    play_until(&mut app, &ctx, &mut clock, 4.75);
    play_until(&mut app, &ctx, &mut clock, 4.25);
    let spans = slot_spans(&app);
    assert_eq!(spans.len(), 2, "{spans:?}");
    let (frame, beat, _) = finish_slot_take(&mut app, &ctx, &mut clock)[0];
    // Reference Transport.cpp 32-46. The playhead stays on its beat, and the loop end is as far
    // away as the beats that are left of it.
    close(beat, frame as f64 / 12_000.0);
    close(spans[0].1, 5.0);
    close(spans[1].0, 4.0);
    close(spans[1].2, 5.0 - spans[0].0);
    let recording = &review(&app).recording;
    let end = frame as f64 + (5.0 - beat) * f64::from(RATE);
    assert!((last_wrap(recording.takes()) as f64 - end).abs() <= 1.0);
    // Beat 4 at 60 BPM lies past every recorded frame. Recovery reads the take all the same.
    let recovered = ndms_recording::recover(recording.directory()).unwrap();
    assert_eq!(last_wrap(recovered.takes()), last_wrap(recording.takes()));
    assert_eq!(manifest(&app)["master"]["automation"], lane);
}

#[test]
fn f0140_automation_keeps_every_lap_and_return_that_passed_between_two_polls() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, _input) = silent_take(tmp.path(), &ctx);
    let track = session(&app).track_id(0).unwrap();
    let volume = |app: &mut Desktop, value| {
        let command = Command::SetVolume { track, value };
        app.dispatch(Action::ControllerCommands(vec![command]), &ctx);
    };
    // Beat 2 at 120 BPM becomes beat 1 at 60 BPM after one second. The loop then ends on second
    // 4 and on second 8. The next poll comes on beat 1 of the third lap.
    play_input(&mut app, 24_000);
    volume(&mut app, 0.25);
    play_input(&mut app, 48_000);
    tap(&mut app, &ctx, 60.0);
    assert_eq!(bpm(&app), 60.0);
    play_input(&mut app, 432_000);
    volume(&mut app, 0.75);
    play_input(&mut app, 480_000);
    stop_take(&mut app, &ctx);
    let laps: [&[(f64, f64)]; 3] = [
        &[(1.1, 0.25), (1.9, 0.25), (3.95, 0.25)],
        &[(0.0, 0.25), (1.1, 0.25), (3.95, 0.25)],
        &[(0.0, 0.25), (0.9, 0.25), (1.1, 0.75), (1.95, 0.75)],
    ];
    for (take, expected) in laps.into_iter().enumerate() {
        app.recording_action(RecordingAction::SelectTake(take), &ctx);
        assert_eq!(review(&app).recording.selected_take(), Some(take));
        assert_volume(&app, expected);
    }
    // Nothing was written before beat 1 of the first lap.
    app.recording_action(RecordingAction::SelectTake(0), &ctx);
    assert_volume(&app, &[(0.5, 1.0)]);
}
