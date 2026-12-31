// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 applies setBpm while a take runs. The transport keeps its sample, audio keeps the
// time it was recorded at (keepAudioTakeStart), and MIDI and Session clips keep their beats.

use super::stepped::SteppedClock;
use super::tapped_tempo_tests::{CENTRE, RATE, bpm, manifest, open, session, synthetic_midi};
use super::*;
use super::{
    arrangement_tests::stop_take,
    live_midi::{MidiTake, tests::event},
};
use ndms_media::Audio;
use serde_json::{Value, json};
use std::time::Instant;

/// Two taps, `bpm` apart.
pub(super) fn tap(app: &mut Desktop, ctx: &Context, bpm: f64) {
    let start = ctx.input(|input| input.time) + 100.0 + app.tap_tempo_until;
    app.dispatch(Action::TapTempo(start), ctx);
    app.dispatch(Action::TapTempo(start + 60.0 / bpm), ctx);
}

pub(super) fn tick(app: &mut Desktop, ctx: &Context) {
    let transport = app.recording.holds_transport();
    let workspace = app.workspace.as_mut().unwrap();
    app.playback.tick(
        ctx,
        &mut workspace.session,
        &workspace.song.tempo,
        1_000.0,
        crate::playback::RecordingActivity {
            transport,
            strata: false,
        },
        |_| {},
    );
    app.recording_tick(ctx);
}

pub(super) fn capture(app: &Desktop) -> &Capture {
    let Phase::Capturing(capture) = &app.recording.phase else {
        panic!("the take ended: {:?}", app.recording.message);
    };
    capture
}

