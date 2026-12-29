// SPDX-License-Identifier: AGPL-3.0-only

use crate::mcp_host::appearance::http_tests::{assert_declined, call, result};
use crate::midi_monitor::{hardware_for_test, poll_hardware_for_test};
use crate::{Action, Desktop, Workspace, record::RecordingAction};
use eframe::egui::{self, Context};
use ndms_io::InputWriter;
use ndms_mcp::HostRequestError;
use ndms_project::ProjectDocument;
use ndms_session::Command;
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};

const UNAVAILABLE: &str = "The requested operation is unavailable in the project owner";
const BLOCKED: &str =
    "Only reads, Session playback and recording controls are available during an active take";

fn start(ctx: &Context, root: &Path, document: ProjectDocument) -> Desktop {
    crate::theme::install_offscreen(ctx, false);
    ctx.enable_accesskit();
    let mut app = Desktop::empty(Some(root), vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.mcp.port = 0;
    app.mcp.toolsets = "core".into();
    app.mcp.allow_transport = true;
    app.dispatch(Action::StartMcp, ctx);
    app.recording.use_test_recording_input(root);
    app
}

fn manifest(app: &Desktop) -> &Value {
    app.workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
}

fn text(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"].as_str().unwrap()
}

fn journal(app: &Desktop) -> Option<&Path> {
    app.recording.active_take_journal()
}

fn under_review(app: &Desktop) -> bool {
    app.mcp.host.recorder.0.is_some()
}

/// Choose a button in the on-screen review as the owner would.
pub(super) fn choose(app: &mut Desktop, ctx: &Context, choice: &str) {
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| app.mcp_reviews(ctx),
        )
    };
    frame(vec![]);
    let target = frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(id, node)| (node.label() == Some(choice)).then_some(id))
        .unwrap_or_else(|| panic!("Missing {choice}"));
    frame(vec![egui::Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target,
            data: None,
        },
    )]);
}

/// Answer one request, then run `tick` until the client has its reply.
fn reviewed_with(
    app: &mut Desktop,
    ctx: &Context,
    name: &str,
    mut answer: impl FnMut(&mut Desktop),
    mut tick: impl FnMut(&mut Desktop),
) -> Value {
    let mut answered = false;
    let reply = call(app, ctx, name, json!({}), |app| {
        if !answered && under_review(app) {
            answer(app);
            answered = true;
        }
        tick(app);
    });
    assert!(answered, "{name} did not reach owner review: {reply}");
    reply
}

fn reviewed(app: &mut Desktop, ctx: &Context, name: &str, choice: &str) -> Value {
    reviewed_with(
        app,
        ctx,
        name,
        |app| choose(app, ctx, choice),
        |app| app.recording_tick(ctx),
    )
}

fn hardware_project() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "uid":"732bc579-e7a3-4bf4-abef-71d83adf06f9",
            "transport":{"bpm":120},
            "tracks":[{"type":0,"armed":true,"inputFirst":1,"inputWidth":2}]
        }))
        .unwrap()
}

/// Record the synthetic stereo input from beat 1.5.
fn roll_input(app: &mut Desktop, ctx: &Context) -> InputWriter {
    let input = app.recording.use_synthetic_audio("test", 2);
    result(&call(app, ctx, "seek", json!({"beat":1.5}), |_| {}));
    app.dispatch(Action::Recording(RecordingAction::Start), ctx);
    app.recording_tick(ctx);
    assert!(journal(app).is_some(), "the synthetic take did not start");
    input
}

fn push(app: &mut Desktop, ctx: &Context, input: &mut InputWriter, position: i64, frame: [f32; 2]) {
    input.push(position, 1_000_000, &frame.repeat(1024));
    app.recording_tick(ctx);
}

