// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 publishes an edit, Undo or Redo without touching the recorder
// (EngineLifecycle.cpp:462, EngineHistory.cpp:96-130). The take keeps every sample and lands on
// the edited project.

use super::arrangement_tests::stop_take;
use super::live_midi::tests::event;
use super::live_tempo_tests::{step_to, tap};
use super::stepped::SteppedClock;
use super::tapped_tempo_tests::{RATE, bpm, manifest, open, session, synthetic_midi};
use super::*;
use ndms_media::Audio;
use ndms_session::{ClipId, ClipKind};
use serde_json::{Value, json};
use std::time::Instant;

#[path = "arrangement_stop_tempo_tests.rs"]
mod arrangement_stop_tempo_tests;

fn track(app: &Desktop, index: usize) -> TrackId {
    session(app).track_id(index).unwrap()
}

fn clip_id(app: &Desktop, track: TrackId, kind: ClipKind) -> ClipId {
    session(app).clip_id(track, kind, 0).unwrap()
}

fn tick(app: &mut Desktop, ctx: &Context) {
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

fn until(app: &mut Desktop, ctx: &Context, what: &str, ready: impl Fn(&mut Desktop) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ready(app) {
        tick(app, ctx);
        assert!(
            Instant::now() < deadline,
            "waiting for {what}: {:?} {:?}",
            app.recording.message,
            app.playback.error
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The beats between which the callback took over the graph of an edit.
fn while_published(
    app: &mut Desktop,
    ctx: &Context,
    edit: impl FnOnce(&mut Desktop, &Context),
) -> std::ops::RangeInclusive<f64> {
    let before = app.playback.recording_test_snapshot().session_beat;
    edit(app, ctx);
    play_to(app, ctx, before);
    before..=app.playback.recording_test_snapshot().session_beat
}

fn capture(app: &Desktop) -> &Capture {
    let Phase::Capturing(capture) = &app.recording.phase else {
        panic!("the take ended: {:?}", app.recording.message);
    };
    capture
}

/// Run until the callback plays the current revision at or beyond `beat`.
fn play_to(app: &mut Desktop, ctx: &Context, beat: f64) {
    until(app, ctx, "the edited graph", |app| {
        let clock = app.playback.recording_test_snapshot();
        clock.stamp.revision == session(app).stamp().revision && clock.session_beat >= beat
    });
    assert!(!capture(app).stopping(), "{:?}", app.recording.message);
}

/// Edit as a panel does, through the checks that a recording adds.
fn edit(app: &mut Desktop, ctx: &Context, commands: Vec<Command>) {
    let stamp = session(app).stamp();
    accepted(app, ctx, Action::PanelCommands(stamp, commands));
}

fn accepted(app: &mut Desktop, ctx: &Context, action: Action) {
    let stamp = session(app).stamp();
    app.notice = None;
    app.dispatch(action, ctx);
    assert_ne!(
        session(app).stamp(),
        stamp,
        "{:?}",
        app.notice.as_ref().map(|n| &n.message)
    );
}

/// Stop and wait for the take to land.
fn land(app: &mut Desktop, ctx: &Context) {
    app.recording_action(RecordingAction::Stop, ctx);
    until(app, ctx, "the take", |app| !app.recording.capturing());
    assert_landed(app);
}

fn assert_landed(app: &Desktop) {
    let Phase::Review(review) = &app.recording.phase else {
        panic!("no take: {:?}", app.recording.message);
    };
    assert_eq!(review.report.problem, None);
    assert!(review.applied.is_some(), "{:?}", app.recording.message);
}

/// Noise that identifies every frame.
fn noise() -> Vec<[f32; 2]> {
    (0..RATE as usize * 12)
        .map(|i| {
            let value = ((i * 7919) % 4001) as f32 / 8002.0 - 0.25;
            [value, -value]
        })
        .collect()
}

/// "Take" records "Source", which plays noise. The other tracks are there to be edited.
fn bus_project(root: &Path, transport: Value) -> ProjectDocument {
    let source = root.join("source.wav");
    if !source.exists() {
        let frames = noise();
        Audio {
            sample_rate: RATE,
            frames,
        }
        .write_wav(&source)
        .unwrap();
    }
    let clip = |start: f64, frames: u32, gain: f64| {
        json!({"sample":"source.wav","active":true,"startBeat":start,
            "sourceOffsetFrames":0,"lengthFrames":frames,"gain":gain})
    };
    ProjectDocument::new()
        .with_asset_roots(&[root.to_owned()])
        .unwrap()
        .with_manifest(json!({
            "formatVersion":39, "uid":"738cd52a-84bd-460f-843e-da8b16a66e41",
            "transport":transport,
            "tracks":[
                {"type":0,"name":"Source","volume":1.0,"audioClips":[clip(0.0, RATE * 12, 1.0)]},
                {"type":0,"name":"Take","volume":1.0,"armed":true,"recordInput":2},
                {"type":1,"name":"Keys","volume":1.0,"midiClips":[{"startBeat":0,"lengthBeats":4,
                    "notes":[{"pitch":60,"start":0,"length":1}]}]},
                {"type":0,"name":"Other","volume":1.0,"audioClips":[clip(0.0, 24_000, 0.5)]}
            ]
        }))
        .unwrap()
}

fn start_rolling(app: &mut Desktop, ctx: &Context, beat: f64) {
    start_playing(app, ctx, beat);
    record_rolling(app, ctx);
}

fn start_playing(app: &mut Desktop, ctx: &Context, beat: f64) {
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.seek(beat);
    app.playback.play_recording_test_clock();
    until(app, ctx, "playback", |app| {
        app.playback.recording_test_snapshot().session_beat >= beat + 0.1
    });
}

fn record_rolling(app: &mut Desktop, ctx: &Context) {
    app.recording_action(RecordingAction::Start, ctx);
    until(app, ctx, "the take to start", |app| {
        !capture(app).rolling_waiting()
    });
}

/// The first frame and the samples of the take's only audio lane.
fn recorded(app: &Desktop) -> (usize, Vec<[f32; 2]>) {
    let Phase::Review(review) = &app.recording.phase else {
        panic!("no take: {:?}", app.recording.message);
    };
    let take = &review.recording.takes()[0];
    assert_eq!(take.audio.len(), 1);
    assert_eq!(take.audio[0].missing_frames, 0);
    assert_eq!(review.report.bus_dropped, 0);
    let frames = Audio::read(&take.audio[0].path).unwrap().frames;
    assert_eq!(frames.len() as u64, take.frame_count);
    (take.start_frame as usize, frames)
}

/// What an unedited take holds, by project frame. No other take may differ from it.
fn unedited(ctx: &Context, transport: &Value, until_beat: f64) -> (usize, Vec<[f32; 2]>) {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(bus_project(tmp.path(), transport.clone()), ctx, tmp.path());
    start_rolling(&mut app, ctx, 1.0);
    play_to(&mut app, ctx, until_beat);
    land(&mut app, ctx);
    recorded(&app)
}

/// `start_rolling` at beat 1 on a stepped clock, so that a busy machine cannot start the take late.
fn start_stepped(app: &mut Desktop, ctx: &Context) -> SteppedClock {
    start_stepped_at(app, ctx, 1.0)
}

fn start_stepped_at(app: &mut Desktop, ctx: &Context, beat: f64) -> SteppedClock {
    let mut clock = SteppedClock::connect(app);
    app.playback.seek(beat);
    app.playback.play_recording_test_clock();
    step_to(&mut clock, app, ctx, beat + 0.1);
    app.recording_action(RecordingAction::Start, ctx);
    clock.run_until(app, "the take", |app| {
        tick(app, ctx);
        !capture(app).rolling_waiting()
    });
    clock
}

/// `unedited` on a stepped clock.
fn unedited_stepped(ctx: &Context, transport: &Value, until_beat: f64) -> (usize, Vec<[f32; 2]>) {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(bus_project(tmp.path(), transport.clone()), ctx, tmp.path());
    let mut clock = start_stepped(&mut app, ctx);
    step_to(&mut clock, &mut app, ctx, until_beat);
    stop_take(&mut app, ctx);
    assert_landed(&app);
    recorded(&app)
}

fn assert_same_samples(actual: &(usize, Vec<[f32; 2]>), expected: &(usize, Vec<[f32; 2]>)) {
    let start = actual.0.max(expected.0);
    let end = (actual.0 + actual.1.len()).min(expected.0 + expected.1.len());
    assert!(end > start + RATE as usize, "{start}..{end}");
    for frame in start..end {
        assert_eq!(
            actual.1[frame - actual.0].map(f32::to_bits),
            expected.1[frame - expected.0].map(f32::to_bits),
            "frame {frame}"
        );
    }
}

/// The landed clip of the only recorded audio track.
fn clip<'a>(app: &'a Desktop, name: &str) -> &'a Value {
    let tracks = manifest(app)["tracks"].as_array().unwrap();
    let track = tracks.iter().find(|track| track["name"] == name).unwrap();
    let clips = track["audioClips"].as_array().unwrap();
    assert_eq!(clips.len(), 1, "{clips:?}");
    &clips[0]
}

#[test]
fn clip_and_note_edits_and_history_leave_a_running_audio_take_unchanged() {
    let ctx = Context::default();
    let transport = json!({"bpm":120});
    let expected = unedited(&ctx, &transport, 6.0);

    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(bus_project(tmp.path(), transport), &ctx, tmp.path());
    start_rolling(&mut app, &ctx, 1.0);
    let (keys, other) = (track(&app, 2), track(&app, 3));
    let mut states = vec![manifest(&app).clone()];
    play_to(&mut app, &ctx, 1.5);
    let notes = clip_id(&app, keys, ClipKind::Midi);
    let edits = [
        Command::CreateNote {
            clip: notes,
            pitch: 67,
            start: 2.0,
            length: 0.5,
            velocity: 0.75,
        },
        Command::MoveClip {
            clip: clip_id(&app, other, ClipKind::Audio),
            track: other,
            start_beat: 3.0,
        },
        Command::DeleteClip { clip: notes },
    ];
    let mut beat = 1.5;
    for command in edits {
        edit(&mut app, &ctx, vec![command]);
        states.push(manifest(&app).clone());
        beat += 0.5;
        play_to(&mut app, &ctx, beat);
    }
    for (step, state) in [(Action::Undo, 2), (Action::Undo, 1), (Action::Redo, 2)] {
        accepted(&mut app, &ctx, step);
        assert_eq!(manifest(&app), &states[state]);
        beat += 0.5;
        play_to(&mut app, &ctx, beat);
    }
    // Two edits before the callback can play either of them.
    accepted(&mut app, &ctx, Action::Redo);
    accepted(&mut app, &ctx, Action::Undo);
    play_to(&mut app, &ctx, 6.0);
    land(&mut app, &ctx);

    let take = recorded(&app);
    assert_same_samples(&take, &expected);
    let landed = manifest(&app).clone();
    assert_eq!(
        clip(&app, "Take")["startBeat"].as_f64().unwrap(),
        take.0 as f64 / 24_000.0
    );
    assert_eq!(clip(&app, "Take")["lengthFrames"], take.1.len());
    let mut without_take = landed.clone();
    without_take["tracks"][1]["audioClips"] = states[2]["tracks"][1]["audioClips"].clone();
    without_take["tracks"][1]
        .as_object_mut()
        .unwrap()
        .retain(|key, _| states[2]["tracks"][1].get(key).is_some());
    assert_eq!(without_take["tracks"], states[2]["tracks"]);

    // The take is one step above the edits that were made while it ran.
    for state in [2, 1, 0] {
        accepted(&mut app, &ctx, Action::Undo);
        assert_eq!(manifest(&app), &states[state], "state {state}");
    }
    assert!(!session(&app).can_undo());
    for _ in 0..3 {
        accepted(&mut app, &ctx, Action::Redo);
    }
    assert_eq!(manifest(&app), &landed);

    let path = tmp.path().join("landed.nota");
    assert!(app.save_to(&ctx, &path, false));
    let reopened = ProjectDocument::open(&path).unwrap();
    let sample = &reopened.manifest()["tracks"][1]["audioClips"][0]["sample"];
    let sample = reopened.resolve_sample(sample.as_str().unwrap()).unwrap();
    assert_eq!(Audio::read(&sample).unwrap().frames, take.1);
}

#[test]
fn an_edit_during_a_midi_take_keeps_every_note_where_it_was_played() {
    let ctx = Context::default();
    let run = |edited: bool| {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = super::live_midi::tests::setup(&ctx);
        app.recording.recovery_root = Some(tmp.path().to_owned());
        let generation = session(&app).stamp().generation;
        let (mut take, mut input) = synthetic_midi(&app, tmp.path());
        assert_eq!(input.push(generation, 6_001, &[event(0, false)]), 1);
        take.preview_test_clock(12_000);
        app.recording.phase = Phase::Capturing(Box::new(take));
        let track = track(&app, 0);
        if edited {
            edit(
                &mut app,
                &ctx,
                vec![Command::CreateMidiClip {
                    track,
                    start_beat: 32.0,
                    length_beats: 4.0,
                }],
            );
        }
        let Phase::Capturing(take) = &mut app.recording.phase else {
            unreachable!()
        };
        // The held key spans the edit.
        assert_eq!(input.push(generation, 36_007, &[event(0, true)]), 1);
        take.preview_test_clock(60_000);
        until(&mut app, &ctx, "the live note", |app| {
            let previews = capture(app)
                .arrangement_midi_previews(session(app), &session(app).playback_tempo().unwrap());
            previews
                .iter()
                .any(|preview| !preview.note_spans().is_empty())
        });
        land(&mut app, &ctx);
        let clips = manifest(&app)["tracks"][0]["midiClips"].clone();
        let (mut clips, far): (Vec<_>, Vec<_>) = clips
            .as_array()
            .unwrap()
            .iter()
            .cloned()
            .partition(|clip| clip["startBeat"] != 32.0);
        assert_eq!(far.len(), usize::from(edited));
        for clip in &mut clips {
            clip.as_object_mut().unwrap().remove("uid");
        }
        clips
    };
    let plain = run(false);
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0]["notes"].as_array().unwrap().len(), 1);
    assert_eq!(run(true), plain);
}