/// Tick until the callback plays the current revision at or beyond `beat`.
fn play_to(app: &mut Desktop, ctx: &Context, beat: f64) -> f64 {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        tick(app, ctx);
        let clock = app.playback.recording_test_snapshot();
        let current = session(app).stamp();
        if clock.stamp.revision == current.revision && clock.session_beat >= beat {
            return clock.session_bpm;
        }
        assert!(
            Instant::now() < deadline,
            "{:?} {:?}",
            app.recording.message,
            app.playback.error
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// `play_to` on a stepped clock.
pub(super) fn step_to(clock: &mut SteppedClock, app: &mut Desktop, ctx: &Context, beat: f64) {
    clock.run_until(app, "the beat", |app| {
        tick(app, ctx);
        // Steps can outrun the writer, which would drop captured frames.
        if let Phase::Capturing(capture) = &app.recording.phase {
            capture.wait_for_audio();
        }
        let playing = app.playback.recording_test_snapshot();
        playing.stamp.revision == session(app).stamp().revision && playing.session_beat >= beat
    });
}

/// Play the current revision for half a beat from where its tempo put the playhead.
fn play_on(app: &mut Desktop, ctx: &Context) -> f64 {
    play_to(app, ctx, 0.0);
    let landed = app.playback.recording_test_snapshot().session_beat;
    play_to(app, ctx, landed + 0.5)
}

/// Tick until the recorder has seen the take start.
fn run(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !capture(app).takes_tempo(session(app)) {
        tick(app, ctx);
        assert!(Instant::now() < deadline, "the take never started");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn start_rolling(app: &mut Desktop, ctx: &Context, beat: f64) {
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.seek(beat);
    app.playback.play_recording_test_clock();
    play_to(app, ctx, beat + 0.1);
    app.recording_action(RecordingAction::Start, ctx);
    // Until the writer has placed the take, a tempo change waits for the recording to end.
    run(app, ctx);
}

/// The tempo edits in the journal: take frame, beat, and BPM.
pub(super) fn journal(directory: &Path) -> Vec<(u64, f64, f64)> {
    std::fs::read_to_string(directory.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter_map(|event| {
            let edit = event.get("ProjectTempo")?;
            Some((
                edit["frame"].as_u64()?,
                edit["beat"].as_f64()?,
                edit["bpm"].as_f64()?,
            ))
        })
        .collect()
}

pub(super) fn review(app: &Desktop) -> &Review {
    let Phase::Review(review) = &app.recording.phase else {
        panic!("no take: {:?}", app.recording.message);
    };
    review
}

pub(super) fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
}

pub(super) fn noise(root: &Path) -> Vec<[f32; 2]> {
    let frames: Vec<[f32; 2]> = (0..RATE as usize * 12)
        .map(|i| {
            let value = ((i * 7919) % 4001) as f32 / 8002.0 - 0.25;
            [value, -value]
        })
        .collect();
    Audio {
        sample_rate: RATE,
        frames: frames.clone(),
    }
    .write_wav(&root.join("source.wav"))
    .unwrap();
    frames
}

/// Track 1 records track 0, which plays noise that identifies every source frame.
pub(super) fn bus_project(
    root: &Path,
    frames: usize,
    bpm: f64,
    automation: Value,
) -> ProjectDocument {
    ProjectDocument::new()
        .with_asset_roots(&[root.to_owned()])
        .unwrap()
        .with_manifest(json!({
            "formatVersion":39, "uid":"738cd52a-84bd-460f-843e-da8b16a66e40",
            "transport":{"bpm":bpm}, "master":{"automation":automation},
            "tracks":[
                {"type":0,"volume":1.0,"audioClips":[{"sample":"source.wav","active":true,
                    "startBeat":0,"sourceOffsetFrames":0,"lengthFrames":frames,"gain":1}]},
                {"type":0,"volume":1.0,"armed":true,"recordInput":2}
            ]
        }))
        .unwrap()
}

/// Stop a take that opened at 240 BPM. Every frame must be the one that was heard, and the take
/// must land at its time, or at its beat under a held lane. Returns its first frame.
/// The centred source at `position`. A kept beat can fall between two of its frames.
pub(super) fn heard(source: &[[f32; 2]], position: f64) -> f32 {
    let (left, part) = ((position + 1e-6).floor() as usize, position.fract() as f32);
    let part = if part > 0.999 { 0.0 } else { part };
    (source[left][0] + (source[left + 1][0] - source[left][0]) * part) * CENTRE
}

fn assert_lands(
    app: &mut Desktop,
    ctx: &Context,
    root: &Path,
    source: &[[f32; 2]],
    original: &Value,
    tempos: &[f64],
) -> u64 {
    let held = session(app).tempo_overridden();
    let directory = capture(app).directory().to_owned();
    stop_take(app, ctx);

    let review = review(app);
    assert!(
        review.report.problem.is_none(),
        "{:?}",
        app.recording.message
    );
    assert_eq!(review.report.bus_dropped, 0);
    let take = &review.recording.takes()[0];
    assert_eq!(take.audio[0].missing_frames, 0);
    let recorded = Audio::read(&take.audio[0].path).unwrap().frames;
    let edits = journal(&directory);
    assert_eq!(edits.iter().map(|edit| edit.2).collect::<Vec<_>>(), tempos);
    let start = take.start_frame;
    let beats = |frame: u64, bpm: f64| frame as f64 * bpm / 60.0 / f64::from(RATE);
    // The transport keeps its sample, so the source plays on. Under a held tempo it keeps its
    // beat, so each edit moves the position heard: reference Transport.h 47-59. A clip with Warp
    // off keeps its time too, except under a held tempo: reference EngineTempoPlacement.cpp 48-81.
    let origin = original["tracks"][0]["audioClips"][0]["startBeat"]
        .as_f64()
        .unwrap();
    if held {
        // A late graph can start past the lane's step on beat 6.
        let lane = ndms_transport::TempoMap::from_manifest(original).unwrap();
        close(edits[0].1, lane.frame_to_beat(edits[0].0, RATE));
        for pair in edits.windows(2) {
            let (from, to) = (pair[0], pair[1]);
            close(to.1 - from.1, beats(to.0 - from.0, from.2));
        }
    } else {
        for edit in &edits {
            close(edit.1, beats(edit.0, edit.2));
        }
    }
    for (index, frame) in recorded.iter().enumerate() {
        let at = start + index as u64;
        let position = match edits.iter().rfind(|edit| held && edit.0 <= at) {
            Some(&(from, beat, bpm)) => {
                (beat - origin) * 60.0 * f64::from(RATE) / bpm + (at - from) as f64
            }
            None => at as f64 - origin * 12_000.0,
        };
        let expected = heard(source, position);
        assert!(
            (frame[0] - expected).abs() < 1e-4,
            "frame {index}: {frame:?}, expected {expected}, edits {edits:?}"
        );
    }

    let landed = manifest(app).clone();
    let clip = &landed["tracks"][1]["audioClips"][0];
    assert_eq!(clip["lengthFrames"], recorded.len());
    let scale = if held { 1.0 } else { bpm(app) / 240.0 };
    close(
        clip["startBeat"].as_f64().unwrap(),
        start as f64 / 12_000.0 * scale,
    );
    close(
        landed["tracks"][0]["audioClips"][0]["startBeat"]
            .as_f64()
            .unwrap(),
        origin * scale,
    );
    assert_eq!(
        landed["master"]["automation"],
        original["master"]["automation"]
    );

    // The take and each tempo are separate steps.
    for tempo in tempos.iter().rev().chain(&[240.0]) {
        app.dispatch(Action::Undo, ctx);
        assert_eq!(bpm(app), *tempo);
        assert!(manifest(app)["tracks"][1]["audioClips"].is_null());
    }
    assert_eq!(manifest(app), original);
    assert!(!session(app).can_undo());
    for _ in 0..=tempos.len() {
        app.dispatch(Action::Redo, ctx);
    }
    assert_eq!(manifest(app), &landed);

    let path = root.join("landed.nota");
    assert!(app.save_to(ctx, &path, false));
    let reopened = ProjectDocument::open(&path).unwrap();
    let clip = &reopened.manifest()["tracks"][1]["audioClips"][0];
    let sample = reopened
        .resolve_sample(clip["sample"].as_str().unwrap())
        .unwrap();
    assert_eq!(Audio::read(&sample).unwrap().frames, recorded);
    start
}

fn lane_points(app: &Desktop) -> Vec<(f64, f64)> {
    manifest(app)["master"]["automation"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|lane| lane["target"] == 6)
        .and_then(|lane| lane["points"].as_array())
        .into_iter()
        .flatten()
        .map(|p| (p["beat"].as_f64().unwrap(), p["value"].as_f64().unwrap()))
        .collect()
}

fn assert_lane_lands(
    app: &mut Desktop,
    ctx: &Context,
    root: &Path,
    source: &[[f32; 2]],
    original: &Value,
    tempos: &[f64],
    was_held: bool,
) -> u64 {
    assert!(!session(app).tempo_overridden());
    let directory = capture(app).directory().to_owned();
    stop_take(app, ctx);

    let review = review(app);
    assert!(
        review.report.problem.is_none(),
        "{:?}",
        app.recording.message
    );
    assert_eq!(review.report.bus_dropped, 0);
    let take = &review.recording.takes()[0];
    assert_eq!(take.audio[0].missing_frames, 0);
    let recorded = Audio::read(&take.audio[0].path).unwrap().frames;
    let edits = journal(&directory);
    assert_eq!(edits.len(), tempos.len(), "{edits:?}");
    let start = take.start_frame;
    let map = session(app).playback_tempo().unwrap();
    assert!(map.has_tempo_lane());
    let last_edit = edits.last().unwrap();
    close(last_edit.2, map.clock_bpm(last_edit.1));
    let origin = original["tracks"][0]["audioClips"][0]["startBeat"]
        .as_f64()
        .unwrap();
    let origin_sample = if was_held {
        origin * 12_000.0
    } else {
        ndms_transport::TempoMap::from_manifest(original)
            .unwrap()
            .sample_at(origin, RATE)
    };
    let first_lane = std::fs::read_to_string(directory.join("events.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find_map(|event| {
            let points = event.get("ProjectTempo")?["lane"]["map"]
                .as_array()?
                .iter()
                .map(|p| ndms_transport::TempoPoint {
                    beat: p[0].as_f64().unwrap(),
                    bpm: p[1].as_f64().unwrap(),
                    curve: p[2].as_f64().unwrap(),
                })
                .collect::<Vec<_>>();
            Some(ndms_transport::TempoMap::from_points(&points).unwrap())
        })
        .unwrap();
    for (index, frame) in recorded.iter().enumerate() {
        let at = start + index as u64;
        let position = if was_held && at >= edits[0].0 {
            let (from, beat, _) = edits[0];
            first_lane.sample_at(beat, RATE) - first_lane.sample_at(origin, RATE)
                + (at - from) as f64
        } else {
            at as f64 - origin_sample
        };
        let expected = heard(source, position);
        assert!(
            (frame[0] - expected).abs() < 1e-4,
            "frame {index}: {frame:?}, expected {expected}, edits {edits:?}"
        );
    }

    let landed = manifest(app).clone();
    let clip = &landed["tracks"][1]["audioClips"][0];
    assert_eq!(clip["lengthFrames"], recorded.len());
    let expected_start = if was_held {
        start as f64 / 12_000.0
    } else {
        map.frame_to_beat(start, RATE)
    };
    close(clip["startBeat"].as_f64().unwrap(), expected_start);
    close(
        landed["tracks"][0]["audioClips"][0]["startBeat"]
            .as_f64()
            .unwrap(),
        origin,
    );
    let points = lane_points(app);
    for &tempo in tempos {
        assert!(
            points.iter().any(|&(_, v)| (v - tempo).abs() < 1e-6),
            "missing step {tempo} in {points:?}"
        );
    }

    // The take and each tempo step are separate undoable steps.
    let undo_count = 1 + tempos.len() + usize::from(was_held);
    for _ in 0..=tempos.len() {
        app.dispatch(Action::Undo, ctx);
        assert!(manifest(app)["tracks"][1]["audioClips"].is_null());
    }
    if was_held {
        app.dispatch(Action::Undo, ctx);
    }
    assert_eq!(manifest(app), original);
    assert!(!session(app).can_undo());
    for _ in 0..undo_count {
        app.dispatch(Action::Redo, ctx);
    }
    assert_eq!(manifest(app), &landed);

    let path = root.join("landed.nota");
    assert!(app.save_to(ctx, &path, false));
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        reopened.manifest()["master"]["automation"],
        landed["master"]["automation"]
    );
    let clip = &reopened.manifest()["tracks"][1]["audioClips"][0];
    let sample = reopened
        .resolve_sample(clip["sample"].as_str().unwrap())
        .unwrap();
    assert_eq!(Audio::read(&sample).unwrap().frames, recorded);
    start
}

#[test]
fn f0140_a_tap_during_an_audio_take_changes_the_tempo_at_once_without_losing_a_frame() {
    // Nota EngineRecordingMidi.cpp 402-407: a running Arrangement take writes manual tempo edits
    // to the master Tempo lane rather than setting a flat or held BPM.
    let lane = json!([{"target":6,"points":[{"beat":0,"value":240,"curve":0},{"beat":32,"value":180,"curve":0}]}]);
    for (automation, hold_before, origin) in [
        (json!([]), false, 0.0),
        (json!([]), false, 2.5),
        (lane.clone(), false, 0.0),
        (lane, true, 0.0),
    ] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let source = noise(tmp.path());
        let document = bus_project(tmp.path(), source.len(), 240.0, automation);
        let mut project = document.manifest().clone();
        project["tracks"][0]["audioClips"][0]["startBeat"] = json!(origin);
        let document = document.with_manifest(project).unwrap();
        let mut app = open(document, &ctx, tmp.path());
        let original = manifest(&app).clone();
        if hold_before {
            app.playback
                .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
            let stamp = session(&app).stamp();
            app.dispatch(
                Action::TempoGesture(stamp, Some(tempo::Gesture::Set(240.0))),
                &ctx,
            );
            assert!(session(&app).tempo_overridden());
            play_to(&mut app, &ctx, 0.0);
            app.playback.seek(4.0);
            app.playback.play_recording_test_clock();
            play_to(&mut app, &ctx, 4.1);
            app.recording_action(RecordingAction::Start, &ctx);
            run(&mut app, &ctx);
        } else {
            start_rolling(&mut app, &ctx, 4.0);
        }

        play_to(&mut app, &ctx, 6.0);
        for tempo in [150.0, 200.0] {
            tap(&mut app, &ctx, tempo);
            let map = session(&app).playback_tempo().unwrap();
            assert!(map.has_tempo_lane(), "the tap waited for the take to end");
            assert!(!session(&app).tempo_overridden());
            assert_eq!(
                app.notice.as_ref().unwrap().message,
                format!("Tap tempo · {tempo:.0} BPM")
            );
            let heard_bpm = play_on(&mut app, &ctx);
            let beat = app.playback.recording_test_snapshot().session_beat;
            close(heard_bpm, map.clock_bpm(beat));
            assert!(!capture(&app).stopping());
        }
        assert_lane_lands(
            &mut app,
            &ctx,
            tmp.path(),
            &source,
            &original,
            &[150.0, 200.0],
            hold_before,
        );
    }
}

#[test]
fn f0140_a_tempo_step_from_a_controller_changes_a_running_take() {
    // Nota MainWindow.Commands.cs 137-138 + EngineRecordingMidi.cpp 402-407: controller tempo
    // steps round ties to even, work on fractional tempos and Tempo lanes, and write steps into
    // the master Tempo lane during a running Arrangement take.
    for (opening, automation, steps, expected) in [
        (
            240.0,
            json!([]),
            &[1i8, 1, -1][..],
            &[241.0, 242.0, 241.0][..],
        ),
        (240.5, json!([]), &[1i8], &[241.0]),
        (241.5, json!([]), &[1i8], &[243.0]),
        (
            120.0,
            json!([{"target":6,"points":[{"beat":0,"value":200,"curve":0},{"beat":32,"value":200,"curve":0}]}]),
            &[1i8, -1],
            &[201.0, 200.0],
        ),
    ] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let source = noise(tmp.path());
        let document = bus_project(tmp.path(), source.len(), opening, automation);
        let mut app = open(document, &ctx, tmp.path());
        let original = manifest(&app).clone();
        start_rolling(&mut app, &ctx, 4.0);
        play_to(&mut app, &ctx, 5.0);

        for (&dir, &bpm_after) in steps.iter().zip(expected) {
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            app.dispatch_profile_action(
                &ctx,
                crate::midi_monitor::profiles::ProfileAction::Tempo(dir),
                false,
            );
            #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
            {
                let stamp = session(&app).stamp();
                let next = app.stepped_tempo_bpm(dir).unwrap();
                app.dispatch(
                    Action::TempoGesture(stamp, Some(tempo::Gesture::Set(next))),
                    &ctx,
                );
            }
            assert!(!session(&app).tempo_overridden());
            assert!(
                lane_points(&app)
                    .iter()
                    .any(|&(_, v)| (v - bpm_after).abs() < 1e-6),
                "missing {bpm_after} in {:?}",
                lane_points(&app)
            );
            let heard_bpm = play_on(&mut app, &ctx);
            let map = session(&app).playback_tempo().unwrap();
            let beat = app.playback.recording_test_snapshot().session_beat;
            close(heard_bpm, map.clock_bpm(beat));
        }
        assert!(!capture(&app).stopping());

        assert_lane_lands(
            &mut app,
            &ctx,
            tmp.path(),
            &source,
            &original,
            expected,
            false,
        );
    }
}

/// Stop before any tick can adopt the tempo that was just tapped.
fn stop_at_once(app: &mut Desktop, ctx: &Context) {
    app.recording_action(RecordingAction::Stop, ctx);
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.recording.capturing() || matches!(app.recording.phase, Phase::Finishing(..)) {
        app.recording_tick(ctx);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

#[test]
fn f0140_stopping_before_the_new_tempo_plays_still_keeps_the_take_at_its_time() {
    for played in [false, true] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let source = noise(tmp.path());
        let document = bus_project(tmp.path(), source.len(), 240.0, json!([]));
        let mut app = open(document, &ctx, tmp.path());
        start_rolling(&mut app, &ctx, 4.0);
        let directory = capture(&app).directory().to_owned();
        play_to(&mut app, &ctx, 5.0);
        if played {
            tap(&mut app, &ctx, 200.0);
            play_on(&mut app, &ctx);
        }
        tap(&mut app, &ctx, 150.0);
        assert!(lane_points(&app).iter().any(|&(_, v)| v == 150.0));
        stop_at_once(&mut app, &ctx);

        let edits = journal(&directory);
        assert_eq!(edits.len(), 1 + usize::from(played));
        let take = &review(&app).recording.takes()[0];
        let start = take.start_frame;
        assert_eq!(edits.last().unwrap().0, start + take.frame_count);
        let recorded = Audio::read(&take.audio[0].path).unwrap().frames;
        if !played {
            for (index, frame) in recorded.iter().enumerate() {
                let expected = source[start as usize + index][0] * CENTRE;
                assert!((frame[0] - expected).abs() < 1e-4, "frame {index}");
            }
        }
        let clip = &manifest(&app)["tracks"][1]["audioClips"][0];
        assert_eq!(clip["lengthFrames"], recorded.len());
        let map = session(&app).playback_tempo().unwrap();
        close(
            clip["startBeat"].as_f64().unwrap(),
            map.frame_to_beat(start, RATE),
        );
    }
}

#[test]
fn f0140_stopping_before_the_new_tempo_plays_keeps_a_slot_on_its_beats() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = tempo_follow_tests::slot_project(json!({"bpm":120}), json!({}));
    let mut app = open(document, &ctx, tmp.path());
    tempo_follow_tests::play_slot(&mut app, &ctx);
    app.recording.settings.session_slots = true;
    app.recording_action(RecordingAction::Start, &ctx);
    run(&mut app, &ctx);
    tap(&mut app, &ctx, 180.0);
    assert!(lane_points(&app).iter().any(|&(_, v)| v == 180.0));
    stop_at_once(&mut app, &ctx);
    let review = review(&app);
    assert!(review.report.problem.is_none());
    let take = &review.recording.takes()[0];
    let clips = manifest(&app)["tracks"][0]["midiClips"].as_array().unwrap();
    assert_eq!(clips.len(), 1, "{clips:?}");
    // Every frame of the take was played at 120 BPM.
    close(
        clips[0]["startBeat"].as_f64().unwrap(),
        take.start_frame as f64 / 24_000.0,
    );
    close(
        clips[0]["lengthBeats"].as_f64().unwrap(),
        take.frame_count as f64 / 24_000.0,
    );
}

#[test]
fn f0140_notes_keep_the_beats_they_are_played_at_when_a_take_changes_tempo() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = super::live_midi::tests::setup(&ctx);
    app.recording.recovery_root = Some(tmp.path().to_owned());
    let original = manifest(&app).clone();
    let generation = session(&app).stamp().generation;
    let (mut take, mut input) = synthetic_midi(&app, tmp.path());
    assert_eq!(input.push(generation, 6_000, &[event(0, false)]), 1);
    take.preview_test_clock(12_000);
    app.recording.phase = Phase::Capturing(Box::new(take));
    // A quarter of a second at 120 BPM (beat 0.5), then 60 BPM written to the Tempo lane.
    tap(&mut app, &ctx, 60.0);
    assert_eq!(
        lane_points(&app),
        vec![(0.0, 120.0), (0.5, 120.0), (0.5, 60.0)]
    );
    assert_eq!(input.push(generation, 36_000, &[event(0, true)]), 1);
    let Phase::Capturing(take) = &mut app.recording.phase else {
        panic!("the tap ended the take");
    };
    take.preview_test_clock(60_000);
    let deadline = Instant::now() + Duration::from_secs(5);
    let preview = loop {
        app.recording_tick(&ctx);
        let previews = capture(&app)
            .arrangement_midi_previews(session(&app), &session(&app).playback_tempo().unwrap());
        // The key is down until the journal thread has seen its release.
        if let Some(&note) = previews
            .iter()
            .flat_map(MidiTake::note_spans)
            .collect::<Vec<_>>()
            .first()
            && note.1 < 1.5
        {
            break note;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    };
    close(preview.0, 0.25);
    // Released 0.5s after beat 0.5 at 60 BPM -> beat 1.0.
    close(preview.1, 1.0);
    let at = capture(&app).parameter_position().unwrap();
    close(at.beat, 1.5);
    assert_eq!(at.stamp, session(&app).stamp());

    stop_take(&mut app, &ctx);
    let clip = manifest(&app)["tracks"][0]["midiClips"][0].clone();
    assert_eq!(clip["startBeat"], 0.0);
    close(clip["notes"][0]["start"].as_f64().unwrap(), 0.25);
    close(clip["notes"][0]["length"].as_f64().unwrap(), 0.75);
    app.dispatch(Action::Undo, &ctx);
    assert!(lane_points(&app).iter().any(|&(_, v)| v == 60.0));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &original);
}

