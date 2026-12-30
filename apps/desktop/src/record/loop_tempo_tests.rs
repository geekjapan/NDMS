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

/// The transport position of every take frame, and the frames on which a lap starts, using the
/// TempoMap carried by each ProjectTempo edit.
fn lane_transport(
    start: u64,
    count: usize,
    opening: &ndms_transport::TempoMap,
    edits: &[(u64, f64, ndms_transport::TempoMap)],
) -> (Vec<u64>, Vec<u64>) {
    let bounds = |map: &ndms_transport::TempoMap| LOOP.map(|beat| map.beat_to_frame(beat, RATE));
    let mut region = bounds(opening);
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
        if let Some((_, beat, map)) = edits.iter().find(|edit| edit.0 == frame) {
            region = bounds(map);
            wrap(&mut position, region, frame);
            assert!(
                (*beat - map.frame_to_beat(position, RATE)).abs() < 1e-4,
                "{beat} vs {}",
                map.frame_to_beat(position, RATE)
            );
        }
        positions.push(position);
        position += 1;
    }
    (positions, laps)
}

fn lane_journal(directory: &Path) -> Vec<(u64, f64, ndms_transport::TempoMap)> {
    std::fs::read_to_string(directory.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|event| {
            let edit = event.get("ProjectTempo")?;
            let points = edit["lane"]["map"]
                .as_array()?
                .iter()
                .map(|p| ndms_transport::TempoPoint {
                    beat: p[0].as_f64().unwrap(),
                    bpm: p[1].as_f64().unwrap(),
                    curve: p[2].as_f64().unwrap(),
                })
                .collect::<Vec<_>>();
            Some((
                edit["frame"].as_u64()?,
                edit["beat"].as_f64()?,
                ndms_transport::TempoMap::from_points(&points).unwrap(),
            ))
        })
        .collect()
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

    // Beat 7 writes (7, 240) (7, 150) into the Tempo lane; beats 4..7 stay at 240 BPM and beats
    // 7..8 play at 150 BPM on every lap. On the next lap, beat 5 writes (5, 240) (5, 300).
    play_until(&mut app, &ctx, &mut clock, 7.0);
    tap(&mut app, &ctx, 150.0);
    assert!(
        session(&app).playback_tempo().unwrap().has_tempo_lane(),
        "the tap waited for the take to end"
    );
    play_until(&mut app, &ctx, &mut clock, 7.5);
    play_until(&mut app, &ctx, &mut clock, 5.0);
    tap(&mut app, &ctx, 300.0);
    play_until(&mut app, &ctx, &mut clock, 7.5);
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
    let edits = lane_journal(&directory);
    assert_eq!(edits.len(), 2);
    let opening = ndms_transport::TempoMap::constant(240.0).unwrap();
    let (positions, laps) = lane_transport(first, recorded.len(), &opening, &edits);
    assert!(laps.len() >= 3, "{laps:?}");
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
    let map = session(&app).playback_tempo().unwrap();
    let loop_origin = map.sample_at(LOOP[0], RATE);
    let beats = |frames: u64| map.beat_at_sample(loop_origin + frames as f64, RATE);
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

    for _ in 0..3 {
        app.dispatch(Action::Undo, &ctx);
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
        let (positions, laps) = lane_transport(
            begin - 48_000,
            recorded.len(),
            &ndms_transport::TempoMap::constant(240.0).unwrap(),
            &[],
        );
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
        clock.step();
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
    // One second at 120 BPM (beat 2), then 150 BPM written to the Tempo lane. Beats 2..4 take
    // 38,400 frames at 150 BPM, so each lap is 86,400 frames (48,000 + 38,400).
    // The second key is held over the loop end at frame 86,400.
    for (frame, released) in [
        (12_000, false),
        (18_000, true),
        (72_000, false),
        (98_400, true),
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
    assert!(
        session(&app).playback_tempo().unwrap().has_tempo_lane(),
        "the tap waited for the take to end"
    );
    close(capture(&app).parameter_position().unwrap().beat, 2.0);
    play_input(&mut app, 57_600);
    volume(&mut app, 0.5);
    play_input(&mut app, 110_400);
    volume(&mut app, 0.75);
    close(capture(&app).parameter_position().unwrap().beat, 1.0);

    let expected = [(0.5, 0.75), (3.25, 4.0), (0.0, 0.5)];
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
    play_input(&mut app, 134_400);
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
    assert_volume(&app, &[(0.0, 0.5), (0.9, 0.5), (1.1, 0.75), (1.95, 0.75)]);
    app.recording_action(RecordingAction::SelectTake(0), &ctx);
    assert_volume(&app, &[(1.1, 0.25), (2.4, 0.25), (2.6, 0.5), (3.95, 0.5)]);
    app.recording_action(RecordingAction::SelectTake(1), &ctx);
    assert_eq!(manifest(&app), &landed);

    app.dispatch(Action::Undo, &ctx);
    assert!(session(&app).playback_tempo().unwrap().has_tempo_lane());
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
    assert!((spans[0].1 - 8.0).abs() < 1e-4, "{spans:?}");
    close(spans[1].0, 4.0);
    let launch = spans[0].0;
    let edit = finish_slot_take(&mut app, &ctx, &mut clock)[0];
    let map = session(&app).playback_tempo().unwrap();
    // The step went to the Tempo lane at beat ~7, so the playhead continued smoothly to beat 8.
    let before = edit.0 as f64 / 12_000.0 - launch;
    let played = before + spans[0].1 - edit.1;
    assert!((spans[1].2 - played).abs() < 1e-4, "{spans:?} {played}");
    assert!(map.has_tempo_lane());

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
        assert!((phase - phase.round()).abs() < 1e-4, "{starts:?} {spans:?}");
    }
}

#[test]
fn f0140_a_slot_opens_a_lap_where_a_faster_tempo_passes_the_loop_end() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut clock) = slot_take(tmp.path(), &ctx, LOOP, json!([]));
    play_until(&mut app, &ctx, &mut clock, 7.0);
    // Writing 300 BPM at beat ~7 pulls the loop end earlier on the Tempo lane, so the lap wraps
    // before the old 240 BPM end at frame 96,000.
    tap(&mut app, &ctx, 300.0);
    play_until(&mut app, &ctx, &mut clock, 4.5);
    let spans = slot_spans(&app);
    assert_eq!(spans.len(), 2, "{spans:?}");
    let edit = finish_slot_take(&mut app, &ctx, &mut clock)[0];
    let map = session(&app).playback_tempo().unwrap();
    close(edit.1, map.frame_to_beat(edit.0, RATE));
    assert!((spans[0].1 - 8.0).abs() < 1e-4, "{spans:?}");
    close(spans[1].0, 4.0);
    assert!(last_wrap(review(&app).recording.takes()) < frames(8.0, 240.0));
}

