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

/// A tempo change keeps the playhead's sample, so its beat moves. A tempo held over the Tempo lane
/// keeps the beat: reference Transport.h 47-59 and Transport.cpp 32-46.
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
    let session = &app.workspace.as_ref().unwrap().session;
    assert_ne!(session.stamp(), revision);
    let held = session.tempo_overridden();
    let (after, to) = clock(app, ctx, |_| true);
    assert_eq!(after.session_bpm, bpm);
    let rate = after.sample_rate;
    let start = if held {
        before.session_beat
    } else {
        before.position as f64 / rate * bpm / 60.0
    };
    // Whichever tempo played, the beat may advance no further than the time that passed.
    let elapsed = (to - from).as_secs_f64() + 0.1;
    let moved = after.session_beat - start;
    assert!(
        (-1e-6..=elapsed * before.session_bpm.max(bpm) / 60.0).contains(&moved),
        "the playhead jumped {moved} beats in {elapsed} s"
    );
    assert!((app.playback.beat - after.session_beat).abs() < 0.5);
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
fn f0140_taps_during_playback_keep_the_time_and_the_playing_session_slot() {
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
fn undo_and_redo_of_a_tempo_keep_the_playhead_and_the_playing_session_slot() {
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

fn set(app: &mut Desktop, ctx: &Context, bpm: f64) {
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(
        Action::TempoGesture(stamp, Some(tempo::Gesture::Set(bpm))),
        ctx,
    );
}

/// The tempo, the callback's beat and the shown beat once the current revision stands still.
fn stopped(app: &mut Desktop, ctx: &Context) -> (f64, f64, f64) {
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
        let current = app.playback.slot_start_clock(&workspace.session);
        if let Some(at) = current.filter(|at| !at.playing && at.session_beat > 1.0) {
            return (at.session_bpm, at.session_beat, app.playback.beat);
        }
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub(crate) fn assert_stopped(app: &mut Desktop, ctx: &Context, bpm: f64, beat: f64) {
    let at = stopped(app, ctx);
    assert_eq!(at.0, bpm);
    assert!((at.1 - beat).abs() < 1e-4, "{at:?} is not at {beat}");
    assert!((at.2 - beat).abs() < 1e-4, "{at:?} is not at {beat}");
}

#[test]
fn undo_of_a_tempo_while_stopped_leaves_the_playhead_on_its_sample() {
    // 16 seconds are beat 32 at 120 BPM and beat 40 at 150 BPM. A lane keeps the beat of a tempo
    // that is held over it: reference Transport.h 47-59 and Transport.cpp 32-46.
    let lane = json!({"automation":[{"target":6,"points":[{"beat":0,"value":90}]}]});
    for (master, first, moved) in [(json!({}), 120.0, 40.0), (lane, 90.0, 32.0)] {
        let ctx = Context::default();
        let mut app = open(slot_project(json!({"bpm":120}), master), &ctx);
        app.playback
            .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
        app.playback.seek(32.0);
        assert_stopped(&mut app, &ctx, first, 32.0);
        set(&mut app, &ctx, 150.0);
        assert_stopped(&mut app, &ctx, 150.0, moved);
        app.dispatch(Action::Undo, &ctx);
        assert_stopped(&mut app, &ctx, 120.0, 32.0);
        app.dispatch(Action::Redo, &ctx);
        assert_stopped(&mut app, &ctx, 150.0, moved);
    }
}

#[test]
fn stop_after_a_tempo_change_returns_to_the_sample_where_playback_started() {
    // Beat 4 at 120 BPM is beat 5 at 150 BPM: reference EngineRecordingAudio.cpp 812-832.
    let lane = json!({"automation":[{"target":6,"points":[{"beat":0,"value":120}]}]});
    for (master, start) in [(json!({}), 5.0), (lane, 4.0)] {
        for wait in [false, true] {
            let ctx = Context::default();
            let mut app = open(slot_project(json!({"bpm":120}), master.clone()), &ctx);
            app.playback
                .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
            app.playback.seek(4.0);
            app.playback.play_recording_test_clock();
            clock(&mut app, &ctx, |at| at.session_beat > 4.1);
            set(&mut app, &ctx, 150.0);
            if wait {
                clock(&mut app, &ctx, |at| at.session_beat > 5.2);
            }
            // Without the wait, the outgoing tempo still plays when Stop arrives.
            app.dispatch(Action::PlayStop, &ctx);
            assert_stopped(&mut app, &ctx, 150.0, start);
        }
    }
}