#[test]
fn f0140_a_tempo_tapped_during_the_count_in_applies_at_once() {
    let lane = json!([{"target":6,"points":[
        {"beat":0,"value":240},{"beat":6,"value":240},{"beat":6,"value":200}
    ]}]);
    for (automation, held) in [(json!([]), false), (lane, true)] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let source = noise(tmp.path());
        let document = bus_project(tmp.path(), source.len(), 240.0, automation);
        let mut app = open(document, &ctx, tmp.path());
        app.recording.set_test_count_in(1);
        let original = manifest(&app).clone();
        let stamp = session(&app).stamp();
        app.playback
            .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
        app.playback.beat = 4.0;
        app.recording_action(RecordingAction::Start, &ctx);
        assert!(app.playback.slot_count_pending());
        run(&mut app, &ctx);
        tap(&mut app, &ctx, 150.0);
        assert_eq!(app.notice.as_ref().unwrap().message, "Tap tempo · 150 BPM");
        assert_ne!(session(&app).stamp(), stamp);
        assert_eq!(bpm(&app), 150.0);
        assert!(capture(&app).count_in_waiting());
        while capture(&app).count_in_waiting() {
            tick(&mut app, &ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(play_on(&mut app, &ctx), 150.0);
        assert_eq!(session(&app).tempo_overridden(), held);
        let start = assert_lands(&mut app, &ctx, tmp.path(), &source, &original, &[150.0]);
        assert_eq!(start, u64::from(RATE));
    }
}

#[test]
fn f0140_a_retry_right_after_a_tap_restarts_where_play_was_pressed_at_the_new_tempo() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let source = noise(tmp.path());
    let document = bus_project(tmp.path(), source.len(), 240.0, json!([]));
    let mut app = open(document, &ctx, tmp.path());
    let original = manifest(&app).clone();
    // The test steps the transport, so the tap lands on the same block however busy the machine is.
    let mut clock = SteppedClock::connect(&mut app);
    app.playback.seek(4.0);
    app.playback.play_recording_test_clock();
    step_to(&mut clock, &mut app, &ctx, 4.1);
    app.recording_action(RecordingAction::Start, &ctx);
    clock.run_until(&mut app, "the take", |app| {
        tick(app, &ctx);
        capture(app).takes_tempo(session(app))
    });
    let first = capture(&app).directory().to_owned();
    step_to(&mut clock, &mut app, &ctx, 5.0);
    tap(&mut app, &ctx, 150.0);
    app.recording_action(RecordingAction::RetryTake, &ctx);
    clock.run_until(&mut app, "the retried take", |app| {
        tick(app, &ctx);
        match &app.recording.phase {
            Phase::Capturing(capture) => capture.directory() != first && !capture.rolling_waiting(),
            Phase::Idle | Phase::Review(_) => panic!("{:?}", app.recording.message),
            _ => false,
        }
    });
    let second = capture(&app).directory().to_owned();
    step_to(&mut clock, &mut app, &ctx, 6.0);
    stop_take(&mut app, &ctx);
    assert!(journal(&second).is_empty());
    let take = &review(&app).recording.takes()[0];
    let recorded = Audio::read(&take.audio[0].path).unwrap().frames;
    // The tap at beat 5 wrote a step to the Tempo lane; beat 4 stays at 240 BPM (1 second),
    // while beats past the step play at 150 BPM.
    assert_eq!(take.start_frame, u64::from(RATE));
    for (index, frame) in recorded.iter().enumerate() {
        let expected = source[take.start_frame as usize + index][0] * CENTRE;
        assert!((frame[0] - expected).abs() < 1e-4, "frame {index}");
    }
    assert_eq!(
        manifest(&app)["tracks"][1]["audioClips"][0]["startBeat"],
        4.0
    );
    app.dispatch(Action::Undo, &ctx);
    assert!(lane_points(&app).iter().any(|&(_, v)| v == 150.0));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &original);
}

