// SPDX-License-Identifier: AGPL-3.0-only

//! Playback runs until it is stopped, as in Nota ea4778c2: `Transport::advanceBy`
//! (core/Transport.cpp 64-67) has no end, and `Play` starts wherever the playhead is
//! (Nota.Presentation/ViewModels/TransportViewModel.cs 299-303).

use serde_json::{Value, json};

use super::*;
use crate::{Action, Desktop, record::stepped::SteppedClock};

const RATE: u64 = 48_000;

/// One beat of MIDI at 120 BPM.
fn short_song(transport: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "transport": transport,
            "tracks": [{"type": 1, "instrument": {"kind": 0}, "midiClips": [
                {"lengthBeats": 1, "notes": [{"pitch": 60, "length": 0.5}]}
            ]}]
        }))
        .unwrap()
}

fn open(document: ProjectDocument) -> (Context, Desktop, SteppedClock) {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(document, &ctx);
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.workspace.as_ref().unwrap().assets.validation.is_none() {
        app.workspace.as_mut().unwrap().assets.poll();
        assert!(Instant::now() < deadline, "the project was not checked");
        std::thread::sleep(Duration::from_millis(1));
    }
    #[cfg(target_os = "linux")]
    {
        app.playback.test_silent_route = true;
    }
    let clock = SteppedClock::connect(&mut app);
    tick(&mut app, &ctx);
    (ctx, app, clock)
}

fn tick(app: &mut Desktop, ctx: &Context) {
    let workspace = app.workspace.as_mut().unwrap();
    let end = workspace.end_beat();
    app.playback.tick(
        ctx,
        &mut workspace.session,
        &workspace.song.tempo,
        end,
        Default::default(),
        |_| {},
    );
    assert_eq!(app.playback.error, None);
}

fn run(app: &mut Desktop, ctx: &Context, clock: &mut SteppedClock, seconds: u64) {
    for _ in 0..(seconds * RATE).div_ceil(512) {
        clock.step(app);
        tick(app, ctx);
    }
}

#[test]
fn f0120_an_empty_project_plays() {
    let (ctx, mut app, mut clock) = open(ProjectDocument::new());
    assert!(app.play_ready());
    app.dispatch(Action::PlayStop, &ctx);
    assert!(app.playback.playing);
    run(&mut app, &ctx, &mut clock, 4);
    assert!(app.playback.playing);
    assert!(
        (7.9..8.1).contains(&app.playback.beat),
        "{}",
        app.playback.beat
    );
}

#[test]
fn f0120_playback_runs_past_the_last_clip_until_it_is_stopped() {
    let (ctx, mut app, mut clock) = open(short_song(json!({"bpm": 120})));
    app.dispatch(Action::PlayStop, &ctx);
    run(&mut app, &ctx, &mut clock, 40);
    assert!(app.playback.playing);
    assert!(app.playback.beat > 79.9, "{}", app.playback.beat);

    // Pause keeps the place behind the last clip, and Play carries on from there.
    app.dispatch(Action::PlayPause, &ctx);
    let paused = app.playback.beat;
    run(&mut app, &ctx, &mut clock, 1);
    assert!(!app.playback.playing);
    app.dispatch(Action::PlayStop, &ctx);
    assert_eq!(app.playback.beat, paused);
    run(&mut app, &ctx, &mut clock, 1);
    assert!(app.playback.beat > paused + 1.9, "{}", app.playback.beat);

    // Stop goes back to where this playback began.
    app.dispatch(Action::PlayStop, &ctx);
    assert_eq!(app.playback.beat, paused);
}

#[test]
fn f0142_a_loop_that_ends_behind_the_last_clip_wraps() {
    let looped = json!({"bpm": 120, "loopOn": true, "loopStart": 0, "loopEnd": 64});
    let (ctx, mut app, mut clock) = open(short_song(looped));
    app.dispatch(Action::PlayStop, &ctx);
    // 64 beats last 32 seconds.
    run(&mut app, &ctx, &mut clock, 31);
    assert!(app.playback.playing);
    assert!(app.playback.beat > 61.9, "{}", app.playback.beat);
    run(&mut app, &ctx, &mut clock, 2);
    assert!(app.playback.playing);
    assert!(
        (1.9..2.1).contains(&app.playback.beat),
        "{}",
        app.playback.beat
    );
}

#[test]
fn f0142_play_from_behind_the_loop_and_the_song_goes_on_from_there() {
    let looped = json!({"bpm": 120, "loopOn": true, "loopStart": 0, "loopEnd": 64});
    let (ctx, mut app, mut clock) = open(short_song(looped));
    app.dispatch(Action::Seek(70.0), &ctx);
    app.dispatch(Action::PlayStop, &ctx);
    assert_eq!(app.playback.beat, 70.0);
    run(&mut app, &ctx, &mut clock, 2);
    assert!(app.playback.playing);
    assert!(
        (73.9..74.1).contains(&app.playback.beat),
        "{}",
        app.playback.beat
    );
}

/// Nota plays the graph that is there and takes the edit when it is ready.
#[test]
fn f0120_play_does_not_wait_for_an_edit_that_is_being_prepared() {
    let (ctx, mut app, mut clock) = open(short_song(json!({"bpm": 120})));
    app.dispatch(Action::Seek(6.0), &ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let edit = ndms_session::Command::SetPan { track, value: 0.5 };
    app.dispatch(Action::Commands(vec![edit]), &ctx);
    assert!(app.playback.preparing);
    app.notice = None;
    app.dispatch(Action::PlayStop, &ctx);
    assert!(app.notice.is_none());
    assert!(app.playback.playing);
    clock.render(4);
    tick(&mut app, &ctx);
    assert!(app.playback.beat > 6.0, "{}", app.playback.beat);

    app.playback.wait_for_prepared_graph();
    let start = app.playback.beat;
    run(&mut app, &ctx, &mut clock, 2);
    assert!(!app.playback.preparing);
    assert!(app.playback.playing);
    let played = app.playback.beat - start;
    assert!((3.9..4.1).contains(&played), "{played}");
}
