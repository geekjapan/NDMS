// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_media::Audio;
use serde_json::json;
use std::time::Instant;

fn port(id: &str, active: &[bool]) -> (ndms_io::InputWriter, ndms_io::InputPort) {
    ndms_io::input_port(
        ndms_io::InputConfig {
            device_id: id.into(),
            device_name: "Fixture".into(),
            channels: active.len() as u16,
            sample_rate: 48_000,
            buffer_frames: None,
            latency_frames: None,
        },
        active,
    )
    .unwrap()
}

#[test]
fn f0872_device_changes_skip_only_missing_lanes_and_keep_one_undo() {
    for (id, active) in [
        ("two", &[true, true][..]),
        ("sparse", &[true, true, false, true][..]),
    ] {
        let ctx = Context::default();
        let root = tempfile::tempdir().unwrap();
        let mut app = Desktop::empty(None, Vec::new());
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[
                    {"type":0,"armed":true,"inputFirst":3,"inputWidth":1},
                    {"type":0,"armed":true,"inputFirst":2,"inputWidth":1},
                    {"type":0,"armed":true,"inputFirst":2,"inputWidth":2},
                    {"type":0,"armed":true,"inputFirst":1,"inputWidth":2}
                ]
            }))
            .unwrap();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(root.path().join("capture"));
        app.recording
            .set_test_audio_inputs(Some(id), &[(id, active.len() as u16)]);
        let (mut writer, source) = port(id, active);
        app.recording.settings.test_device = Some(source);
        let session = &app.workspace.as_ref().unwrap().session;
        let mut before = session.document().manifest().clone();
        app.start_recording(session.stamp(), 1.0, false).unwrap();
        let signal = [0.125, -0.25, 0.75, 0.5][..active.len()].repeat(1024);
        writer.push(42, 1_000_000, &signal);
        app.recording_tick(&ctx);
        app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
        app.finish_take(&ctx);
        let Phase::Review(review) = &app.recording.phase else {
            panic!("{:?}", app.recording.message)
        };
        assert_eq!(review.report.unavailable_tracks, 2);
        let take = &review.recording.takes()[0];
        assert_eq!((take.start_frame, take.frame_count), (24_000, 1024));
        assert_eq!(take.audio.len(), 2);
        for (lane, track, channels, frame) in [
            (&take.audio[0], 1, 1, [-0.25; 2]),
            (&take.audio[1], 3, 2, [0.125, -0.25]),
        ] {
            assert_eq!(lane.track, track);
            let (wav, width) =
                Audio::read_wav_file(&std::fs::File::open(&lane.path).unwrap()).unwrap();
            assert_eq!(width, channels);
            assert_eq!(wav.frames, vec![frame; 1024]);
        }
        let path = root.path().join("saved.nota");
        let Phase::Review(review) = std::mem::take(&mut app.recording.phase) else {
            unreachable!()
        };
        let document = review.save_to(&path, false);
        app.finish_recording_save(&ctx, Saved { review, document });
        let session = &mut app.workspace.as_mut().unwrap().session;
        let saved = ProjectDocument::open(&path).unwrap();
        assert_eq!(session.document().manifest(), saved.manifest());
        for i in [0, 2] {
            assert_eq!(saved.manifest()["tracks"][i], before["tracks"][i]);
        }
        for i in [1, 3] {
            assert_eq!(
                saved.manifest()["tracks"][i]["audioClips"][0]["startBeat"],
                1.0
            );
        }
        before["uid"] = saved.manifest()["uid"].clone();
        let undo = session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
        session.redo(undo).unwrap();
        assert_eq!(session.document().manifest(), saved.manifest());
    }
}