#[test]
fn f0140_a_performance_take_keeps_its_playing_slot_through_a_tap() {
    for early in [false, true] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let document = tempo_follow_tests::slot_project(json!({"bpm":120}), json!({}));
        let mut app = open(document, &ctx, tmp.path());
        let original = manifest(&app).clone();
        tempo_follow_tests::play_slot(&mut app, &ctx);
        app.recording.settings.session_slots = true;
        app.recording_action(RecordingAction::Start, &ctx);
        let directory = capture(&app).directory().to_owned();
        if early {
            // The callback has not started the take yet.
            tap(&mut app, &ctx, 180.0);
            assert!(lane_points(&app).is_empty());
            assert_eq!(
                app.notice.as_ref().unwrap().message,
                "Tap tempo · 180 BPM · Applies when recording starts"
            );
        } else {
            run(&mut app, &ctx);
            tap(&mut app, &ctx, 180.0);
            assert!(lane_points(&app).iter().any(|&(_, v)| v == 180.0));
            // The outgoing graph still plays until the new one is published.
            app.recording_tick(&ctx);
            assert!(!capture(&app).stopping());
            assert_eq!(
                app.recording.session_clips(session(&app)).len(),
                1,
                "the take lost its playing slot"
            );
        }
        while !lane_points(&app).iter().any(|&(_, v)| v == 180.0) {
            tick(&mut app, &ctx);
            assert!(capture(&app).session_request().is_some());
        }
        assert_eq!(play_on(&mut app, &ctx), 180.0);
        assert!(app.playback.recording_test_snapshot().session_slots_active);

        let preview = app.recording.session_clips(session(&app));
        let [preview] = preview.as_slice() else {
            panic!("{} previews", preview.len());
        };
        let heard = app.playback.recording_test_snapshot().session_beat;
        assert!((heard - preview.span.end_beat).abs() < 0.5, "{heard}");
        stop_take(&mut app, &ctx);
        let review = review(&app);
        assert!(review.report.problem.is_none());
        let take = &review.recording.takes()[0];
        let (start, end) = (take.start_frame, take.start_frame + take.frame_count);
        let [(frame, beat, tempo)] = journal(&directory)[..] else {
            panic!("{:?}", journal(&directory));
        };
        let map = session(&app).playback_tempo().unwrap();
        assert_eq!(tempo, 180.0);
        close(beat, map.frame_to_beat(frame, RATE));
        let clips = manifest(&app)["tracks"][0]["midiClips"].as_array().unwrap();
        assert_eq!(clips.len(), 1, "{clips:?}");
        close(
            clips[0]["startBeat"].as_f64().unwrap(),
            map.frame_to_beat(start, RATE),
        );
        let length = map.frame_to_beat(end, RATE) - map.frame_to_beat(start, RATE);
        close(clips[0]["lengthBeats"].as_f64().unwrap(), length);
        app.dispatch(Action::Undo, &ctx);
        assert!(lane_points(&app).iter().any(|&(_, v)| v == 180.0));
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(manifest(&app), &original);
    }
}