fn name(app: &Desktop, name: &str) -> TrackId {
    let tracks = manifest(app)["tracks"].as_array().unwrap();
    track(
        app,
        tracks
            .iter()
            .position(|track| track["name"] == name)
            .unwrap(),
    )
}

fn names(app: &Desktop) -> Vec<&str> {
    let tracks = manifest(app)["tracks"].as_array().unwrap();
    tracks
        .iter()
        .map(|track| track["name"].as_str().unwrap())
        .collect()
}

#[test]
fn tracks_move_around_a_running_take_without_changing_a_sample_of_it() {
    let ctx = Context::default();
    let transport = json!({"bpm":120});
    let expected = unedited(&ctx, &transport, 6.0);

    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(bus_project(tmp.path(), transport), &ctx, tmp.path());
    start_rolling(&mut app, &ctx, 1.0);
    let edits = [
        Command::MoveTrack {
            track: name(&app, "Source"),
            index: 3,
        },
        Command::CreateTrack {
            kind: ndms_session::TrackKind::Instrument,
            name: "New".into(),
        },
        Command::MoveTrack {
            track: name(&app, "Take"),
            index: 2,
        },
        Command::DeleteTrack {
            track: name(&app, "Other"),
        },
        Command::DeleteTrack {
            track: name(&app, "Keys"),
        },
    ];
    let mut beat = 1.5;
    play_to(&mut app, &ctx, beat);
    for command in edits {
        edit(&mut app, &ctx, vec![command]);
        beat += 0.5;
        play_to(&mut app, &ctx, beat);
    }
    assert_eq!(names(&app), ["Take", "Source", "New"]);
    accepted(&mut app, &ctx, Action::Undo);
    accepted(&mut app, &ctx, Action::Undo);
    play_to(&mut app, &ctx, 5.0);
    accepted(&mut app, &ctx, Action::Redo);
    play_to(&mut app, &ctx, 6.0);
    let edited = manifest(&app)["tracks"].clone();
    let order = names(&app).join(",");
    assert_eq!(order, "Keys,Take,Source,New");
    land(&mut app, &ctx);
    let take = recorded(&app);
    assert_same_samples(&take, &expected);
    assert_eq!(names(&app).join(","), order);
    assert_eq!(
        clip(&app, "Take")["startBeat"].as_f64().unwrap(),
        take.0 as f64 / 24_000.0
    );
    accepted(&mut app, &ctx, Action::Undo);
    assert_eq!(manifest(&app)["tracks"], edited);
}

#[test]
fn a_take_lands_nothing_on_a_deleted_track_and_lands_as_usual_after_undo() {
    let ctx = Context::default();
    let transport = json!({"bpm":120});
    let expected = unedited_stepped(&ctx, &transport, 4.0);
    for restored in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let project = bus_project(tmp.path(), transport.clone());
        let mut app = open(project, &ctx, tmp.path());
        let mut clock = start_stepped(&mut app, &ctx);
        step_to(&mut clock, &mut app, &ctx, 1.5);
        let target = name(&app, "Take");
        edit(&mut app, &ctx, vec![Command::DeleteTrack { track: target }]);
        step_to(&mut clock, &mut app, &ctx, 2.5);
        let deleted = manifest(&app).clone();
        if restored {
            accepted(&mut app, &ctx, Action::Undo);
        }
        step_to(&mut clock, &mut app, &ctx, 4.0);
        assert!(!capture(&app).stopping(), "{:?}", app.recording.message);
        stop_take(&mut app, &ctx);
        assert_same_samples(&recorded(&app), &expected);
        if restored {
            assert_eq!(clip(&app, "Take")["lengthFrames"], recorded(&app).1.len());
            continue;
        }
        // Nota ea4778c2 lands nothing (EngineRecordingAudio.cpp:212). The journal stays.
        assert_eq!(manifest(&app), &deleted);
        let message = app.recording.message.as_ref().unwrap();
        assert!(message.contains("Recovery journal"), "{message}");
        let Phase::Review(review) = &app.recording.phase else {
            unreachable!()
        };
        assert!(review.applied.is_none());
        let journal = ndms_recording::recover(review.recording.directory()).unwrap();
        assert_eq!(journal.takes()[0].audio.len(), 1);
    }
}

