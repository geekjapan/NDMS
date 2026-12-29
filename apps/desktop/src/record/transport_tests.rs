// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::record::live_midi::tests::event;
use serde_json::json;

fn arrangement(ctx: &Context) -> Desktop {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "uid":"cb424d19-d54b-4b2a-b8eb-b37214635cf1", "transport":{"bpm":120},
            "tracks":[{"type":1,"armed":true,"volume":1.0}]
        }))
        .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app
}

#[test]
fn f1022_stop_cancels_authorization_before_input_becomes_available() {
    let ctx = Context::default();
    for stop in [Action::Stop, Action::PlayStop, Action::PlayPause] {
        let mut app = arrangement(&ctx);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let (send, receive) = mpsc::channel();
        app.recording.phase = Phase::Authorizing(receive, stamp, Intent::Existing);
        app.dispatch(stop, &ctx);
        assert!(
            send.send(Ok(())).is_err(),
            "a delayed grant would still start recording"
        );
        assert!(!app.recording.busy());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }
}

#[test]
fn f1022_transport_stops_input_clock_takes_and_preserves_the_last_gesture() {
    let ctx = Context::default();
    for stop in [Action::Stop, Action::PlayStop, Action::PlayPause] {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = arrangement(&ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let (mut capture, mut input) = Capture::synthetic_midi_preview(
            tmp.path(),
            session,
            ndms_recording::RecordingSpan {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
            },
            &[0],
            true,
        );
        assert_eq!(input.push(stamp.generation, 1, &[event(0, false)]), 1);
        assert_eq!(input.push(stamp.generation, 6_000, &[event(0, true)]), 1);
        capture.preview_test_clock(12_000);
        app.recording.phase = Phase::Capturing(Box::new(capture));
        let command = |value| Action::ControllerCommands(vec![Command::SetVolume { track, value }]);
        app.dispatch(command(0.25), &ctx);
        let Phase::Capturing(capture) = &mut app.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(24_000);
        app.dispatch(stop, &ctx);
        app.dispatch(command(0.75), &ctx);
        assert!(
            app.recording.active_take_journal().is_none(),
            "Stop left capture open"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while app.recording.capturing() {
            app.recording_tick(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
            panic!("missing take: {:?}", app.recording.message);
        };
        let path = tmp.path().join("stopped.nota");
        let document = review.save_to(&path, false);
        app.finish_recording_save(&ctx, Saved { review, document });
        let saved = ProjectDocument::open(&path).unwrap();
        let row = &saved.manifest()["tracks"][0];
        assert_eq!(row["midiClips"][0]["notes"][0]["pitch"], 61);
        assert_eq!(
            row["automation"][0]["points"],
            json!([
                {"beat":0.5,"value":1.0},{"beat":0.5,"value":0.25},{"beat":1.0,"value":0.25}
            ])
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &before
        );
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            saved.manifest()
        );
    }
}

fn looping(ctx: &Context) -> Desktop {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120,"loopOn":true,"loopStart":2,"loopEnd":6},
            "tracks":[{"type":0, "volume":1.0, "automation":[{"target":0,"points":[
                {"beat":1,"value":1.0},{"beat":4,"value":0.5},{"beat":9,"value":1.0}
            ]}]}]
        }))
        .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.playback.playing = true;
    app.playback.beat = 5.0;
    app.dispatch(Action::Recording(RecordingAction::Toggle), ctx);
    app
}

fn manifest(app: &Desktop) -> &serde_json::Value {
    app.workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
}