#[test]
fn f0140_a_take_keeps_its_data_when_the_new_tempo_cannot_play() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let source = noise(tmp.path());
    let document = bus_project(tmp.path(), source.len(), 240.0, json!([]));
    let mut app = open(document, &ctx, tmp.path());
    start_rolling(&mut app, &ctx, 4.0);
    play_to(&mut app, &ctx, 5.0);
    tap(&mut app, &ctx, 150.0);
    app.playback.fail_test_graph();
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.recording.capturing() || matches!(app.recording.phase, Phase::Finishing(..)) {
        app.recording_tick(&ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
        panic!("{:?}", app.recording.message);
    };
    assert_eq!(
        review.report.problem.as_deref(),
        Some("The new tempo could not start playing. Recorded data was retained.")
    );
    assert!(manifest(&app)["tracks"][1]["audioClips"].is_null());
    let take = &review.recording.takes()[0];
    let recorded = Audio::read(&take.audio[0].path).unwrap().frames;
    for (index, frame) in recorded.iter().enumerate() {
        let expected = source[take.start_frame as usize + index][0] * CENTRE;
        assert!((frame[0] - expected).abs() < 1e-4, "frame {index}");
    }
    let (saved, _) = review
        .save_to(&tmp.path().join("kept.nota"), false)
        .unwrap();
    let map = ndms_transport::TempoMap::from_manifest(saved.manifest()).unwrap();
    assert!(map.has_tempo_lane());
    assert!(lane_points(&app).iter().any(|&(_, v)| v == 150.0));
    let clip = &saved.manifest()["tracks"][1]["audioClips"][0];
    close(
        clip["startBeat"].as_f64().unwrap(),
        map.frame_to_beat(take.start_frame, RATE),
    );
}