#[test]
fn deleting_the_recorded_source_ends_its_audio_and_the_take_goes_on() {
    let ctx = Context::default();
    let transport = json!({"bpm":120});
    // Every take below starts at beat 1.1 or later. The reference starts well before that and
    // outlasts them, so that each take is compared from its first frame.
    let expected = {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = open(bus_project(tmp.path(), transport.clone()), &ctx, tmp.path());
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.seek(0.0);
        app.playback.play_recording_test_clock();
        step_to(&mut clock, &mut app, &ctx, 0.1);
        app.recording_action(RecordingAction::Start, &ctx);
        clock.run_until(&mut app, "the reference take", |app| {
            tick(app, &ctx);
            !capture(app).rolling_waiting()
        });
        step_to(&mut clock, &mut app, &ctx, 10.0);
        stop_take(&mut app, &ctx);
        assert_landed(&app);
        recorded(&app)
    };
    for restored in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let project = slots_project(tmp.path(), transport.clone());
        let mut app = open(project, &ctx, tmp.path());
        start_rolling(&mut app, &ctx, 1.0);
        play_to(&mut app, &ctx, 2.5);
        let source = name(&app, "Source");
        let deleted = while_published(&mut app, &ctx, |app, ctx| {
            edit(app, ctx, vec![Command::DeleteTrack { track: source }]);
        });
        play_to(&mut app, &ctx, 3.0);
        launch(&mut app, &ctx, "Keys");
        play_to(&mut app, &ctx, 4.0);
        let undone = restored.then(|| {
            while_published(&mut app, &ctx, |app, ctx| {
                accepted(app, ctx, Action::Undo);
            })
        });
        play_to(&mut app, &ctx, 6.0);
        land(&mut app, &ctx);
        let (first, last) = slot_clip(&app, "Keys");
        assert!(first >= 3.0 && last >= 6.0, "{first}..{last}");

        let (start, frames) = recorded(&app);
        assert!(
            expected.0 <= start && start + frames.len() <= expected.0 + expected.1.len(),
            "the reference ({} frames from {}) does not cover the take ({} frames from {start})",
            expected.1.len(),
            expected.0,
            frames.len()
        );
        // `heard[i]` is the unedited frame for `frames[i]`.
        let heard = &expected.1[start - expected.0..][..frames.len()];
        let silent = frames.iter().zip(heard).position(|(a, b)| a != b).unwrap();
        let beat = |frame: usize| (start + frame) as f64 / 24_000.0;
        assert!(
            deleted.contains(&beat(silent)),
            "{deleted:?} {}",
            beat(silent)
        );
        let length = clip(&app, "Take")["lengthFrames"].as_u64().unwrap() as usize;
        if let Some(undone) = undone {
            // Nota ea4778c2 would close the gap and play the rest too early.
            let back = silent
                + frames[silent..]
                    .iter()
                    .position(|f| *f != [0.0; 2])
                    .unwrap();
            assert!(undone.contains(&beat(back)), "{undone:?} {}", beat(back));
            assert_eq!(frames[back..], heard[back..]);
            assert_eq!(length, frames.len());
        } else {
            assert_eq!(length, silent);
            assert!(frames[silent..].iter().all(|frame| *frame == [0.0; 2]));
        }
    }
}

/// `bus_project` with one looped slot on "Keys", launched on the beat.
fn slots_project(root: &Path, transport: Value) -> ProjectDocument {
    let project = bus_project(root, transport);
    let mut manifest = project.manifest().clone();
    manifest["session"] = json!({"launchQuant":0.5});
    manifest["tracks"][2]["midiClips"] = json!([]);
    manifest["tracks"][2]["sessionSlots"] = json!([{"scene":0,"lengthBeats":1,
        "notes":[{"pitch":60,"start":0.25,"length":0.5}]}]);
    project.with_manifest(manifest).unwrap()
}

fn launch(app: &mut Desktop, ctx: &Context, track: &str) {
    let track = name(app, track);
    // These ticks outpace the callback, so slot readbacks can fill the request queue.
    until(app, ctx, "room for a launch", |app| {
        app.notice = None;
        app.dispatch(
            Action::Studio(crate::studio::StudioPlayback::LaunchSlot { track, scene: 0 }),
            ctx,
        );
        app.notice.is_none()
    });
    until(app, ctx, "the slot", |app| {
        !app.recording.session_clips(session(app)).is_empty()
    });
}

fn slot_clips(app: &Desktop, name: &str) -> Vec<Value> {
    let tracks = manifest(app)["tracks"].as_array().unwrap();
    let track = tracks.iter().find(|track| track["name"] == name).unwrap();
    track["midiClips"].as_array().unwrap().clone()
}

/// The only landed clip of a launched slot.
fn slot_clip(app: &Desktop, name: &str) -> (f64, f64) {
    let clips = slot_clips(app, name);
    assert_eq!(clips.len(), 1, "{clips:?}");
    let start = clips[0]["startBeat"].as_f64().unwrap();
    (start, start + clips[0]["lengthBeats"].as_f64().unwrap())
}

#[test]
fn a_launched_slot_is_recorded_as_one_clip_while_tracks_move() {
    let ctx = Context::default();
    for deleted in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let project = slots_project(tmp.path(), json!({"bpm":120}));
        let mut app = open(project, &ctx, tmp.path());
        start_rolling(&mut app, &ctx, 1.0);
        launch(&mut app, &ctx, "Keys");
        play_to(&mut app, &ctx, 2.0);
        let keys = name(&app, "Keys");
        edit(
            &mut app,
            &ctx,
            vec![Command::MoveTrack {
                track: keys,
                index: 0,
            }],
        );
        play_to(&mut app, &ctx, 2.5);
        let new = Command::CreateTrack {
            kind: ndms_session::TrackKind::Instrument,
            name: "New".into(),
        };
        edit(
            &mut app,
            &ctx,
            vec![
                new,
                Command::MoveTrack {
                    track: keys,
                    index: 2,
                },
            ],
        );
        play_to(&mut app, &ctx, 3.0);
        if deleted {
            edit(
                &mut app,
                &ctx,
                vec![Command::ClearSessionSlot {
                    track: keys,
                    scene: 0,
                }],
            );
        }
        play_to(&mut app, &ctx, 4.0);
        let stop = app.playback.recording_test_snapshot().session_beat;
        land(&mut app, &ctx);
        if deleted {
            // Nota ea4778c2 writes the slot as it is at the end (EngineSessionPass.cpp, hasClip).
            assert_eq!(slot_clips(&app, "Keys"), Vec::<Value>::new());
            continue;
        }
        let (start, end) = slot_clip(&app, "Keys");
        assert_eq!(start.rem_euclid(0.5), 0.0);
        assert!(end >= stop, "{end} {stop}");
    }
}

/// Three armed MIDI tracks, each with an audio effect, and a take that starts at frame 0.
fn midi_take(root: &Path, ctx: &Context) -> (Desktop, ndms_recording::MidiInput) {
    let lane = |name: &str| {
        json!({"type":1, "name":name, "armed":true, "instrument":{"kind":0},
            "devices":[{"builtinKind":4}]})
    };
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "uid":"0f8fad5b-d9cb-469f-a165-70867728950e",
            "transport":{"bpm":120}, "tracks":[lane("A"), lane("B"), lane("C")]
        }))
        .unwrap();
    let mut app = open(project, ctx, root);
    let span = ndms_recording::RecordingSpan {
        start: 0,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
    };
    let (take, input) =
        Capture::synthetic_midi_preview(root, session(&app), span, &[0, 1, 2], true);
    app.recording.phase = Phase::Capturing(Box::new(take));
    (app, input)
}

fn clock(app: &mut Desktop, ctx: &Context, frame: u64) {
    let Phase::Capturing(take) = &mut app.recording.phase else {
        panic!("the take ended: {:?}", app.recording.message);
    };
    take.preview_test_clock(frame);
    tick(app, ctx);
}