#[test]
fn f0872_input_lost_during_a_take_is_silent_in_the_song_and_named_on_the_screen() {
    // Nota ea4778c2 fills what it lost with silence and lands the take
    // (recording/EngineRecording.cpp 351-358).
    let ctx = Context::default();
    let root = tempfile::tempdir().unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[
                {"type":0,"name":"Voice","armed":true,"inputFirst":1,"inputWidth":1},
                {"type":0,"armed":true,"inputFirst":2,"inputWidth":1}
            ]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.recording.recovery_root = Some(root.path().join("capture"));
    app.recording
        .set_test_audio_inputs(Some("two"), &[("two", 2)]);
    let (mut writer, source) = port("two", &[true, true]);
    app.recording.settings.test_device = Some(source);
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.document().manifest().clone();
    app.start_recording(session.stamp(), 0.0, false).unwrap();
    let frames = |count: usize| [0.5, -0.25].repeat(count);
    writer.push(42, 1_000_000, &frames(480));
    writer.push(42 + 480 + 240, 1_000_000, &frames(960));
    app.recording_tick(&ctx);
    app.dispatch(Action::Recording(RecordingAction::Stop), &ctx);
    let deadline = Instant::now() + Duration::from_secs(4);
    while app.recording.capturing() {
        app.recording_tick(&ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let Phase::Review(review) = &app.recording.phase else {
        panic!("{:?}", app.recording.message)
    };
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(review.applied, Some(session.stamp()));
    assert_eq!(review.report.device_lost, 240);
    let journal = review.recording.directory().to_owned();
    let message = app.recording.message.clone().unwrap();
    assert!(
        message.contains("Lost input is silent in the take: 5.0 ms at 0:00.010 (Voice, Audio 2)."),
        "{message}"
    );
    assert!(message.contains(journal.to_str().unwrap()));
    for (track, level) in [(0, 0.5), (1, -0.25)] {
        let clip = &session.document().manifest()["tracks"][track]["audioClips"][0];
        assert_eq!(clip["startBeat"], 0.0);
        let sample = (session.document())
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        let mut expected = vec![[level; 2]; 1_680];
        expected[480..720].fill([0.0; 2]);
        assert!(Audio::read(&sample).unwrap().frames == expected);
    }
    app.dispatch(Action::Undo, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    let recovered = ndms_recording::recover(&journal).unwrap();
    assert_eq!(
        recovered.takes()[0].audio[0].gaps.as_slice(),
        std::slice::from_ref(&(480..720))
    );
}

#[test]
fn f0872_all_unavailable_pair_arms_leave_no_empty_take_or_history() {
    let ctx = Context::default();
    let root = tempfile::tempdir().unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":0,"armed":true,"inputFirst":2,"inputWidth":2}]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.recording.recovery_root = Some(root.path().to_owned());
    let (_writer, source) = port("two", &[true, true]);
    app.recording.settings.audio_device = Some("two".into());
    app.recording.settings.test_device = Some(source);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    assert!(app.start_recording(stamp, 0.0, false).is_err());
    assert!(!app.recording.busy());
    assert!(root.path().read_dir().unwrap().next().is_none());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn f0859_armed_recording_monitors_all_available_lanes_but_keeps_raw_channels() {
    let root = tempfile::tempdir().unwrap();
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":0,"armed":true,"monitor":true,"inputFirst":3,"inputWidth":2},
                    {"type":0,"armed":true,"monitor":true,"inputFirst":1,"inputWidth":1},
                    {"type":0,"armed":true,"monitor":true,"inputFirst":2,"inputWidth":2},
                    {"type":0,"monitor":true,"inputFirst":2,"inputWidth":1}
                ]
            }))
            .unwrap(),
    );
    let (mut writer, source) = port("four", &[true, false, true, true]);
    let settings = Settings {
        audio_device: Some("four".into()),
        test_device: Some(source),
        ..Default::default()
    };
    let (mut capture, outputs) = Capture::start(
        root.path(),
        Origin::from_session(&session),
        &session,
        &settings,
        Some(48_000),
        capture::Target::Arrangement {
            beat: 0.0,
            bus: None,
            count_in: None,
        },
    )
    .unwrap();
    let mut outputs = outputs.unwrap();
    assert_eq!(outputs.len(), 2);
    writer.push(0, 1, &[0.125, 0.25, 0.5, -0.75].repeat(512));
    capture.tick();
    for (index, output) in outputs.iter_mut().enumerate() {
        assert_eq!(
            output.track.unwrap().track_id,
            u64::from(session.track_id(index).unwrap())
        );
        let mut pcm = [[0.0; 2]; 512];
        assert!(
            output
                .sink
                .mix_live(output.generation, &mut pcm, output.gain)
        );
        assert_eq!(
            pcm,
            [if index == 0 {
                // Nota RenderSessionAndMonitor.cpp:277-289 copies monitored input unscaled.
                [0.5, -0.75]
            } else {
                [0.125; 2]
            }; 512]
        );
    }
    capture.request_stop();
    let recording = capture.stop_streams().finish().recording.unwrap();
    let lanes = &recording.takes()[0].audio;
    assert_eq!(lanes.len(), 2);
    assert_eq!(
        Audio::read(&lanes[0].path).unwrap().frames,
        vec![[0.5, -0.75]; 512]
    );
    assert_eq!(
        Audio::read(&lanes[1].path).unwrap().frames,
        vec![[0.125; 2]; 512]
    );
    assert!(
        !outputs[0]
            .sink
            .mix_live(session.stamp().generation, &mut [[0.0; 2]], 1.0)
    );
}