fn settle(app: &mut Desktop, mut tick: impl FnMut(&mut Desktop)) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.recording.capturing() {
        assert!(Instant::now() < deadline, "the take did not finish");
        tick(app);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn f2195_stop_needs_both_grants_and_review_then_commits_the_input_take() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = hardware_project();
    let mut app = start(&ctx, tmp.path(), document.clone());
    let mut input = roll_input(&mut app, &ctx);
    let take = journal(&app).unwrap().to_owned();
    push(&mut app, &ctx, &mut input, 0, [0.125, -0.25]);
    let denied = call(&mut app, &ctx, "stop", json!({}), |app| {
        assert!(!under_review(app))
    });
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    app.mcp.host.allow_recorder = true;
    assert_declined(&reviewed(&mut app, &ctx, "stop", "Decline"));
    assert_eq!(journal(&app), Some(take.as_path()));
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    push(&mut app, &ctx, &mut input, 1024, [0.25, -0.5]);
    let reply = reviewed(&mut app, &ctx, "stop", "Approve stop");
    assert!(result(&reply).is_null());
    assert!(!app.recording.capturing());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        reply["result"]["_meta"]["ndms.dev/projectStamp"],
        json!(session.stamp())
    );
    let clip = &session.document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(clip["startBeat"], 1.5);
    assert_eq!(clip["lengthFrames"], 2048);
    let saved = tmp.path().join("saved.nota");
    assert!(app.save_to(&ctx, &saved, false));
    // Saving moves the take from its recovery journal into the project.
    let after = manifest(&app).clone();
    let clip = &after["tracks"][0]["audioClips"][0];
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert_eq!(reopened.manifest()["tracks"], after["tracks"]);
    let audio = ndms_media::Audio::read(&saved.join(clip["sample"].as_str().unwrap())).unwrap();
    assert_eq!(
        audio.frames,
        [vec![[0.125, -0.25]; 1024], vec![[0.25, -0.5]; 1024]].concat()
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app)["tracks"], document.manifest()["tracks"]);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(manifest(&app), &after);
}

#[test]
fn f2195_every_stop_surface_lands_the_same_take_and_keeps_earlier_history() {
    let ctx = Context::default();
    let mut outcomes = Vec::new();
    for surface in ["screen", "controller", "remote", "mcp"] {
        let tmp = tempfile::tempdir().unwrap();
        let document = hardware_project();
        let mut app = start(&ctx, tmp.path(), document.clone());
        app.mcp.host.allow_recorder = true;
        let original = manifest(&app).clone();
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.5 }]),
            &ctx,
        );
        let edited = manifest(&app).clone();
        assert_ne!(edited, original);
        let mut input = roll_input(&mut app, &ctx);
        push(&mut app, &ctx, &mut input, 0, [0.125, -0.25]);
        match surface {
            "screen" => app.dispatch(Action::Stop, &ctx),
            // The Stop key of a Mackie control surface, from its raw MIDI bytes.
            "controller" => {
                let (mut surface, _) = hardware_for_test(document.manifest().clone());
                std::mem::swap(&mut app.midi_monitor, &mut surface.midi_monitor);
                poll_hardware_for_test(&mut app, &ctx, &[[0x90, 93, 127], [0x90, 93, 0]], false);
            }
            "remote" => app.remote_event(&ctx, ndms_remote::HostAction::Stop),
            _ => {
                let reply = reviewed(&mut app, &ctx, "stop", "Approve stop");
                assert!(result(&reply).is_null());
            }
        }
        settle(&mut app, |app| app.recording_tick(&ctx));
        let landed = manifest(&app).clone();
        let mut clip = landed["tracks"][0]["audioClips"][0].clone();
        let sample = clip.as_object_mut().unwrap().remove("sample").unwrap();
        let audio = ndms_media::Audio::read(Path::new(sample.as_str().unwrap())).unwrap();
        assert_eq!(audio.frames, vec![[0.125, -0.25]; 1024], "{surface}");
        outcomes.push((clip, app.playback.beat, app.playback.playing));
        for expected in [&edited, &original] {
            app.dispatch(Action::Undo, &ctx);
            assert_eq!(manifest(&app), expected, "{surface}");
        }
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
        for expected in [&edited, &landed] {
            app.dispatch(Action::Redo, &ctx);
            assert_eq!(manifest(&app), expected, "{surface}");
        }
    }
    assert!(
        outcomes.windows(2).all(|pair| pair[0] == pair[1]),
        "{outcomes:?}"
    );
}