#[test]
fn midi_lanes_land_on_their_own_tracks_after_one_is_deleted_and_the_rest_moved() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut input) = midi_take(tmp.path(), &ctx);
    let generation = session(&app).stamp().generation;
    let keys = |released| [0, 1, 2].map(|track| event(track, released));
    assert_eq!(input.push(generation, 6_001, &keys(false)), 3);
    clock(&mut app, &ctx, 12_000);
    let (first, third) = (name(&app, "A"), name(&app, "C"));
    let delete = Command::DeleteTrack { track: first };
    let front = Command::MoveTrack {
        track: third,
        index: 0,
    };
    edit(&mut app, &ctx, vec![delete, front]);
    assert_eq!(input.push(generation, 36_007, &keys(true)), 3);
    clock(&mut app, &ctx, 60_000);
    until(&mut app, &ctx, "both live notes", |app| {
        let tempo = session(app).playback_tempo().unwrap();
        capture(app)
            .arrangement_midi_previews(session(app), &tempo)
            .len()
            == 2
    });
    land(&mut app, &ctx);
    assert_eq!(names(&app), ["C", "B"]);
    // "B" played one semitone above "A", and "C" two.
    let tracks = manifest(&app)["tracks"].as_array().unwrap();
    for (track, pitch) in tracks.iter().zip([63, 62]) {
        let clips = track["midiClips"].as_array().unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0]["startBeat"], 0.0);
        let note = &clips[0]["notes"][0];
        assert_eq!(note["pitch"], pitch);
        assert_eq!(note["start"].as_f64().unwrap(), 6_001.0 / 24_000.0);
        assert_eq!(
            note["length"].as_f64().unwrap(),
            36_007.0 / 24_000.0 - 6_001.0 / 24_000.0
        );
    }
}

