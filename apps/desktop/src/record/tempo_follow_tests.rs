// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_realtime::Snapshot;
use serde_json::{Value, json};
use std::time::Instant;

pub(crate) fn slot_project(transport: Value, master: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":transport, "master":master,
            "session":{"launchQuant":0},
            "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
                {"scene":0,"lengthBeats":4,"loop":true,"notes":[
                    {"pitch":60,"start":0,"length":4,"velocity":0.8}
                ]}
            ]}]
        }))
        .unwrap()
}

/// The first snapshot of the current revision that `ready` accepts.
fn clock(
    app: &mut Desktop,
    ctx: &Context,
    ready: impl Fn(&Snapshot) -> bool,
) -> (Snapshot, Instant) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let workspace = app.workspace.as_mut().unwrap();
        app.playback.tick(
            ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            1_000.0,
            Default::default(),
            |_| {},
        );
        let at = app.playback.slot_recording_clock(&workspace.session);
        if let Some(at) = at.filter(&ready) {
            return (at, Instant::now());
        }
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Launch the first slot at beat 32, far enough that a kept sample position shows as a jump.
pub(crate) fn play_slot(app: &mut Desktop, ctx: &Context) {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    app.playback.connect_recording_test_clock(session);
    app.playback.seek(32.0);
    app.playback.play_recording_test_clock();
    app.playback.hold_slot_recording_transport();
    clock(app, ctx, |_| true);
    app.playback
        .relaunch_recorded_slot(&app.workspace.as_ref().unwrap().session, track, 0)
        .unwrap();
    clock(app, ctx, |at| {
        at.session_slots_active && at.session_beat > 32.25
    });
}

pub(crate) fn assert_slot_follows(
    app: &mut Desktop,
    ctx: &Context,
    bpm: f64,
    change: impl FnOnce(&mut Desktop),
) {
    let revision = app.workspace.as_ref().unwrap().session.stamp();
    let (before, from) = clock(app, ctx, |_| true);
    assert!(before.session_slots_active);
    change(app);
    assert_ne!(app.workspace.as_ref().unwrap().session.stamp(), revision);
    let (after, to) = clock(app, ctx, |_| true);
    assert_eq!(after.session_bpm, bpm);
    // Whichever tempo played, the beat may advance no further than the time that passed.
    let elapsed = (to - from).as_secs_f64() + 0.1;
    let moved = after.session_beat - before.session_beat;
    assert!(
        (0.0..=elapsed * before.session_bpm.max(bpm) / 60.0).contains(&moved),
        "the playhead jumped {moved} beats in {elapsed} s"
    );
    assert!(
        after.session_slots_active,
        "the tempo change stopped the Session slot"
    );
}

fn open(document: ProjectDocument, ctx: &Context) -> Desktop {
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app
}

#[test]
fn f0140_taps_during_playback_keep_the_beat_and_the_playing_session_slot() {
    let ctx = Context::default();
    let mut app = open(slot_project(json!({"bpm":120}), json!({})), &ctx);
    play_slot(&mut app, &ctx);
    assert_slot_follows(&mut app, &ctx, 150.0, |app| {
        for time in [10.0, 10.4] {
            app.dispatch(Action::TapTempo(time), &ctx);
        }
    });
}

#[test]
fn undo_and_redo_of_a_tempo_keep_the_beat_and_the_playing_session_slot() {
    let lane = json!({"automation":[{"target":6,"points":[{"beat":0,"value":90}]}]});
    for master in [json!({}), lane] {
        let ctx = Context::default();
        let mut app = open(slot_project(json!({"bpm":120}), master), &ctx);
        play_slot(&mut app, &ctx);
        assert_slot_follows(&mut app, &ctx, 150.0, |app| {
            let stamp = app.workspace.as_ref().unwrap().session.stamp();
            app.dispatch(
                Action::TempoGesture(stamp, Some(tempo::Gesture::Set(150.0))),
                &ctx,
            );
        });
        // Undo restores the project tempo. The lane leads again only when it is re-enabled.
        for bpm in [120.0, 150.0, 120.0] {
            let action = if bpm == 120.0 {
                Action::Undo
            } else {
                Action::Redo
            };
            assert_slot_follows(&mut app, &ctx, bpm, |app| app.dispatch(action, &ctx));
        }
    }
}

#[test]
fn undo_of_a_tempo_while_stopped_leaves_the_playhead_on_its_beat() {
    let ctx = Context::default();
    let mut app = open(slot_project(json!({"bpm":120}), json!({})), &ctx);
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.seek(32.0);
    let at = |app: &mut Desktop| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                1_000.0,
                Default::default(),
                |_| {},
            );
            let current = app.playback.slot_start_clock(&workspace.session);
            if let Some(at) = current.filter(|at| at.session_beat > 1.0) {
                return (at.session_bpm, at.session_beat, app.playback.beat);
            }
            assert!(Instant::now() < deadline, "{:?}", app.playback.error);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    assert_eq!(at(&mut app), (120.0, 32.0, 32.0));
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(
        Action::TempoGesture(stamp, Some(tempo::Gesture::Set(150.0))),
        &ctx,
    );
    assert_eq!(at(&mut app), (150.0, 32.0, 32.0));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(at(&mut app), (120.0, 32.0, 32.0));
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(at(&mut app), (150.0, 32.0, 32.0));
}