#[test]
fn f0140_takes_with_fixed_sample_lengths_still_change_tempo_after_landing() {
    let span = |loops: bool| ndms_recording::RecordingSpan {
        start: 0,
        punch_in: None,
        punch_out: None,
        loop_frames: loops.then_some(48_000),
        project_loop: None,
    };
    for (loops, project_loop) in [(true, false), (false, true)] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "transport":{"bpm":120,"loopOn":project_loop,"loopStart":0,"loopEnd":4},
                "tracks":[{"type":1,"armed":true}]
            }))
            .unwrap();
        let mut app = open(document, &ctx, tmp.path());
        let stamp = session(&app).stamp();
        let (mut take, mut input) =
            Capture::synthetic_midi_preview(tmp.path(), session(&app), span(loops), &[0], true);
        assert_eq!(input.push(stamp.generation, 12_000, &[event(0, false)]), 1);
        assert_eq!(input.push(stamp.generation, 18_000, &[event(0, true)]), 1);
        take.preview_test_clock(24_000);
        app.recording.phase = Phase::Capturing(Box::new(take));
        tap(&mut app, &ctx, 150.0);
        app.recording_tick(&ctx);
        assert_eq!(session(&app).stamp(), stamp);
        assert_eq!(
            app.notice.as_ref().unwrap().message,
            "Tap tempo · 150 BPM · Applies after recording"
        );
        stop_take(&mut app, &ctx);
        assert_eq!(bpm(&app), 150.0);
        let clip = &manifest(&app)["tracks"][0]["midiClips"][0];
        let note =
            clip["startBeat"].as_f64().unwrap() + clip["notes"][0]["start"].as_f64().unwrap();
        close(note, 0.5);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(bpm(&app), 120.0);
        assert!(!manifest(&app)["tracks"][0]["midiClips"].is_null());
    }
}