#[test]
fn recorded_automation_lands_without_the_controls_that_were_deleted() {
    // Nota ea4778c2 writes automation into the track or device, so it leaves with them.
    let ctx = Context::default();
    let run = |deleted: bool, restored: bool| {
        let tmp = tempfile::tempdir().unwrap();
        let (mut app, mut input) = midi_take(tmp.path(), &ctx);
        let stamp = session(&app).stamp();
        let keys = |released| [0, 1, 2].map(|track| event(track, released));
        assert_eq!(input.push(stamp.generation, 6_000, &keys(false)), 3);
        let track = name(&app, "A");
        let device = session(&app)
            .device_id(name(&app, "C"), ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        // One finished pointer gesture per control.
        let gestures = [
            Command::SetVolume { track, value: 0.25 },
            Command::SetVolume {
                track: name(&app, "B"),
                value: 0.5,
            },
            Command::SetDeviceParameter {
                device,
                index: 0,
                value: -3.0,
            },
        ];
        for (command, frame) in gestures.into_iter().zip([12_000, 24_000, 36_000]) {
            clock(&mut app, &ctx, frame);
            for released in [false, true] {
                let _ = ctx.run(Default::default(), |ctx| {
                    super::parameters::touch(ctx, stamp, command.clone(), released);
                    app.record_parameter_drags(ctx);
                    if released {
                        app.finish_parameter_pointer(ctx);
                    }
                });
                clock(&mut app, &ctx, frame + 6_000);
            }
        }
        if deleted {
            let edits = vec![
                Command::DeleteTrack { track },
                Command::RemoveDevice { device },
            ];
            edit(&mut app, &ctx, edits);
        }
        assert_eq!(input.push(stamp.generation, 48_000, &keys(true)), 3);
        clock(&mut app, &ctx, 60_000);
        if restored {
            accepted(&mut app, &ctx, Action::Undo);
        }
        land(&mut app, &ctx);
        let journal = {
            let Phase::Review(review) = &app.recording.phase else {
                unreachable!()
            };
            ndms_recording::recover(review.recording.directory()).unwrap()
        };
        assert!(journal.parameter_recovery_issue().is_none());
        let tracks = manifest(&app)["tracks"].as_array().unwrap();
        (tracks.iter())
            .map(|track| {
                (
                    track["automation"].clone(),
                    track["midiClips"][0]["notes"][0].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let plain = run(false, false);
    assert!(
        plain
            .iter()
            .all(|(lanes, note)| lanes[0].is_object() && note.is_object()),
        "{plain:?}"
    );
    assert_eq!(run(true, true), plain);
    let left = run(true, false);
    assert_eq!(left[0], plain[1]);
    assert_eq!(left[1].1, plain[2].1);
    assert!(
        left[1].0.as_array().is_none_or(Vec::is_empty),
        "{:?}",
        left[1]
    );
}

/// Press Record while playback is stopped, with one bar of count-in.
fn start_counted_in(app: &mut Desktop, ctx: &Context, beat: f64) {
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.seek(beat);
    app.recording.settings.count_in_bars = 1;
    app.recording_action(RecordingAction::Start, ctx);
    assert!(
        capture(app).count_in_waiting(),
        "{:?}",
        app.recording.message
    );
}

#[test]
fn edits_and_history_during_the_count_in_leave_the_take_unchanged() {
    // Nota ea4778c2 edits during the count-in as at any other time (MainWindow.Commands.cs:54).
    let ctx = Context::default();
    let run = |edited: bool| {
        let tmp = tempfile::tempdir().unwrap();
        let project = slots_project(tmp.path(), json!({"bpm":240}));
        let mut app = open(project, &ctx, tmp.path());
        start_counted_in(&mut app, &ctx, 2.0);
        if edited {
            let (source, keys) = (name(&app, "Source"), name(&app, "Keys"));
            let gain = Command::SetVolume {
                track: name(&app, "Other"),
                value: 0.5,
            };
            edit(&mut app, &ctx, vec![gain]);
            let order = |track| Command::MoveTrack { track, index: 3 };
            edit(&mut app, &ctx, vec![order(source)]);
            edit(&mut app, &ctx, vec![order(keys)]);
            accepted(&mut app, &ctx, Action::Undo);
            assert_eq!(names(&app), ["Take", "Keys", "Other", "Source"]);
            until(&mut app, &ctx, "the edited graph", |app| {
                app.playback.recording_test_snapshot().stamp.revision
                    == session(app).stamp().revision
            });
            assert!(capture(&app).count_in_waiting(), "the count-in was over");
        }
        play_to(&mut app, &ctx, 3.0);
        launch(&mut app, &ctx, "Keys");
        play_to(&mut app, &ctx, 6.0);
        land(&mut app, &ctx);
        let (start, end) = slot_clip(&app, "Keys");
        assert!(start >= 3.0 && end >= 6.0, "{start}..{end}");
        assert_eq!(clip(&app, "Take")["startBeat"], 2.0);
        recorded(&app)
    };
    let expected = run(false);
    let actual = run(true);
    // Both begin on the downbeat.
    assert_eq!(actual.0, expected.0);
    assert_same_samples(&actual, &expected);
}

#[test]
fn edits_around_tempo_changes_in_one_count_in_leave_the_take_unchanged() {
    // Nota ea4778c2 publishes an edit without the take (EngineLifecycle.cpp:462), and a tempo
    // keeps the beats that are left (RenderSessionAndMonitor.cpp:636-664).
    let ctx = Context::default();
    let run = |edited: bool| {
        let tmp = tempfile::tempdir().unwrap();
        let project = bus_project(tmp.path(), json!({"bpm":120}));
        let mut app = open(project, &ctx, tmp.path());
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.seek(4.0);
        clock.step();
        app.recording.settings.count_in_bars = 1;
        app.recording_action(RecordingAction::Start, &ctx);
        assert!(capture(&app).count_in_waiting());

        let remaining = |app: &mut Desktop| {
            app.playback
                .recording_preview_control()
                .unwrap()
                .count_in_remaining()
        };
        let mut left = Vec::new();
        for (step, beats) in [3.5, 3.0, 2.5, 2.0, 1.5].into_iter().enumerate() {
            clock.run_until(&mut app, "the count-in", |app| {
                tick(app, &ctx);
                remaining(app) as f64 * bpm(app) / 60.0 / f64::from(RATE) <= beats
            });
            match step {
                1 => tap(&mut app, &ctx, 240.0),
                3 => tap(&mut app, &ctx, 90.0),
                _ if !edited => {}
                0 => {
                    let track = name(&app, "Source");
                    edit(&mut app, &ctx, vec![Command::MoveTrack { track, index: 3 }]);
                }
                2 => {
                    let track = name(&app, "Other");
                    edit(
                        &mut app,
                        &ctx,
                        vec![Command::SetVolume { track, value: 0.5 }],
                    );
                    accepted(&mut app, &ctx, Action::Undo);
                }
                _ => {
                    let track = name(&app, "Take");
                    edit(&mut app, &ctx, vec![Command::MoveTrack { track, index: 3 }]);
                }
            }
            app.playback.wait_for_prepared_graph();
            tick(&mut app, &ctx);
            clock.step();
            assert!(capture(&app).count_in_waiting());
            left.push(remaining(&mut app));
        }
        if edited {
            assert_eq!(names(&app), ["Keys", "Other", "Source", "Take"]);
        }
        clock.run_until(&mut app, "the take", |app| {
            tick(app, &ctx);
            !capture(app).count_in_waiting()
        });
        for _ in 0..120 {
            clock.step();
            tick(&mut app, &ctx);
        }
        assert!(!capture(&app).stopping(), "{:?}", app.recording.message);
        land(&mut app, &ctx);
        let start = clip(&app, "Take")["startBeat"].as_f64().unwrap();
        (left, start, recorded(&app))
    };
    let expected = run(false);
    let actual = run(true);
    assert_eq!(actual.0, expected.0, "the clicks that were left");
    // The playhead kept frame 96,000, which is beat 3 at 90 BPM.
    assert_eq!((actual.1, expected.1), (3.0, 3.0));
    assert_eq!(actual.2.0, expected.2.0);
    assert_same_samples(&actual.2, &expected.2);
}

/// The kinds of edits that the running take lets through, with PCM equal to an unedited take.
#[test]
fn a_take_records_the_same_samples_through_every_accepted_edit() {
    use crate::arrangement::{
        ClipEdit, TrackEdit,
        add_track::{AddTrack, NewTrack},
    };
    let ctx = Context::default();
    let transport = json!({"bpm":240});
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(bus_project(tmp.path(), transport.clone()), &ctx, tmp.path());
    app.view = crate::View::Arrangement;
    let mut clock = start_stepped(&mut app, &ctx);
    step_to(&mut clock, &mut app, &ctx, 1.5);

    let (keys, other) = (name(&app, "Keys"), name(&app, "Other"));
    let audio = clip_id(&app, other, ClipKind::Audio);
    let midi = clip_id(&app, keys, ClipKind::Midi);
    type Edit<'a> = Box<dyn Fn(&Desktop) -> Action + 'a>;
    let panel = |commands: Vec<Command>| -> Edit {
        Box::new(move |app| Action::PanelCommands(session(app).stamp(), commands.clone()))
    };
    let edits: Vec<(&str, Edit)> = vec![
        (
            "mute",
            panel(vec![Command::SetMute {
                track: other,
                value: true,
            }]),
        ),
        (
            "return track",
            Box::new(|app| {
                let add = AddTrack {
                    kind: NewTrack::Return,
                    after: None,
                };
                Action::AddTrack(session(app).stamp(), add)
            }),
        ),
        (
            "send",
            panel(vec![Command::SetSend {
                track: other,
                bus: 0,
                value: 0.5,
            }]),
        ),
        (
            "name",
            panel(vec![Command::RenameTrack {
                track: other,
                name: "Noise".into(),
            }]),
        ),
        (
            "clip gain",
            panel(vec![Command::SetClipGain {
                clip: audio,
                gain: 0.25,
            }]),
        ),
        (
            "clip copy",
            panel(vec![Command::DuplicateClip {
                clip: audio,
                track: other,
                start_beat: 6.0,
                linked: false,
            }]),
        ),
        (
            "clip split",
            panel(vec![Command::SplitAudioClip {
                clip: audio,
                split_frame: 9_600,
            }]),
        ),
        (
            "clip length",
            panel(vec![Command::ResizeMidiClip {
                clip: midi,
                length_beats: 8.0,
            }]),
        ),
        (
            "device",
            panel(vec![Command::InsertDevice {
                track: other,
                kind: ndms_session::DeviceKind::Audio,
                builtin_kind: 4,
                index: 0,
            }]),
        ),
        (
            "Session clip",
            panel(vec![Command::CreateSessionMidiClip {
                track: keys,
                scene: 0,
                length_beats: 4.0,
            }]),
        ),
        (
            "time signature",
            panel(vec![Command::SetTimeSignature {
                numerator: 3,
                denominator: 4,
            }]),
        ),
        (
            "group",
            panel(vec![Command::GroupTracks {
                tracks: vec![keys, other],
            }]),
        ),
        (
            "added track",
            Box::new(|app| {
                let add = AddTrack {
                    kind: NewTrack::Audio,
                    after: None,
                };
                Action::AddTrack(session(app).stamp(), add)
            }),
        ),
        (
            "copied track",
            Box::new(move |app| {
                Action::TrackEdit(session(app).stamp(), TrackEdit::Duplicate, vec![other])
            }),
        ),
        (
            "deleted track",
            Box::new(move |app| {
                Action::TrackEdit(session(app).stamp(), TrackEdit::Delete, vec![other])
            }),
        ),
        ("undo", Box::new(|_| Action::Undo)),
        ("redo", Box::new(|_| Action::Redo)),
        (
            "selected clip",
            Box::new(|app| Action::ClipEdit(session(app).stamp(), ClipEdit::Delete)),
        ),
    ];
    for (name, action) in &edits {
        if *name == "selected clip" {
            app.workspace
                .as_mut()
                .unwrap()
                .arrangement
                .select_placed(std::iter::once((keys, 0, midi)), true);
        }
        let action = action(&app);
        accepted(&mut app, &ctx, action);
        let beat = app.playback.recording_test_snapshot().session_beat;
        step_to(&mut clock, &mut app, &ctx, beat + 0.05);
    }
    assert_pcm_through_edits(&mut app, &ctx, &mut clock, &transport);
}

/// The same for the actions behind menus, keys and panel buttons.
#[test]
fn a_take_records_the_same_samples_through_panel_actions() {
    use crate::{arrangement::ClipClipboardAction, settings::Shortcut};
    let ctx = Context::default();
    let transport = json!({"bpm":240});
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(bus_project(tmp.path(), transport.clone()), &ctx, tmp.path());
    app.view = crate::View::Arrangement;
    let (keys, other) = (name(&app, "Keys"), name(&app, "Other"));
    let midi = clip_id(&app, keys, ClipKind::Midi);
    // A fader that was moved against its curve waits for "Re-enable automation".
    let target = ndms_session::AutomationTarget::Volume { track: other };
    let setup = vec![
        Command::AddAutomationLane { target },
        Command::SetAutomationPoint {
            target,
            beat: 0.0,
            point: Some(ndms_session::AutomationPoint {
                value: 0.25,
                curve: 0.0,
            }),
        },
        Command::CreateSessionMidiClip {
            track: keys,
            scene: 0,
            length_beats: 4.0,
        },
    ];
    edit(&mut app, &ctx, setup);
    let value = 0.5;
    edit(
        &mut app,
        &ctx,
        vec![Command::SetVolume {
            track: other,
            value,
        }],
    );
    assert_eq!(session(&app).automation_override_count(), 1);
    let mut clock = start_stepped(&mut app, &ctx);
    step_to(&mut clock, &mut app, &ctx, 1.5);

    let command = |id| {
        let ctx = &ctx;
        move |app: &mut Desktop| {
            let host = eframe::egui::ViewportId::ROOT;
            app.command_action(id, ctx, host).unwrap()
        }
    };
    let select = |app: &mut Desktop| {
        let clip = clip_id(app, keys, ClipKind::Midi);
        let arrangement = &mut app.workspace.as_mut().unwrap().arrangement;
        arrangement.select_placed(std::iter::once((keys, 0, clip)), true);
    };
    type Step<'a> = Box<dyn Fn(&mut Desktop) -> Action + 'a>;
    let steps: Vec<Step> = vec![
        Box::new(|_| Action::ReenableAutomation),
        Box::new(command(Shortcut::Metronome)),
        Box::new(|app| {
            select(app);
            command(Shortcut::RollOctaveUp)(app)
        }),
        Box::new(command(Shortcut::RollFold)),
        Box::new(command(Shortcut::EditToggleActive)),
        Box::new(command(Shortcut::NudgeRight)),
        Box::new(command(Shortcut::EditDuplicate)),
        Box::new(|app| {
            select(app);
            let copy = Action::ClipClipboard(ClipClipboardAction::Copy);
            app.dispatch(copy, &ctx);
            command(Shortcut::EditPaste)(app)
        }),
        Box::new(|app| {
            select(app);
            command(Shortcut::EditCut)(app)
        }),
        Box::new(command(Shortcut::Undo)),
        Box::new(command(Shortcut::Redo)),
        Box::new(|app| {
            app.view = crate::View::Session;
            let stamp = session(app).stamp();
            app.studio.select_slot_for_test(stamp, keys, 0);
            command(Shortcut::EditDelete)(app)
        }),
    ];
    assert_eq!(clip_id(&app, keys, ClipKind::Midi), midi);
    for step in &steps {
        let action = step(&mut app);
        accepted(&mut app, &ctx, action);
        let beat = app.playback.recording_test_snapshot().session_beat;
        step_to(&mut clock, &mut app, &ctx, beat + 0.05);
    }
    assert_pcm_through_edits(&mut app, &ctx, &mut clock, &transport);
}

/// Compare each frame of a PCM take, including the first and last sample.
fn assert_pcm_through_edits(
    app: &mut Desktop,
    ctx: &Context,
    clock: &mut SteppedClock,
    transport: &Value,
) {
    // The 240 BPM fixtures need at least four beats of captured audio.
    let end = (app.playback.recording_test_snapshot().session_beat + 0.5).max(6.0);
    step_to(clock, app, ctx, end);
    stop_take(app, ctx);
    assert_landed(app);
    let (start, actual) = recorded(app);
    assert!(actual.len() > RATE as usize);
    let landed = clip(app, "Take");
    let tempo = session(app).playback_tempo().unwrap();
    let landed_start = landed["startBeat"].as_f64().unwrap();
    assert_eq!(tempo.beat_to_frame(landed_start, RATE), start as u64);
    assert_eq!(landed["lengthFrames"], actual.len());

    let tmp = tempfile::tempdir().unwrap();
    let mut reference = open(bus_project(tmp.path(), transport.clone()), ctx, tmp.path());
    let mut reference_clock = start_stepped_at(&mut reference, ctx, 0.0);
    step_to(&mut reference_clock, &mut reference, ctx, end + 0.5);
    stop_take(&mut reference, ctx);
    assert_landed(&reference);
    let (reference_start, expected) = recorded(&reference);
    assert!(reference_start < start);
    let offset = start - reference_start;
    let expected = expected
        .get(offset..offset + actual.len())
        .expect("the reference covers the whole edited take");
    assert!(expected.iter().any(|frame| *frame != [0.0, 0.0]));
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.map(f32::to_bits),
            expected.map(f32::to_bits),
            "frame {}",
            start + index
        );
    }
}

/// What the running take still refuses. The project and the take stay as they are.
#[test]
fn a_take_refuses_edits_of_its_clock_rows_and_inputs() {
    let ctx = Context::default();
    let transport = json!({"bpm":240, "loopOn":false, "loopStart":0, "loopEnd":4});
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(bus_project(tmp.path(), transport.clone()), &ctx, tmp.path());
    // Stepped: at 240 BPM a late start would leave less than the second of audio to compare.
    let mut clock = start_stepped(&mut app, &ctx);
    step_to(&mut clock, &mut app, &ctx, 1.5);
    let take = name(&app, "Take");
    let stamp = session(&app).stamp();
    let commands = |command| Action::Commands(vec![command]);
    for action in [
        commands(Command::SetLoop {
            enabled: true,
            start_beat: 0.0,
            end_beat: 4.0,
        }),
        commands(Command::MoveSessionScene { from: 0, to: 1 }),
        commands(Command::InsertSessionScene { scene: 0 }),
        commands(Command::SetArmed {
            track: take,
            value: false,
        }),
        commands(Command::SetTrackRecordInput {
            track: take,
            input: ndms_session::RecordInput::Master,
        }),
        Action::Undo,
        Action::Save,
        Action::Export,
        Action::ImportAudio,
        Action::Seek(0.0),
        Action::ConsolidateClips,
    ] {
        app.notice = None;
        app.dispatch(action, &ctx);
        assert_eq!(
            app.notice.as_ref().map(|notice| notice.message.as_str()),
            Some("Finish recording before changing the project or transport.")
        );
        assert_eq!(session(&app).stamp(), stamp);
        assert!(!capture(&app).stopping());
    }
    step_to(&mut clock, &mut app, &ctx, 6.0);
    assert!(!capture(&app).stopping(), "{:?}", app.recording.message);
    stop_take(&mut app, &ctx);
    assert_landed(&app);
    assert_same_samples(&recorded(&app), &unedited_stepped(&ctx, &transport, 6.0));
}

/// A new graph starts hosted plug-ins again. A take of what they play would get a hole.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires the self-built VST2 gain fixture and sibling ndms-plugin-host"]
fn a_take_of_hosted_plugins_refuses_every_new_graph() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(
        bus_project(tmp.path(), json!({"bpm":240})),
        &ctx,
        tmp.path(),
    );
    let (source, other) = (name(&app, "Source"), name(&app, "Other"));
    start_playing(&mut app, &ctx, 0.0);
    let path = std::env::var_os("NDMS_TEST_VST2_FIXTURE").expect("self-built fixture path");
    let binary = ndms_plugins::StagedBinary::stage(ndms_plugins::BinaryFormat::Vst2, path.as_ref())
        .unwrap()
        .approve();
    let plugin_id = "vst2:4e444732".parse().unwrap();
    edit(
        &mut app,
        &ctx,
        vec![Command::InsertHostedPlugin {
            track: source,
            index: 0,
            plugin_id,
        }],
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let device = session
        .device_id(source, ndms_session::DeviceKind::Audio, 0)
        .unwrap();
    let approval = crate::devices_editor::HostedApproval {
        stamp: session.stamp(),
        track: source,
        device,
        plugin_id,
        binary: Some(binary),
    };
    app.playback.approve_hosted(session, approval).unwrap();
    let bypassed = false;
    edit(
        &mut app,
        &ctx,
        vec![Command::SetDeviceBypass { device, bypassed }],
    );
    until(&mut app, &ctx, "the plug-in", |app| {
        app.playback.plays_hosted_plugins()
    });
    record_rolling(&mut app, &ctx);
    let stamp = self::session(&app).stamp();
    let mute = Command::SetMute {
        track: other,
        value: true,
    };
    for action in [
        Action::Commands(vec![mute]),
        Action::Commands(vec![Command::SetTempo { bpm: 120.0 }]),
        Action::Undo,
    ] {
        app.notice = None;
        app.dispatch(action, &ctx);
        assert_eq!(
            app.notice.as_ref().map(|notice| notice.message.as_str()),
            Some("Finish recording before changing the project or transport.")
        );
    }
    assert_eq!(self::session(&app).stamp(), stamp);
    let beat = app.playback.recording_test_snapshot().session_beat;
    play_to(&mut app, &ctx, beat + 1.0);
    land(&mut app, &ctx);
}

/// Nota ea4778c2 queues 2^17 frames of an internal bus, which is 2.7 s at 48 kHz, so that a
/// window may hang for that long (model/EngineTypes.h 102, render/RenderMainAudio.cpp 597).
#[test]
fn a_take_of_a_bus_keeps_every_frame_while_the_window_hangs() {
    let ctx = Context::default();
    let blocks = 5 * RATE as usize / 2 / 512;
    let record = |blocks_per_tick: usize| {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = open(
            bus_project(tmp.path(), json!({"bpm":120})),
            &ctx,
            tmp.path(),
        );
        let mut clock = SteppedClock::connect(&mut app);
        app.playback.play_recording_test_clock();
        clock.run_until(&mut app, "playback", |app| {
            tick(app, &ctx);
            app.playback.recording_test_snapshot().position > 0
        });
        app.recording_action(RecordingAction::Start, &ctx);
        clock.run_until(&mut app, "the take", |app| {
            tick(app, &ctx);
            !capture(app).rolling_waiting()
        });
        for _ in 0..blocks / blocks_per_tick {
            clock.render(blocks_per_tick);
            tick(&mut app, &ctx);
        }
        app.recording_action(RecordingAction::Stop, &ctx);
        clock.run_until(&mut app, "the landed take", |app| {
            tick(app, &ctx);
            !app.recording.capturing()
        });
        recorded(&app)
    };
    let hung = record(blocks);
    assert!(hung.1.len() >= blocks * 512);
    assert_same_samples(&hung, &record(1));
}

#[path = "arrangement_numeric_landing_tests.rs"]
mod arrangement_numeric_landing_tests;

fn assert_tempo_step(session: &ProjectSession, at: f64) -> TempoMap {
    let map = session.playback_tempo().unwrap();
    assert!(map.has_tempo_lane());
    let mut changes = map.change_beats().filter(|&beat| beat > 0.0);
    let step = changes.next().expect("a tempo step after the take starts");
    assert!((step - at).abs() < 1e-12, "{step} != {at}");
    assert_eq!(map.bpm_before(step), 120.0);
    assert_eq!(map.clock_bpm(step), 100.0);
    assert_eq!(changes.count(), 0);
    map
}

fn tap_at_arrangement_start(bars: u8, blocks: usize) {
    let ctx = Context::default();
    let run = |import_first: bool| {
        let tmp = tempfile::tempdir().unwrap();
        let project = bus_project(tmp.path(), json!({"bpm":120}));
        let notes = project.manifest()["tracks"][2]["midiClips"].clone();
        let mut app = open(project, &ctx, tmp.path());
        let mut clock = SteppedClock::connect(&mut app);
        app.recording.settings.count_in_bars = bars;
        app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
        if bars > 0 {
            for _ in 0..200 {
                if !app.playback.slot_count_pending() {
                    break;
                }
                clock.step();
            }
        }
        clock.render(blocks);
        let callback = app.playback.recording_test_snapshot();
        assert!(callback.playing && callback.position > 0);
        assert!(!app.playback.slot_count_pending());
        assert!(capture(&app).count_in_waiting());
        if import_first {
            tick(&mut app, &ctx);
            assert!(!capture(&app).count_in_waiting());
        }
        let at = callback.session_beat;
        let stamp = session(&app).stamp();
        tap(&mut app, &ctx, 100.0);
        let check_tempo = |app: &Desktop| {
            assert_eq!(
                bpm(app),
                120.0,
                "{bars} bars, {blocks} blocks, UI first={import_first}"
            );
            assert_tempo_step(session(app), at);
        };
        check_tempo(&app);
        let after = session(&app).stamp();
        assert_eq!(after.revision, stamp.revision + 1);
        for _ in 0..120 {
            app.playback.wait_for_prepared_graph();
            tick(&mut app, &ctx);
            capture(&app).wait_for_audio();
            clock.step();
        }
        assert_eq!(session(&app).stamp(), after);
        stop_take(&mut app, &ctx);
        assert_landed(&app);
        check_tempo(&app);
        assert_eq!(manifest(&app)["tracks"][2]["midiClips"], notes);
        let pcm = recorded(&app);
        assert_eq!(pcm.0, 0);
        assert!(pcm.1.iter().any(|frame| *frame != [0.0; 2]));
        eprintln!(
            "{bars} bars, {blocks} blocks, UI first={import_first}: beat {at}, {} PCM frames",
            pcm.1.len()
        );

        accepted(&mut app, &ctx, Action::Undo);
        check_tempo(&app);
        assert!(manifest(&app)["tracks"][1]["audioClips"].is_null());
        accepted(&mut app, &ctx, Action::Undo);
        assert!(!session(&app).playback_tempo().unwrap().has_tempo_lane());
        assert_eq!(bpm(&app), 120.0);
        pcm
    };
    let before_import = run(false);
    let after_import = run(true);
    assert_eq!(before_import.1.len(), after_import.1.len());
    assert_same_samples(&before_import, &after_import);
}

#[test]
fn tap_after_the_callback_starts_a_zero_bar_arrangement_take() {
    for blocks in [1, 2, 8] {
        tap_at_arrangement_start(0, blocks);
    }
}

#[test]
fn tap_after_the_callback_finishes_the_arrangement_count_in() {
    tap_at_arrangement_start(1, 1);
}

#[test]
fn tap_after_the_callback_starts_an_arrangement_midi_take() {
    const BLOCK: u64 = super::stepped::BLOCK;
    for blocks in [1, 8] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "uid":"738cd52a-84bd-460f-843e-da8b16a66e41",
                "transport":{"bpm":120}, "tracks":[{"type":1,"armed":true,"instrument":{"kind":0}}]
            }))
            .unwrap();
        let mut app = open(document, &ctx, tmp.path());
        let mut clock = SteppedClock::connect(&mut app);
        app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
        clock.render(blocks);
        let callback = app.playback.recording_test_snapshot();
        assert!(callback.playing && !app.playback.slot_count_pending());
        assert_eq!(callback.position, blocks as u64 * BLOCK);
        assert!(capture(&app).count_in_waiting());
        tap(&mut app, &ctx, 100.0);
        let at = callback.session_beat;
        let assert_tempo = |session: &ProjectSession| {
            assert_eq!(
                session.document().manifest()["transport"]["bpm"].as_f64(),
                Some(120.0),
                "{blocks} blocks"
            );
            assert_tempo_step(session, at)
        };
        assert_tempo(session(&app));

        let advance = |app: &mut Desktop, clock: &mut SteppedClock, count: usize| {
            for _ in 0..count {
                app.recording.wait_for_writers();
                app.playback.wait_for_prepared_graph();
                tick(app, &ctx);
                clock.step();
            }
        };
        advance(&mut app, &mut clock, 20);
        for released in [false, true] {
            app.recording.record_virtual_midi(
                super::stepped::host_time(),
                crate::held_input::Input::KEYBOARD,
                event(0, released),
            );
            advance(&mut app, &mut clock, 40);
        }
        stop_take(&mut app, &ctx);
        assert_landed(&app);
        let check = |session: &ProjectSession| {
            let map = assert_tempo(session);
            let clips = session.document().manifest()["tracks"][0]["midiClips"]
                .as_array()
                .unwrap();
            let [clip] = clips.as_slice() else {
                panic!("{clips:?}")
            };
            assert_eq!(clip["startBeat"], 0.0);
            let [note] = clip["notes"].as_array().unwrap().as_slice() else {
                panic!("{clip:?}")
            };
            assert_eq!(note["pitch"], 61);
            let on = note["start"].as_f64().unwrap();
            let off = on + note["length"].as_f64().unwrap();
            let frames = (map.beat_to_frame(on, RATE), map.beat_to_frame(off, RATE));
            assert_eq!(
                frames,
                (
                    callback.position + 20 * BLOCK,
                    callback.position + 60 * BLOCK
                )
            );
            eprintln!("{blocks} blocks at tap: beat {at}, note frames {frames:?}");
        };
        check(session(&app));
        let path = tmp.path().join("take.nota");
        assert!(app.save_to(&ctx, &path, false));
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        check(&reopened);
    }
}