#[test]
fn f2195_recording_blocks_every_other_transport_change_until_the_take_ends() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, tmp.path(), hardware_project());
    app.mcp.host.allow_recorder = true;
    let mut input = app.recording.use_synthetic_audio("test", 2);
    result(&call(&mut app, &ctx, "seek", json!({"beat":1.5}), |_| {}));
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let blocked = |app: &mut Desktop| {
        for (tool, args) in [
            ("play", json!({})),
            ("seek", json!({"beat":6})),
            ("set_tempo", json!({"bpm":90})),
            ("set_metronome", json!({"enabled":true})),
            (
                "set_loop",
                json!({"enabled":true, "startBeat":0, "endBeat":4}),
            ),
            (
                "set_time_signature",
                json!({"numerator":3, "denominator":4}),
            ),
        ] {
            let reply = call(app, &ctx, tool, args, |app| assert!(!under_review(app)));
            assert_eq!(text(&reply), BLOCKED, "{tool}: {reply}");
        }
        let state = result(&call(app, &ctx, "get_transport", json!({}), |_| {}));
        assert_eq!(state["playing"], false);
        assert_eq!(state["positionBeats"], 1.5);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    };
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    assert!(app.recording.capturing() && journal(&app).is_none());
    blocked(&mut app);
    app.recording_tick(&ctx);
    let take = journal(&app).unwrap().to_owned();
    push(&mut app, &ctx, &mut input, 0, [0.5, 0.25]);
    blocked(&mut app);
    assert_eq!(journal(&app), Some(take.as_path()));
    result(&reviewed(&mut app, &ctx, "stop", "Approve stop"));
    let landed = app.workspace.as_ref().unwrap().session.stamp();
    result(&call(&mut app, &ctx, "seek", json!({"beat":6}), |_| {}));
    assert_eq!(app.playback.beat, 6.0);
    // Without a take, Stop answers at once and a second one returns to the start.
    result(&call(&mut app, &ctx, "stop", json!({}), |app| {
        assert!(!under_review(app))
    }));
    assert_eq!(app.playback.beat, 0.0);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), landed);
}

#[test]
fn f2195_a_withdrawn_or_outdated_approval_cannot_stop_a_take() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, tmp.path(), hardware_project());
    app.mcp.host.allow_recorder = true;
    let mut input = roll_input(&mut app, &ctx);
    push(&mut app, &ctx, &mut input, 0, [0.125; 2]);
    let first = journal(&app).unwrap().to_owned();
    let revoked = reviewed_with(
        &mut app,
        &ctx,
        "stop",
        |app| app.mcp.host.allow_recorder = false,
        |app| app.recording_tick(&ctx),
    );
    assert_eq!(revoked["result"]["isError"], true, "{revoked}");
    assert!(!under_review(&app));
    assert_eq!(journal(&app), Some(first.as_path()));

    app.mcp.host.allow_recorder = true;
    let mut second = None;
    let outdated = reviewed_with(
        &mut app,
        &ctx,
        "stop",
        |app| {
            app.dispatch(Action::Recording(RecordingAction::RetryTake), &ctx);
            while journal(app).is_none_or(|take| take == first) {
                app.recording_tick(&ctx);
            }
            second = journal(app).map(Path::to_owned);
            let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
        },
        |app| app.recording_tick(&ctx),
    );
    assert_eq!(text(&outdated), UNAVAILABLE);
    assert_eq!(journal(&app), second.as_deref());
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    app.dispatch(Action::StopMcp, &ctx);
    assert_eq!(journal(&app), second.as_deref());
    push(&mut app, &ctx, &mut input, 1024, [0.75; 2]);
    app.dispatch(Action::Stop, &ctx);
    settle(&mut app, |app| app.recording_tick(&ctx));
    let clips = manifest(&app)["tracks"][0]["audioClips"]
        .as_array()
        .unwrap();
    assert_eq!(clips.len(), 1);
    let audio = ndms_media::Audio::read(Path::new(clips[0]["sample"].as_str().unwrap())).unwrap();
    assert_eq!(audio.frames, vec![[0.75; 2]; 1024]);
}