impl RecordingState {
    pub(crate) fn use_synthetic_audio(&mut self, id: &str, channels: u16) -> ndms_io::InputWriter {
        self.set_test_audio_inputs(Some(id), &[(id, channels)]);
        let (writer, source) = port(id, &vec![true; usize::from(channels)]);
        self.settings.test_device = Some(source);
        writer
    }
}

fn monitor_fixture(ctx: &Context) -> (Desktop, ndms_io::InputWriter) {
    crate::theme::install_offscreen(ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[
                {"type":0,"monitor":true,"inputFirst":1,"inputWidth":1},
                {"type":0,"armed":true,"monitor":true,"inputFirst":2,"inputWidth":2},
                {"type":0,"monitor":true,"recordInput":-1},
                {"type":0,"monitor":true,"inputFirst":3,"inputWidth":2}
            ]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, ctx, false));
    let writer = app.recording.use_synthetic_audio("three", 3);
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    (app, writer)
}

fn click_monitor(app: &mut Desktop, ctx: &Context) {
    use egui::{
        CentralPanel, Event, RawInput,
        accesskit::{Action as Click, ActionRequest},
    };
    ctx.enable_accesskit();
    let mut frame = |events| {
        let mut actions = vec![];
        let output = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    app.recording.draw_content(
                        ui,
                        app.workspace.as_ref(),
                        &app.playback,
                        &app.settings,
                        &mut actions,
                    );
                });
            },
        );
        for action in actions {
            app.dispatch(action, ctx);
        }
        output
    };
    let target = frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(id, node)| (node.label() == Some("Allow live input monitoring")).then_some(id))
        .unwrap();
    frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: Click::Click,
        target,
        data: None,
    })]);
}