fn at_arrangement_edit_boundary(
    bars: u8,
    redo: Option<bool>,
    imported: bool,
    edit: impl FnOnce(&mut Desktop, &Context, f64),
) {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(
        bus_project(tmp.path(), json!({"bpm":120})),
        &ctx,
        tmp.path(),
    );
    let mut clock = SteppedClock::connect(&mut app);
    if let Some(redo) = redo {
        accepted(
            &mut app,
            &ctx,
            Action::Commands(vec![Command::SetTempo { bpm: 130.0 }]),
        );
        app.playback.wait_for_prepared_graph();
        tick(&mut app, &ctx);
        clock.step();
        tick(&mut app, &ctx);
        assert_eq!(bpm(&app), 130.0);
        if redo {
            accepted(&mut app, &ctx, Action::Undo);
            app.playback.wait_for_prepared_graph();
            tick(&mut app, &ctx);
            clock.step();
            tick(&mut app, &ctx);
        }
    }
    app.recording.settings.count_in_bars = bars;
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    if bars > 0 {
        for _ in 0..210 {
            if !app.playback.slot_count_pending() {
                break;
            }
            clock.step();
        }
    }
    clock.step();
    let snapshot = app.playback.recording_test_snapshot();
    assert!(snapshot.playing && snapshot.position > 0);
    assert!(!app.playback.slot_count_pending());
    assert!(capture(&app).count_in_waiting());
    if imported {
        tick(&mut app, &ctx);
        assert!(!capture(&app).count_in_waiting());
    }
    edit(&mut app, &ctx, snapshot.session_beat);
    for _ in 0..8 {
        app.playback.wait_for_prepared_graph();
        tick(&mut app, &ctx);
        capture(&app).wait_for_audio();
        clock.step();
    }
    stop_take(&mut app, &ctx);
    assert_landed(&app);
}

