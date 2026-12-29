// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 publishes an edit, Undo or Redo without touching the recorder
// (EngineLifecycle.cpp:462, EngineHistory.cpp:96-130). The take keeps every sample and lands on
// the edited project.

use super::live_midi::tests::event;
use super::tapped_tempo_tests::{RATE, manifest, open, session, synthetic_midi};
use super::*;
use ndms_media::Audio;
use ndms_session::{ClipId, ClipKind, SessionError};
use serde_json::{Value, json};
use std::time::Instant;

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

fn edit(app: &mut Desktop, ctx: &Context, commands: Vec<Command>) {
    let stamp = session(app).stamp();
    app.edit(ctx, |session| session.apply(stamp, &commands));
    assert_ne!(
        session(app).stamp(),
        stamp,
        "{:?}",
        app.notice.as_ref().map(|n| &n.message)
    );
}

fn history(
    app: &mut Desktop,
    ctx: &Context,
    step: fn(&mut ProjectSession, Stamp) -> Result<Stamp, SessionError>,
) {
    let stamp = session(app).stamp();
    app.edit(ctx, |session| step(session, stamp));
    assert_ne!(session(app).stamp(), stamp);
}

/// Stop and wait for the take to land.
fn land(app: &mut Desktop, ctx: &Context) {
    app.recording_action(RecordingAction::Stop, ctx);
    until(app, ctx, "the take", |app| !app.recording.capturing());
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
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.seek(beat);
    app.playback.play_recording_test_clock();
    until(app, ctx, "playback", |app| {
        app.playback.recording_test_snapshot().session_beat >= beat + 0.1
    });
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
    for (step, state) in [
        (ProjectSession::undo as fn(&mut _, _) -> _, 2),
        (ProjectSession::undo, 1),
        (ProjectSession::redo, 2),
    ] {
        history(&mut app, &ctx, step);
        assert_eq!(manifest(&app), &states[state]);
        beat += 0.5;
        play_to(&mut app, &ctx, beat);
    }
    // Two edits before the callback can play either of them.
    history(&mut app, &ctx, ProjectSession::redo);
    history(&mut app, &ctx, ProjectSession::undo);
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
        history(&mut app, &ctx, ProjectSession::undo);
        assert_eq!(manifest(&app), &states[state], "state {state}");
    }
    assert!(!session(&app).can_undo());
    for _ in 0..3 {
        history(&mut app, &ctx, ProjectSession::redo);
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