#[test]
fn f0140_a_tempo_held_over_the_lane_keeps_the_beat_in_a_loop_take() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let lane = json!([{"target":6,"points":[{"beat":0,"value":120},{"beat":32,"value":120}]}]);
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":1,
            "transport":{"bpm":240,"loopOn":true,"loopStart":4.0,"loopEnd":5.0},
            "session":{"launchQuant":0}, "master":{"automation":lane},
            "tracks":[{"type":1,"armed":true,"instrument":{"kind":0},"sessionSlots":[
                {"scene":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0.25,"length":0.1}]}
            ]}]
        }))
        .unwrap();
    let mut app = open(document, &ctx, tmp.path());
    app.recording.settings.gamepad = true;
    let mut clock = SteppedClock::connect(&mut app);
    // Hold 240 BPM over the 120 BPM Tempo lane before starting the take.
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
    app.playback.seek(4.125);
    app.playback.play_recording_test_clock();
    play_until(&mut app, &ctx, &mut clock, 4.125);
    app.recording_action(RecordingAction::Start, &ctx);
    clock.run_until(&mut app, "the take", |app| {
        tick(app, &ctx);
        capture(app).takes_tempo(session(app))
    });
    let track = session(&app).track_id(0).unwrap();
    app.dispatch(
        Action::Studio(StudioPlayback::LaunchSlot { track, scene: 0 }),
        &ctx,
    );
    play_until(&mut app, &ctx, &mut clock, 4.5);
    // Writing 60 BPM during the running take releases the held override onto the Tempo lane and
    // keeps the playhead on its beat (LaneLead::Held).
    tap(&mut app, &ctx, 60.0);
    assert!(!session(&app).tempo_overridden());
    play_until(&mut app, &ctx, &mut clock, 4.75);
    play_until(&mut app, &ctx, &mut clock, 4.25);
    let spans = slot_spans(&app);
    assert_eq!(spans.len(), 2, "{spans:?}");
    let (frame, beat, _) = finish_slot_take(&mut app, &ctx, &mut clock)[0];
    let map = session(&app).playback_tempo().unwrap();
    close(beat, frame as f64 / 12_000.0);
    assert!((spans[0].1 - 5.0).abs() < 1e-4, "{spans:?}");
    close(spans[1].0, 4.0);
    assert!((spans[1].2 - (spans[0].1 - spans[0].0)).abs() < 1e-4);
    let recording = &review(&app).recording;
    let end = frame as f64 + (map.sample_at(5.0, RATE) - map.sample_at(beat, RATE));
    assert!((last_wrap(recording.takes()) as f64 - end).abs() <= 1.0);
    let recovered = ndms_recording::recover(recording.directory()).unwrap();
    assert_eq!(last_wrap(recovered.takes()), last_wrap(recording.takes()));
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
    // Beat 2 at 120 BPM (1s), then 60 BPM written to the Tempo lane. Beats 2..4 take 2s, so each
    // lap is 3s (144,000 frames: ends at 144,000 and 288,000). The next poll is on beat 1 of lap 3.
    play_input(&mut app, 24_000);
    volume(&mut app, 0.25);
    play_input(&mut app, 48_000);
    tap(&mut app, &ctx, 60.0);
    assert!(session(&app).playback_tempo().unwrap().has_tempo_lane());
    play_input(&mut app, 312_000);
    volume(&mut app, 0.75);
    play_input(&mut app, 336_000);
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