#[test]
fn arrangement_start_accepts_project_tempo_commands() {
    for bars in [0, 1] {
        for panel in [false, true] {
            for imported in [true, false] {
                at_arrangement_edit_boundary(bars, None, imported, |app, ctx, _| {
                    let edit = vec![Command::SetTempo { bpm: 100.0 }];
                    let action = if panel {
                        Action::PanelCommands(session(app).stamp(), edit)
                    } else {
                        Action::Commands(edit)
                    };
                    app.dispatch(action, ctx);
                    eprintln!(
                        "{bars} bars, panel={panel}, imported={imported}: {} BPM, {:?}",
                        bpm(app),
                        app.notice.as_ref().map(|n| &n.message)
                    );
                    assert_eq!(bpm(app), 100.0);
                    assert!(!session(app).playback_tempo().unwrap().has_tempo_lane());
                });
            }
        }
    }
}

#[test]
fn arrangement_start_accepts_tempo_undo() {
    for bars in [0, 1] {
        for imported in [true, false] {
            at_arrangement_edit_boundary(bars, Some(false), imported, |app, ctx, _| {
                app.dispatch(Action::Undo, ctx);
                eprintln!(
                    "{bars} bars, imported={imported}: {} BPM, {:?}",
                    bpm(app),
                    app.notice.as_ref().map(|n| &n.message)
                );
                assert_eq!(bpm(app), 120.0);
            });
        }
    }
}

#[test]
fn arrangement_start_writes_a_tempo_step_from_controller_and_gestures() {
    use super::tempo::Gesture;
    for bars in [0, 1] {
        at_arrangement_edit_boundary(bars, None, false, |app, ctx, beat| {
            app.dispatch(
                Action::ControllerCommands(vec![Command::SetTempo { bpm: 100.0 }]),
                ctx,
            );
            assert_eq!(bpm(app), 120.0);
            assert_tempo_step(session(app), beat);
        });
        for drag in [false, true] {
            at_arrangement_edit_boundary(bars, None, false, |app, ctx, beat| {
                let stamp = session(app).stamp();
                if drag {
                    app.dispatch(
                        Action::TempoGesture(
                            stamp,
                            Some(Gesture::Drag {
                                bpm: 100.0,
                                changed: true,
                            }),
                        ),
                        ctx,
                    );
                    assert!(!capture(app).count_in_waiting());
                }
                let gesture = if drag {
                    Gesture::Release {
                        bpm: 100.0,
                        changed: true,
                    }
                } else {
                    Gesture::Set(100.0)
                };
                app.dispatch(Action::TempoGesture(stamp, Some(gesture)), ctx);
                assert_eq!(bpm(app), 120.0);
                assert_tempo_step(session(app), beat);
            });
        }
    }
}