#[test]
fn f0859_monitor_permission_cancels_before_open_and_expires_with_either_connection_or_project() {
    let ctx = Context::default();
    let (mut app, writer) = monitor_fixture(&ctx);
    app.recording_tick(&ctx);
    assert!(app.recording.monitor.port().is_none());
    click_monitor(&mut app, &ctx);
    assert!(app.recording.monitor.pending());
    click_monitor(&mut app, &ctx);
    app.recording_tick(&ctx);
    assert!(app.recording.monitor.port().is_none());
    let enable = |app: &mut Desktop| {
        app.dispatch(
            Action::Recording(RecordingAction::SetMonitoring(true)),
            &ctx,
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while app.recording.monitor.port().is_none() {
            app.recording_tick(&ctx);
            assert!(Instant::now() < deadline, "{:?}", app.recording.message);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let revoked = |app: &mut Desktop| {
        app.recording_tick(&ctx);
        assert!(app.recording.monitor.port().is_none());
        assert!(!app.recording.monitor.pending());
    };
    enable(&mut app);
    // A pending recording prompt is not an open take. Revocation must release the device now.
    let (_send, receive) = mpsc::channel();
    app.recording.phase = Phase::Authorizing(
        receive,
        app.workspace.as_ref().unwrap().session.stamp(),
        Intent::Existing,
    );
    click_monitor(&mut app, &ctx);
    assert!(app.recording.monitor.port().is_none());
    app.recording.phase = Phase::Idle;
    enable(&mut app);
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    revoked(&mut app);
    enable(&mut app);
    app.recording
        .set_test_audio_inputs(Some("other"), &[("other", 3)]);
    revoked(&mut app);
    app.recording
        .set_test_audio_inputs(Some("three"), &[("three", 3)]);
    revoked(&mut app);
    enable(&mut app);
    app.settings
        .current
        .audio_input_setups
        .entry("three".into())
        .or_default()
        .disabled
        .insert(2);
    revoked(&mut app);
    enable(&mut app);
    let doc = app.workspace.as_ref().unwrap().session.document().clone();
    app.workspace = Some(Workspace::new(doc, &ctx, false));
    revoked(&mut app);
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    enable(&mut app);
    drop(writer);
    revoked(&mut app);
}

#[test]
fn f0859_live_monitor_survives_take_stop_and_revoke_keeps_the_recording() {
    for revoke in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let (mut app, mut writer) = monitor_fixture(&ctx);
        app.recording.recovery_root = Some(root.path().to_owned());
        click_monitor(&mut app, &ctx);
        app.recording_tick(&ctx);
        let port = app.recording.monitor.port().unwrap();
        let signal = [0.125, 0.5, -0.25].repeat(1024);
        let mut frame = 0;
        let mut push = |host| {
            writer.push(frame, host, &signal);
            frame += 1024;
        };
        let expect_mixed = |app: &mut Desktop, send: &mut dyn FnMut()| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                send();
                std::thread::sleep(Duration::from_millis(8));
                let peak = app
                    .playback
                    .recording_preview_control()
                    .unwrap()
                    .snapshot()
                    .peak;
                if peak[0] > 0.0 && (peak[0] / peak[1] - 5.0).abs() < 0.001 {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "unarmed mono + armed stereo, got {peak:?}"
                );
            }
        };
        expect_mixed(&mut app, &mut || push(ndms_io::midi_host_time()));
        app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
        app.recording_tick(&ctx);
        assert!(
            matches!(app.recording.phase, Phase::Capturing(_)),
            "{:?}",
            app.recording.message
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let host = loop {
            app.recording_tick(&ctx);
            if let Phase::Capturing(capture) = &app.recording.phase
                && !capture.count_in_waiting()
            {
                break capture.test_take_host_time().unwrap();
            }
            assert!(Instant::now() < deadline, "{:?}", app.recording.message);
            std::thread::sleep(Duration::from_millis(1));
        };
        push(host);
        app.recording_tick(&ctx);
        if revoke {
            click_monitor(&mut app, &ctx);
        }
        push(ndms_io::midi_host_time());
        app.recording_tick(&ctx);
        arrangement_tests::stop_take(&mut app, &ctx);
        app.recording_tick(&ctx);
        let Phase::Review(review) = &app.recording.phase else {
            panic!("{:?}", app.recording.message)
        };
        let take = &review.recording.takes()[0];
        assert_eq!(take.audio.len(), 1);
        assert_eq!(take.audio[0].track, 1);
        assert_eq!(
            Audio::read(&take.audio[0].path).unwrap().frames,
            vec![[0.5, -0.25]; 2048]
        );
        if revoke {
            assert!(app.recording.monitor.port().is_none());
        } else {
            assert!(app.recording.monitor.port() == Some(port));
            app.playback.play_recording_test_clock();
            expect_mixed(&mut app, &mut || push(ndms_io::midi_host_time()));
            click_monitor(&mut app, &ctx);
        }
        assert!(app.recording.monitor.port().is_none());
    }
}

#[test]
fn f0859_armed_auto_meters_only_the_approved_port_without_sending_input_to_master() {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[
                {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                {"type":0,"armed":true,"inputFirst":2,"inputWidth":2,"volume":0.1}
            ]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    let mut first = app.recording.use_synthetic_audio("one", 3);
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    app.playback.show_mixer_meters(true);
    let tick = |app: &mut Desktop| {
        let workspace = app.workspace.as_mut().unwrap();
        let end = workspace.end_beat();
        app.playback.tick(
            &ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            end,
            Default::default(),
            |_| {},
        );
        app.recording_tick(&ctx);
    };
    let check = |app: &mut Desktop, values: [f32; 3]| {
        let session = &app.workspace.as_ref().unwrap().session;
        let levels = app.playback.mixer_meters(session).0;
        for (track, expected) in [[values[0]; 2], [values[1], values[2]]]
            .into_iter()
            .enumerate()
        {
            let measured = levels[track].unwrap();
            assert_eq!(measured.peak, expected);
            assert_eq!(measured.rms, expected);
        }
        assert_eq!(
            app.playback
                .recording_preview_control()
                .unwrap()
                .snapshot()
                .peak,
            [0.0; 2]
        );
    };
    app.dispatch(
        Action::Recording(RecordingAction::SetMonitoring(true)),
        &ctx,
    );
    tick(&mut app);
    first.push(0, 1, &[0.5, -0.25, 0.125].repeat(512));
    tick(&mut app);
    check(&mut app, [0.5, 0.25, 0.125]);
    let mut second = app.recording.use_synthetic_audio("two", 3);
    tick(&mut app);
    assert!(app.recording.monitor.port().is_none());
    app.dispatch(
        Action::Recording(RecordingAction::SetMonitoring(true)),
        &ctx,
    );
    tick(&mut app);
    app.playback.play_recording_test_clock();
    for block in 0..4 {
        first.push(512 * (block + 1), 1, &[1.0; 1536]);
        second.push(512 * block, 1, &[0.125, -0.5, 0.25].repeat(512));
        std::thread::sleep(Duration::from_millis(12));
        tick(&mut app);
        check(&mut app, [0.125, 0.5, 0.25]);
    }
    assert!(
        app.playback
            .recording_preview_control()
            .unwrap()
            .snapshot()
            .playing
    );
    app.dispatch(
        Action::Recording(RecordingAction::SetMonitoring(false)),
        &ctx,
    );
    assert!(app.recording.monitor.port().is_none());
}

#[test]
fn f0872_disarming_one_audio_track_lands_it_and_continues_the_other() {
    // Nota ea4778c2 finalizes a disarmed audio lane in place while the remaining armed lanes
    // keep recording, and stops the take when the last lane is disarmed
    // (recording/EngineRecordingInputs.cpp 62-66, EngineRecordingAudio.cpp 126-170).
    let ctx = Context::default();
    let root = tempfile::tempdir().unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[
                {"type":0,"armed":true,"inputFirst":1,"inputWidth":1},
                {"type":0,"armed":true,"inputFirst":2,"inputWidth":1}
            ]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.recording.recovery_root = Some(root.path().join("capture"));
    let mut input = app.recording.use_synthetic_audio("synth-disarm", 2);
    let session = &app.workspace.as_ref().unwrap().session;
    let first_track = session.track_id(0).unwrap();
    let second_track = session.track_id(1).unwrap();
    let stamp = session.stamp();

    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    app.recording_tick(&ctx);
    assert!(
        matches!(app.recording.phase, Phase::Capturing(_)),
        "{:?}",
        app.recording.message
    );

    // Push 2,048 frames to both tracks (ch 0 = 0.25, ch 1 = -0.5).
    input.push(0, 1, &[0.25, -0.5].repeat(2_048));
    app.recording_tick(&ctx);

    // Disarm track 0 mid-take: track 0 lands immediately, track 1 keeps recording.
    app.dispatch(
        Action::PanelCommands(
            stamp,
            vec![ndms_session::Command::SetArmed {
                track: first_track,
                value: false,
            }],
        ),
        &ctx,
    );
    assert!(app.recording.capturing(), "{:?}", app.recording.message);
    let landed_first = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][0]["audioClips"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(landed_first.len(), 1, "disarmed track should land at once");
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][1]["audioClips"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0),
        0,
        "remaining armed track should still be recording"
    );
    let first_path = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .resolve_sample(landed_first[0]["sample"].as_str().unwrap())
        .unwrap();
    let (first_wav, first_ch) = ndms_media::Audio::read_with_channels(&first_path).unwrap();
    assert_eq!(first_ch, 1);
    assert_eq!(first_wav.frames.len(), 2_048);
    assert_eq!(first_wav.frames[0], [0.25, 0.25]);
    assert_eq!(first_wav.frames[2_047], [0.25, 0.25]);

    // Push 2,048 more frames (ch 0 = 0.75, ch 1 = -0.25); track 0 must not receive them.
    input.push(2_048, 1, &[0.75, -0.25].repeat(2_048));
    app.recording_tick(&ctx);

    // Disarming the last remaining track ends the take and lands track 1.
    let stamp2 = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(
        Action::PanelCommands(
            stamp2,
            vec![ndms_session::Command::SetArmed {
                track: second_track,
                value: false,
            }],
        ),
        &ctx,
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(app.recording.phase, Phase::Review(_)) {
        assert!(Instant::now() < deadline, "{:?}", app.recording.message);
        app.recording_tick(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let tracks = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"]
        .as_array()
        .unwrap()
        .clone();
    // Track 0 was not landed a second time, and both tracks are now disarmed.
    assert_eq!(tracks[0]["audioClips"].as_array().unwrap().len(), 1);
    assert_eq!(tracks[1]["audioClips"].as_array().unwrap().len(), 1);
    assert_eq!(tracks[0]["armed"], false);
    assert_eq!(tracks[1]["armed"], false);
    let second_path = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .resolve_sample(tracks[1]["audioClips"][0]["sample"].as_str().unwrap())
        .unwrap();
    let (second_wav, second_ch) = ndms_media::Audio::read_with_channels(&second_path).unwrap();
    assert_eq!(second_ch, 1);
    assert_eq!(second_wav.frames.len(), 4_096);
    assert_eq!(second_wav.frames[0], [-0.5, -0.5]);
    assert_eq!(second_wav.frames[2_047], [-0.5, -0.5]);
    assert_eq!(second_wav.frames[2_048], [-0.25, -0.25]);
    assert_eq!(second_wav.frames[4_095], [-0.25, -0.25]);

    // Undo removes track 1's take, then the committed disarm, then track 0's take.
    app.dispatch(Action::Undo, &ctx);
    let after_one_undo = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"]
        .clone();
    assert_eq!(after_one_undo[0]["audioClips"].as_array().unwrap().len(), 1);
    assert!(after_one_undo[1]["audioClips"].is_null());
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Undo, &ctx);
    let after_all_undos = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"]
        .clone();
    assert!(after_all_undos[0]["audioClips"].is_null());
    assert!(after_all_undos[1]["audioClips"].is_null());
}

/// Neighbouring frames differ, and every value is exact in a take's file.
fn known(frames: usize, step: usize) -> Vec<[f32; 2]> {
    (0..frames)
        .map(|index| {
            let value = (index * step % 1021) as f32 / 4096.0;
            [value, 0.25 - value]
        })
        .collect()
}

fn pair(left: u16) -> ndms_io::ChannelPair {
    ndms_io::ChannelPair {
        left,
        right: left + 1,
    }
}

/// A take from a synthetic input while a device with six outputs plays into memory.
type RecordedTrack = (usize, Vec<[f32; 2]>);

struct RoutedTake {
    ctx: Context,
    app: Desktop,
    clock: stepped::SteppedClock,
    writer: ndms_io::InputWriter,
    signal: Vec<[f32; 2]>,
    heard: Vec<[f32; 6]>,
}

impl RoutedTake {
    const DEVICE: &str = "test:six";
    const BLOCK: usize = 512;

    /// Main plays on outputs 1 and 2 and Cue on 3 and 4 when the take starts.
    fn start(root: &std::path::Path, document: ProjectDocument, blocks: usize) -> Self {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.recording.recovery_root = Some(root.join("takes"));
        let writer = app.recording.use_synthetic_audio("mic", 2);
        app.recording.settings.multi_audio_routes = true;
        let clock = stepped::SteppedClock::connect_device(&mut app, Self::DEVICE, 6);
        let mut take = Self {
            ctx,
            app,
            clock,
            writer,
            signal: known(blocks * Self::BLOCK, 5),
            heard: Vec::new(),
        };
        take.route(0, Some(2));
        take.app
            .dispatch(Action::Recording(RecordingAction::Start), &take.ctx);
        take.app.recording_tick(&take.ctx);
        take.expect_running();
        take
    }

    fn expect_running(&self) {
        assert!(
            matches!(&self.app.recording.phase, Phase::Capturing(capture) if !capture.stopping()),
            "{:?}",
            self.app.recording.message
        );
        let notice = self.app.notice.as_ref().map(|notice| &notice.message);
        assert_eq!(notice, None);
    }

    fn route(&mut self, main: u16, cue: Option<u16>) {
        let pairs = crate::playback::OutputPairs {
            main: pair(main),
            cue: cue.map(pair),
        };
        self.app.dispatch(
            Action::SetOutputPairs(Self::DEVICE.into(), pairs),
            &self.ctx,
        );
    }

    /// Render and record the next blocks. The input arrives in step with the output.
    fn play(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.clock.step();
            let block = self.clock.heard().chunks_exact(6);
            let first = self.heard.len();
            self.heard
                .extend(block.map(|frame| <[f32; 6]>::try_from(frame).unwrap()));
            let host = match &self.app.recording.phase {
                Phase::Capturing(capture) if first == 0 => capture.test_take_host_time().unwrap(),
                _ => stepped::host_time(),
            };
            let input = self.signal[first..self.heard.len()].as_flattened();
            self.writer.push(first as i64, host, input);
            self.app.recording_tick(&self.ctx);
            self.expect_running();
        }
    }

    /// End the take and return what the device played and what each armed track recorded.
    fn stop(mut self) -> (Vec<[f32; 6]>, Vec<RecordedTrack>) {
        assert_eq!(self.heard.len(), self.signal.len());
        arrangement_tests::stop_take(&mut self.app, &self.ctx);
        let Phase::Review(review) = &self.app.recording.phase else {
            panic!("{:?}", self.app.recording.message)
        };
        let report = &review.report;
        assert_eq!(report.problem, None);
        assert_eq!((report.device_lost, report.bus_dropped), (0, 0));
        let [take] = review.recording.takes() else {
            panic!("the take was split")
        };
        assert_eq!(
            (take.start_frame, take.frame_count),
            (0, self.signal.len() as u64)
        );
        let tracks = take.audio.iter().map(|lane| {
            assert_eq!(lane.missing_frames, 0, "track {}", lane.track);
            (lane.track, Audio::read(&lane.path).unwrap().frames)
        });
        (self.heard, tracks.collect())
    }
}

/// Nota stores new pairs at any time and hands them to the running device: OutputSetupAccess.cs
/// lines 34 to 43 and 53 to 61, AudioSessionManager.cpp lines 438 to 444 and OutputRouting.h
/// lines 121 to 125, which read them once in each callback.
#[test]
fn f0031_main_and_cue_move_to_other_outputs_during_a_take_without_a_break() {
    const BLOCKS: usize = 30;
    let root = tempfile::tempdir().unwrap();
    for (name, step) in [("main.wav", 7), ("cue.wav", 11)] {
        Audio {
            sample_rate: 48_000,
            frames: known(48_000, step),
        }
        .write_wav(&root.path().join(name))
        .unwrap();
    }
    let clip =
        |sample: &str| json!([{"sample":sample,"startBeat":0,"lengthFrames":48_000,"gain":1}]);
    let document = ProjectDocument::new()
        .with_asset_roots(&[root.path().to_owned()])
        .unwrap()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[
                {"type":0,"audioClips":clip("main.wav")},
                {"type":0,"volume":0.0,"cue":true,"audioClips":clip("cue.wav")},
                {"type":0,"armed":true,"inputFirst":1,"inputWidth":2},
                {"type":0,"armed":true,"recordInput":-1}
            ]
        }))
        .unwrap();

    // The same song on a device whose outputs nobody changes.
    let (mut reference, mut device) = ndms_io::Output::open_stepped_device(
        "test:reference",
        6,
        ndms_engine::Renderer::prepare(&document, 48_000).unwrap(),
        ndms_realtime::GraphStamp {
            generation: 1,
            revision: 0,
        },
    );
    assert!(reference.set_output_pairs(pair(0), Some(pair(2))));
    device.step();
    reference.control().play();
    let mut buses = Vec::new();
    for _ in 0..BLOCKS {
        device.step();
        let frames = device.block().chunks_exact(6);
        buses.extend(frames.map(|frame| ([frame[0], frame[1]], [frame[2], frame[3]])));
    }
    for (index, (main, cue)) in buses.iter().enumerate().skip(1) {
        let silent = [0.0; 2];
        assert!(
            *main != silent && *cue != silent,
            "frame {index}: {main:?} {cue:?}"
        );
    }
    assert!(buses.iter().any(|(main, cue)| main != cue));

    let mut take = RoutedTake::start(root.path(), document, BLOCKS);
    let mut expected = Vec::new();
    for (blocks, main, cue) in [
        (8, 0, Some(2)),
        (8, 4, Some(2)),
        (8, 4, Some(0)),
        (6, 2, None),
    ] {
        if !expected.is_empty() {
            take.route(main, cue);
        }
        take.play(blocks);
        let first = expected.len();
        for (main_bus, cue_bus) in &buses[first..first + blocks * RoutedTake::BLOCK] {
            let mut frame = [0.0; 6];
            frame[usize::from(main)..][..2].copy_from_slice(main_bus);
            if let Some(cue) = cue {
                frame[usize::from(cue)..][..2].copy_from_slice(cue_bus);
            }
            expected.push(frame);
        }
    }
    let signal = take.signal.clone();
    let (heard, tracks) = take.stop();
    for (index, (heard, expected)) in heard.iter().zip(&expected).enumerate() {
        assert_eq!(heard, expected, "output frame {index}");
    }
    let master: Vec<_> = buses.iter().map(|(main, _)| *main).collect();
    assert_eq!(tracks.len(), 2);
    for (track, expected) in [(2, signal), (3, master)] {
        let (_, recorded) = tracks.iter().find(|(index, _)| *index == track).unwrap();
        assert_eq!(recorded.len(), expected.len());
        for (index, (recorded, expected)) in recorded.iter().zip(&expected).enumerate() {
            assert_eq!(recorded, expected, "track {track}, recorded frame {index}");
        }
    }
}