#[test]
fn f0694_midi_in_routed_from_another_track_records_without_external_input() {
    // Nota ea4778c2 records post-FX MIDI routed from another track into an armed MIDI receiver
    // (render/RenderMidiAndSynth.cpp 845).
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120, "loopOn": false, "loopStart": 0.0, "loopEnd": 4.0},
            "tracks": [
                {
                    "type": 1,
                    "name": "Source",
                    "instrument": {"kind": 0},
                    "midiClips": [{
                        "startBeat": 0.0,
                        "lengthBeats": 4.0,
                        "active": true,
                        "notes": [
                            {"pitch": 60, "start": 0.5, "length": 0.5, "velocity": 0.8},
                            {"pitch": 64, "start": 1.5, "length": 0.5, "velocity": 0.7}
                        ]
                    }]
                },
                {
                    "type": 1,
                    "name": "Receiver",
                    "armed": true,
                    "midiInputAllChannels": 0,
                    "midiFromTracks": [0],
                    "instrument": {"kind": 0}
                }
            ]
        }))
        .unwrap();
    let before = document.manifest().clone();
    let mut app = open(document, &ctx, tmp.path());
    let mut clock = SteppedClock::connect(&mut app);
    app.recording_action(RecordingAction::Start, &ctx);
    clock.run_until(&mut app, "routed take started", |app| {
        tick(app, &ctx);
        matches!(&app.recording.phase, Phase::Capturing(c) if !c.count_in_waiting())
    });
    play_until(&mut app, &ctx, &mut clock, 2.5);
    app.recording_action(RecordingAction::Stop, &ctx);
    clock.run_until(&mut app, "routed take finished", |app| {
        tick(app, &ctx);
        matches!(app.recording.phase, Phase::Review(_))
    });
    let notes = session(&app).document().manifest()["tracks"][1]["midiClips"][0]["notes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(notes.len(), 2, "expected both routed notes: {notes:?}");
    assert_eq!(notes[0]["pitch"], 60);
    close(notes[0]["start"].as_f64().unwrap(), 0.5);
    close(notes[0]["length"].as_f64().unwrap(), 0.5);
    assert_eq!(notes[1]["pitch"], 64);
    close(notes[1]["start"].as_f64().unwrap(), 1.5);
    close(notes[1]["length"].as_f64().unwrap(), 0.5);

    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}