#[test]
fn f2195_stop_while_the_input_is_still_opening_cancels_the_start() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, tmp.path(), hardware_project());
    app.mcp.host.allow_recorder = true;
    let mut input = app.recording.use_synthetic_audio("test", 2);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    let reply = reviewed_with(
        &mut app,
        &ctx,
        "stop",
        |app| choose(app, &ctx, "Approve stop"),
        |_| {},
    );
    assert!(result(&reply).is_null());
    push(&mut app, &ctx, &mut input, 0, [0.5; 2]);
    assert!(!app.recording.busy());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    // An approval given for the pending start does not reach the take that follows it.
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    let late = reviewed_with(
        &mut app,
        &ctx,
        "stop",
        |app| {
            app.recording_tick(&ctx);
            let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
        },
        |_| {},
    );
    assert_eq!(text(&late), UNAVAILABLE);
    assert!(journal(&app).is_some());
}

#[test]
fn f2195_stop_reports_a_take_that_could_not_be_added() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, tmp.path(), hardware_project());
    app.mcp.host.allow_recorder = true;
    let mut input = roll_input(&mut app, &ctx);
    let take = journal(&app).unwrap().to_owned();
    let before = app.workspace.as_ref().unwrap().session.stamp();
    push(&mut app, &ctx, &mut input, 0, [0.125; 2]);
    // The device skipped 1,024 frames, so the owner has to review this take.
    push(&mut app, &ctx, &mut input, 2048, [0.25; 2]);
    let reply = reviewed(&mut app, &ctx, "stop", "Approve stop");
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(text(&reply), HostRequestError::TakeNotAdded.message());
    assert!(!app.recording.capturing() && !app.playback.playing);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), before);
    assert!(!session.can_undo());
    assert!(!ndms_recording::recover(&take).unwrap().takes().is_empty());
}

/// Advance the software output, its input and the recorder by one desktop frame.
fn frame(app: &mut Desktop, ctx: &Context) {
    let ws = app.workspace.as_mut().unwrap();
    let end = ws.end_beat();
    app.playback.tick(
        ctx,
        &mut ws.session,
        &ws.song.tempo,
        end,
        crate::playback::RecordingActivity {
            transport: true,
            strata: false,
        },
        |_| {},
    );
    app.recording
        .record_gamepad_notes(ndms_io::midi_host_time(), vec![], false);
    app.recording_tick(ctx);
}

fn frames_until(app: &mut Desktop, ctx: &Context, ready: impl Fn(&mut Desktop) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready(app) {
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
        frame(app, ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn play_note(app: &mut Desktop, ctx: &Context, pitch: u8) {
    use ndms_midi::MidiEventKind;
    for kind in [
        MidiEventKind::NoteOn {
            pitch,
            velocity: 0.75,
            note_id: 17,
        },
        MidiEventKind::NoteOff {
            pitch,
            velocity: 0,
            note_id: 17,
        },
    ] {
        let now = ndms_io::midi_host_time();
        app.recording
            .record_gamepad_notes(now, vec![(now, kind)], false);
        std::thread::sleep(Duration::from_millis(8));
        frame(app, ctx);
    }
}

fn midi_project() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "sceneCount":2,
            "session":{"launchQuant":0},
            "tracks":vec![json!({"type":1,"armed":true,"instrument":{"kind":0}}); 2]
        }))
        .unwrap()
}