/// The metronome follows its picker during a take too (PreferencesWindow.Outputs.cs lines 142
/// to 147). A device that does not play the take still waits for its end.
#[test]
fn f0031_the_click_moves_to_cue_during_a_take_and_other_devices_wait() {
    const BLOCKS: usize = 30;
    let root = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":240,"metronomeOn":true},
            "tracks":[{"type":0,"armed":true,"inputFirst":1,"inputWidth":2}]
        }))
        .unwrap();
    let mut take = RoutedTake::start(root.path(), document, BLOCKS);
    take.play(8);
    let click = crate::playback::ClickOutput {
        destination: ndms_engine::ClickDestination::Cue,
        db: 0,
    };
    let device = RoutedTake::DEVICE.to_owned();
    take.app
        .dispatch(Action::SetClickOutput(device, click), &take.ctx);
    take.expect_running();
    let other = || "test:other".to_owned();
    for action in [
        Action::SetOutputPairs(other(), Default::default()),
        Action::SetClickOutput(other(), click),
        Action::OutputBuffer(Some(128)),
    ] {
        take.app.dispatch(action, &take.ctx);
        let notice = take.app.notice.take().expect("a reason to wait");
        assert_eq!(
            notice.message,
            "Finish recording before changing the audio output."
        );
    }
    take.play(BLOCKS - 8);
    let signal = take.signal.clone();
    let (heard, tracks) = take.stop();
    // One beat is 12,000 frames, so the second click starts after the change.
    let loud = |outputs: std::ops::Range<usize>, frames: std::ops::Range<usize>| {
        heard[frames]
            .iter()
            .any(|frame| frame[outputs.clone()].iter().any(|sample| *sample != 0.0))
    };
    let changed = 8 * RoutedTake::BLOCK;
    assert!(loud(0..2, 0..changed) && !loud(2..6, 0..changed));
    assert!(loud(2..4, 12_000..heard.len()));
    assert!(!loud(0..2, changed..heard.len()) && !loud(4..6, changed..heard.len()));
    assert!(tracks == [(0, signal)], "the take is not the input signal");
}