#[test]
fn f1022_loop_without_armed_tracks_records_both_sides_of_wrap_in_one_undo() {
    let ctx = Context::default();
    let mut app = looping(&ctx);
    let before = manifest(&app).clone();
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let gain = |value| Action::ControllerCommands(vec![Command::SetVolume { track, value }]);
    app.dispatch(gain(0.25), &ctx);
    app.playback.beat = 5.75;
    app.hold_parameter_latches();
    app.playback.beat = 2.5;
    app.dispatch(gain(0.75), &ctx);
    assert_eq!(manifest(&app), &before);
    app.playback.beat = 3.25;
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    assert!(app.playback.playing);
    let after = manifest(&app).clone();
    let points = after["tracks"][0]["automation"][0]["points"]
        .as_array()
        .unwrap();
    let values: Vec<_> = points
        .iter()
        .map(|p| (p["beat"].as_f64().unwrap(), p["value"].as_f64().unwrap()))
        .collect();
    assert_eq!(
        values,
        [
            (1., 1.),
            (2., 5. / 6.),
            (2., 0.25),
            (2.5, 0.75),
            (3.25, 0.75),
            (4., 0.5),
            (5., 0.6),
            (5., 0.25),
            (6., 0.25),
            (9., 1.)
        ]
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(manifest(&app), &after);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("loop.nota");
    crate::files::save_copy(
        app.workspace.as_ref().unwrap().session.document(),
        &path,
        false,
    )
    .unwrap();
    assert_eq!(
        ProjectDocument::open(&path).unwrap().manifest()["tracks"],
        after["tracks"]
    );
}

#[test]
fn f1022_controller_holds_through_wrap_and_undo_does_not_erase_the_previous_edit() {
    let ctx = Context::default();
    let mut app = looping(&ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetMute { track, value: true }]),
        &ctx,
    );
    let before = manifest(&app).clone();
    app.dispatch(
        Action::ControllerCommands(vec![Command::SetMasterPan { pan: -0.5 }]),
        &ctx,
    );
    for beat in [5.5, 2.25, 5.75, 2.5, 5.5] {
        app.playback.beat = beat;
        app.record_parameter_drags(&ctx);
        app.hold_parameter_latches();
    }
    app.playback.beat = 3.;
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &before);
    app.dispatch(Action::Redo, &ctx);
    let points = &manifest(&app)["master"]["automation"][0]["points"];
    assert_eq!(points[0]["beat"], 2.);
    assert_eq!(points[1], json!({"beat":2.0,"value":-0.5}));
    assert_eq!(points[2], json!({"beat":3.0,"value":-0.5}));
    assert_eq!(points[3], json!({"beat":6.0,"value":-0.5}));
}