#[test]
fn f0140_a_tap_replaces_the_tempo_that_a_scene_set_during_the_take() {
    // A scene's tempo goes through setBpm too: reference EngineSessionScenes.cpp 371-380.
    for tapped in [false, true] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120}, "sceneCount":1,
                "session":{"launchQuant":0,"scenes":[{"index":0,"tempo":60}]},
                "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
                    {"scene":0,"lengthBeats":4,"loop":true,"notes":[
                        {"pitch":60,"start":0,"length":4,"velocity":0.8}
                    ]}
                ]}]
            }))
            .unwrap();
        let mut app = open(document, &ctx, tmp.path());
        let original = manifest(&app).clone();
        start_performance(&mut app, &ctx);
        let directory = capture(&app).directory().to_owned();
        play_to(&mut app, &ctx, 1.0);
        app.playback.launch_test_scene(0);
        let deadline = Instant::now() + Duration::from_secs(8);
        while app.playback.recording_test_snapshot().session_bpm != 60.0 {
            tick(&mut app, &ctx);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let clock = app.playback.recording_test_snapshot();
        close(clock.session_beat, clock.position as f64 / 48_000.0);
        play_on(&mut app, &ctx);
        if tapped {
            let tap_beat = app.playback.beat;
            tap(&mut app, &ctx, 150.0);
            // Nota EngineAutomationWrite.cpp 342: the lane starts from the scene's 60 BPM.
            assert_eq!(
                lane_points(&app),
                vec![(0.0, 60.0), (tap_beat, 60.0), (tap_beat, 150.0)]
            );
            assert_eq!(app.notice.as_ref().unwrap().message, "Tap tempo · 150 BPM");
            assert_eq!(play_on(&mut app, &ctx), 150.0);
            let map = session(&app).playback_tempo().unwrap();
            let clock = app.playback.recording_test_snapshot();
            close(clock.session_beat, map.frame_to_beat(clock.position, RATE));
        }
        stop_take(&mut app, &ctx);
        let review = review(&app);
        assert!(review.report.problem.is_none());
        let take = &review.recording.takes()[0];
        let end = take.start_frame + take.frame_count;
        let step = |kind: &str| -> Vec<(u64, f64, f64)> {
            std::fs::read_to_string(directory.join("events.jsonl"))
                .unwrap()
                .lines()
                .filter_map(|line| {
                    let event = serde_json::from_str::<Value>(line).unwrap();
                    let event = event.get(kind)?.clone();
                    (event["initial"] != true).then(|| {
                        (
                            event["frame"].as_u64().unwrap(),
                            event["beat"].as_f64().unwrap(),
                            event["bpm"].as_f64().unwrap(),
                        )
                    })
                })
                .collect()
        };
        // The step is written on the beat that the scene started on (sceneTempoAt_).
        let [(launch, at, 60.0)] = step("Tempo")[..] else {
            panic!("{:?}", step("Tempo"));
        };
        close(at, launch as f64 / 24_000.0);
        let landed = manifest(&app);
        let clips = landed["tracks"][0]["midiClips"].as_array().unwrap();
        close(clips[0]["startBeat"].as_f64().unwrap(), at);
        let length: f64 = (clips.iter())
            .map(|clip| clip["lengthBeats"].as_f64().unwrap())
            .sum();
        let lane = &landed["master"]["automation"];
        if tapped {
            let map = session(&app).playback_tempo().unwrap();
            let [(edit, beat, 150.0)] = step("ProjectTempo")[..] else {
                panic!("{:?}", step("ProjectTempo"));
            };
            close(beat, map.frame_to_beat(edit, RATE));
            assert_eq!(landed["transport"]["bpm"], 120);
            close(at + length, map.frame_to_beat(end, RATE));
            app.dispatch(Action::Undo, &ctx);
            assert!(lane_points(&app).iter().any(|&(_, v)| v == 150.0));
        } else {
            close(length, (end - launch) as f64 / 48_000.0);
            let points = lane[0]["points"].as_array().unwrap();
            let points: Vec<_> = (points.iter())
                .map(|point| {
                    (
                        point["beat"].as_f64().unwrap(),
                        point["value"].as_f64().unwrap(),
                    )
                })
                .collect();
            assert_eq!(points, [(0.0, 120.0), (at, 120.0), (at, 60.0)]);
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(manifest(&app), &original);
    }
}

fn start_performance(app: &mut Desktop, ctx: &Context) {
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.play_recording_test_clock();
    app.playback.hold_slot_recording_transport();
    play_to(app, ctx, 0.1);
    app.recording.settings.session_slots = true;
    app.recording_action(RecordingAction::Start, ctx);
    run(app, ctx);
}