#[test]
fn pending_arrangement_tap_precedes_the_next_tempo_input() {
    use super::tempo::Gesture;
    enum Input {
        Tap,
        Step,
        Set,
        Drag,
        Commands,
        Panel,
        Undo,
        Redo,
    }
    for input in [
        Input::Tap,
        Input::Step,
        Input::Set,
        Input::Drag,
        Input::Commands,
        Input::Panel,
        Input::Undo,
        Input::Redo,
    ] {
        for imported in [true, false] {
            let ctx = Context::default();
            let tmp = tempfile::tempdir().unwrap();
            let mut app = open(
                bus_project(tmp.path(), json!({"bpm":120})),
                &ctx,
                tmp.path(),
            );
            let mut clock = SteppedClock::connect(&mut app);
            app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
            let before = session(&app).stamp();
            tap(&mut app, &ctx, 100.0);
            assert_eq!(session(&app).stamp(), before);
            assert!(app.playback.slot_count_pending());
            clock.step();
            let snapshot = app.playback.recording_test_snapshot();
            assert!(snapshot.playing && !app.playback.slot_count_pending());
            assert!(capture(&app).count_in_waiting());
            if imported {
                tick(&mut app, &ctx);
            }
            app.notice = None;
            let stamp = session(&app).stamp();
            let edit = vec![Command::SetTempo { bpm: 140.0 }];
            let action = match input {
                Input::Tap => {
                    tap(&mut app, &ctx, 140.0);
                    None
                }
                Input::Step => Some(Action::ControllerCommands(edit)),
                Input::Set => Some(Action::TempoGesture(stamp, Some(Gesture::Set(140.0)))),
                Input::Drag => {
                    app.dispatch(
                        Action::TempoGesture(
                            stamp,
                            Some(Gesture::Drag {
                                bpm: 140.0,
                                changed: true,
                            }),
                        ),
                        &ctx,
                    );
                    assert_eq!(session(&app).stamp().revision, before.revision + 1);
                    Some(Action::TempoGesture(
                        session(&app).stamp(),
                        Some(Gesture::Release {
                            bpm: 140.0,
                            changed: true,
                        }),
                    ))
                }
                Input::Commands => Some(Action::Commands(edit)),
                Input::Panel => Some(Action::PanelCommands(stamp, edit)),
                Input::Undo => Some(Action::Undo),
                Input::Redo => Some(Action::Redo),
            };
            if let Some(action) = action {
                app.dispatch(action, &ctx);
            }
            let later_writes = matches!(input, Input::Tap | Input::Step | Input::Set | Input::Drag);
            let notice = app.notice.as_ref().map(|n| n.message.as_str());
            match input {
                Input::Commands | Input::Panel | Input::Undo => {
                    assert_eq!(notice, Some(crate::FINISH_RECORDING))
                }
                Input::Redo => assert_eq!(
                    notice,
                    Some("Finish recording before changing the project or transport.")
                ),
                _ => {}
            }
            let check = |app: &Desktop| {
                assert_eq!(bpm(app), 120.0);
                let map = session(app).playback_tempo().unwrap();
                assert!(map.has_tempo_lane());
                assert_eq!(
                    map.clock_bpm(snapshot.session_beat),
                    if later_writes { 140.0 } else { 100.0 }
                );
            };
            check(&app);
            assert_eq!(
                session(&app).stamp().revision,
                before.revision + 1 + u64::from(later_writes)
            );
            for _ in 0..8 {
                app.playback.wait_for_prepared_graph();
                tick(&mut app, &ctx);
                capture(&app).wait_for_audio();
                clock.step();
            }
            check(&app);
            assert_eq!(
                session(&app).stamp().revision,
                before.revision + 1 + u64::from(later_writes)
            );
            stop_take(&mut app, &ctx);
            assert_landed(&app);
            check(&app);
            if later_writes {
                accepted(&mut app, &ctx, Action::Undo);
                accepted(&mut app, &ctx, Action::Undo);
                assert_tempo_step(session(&app), snapshot.session_beat);
            }
        }
    }
}

#[test]
fn arrangement_start_accepts_tempo_redo() {
    for imported in [true, false] {
        at_arrangement_edit_boundary(0, Some(true), imported, |app, ctx, _| {
            assert_eq!(bpm(app), 120.0);
            app.dispatch(Action::Redo, ctx);
            assert_eq!(bpm(app), 130.0);
            assert_eq!(app.notice.as_ref().unwrap().message, "Redo");
        });
    }
}

/// Exercise the UI with a playing snapshot while completion is still pending. The
/// diagnostic copy also runs these assertions with the callback's report paused.
fn while_arrangement_completion_pending(
    app: &mut Desktop,
    clock: &mut SteppedClock,
    check: impl FnOnce(&mut Desktop),
) {
    clock.render(188);
    let before = app.playback.recording_test_snapshot();
    assert_eq!(before.position, 256);
    assert!(before.playing && !app.playback.slot_count_pending());
    app.playback
        .recording_preview_control()
        .unwrap()
        .play_after_count_in(1, Box::new(|_, _| {}))
        .unwrap();
    check(app);
    // No callback consumes the synthetic request. Leave the original playing
    // snapshot in place when the UI imports the completion.
    app.playback.recording_preview_control().unwrap().play();
}

fn a_tap_waits_for_arrangement_completion(tick_while_pending: bool) {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = open(
        bus_project(tmp.path(), json!({"bpm":120})),
        &ctx,
        tmp.path(),
    );
    let mut clock = SteppedClock::connect(&mut app);
    app.recording.settings.count_in_bars = 1;
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    let before = session(&app).stamp();
    let mut beat = 0.0;
    while_arrangement_completion_pending(&mut app, &mut clock, |app| {
        let snapshot = app.playback.recording_test_snapshot();
        assert_eq!(snapshot.position, 256);
        assert!(snapshot.playing && app.playback.slot_count_pending());
        assert!(capture(app).count_in_waiting());
        beat = snapshot.session_beat;
        tap(app, &ctx, 100.0);
        if tick_while_pending {
            tick(app, &ctx);
        }
        assert_eq!(bpm(app), 120.0);
        assert_eq!(session(app).stamp(), before);
        assert!(app.recording.tapped_tempo.is_some());
    });
    tick(&mut app, &ctx);
    assert_eq!(bpm(&app), 120.0);
    assert_tempo_step(session(&app), beat);
    assert_eq!(session(&app).stamp().revision, before.revision + 1);
    assert!(app.recording.tapped_tempo.is_none());
    tick(&mut app, &ctx);
    assert_eq!(session(&app).stamp().revision, before.revision + 1);
    clock.step();
    stop_take(&mut app, &ctx);
    assert_landed(&app);
    assert_tempo_step(session(&app), beat);
}

#[test]
fn arrangement_end_of_count_in_queues_the_tap_until_report() {
    a_tap_waits_for_arrangement_completion(false);
}

#[test]
fn arrangement_end_of_count_in_keeps_the_tap_queued_across_ui_tick() {
    a_tap_waits_for_arrangement_completion(true);
}

#[test]
fn a_pending_arrangement_tap_does_not_refresh_stale_edit_stamps() {
    for panel in [false, true] {
        let ctx = Context::default();
        let tmp = tempfile::tempdir().unwrap();
        let mut app = open(
            bus_project(tmp.path(), json!({"bpm":120})),
            &ctx,
            tmp.path(),
        );
        let mut clock = SteppedClock::connect(&mut app);
        let stale = session(&app).stamp();
        let source = track(&app, 0);
        accepted(
            &mut app,
            &ctx,
            Action::Commands(vec![Command::SetVolume {
                track: source,
                value: 0.5,
            }]),
        );
        app.playback.wait_for_prepared_graph();
        tick(&mut app, &ctx);
        clock.step();
        tick(&mut app, &ctx);
        let before = session(&app).stamp();
        assert_ne!(before, stale);
        app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
        tap(&mut app, &ctx, 100.0);
        clock.step();
        let snapshot = app.playback.recording_test_snapshot();
        assert!(snapshot.playing && !app.playback.slot_count_pending());
        assert!(capture(&app).count_in_waiting());
        let action = if panel {
            Action::PanelCommands(stale, vec![Command::SetTempo { bpm: 140.0 }])
        } else {
            Action::TempoGesture(stale, Some(super::tempo::Gesture::Set(140.0)))
        };
        app.dispatch(action, &ctx);
        assert_eq!(session(&app).stamp().revision, before.revision + 1);
        assert_eq!(bpm(&app), 120.0);
        assert_tempo_step(session(&app), snapshot.session_beat);
        tick(&mut app, &ctx);
        assert_eq!(session(&app).stamp().revision, before.revision + 1);
        assert!(app.recording.tapped_tempo.is_none());
        stop_take(&mut app, &ctx);
        assert_landed(&app);
    }
}

#[path = "transport_tempo_field_tests.rs"]
mod transport_tempo_field_tests;