#[test]
fn f1022_mouse_release_at_loop_start_replaces_the_hold_without_duplicate_samples() {
    let ctx = Context::default();
    let mut app = looping(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let pan = |pan| Command::SetMasterPan { pan };
    let before = manifest(&app).clone();
    for (beat, value, release) in [(5., 0.25, false), (6., 0.5, false), (2., 0.75, true)] {
        app.playback.beat = beat;
        let _ = ctx.run(Default::default(), |ctx| {
            parameters::touch(ctx, stamp, pan(value), release);
            app.record_parameter_drags(ctx);
            if release {
                app.dispatch(Action::PanelCommands(stamp, vec![pan(value)]), ctx);
                app.finish_parameter_pointer(ctx);
            }
        });
    }
    app.playback.beat = 3.;
    app.dispatch(Action::Stop, &ctx);
    let points = &manifest(&app)["master"]["automation"][0]["points"];
    assert_eq!(
        points,
        &json!([
            {"beat":2.0,"value":0.0},{"beat":2.0,"value":0.75},
            {"beat":5.0,"value":0.0},{"beat":5.0,"value":0.25},{"beat":6.0,"value":0.5}
        ])
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &before);
}

#[test]
fn f1022_mcp_stop_and_record_off_both_prevent_further_device_writes_until_resume() {
    let ctx = Context::default();
    for mcp_stop in [true, false] {
        let mut app = Desktop::empty(None, vec![]);
        let mut data = ProjectDocument::new().manifest().clone();
        data["tracks"] = json!([{"type":0,"devices":[{"builtinKind":4}]}]);
        let document = ProjectDocument::new().with_manifest(data).unwrap();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.mcp.toolsets = "core,devices".into();
        app.mcp.port = 0;
        app.mcp.allow_transport = true;
        app.dispatch(Action::StartMcp, &ctx);
        let call = |app: &mut Desktop, name, args| {
            let reply = crate::mcp_host::test_call(app, &ctx, name, args, |_| {});
            assert_eq!(reply["result"]["isError"], false, "{reply}");
        };
        let change_gain = |app: &mut Desktop, value| {
            call(
                app,
                "set_device_params",
                json!({
                    "device":{"track":track,"chain":"audio","index":0},
                    "raw":[{"index":0,"value":value}]
                }),
            );
        };
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        change_gain(&mut app, -3.);
        let written = manifest(&app).clone();
        assert_eq!(
            written["tracks"][0]["automation"][0]["points"][1],
            json!({"beat":2.0,"value":-3.0})
        );
        if mcp_stop {
            call(&mut app, "stop", json!({}));
            assert!(!app.playback.playing);
            app.playback.playing = true;
        } else {
            app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
            assert!(app.playback.playing);
        }
        assert!(!app.record_button_active());
        assert!(app.tempo_recording.independent_paused());
        app.playback.beat = 3.0;
        change_gain(&mut app, -6.);
        assert_ne!(
            manifest(&app)["tracks"][0]["devices"],
            written["tracks"][0]["devices"]
        );
        assert_eq!(
            manifest(&app)["tracks"][0]["automation"],
            written["tracks"][0]["automation"]
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(manifest(&app), &written);
        app.dispatch(Action::Recording(RecordingAction::ResumeAutomation), &ctx);
        change_gain(&mut app, -9.);
        assert_eq!(
            manifest(&app)["tracks"][0]["automation"][0]["points"][3],
            json!({"beat":3.0,"value":-9.0})
        );
        app.dispatch(Action::StopMcp, &ctx);
    }
}

#[test]
fn f1022_silent_renderer_loop_records_up_to_the_displayed_stop_beat() {
    let ctx = Context::default();
    let mut app = looping(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    app.playback.seek(5.);
    app.playback.play_recording_test_clock();
    app.dispatch(
        Action::ControllerCommands(vec![Command::SetMasterPan { pan: 0.25 }]),
        &ctx,
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    let end = loop {
        let workspace = app.workspace.as_mut().unwrap();
        app.playback.tick(
            &ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            16.,
            Default::default(),
            |_| {},
        );
        app.hold_parameter_latches();
        let beat = app.playback.beat;
        if (2.1..4.0).contains(&beat) {
            break beat;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "loop did not wrap at beat 6, current beat {beat}"
        );
        std::thread::sleep(Duration::from_millis(2));
    };
    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    assert!(app.playback.playing);
    assert_eq!(
        manifest(&app)["master"]["automation"][0]["points"],
        json!([
            {"beat":2.0,"value":0.0},{"beat":2.0,"value":0.25},{"beat":end,"value":0.25},
            {"beat":5.0,"value":0.0},{"beat":5.0,"value":0.25},{"beat":6.0,"value":0.25}
        ])
    );
}

#[test]
fn f1022_multiple_laps_keep_the_lead_in_and_the_last_complete_lap() {
    let ctx = Context::default();
    let mut app = looping(&ctx);
    let old = manifest(&app).clone();
    for (beat, pan) in [
        (1., 0.125),
        (5., 0.25),
        (2., 0.5),
        (4., 0.75),
        (5., 0.875),
        (2., -0.25),
    ] {
        app.playback.beat = beat;
        app.dispatch(
            Action::ControllerCommands(vec![Command::SetMasterPan { pan }]),
            &ctx,
        );
    }
    app.playback.beat = 3.;
    app.dispatch(Action::Stop, &ctx);
    let written = manifest(&app).clone();
    let points = written["master"]["automation"][0]["points"]
        .as_array()
        .unwrap();
    for (beat, value) in [
        (1., 0.125),
        (2., -0.25),
        (3., -0.25),
        (4., 0.75),
        (5., 0.875),
        (6., 0.875),
    ] {
        let at_beat = points.iter().rev().find(|p| p["beat"] == beat).unwrap();
        assert_eq!(at_beat["value"], value, "beat {beat}: {points:?}");
    }
    assert_eq!(points.iter().filter(|p| p["beat"] == 6.0).count(), 1);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &old);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(manifest(&app), &written);
}

#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, target_pointer_width = "64")
))]
impl Desktop {
    pub(crate) fn save_remote_test_take(&mut self, ctx: &Context, path: &Path) {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while self.recording.capturing() {
            self.recording_tick(ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        let Phase::Review(review) = std::mem::take(&mut self.recording.phase) else {
            panic!("missing take: {:?}", self.recording.message);
        };
        assert!(
            review.report.problem.is_none(),
            "{:?}",
            review.report.problem
        );
        let document = review.save_to(path, false);
        self.finish_recording_save(ctx, Saved { review, document });
    }
}