#[test]
fn f0700_midi_in_routed_from_another_track_records_across_loop_laps() {
    // Nota ea4778c2 records post-FX routed MIDI across loop wraps
    // (render/RenderMidiAndSynth.cpp 845, render/RenderBlockLoop.cpp 310).
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm": 120, "loopOn": true, "loopStart": 0.0, "loopEnd": 2.0},
            "tracks": [
                {
                    "type": 1,
                    "name": "Source",
                    "instrument": {"kind": 0},
                    "midiClips": [{
                        "startBeat": 0.0,
                        "lengthBeats": 2.0,
                        "active": true,
                        "notes": [
                            {"pitch": 62, "start": 0.25, "length": 0.5, "velocity": 0.8},
                            {"pitch": 69, "start": 1.25, "length": 0.5, "velocity": 0.75}
                        ]
                    }]
                },
                {
                    "type": 1,
                    "name": "Receiver",
                    "armed": true,
                    "midiInputAllChannels": 0,
                    "midiFromTracks": [0],
                    "instrument": {"kind": 0}
                }
            ]
        }))
        .unwrap();
    let before = document.manifest().clone();
    let mut app = open(document, &ctx, tmp.path());
    let mut clock = SteppedClock::connect(&mut app);
    app.recording_action(RecordingAction::Start, &ctx);
    clock.run_until(&mut app, "routed loop take started", |app| {
        tick(app, &ctx);
        matches!(&app.recording.phase, Phase::Capturing(c) if !c.count_in_waiting())
    });
    // Lap 1: 0 -> 1.8, wrap back to 0, then lap 2: 0 -> 1.85.
    play_until(&mut app, &ctx, &mut clock, 1.8);
    play_until(&mut app, &ctx, &mut clock, 0.2);
    play_until(&mut app, &ctx, &mut clock, 1.85);
    app.recording_action(RecordingAction::Stop, &ctx);
    clock.run_until(&mut app, "routed loop take finished", |app| {
        tick(app, &ctx);
        matches!(app.recording.phase, Phase::Review(_))
    });
    let takes = review(&app).recording.takes();
    assert!(
        takes.len() >= 2,
        "expected at least 2 loop laps: {}",
        takes.len()
    );
    let clip = &session(&app).document().manifest()["tracks"][1]["midiClips"][0];
    let notes = clip["notes"].as_array().unwrap();
    // Overdub mode across 2 laps records both passes (4 notes total, 2 per lap on pitches 62 & 69).
    let pitches: Vec<u64> = notes.iter().map(|n| n["pitch"].as_u64().unwrap()).collect();
    assert_eq!(pitches.iter().filter(|&&p| p == 62).count(), 2, "{clip}");
    assert_eq!(pitches.iter().filter(|&&p| p == 69).count(), 2, "{clip}");
    assert!(
        notes
            .iter()
            .all(|n| (n["length"].as_f64().unwrap() - 0.5).abs() < 0.05),
        "{clip}"
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}