#[test]
fn f2195_stop_halts_playback_and_lands_every_session_slot_like_the_button() {
    let ctx = Context::default();
    for surface in ["screen", "mcp"] {
        let tmp = tempfile::tempdir().unwrap();
        let document = midi_project();
        let mut app = start(&ctx, tmp.path(), document.clone());
        app.mcp.host.allow_recorder = true;
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks = [0, 1].map(|index| session.track_id(index).unwrap());
        app.playback.connect_recording_test_clock(session);
        app.playback.play_recording_test_clock();
        frames_until(&mut app, &ctx, |app| {
            app.playback
                .slot_recording_clock(&app.workspace.as_ref().unwrap().session)
                .is_some()
        });
        for (scene, track) in tracks.into_iter().enumerate() {
            app.recording_action(RecordingAction::RecordSlot { track, scene }, &ctx);
        }
        assert_eq!(app.recording.active_take_journals().count(), 2);
        frames_until(&mut app, &ctx, |app| {
            app.recording
                .slot_indicators()
                .all(|(_, _, pending)| !pending)
        });
        play_note(&mut app, &ctx, 61);
        if surface == "screen" {
            app.dispatch(Action::Stop, &ctx);
        } else {
            let before = app.workspace.as_ref().unwrap().session.stamp();
            let reply = reviewed_with(
                &mut app,
                &ctx,
                "stop",
                |app| choose(app, &ctx, "Approve stop"),
                |app| frame(app, &ctx),
            );
            assert!(result(&reply).is_null());
            assert_ne!(
                reply["result"]["_meta"]["ndms.dev/projectStamp"],
                json!(before)
            );
        }
        settle(&mut app, |app| frame(app, &ctx));
        assert!(!app.playback.playing, "{surface}");
        let landed = manifest(&app).clone();
        for (scene, track) in landed["tracks"].as_array().unwrap().iter().enumerate() {
            let slots = track["sessionSlots"].as_array().unwrap();
            assert_eq!(slots.len(), 1, "{surface}");
            assert_eq!(slots[0]["scene"], scene);
            assert_eq!(slots[0]["notes"][0]["pitch"], 61);
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(manifest(&app), document.manifest(), "{surface}");
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(manifest(&app), &landed, "{surface}");
    }
}

#[test]
fn f2195_client_starts_playback_and_ends_the_take_recorded_over_it() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[
                {"type":1,"armed":true,"instrument":{"kind":0}},
                {"type":1,"midiClips":[{"startBeat":0,"lengthBeats":64,"notes":[]}]}
            ]
        }))
        .unwrap();
    let mut app = start(&ctx, tmp.path(), document.clone());
    app.mcp.host.allow_recorder = true;
    let workspace = app.workspace.as_mut().unwrap();
    workspace.assets.validation = Some(Ok(48_000 * 60));
    app.playback
        .prepare_test_output(&ctx, &workspace.session, None)
        .unwrap();
    frames_until(&mut app, &ctx, |app| !app.playback.preparing);
    let transport = |app: &mut Desktop, name, args| {
        result(&call(app, &ctx, name, args, |app| {
            assert!(!under_review(app));
            frame(app, &ctx);
        }))
    };
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    transport(&mut app, "seek", json!({"beat":4}));
    transport(&mut app, "play", json!({}));
    // Unlike the space bar, a repeated Play does not stop.
    transport(&mut app, "play", json!({}));
    let state = transport(&mut app, "get_transport", json!({}));
    assert_eq!(state["playing"], true);
    assert!(state["positionBeats"].as_f64().unwrap() >= 4.0);
    transport(&mut app, "seek", json!({"beat":16}));
    frames_until(&mut app, &ctx, |app| app.playback.beat >= 16.0);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    frames_until(&mut app, &ctx, |app| {
        journal(app).is_some() && app.recording.can_retry_take()
    });
    let from = app.playback.beat;
    frames_until(&mut app, &ctx, |app| app.playback.beat > from + 0.25);
    play_note(&mut app, &ctx, 64);
    let reply = reviewed_with(
        &mut app,
        &ctx,
        "stop",
        |app| choose(app, &ctx, "Approve stop"),
        |app| frame(app, &ctx),
    );
    assert!(result(&reply).is_null());
    assert!(!app.playback.playing);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        reply["result"]["_meta"]["ndms.dev/projectStamp"],
        json!(session.stamp())
    );
    let landed = manifest(&app).clone();
    let clip = &landed["tracks"][0]["midiClips"][0];
    assert!(clip["startBeat"].as_f64().unwrap() >= 16.0, "{clip}");
    assert_eq!(clip["notes"][0]["pitch"], 64);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), document.manifest());
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(manifest(&app), &landed);
}
