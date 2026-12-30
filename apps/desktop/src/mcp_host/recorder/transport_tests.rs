// SPDX-License-Identifier: AGPL-3.0-only

use crate::mcp_host::appearance::http_tests::{assert_declined, call, result};
use crate::midi_monitor::{hardware_for_test, poll_hardware_for_test};
use crate::record::{
    RecordingAction,
    stepped::{self, SteppedClock},
};
use crate::{Action, Desktop, Workspace};
use eframe::egui::{self, Context};
use ndms_io::InputWriter;
use ndms_mcp::HostRequestError;
use ndms_project::ProjectDocument;
use ndms_session::{Command, TrackId};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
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
    app.mcp.toolsets = "core,session".into();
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

pub(super) fn text(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"].as_str().unwrap()
}

fn journal(app: &Desktop) -> Option<&Path> {
    app.recording.active_take_journal()
}

pub(super) fn under_review(app: &Desktop) -> bool {
    app.mcp.host.recorder.0.is_some()
}

/// Choose a button in the on-screen review as the owner would.
pub(super) fn choose(app: &mut Desktop, ctx: &Context, choice: &str) {
    click(ctx, choice, |ctx| app.mcp_reviews(ctx));
}

fn click(ctx: &Context, choice: &str, mut show: impl FnMut(&Context)) {
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            &mut show,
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
    answer: impl FnMut(&mut Desktop),
    tick: impl FnMut(&mut Desktop),
) -> Value {
    reviewed_args(app, ctx, (name, json!({})), answer, tick)
}

pub(super) fn reviewed_args(
    app: &mut Desktop,
    ctx: &Context,
    (name, args): (&str, Value),
    mut answer: impl FnMut(&mut Desktop),
    mut tick: impl FnMut(&mut Desktop),
) -> Value {
    let mut answered = false;
    let reply = call(app, ctx, name, args, |app| {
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

#[test]
fn f2195_playback_commands_can_be_allowed_and_withdrawn_while_the_server_runs() {
    let ctx = Context::default();
    let root = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, root.path(), hardware_project());
    app.dispatch(Action::StopMcp, &ctx);
    assert!(!app.mcp.allow_transport);
    app.dispatch(Action::StartMcp, &ctx);
    app.mcp.visible = true;
    let seek = |app: &mut Desktop, beat: f64| {
        let reply = call(app, &ctx, "seek", json!({"beat":beat}), |_| {});
        (reply["result"]["isError"] == false, app.playback.beat)
    };
    let toggle = |app: &mut Desktop| {
        click(&ctx, "Allow playback commands", |ctx| {
            app.mcp_window(ctx, &mut Vec::new())
        });
    };
    assert_eq!(seek(&mut app, 2.0), (false, 0.0));
    toggle(&mut app);
    assert_eq!(seek(&mut app, 2.0), (true, 2.0));
    toggle(&mut app);
    assert_eq!(seek(&mut app, 3.0), (false, 2.0));
    toggle(&mut app);
    app.dispatch(Action::StopMcp, &ctx);
    assert!(!app.mcp.allow_transport);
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
            "remote" => app.remote_event(&ctx, 1, ndms_remote::HostAction::Stop),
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
fn f2195_a_take_follows_a_tempo_edit_and_blocks_every_other_transport_change() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, tmp.path(), hardware_project());
    app.mcp.host.allow_recorder = true;
    let mut input = app.recording.use_synthetic_audio("test", 2);
    result(&call(&mut app, &ctx, "seek", json!({"beat":1.5}), |_| {}));
    let blocked = |app: &mut Desktop| {
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        for (tool, args) in [
            ("play", json!({})),
            ("seek", json!({"beat":6})),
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
            let reason = match tool {
                "play" | "seek" => crate::FINISH_RECORDING,
                _ => BLOCKED,
            };
            assert_eq!(text(&reply), reason, "{tool}: {reply}");
        }
        let state = result(&call(app, &ctx, "get_transport", json!({}), |_| {}));
        assert_eq!(state["playing"], false);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    };
    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    assert!(app.recording.capturing() && journal(&app).is_none());
    blocked(&mut app);
    let early = call(&mut app, &ctx, "set_tempo", json!({"bpm":90}), |_| {});
    assert_eq!(text(&early), BLOCKED, "{early}");
    assert_eq!(app.playback.beat, 1.5);
    app.recording_tick(&ctx);
    let take = journal(&app).unwrap().to_owned();
    push(&mut app, &ctx, &mut input, 0, [0.5, 0.25]);
    blocked(&mut app);
    // The screen changes the tempo under this take, and so does a client. The clip keeps the
    // second that it starts at: Nota EngineTransport.cpp, setBpm.
    result(&call(
        &mut app,
        &ctx,
        "set_tempo",
        json!({"bpm":90}),
        |app| assert!(!under_review(app)),
    ));
    assert_eq!(manifest(&app)["transport"]["bpm"], 90.0);
    push(&mut app, &ctx, &mut input, 1024, [0.25, 0.5]);
    blocked(&mut app);
    assert_eq!(journal(&app), Some(take.as_path()));
    result(&reviewed(&mut app, &ctx, "stop", "Approve stop"));
    let clip = &manifest(&app)["tracks"][0]["audioClips"][0];
    assert_eq!(clip["startBeat"], 1.5 * 90.0 / 120.0);
    assert_eq!(clip["lengthFrames"], 2048);
    let landed = app.workspace.as_ref().unwrap().session.stamp();
    result(&call(&mut app, &ctx, "seek", json!({"beat":6}), |_| {}));
    assert_eq!(app.playback.beat, 6.0);
    // Without a take, Stop answers at once and stays where the seek went (Transport.h:41).
    app.playback.beat = 9.0;
    for _ in 0..2 {
        result(&call(&mut app, &ctx, "stop", json!({}), |app| {
            assert!(!under_review(app))
        }));
        assert_eq!(app.playback.beat, 6.0);
    }
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), landed);
}

// Transport.cs:68 and EngineAutomationWrite.cpp:187.
#[test]
fn f2195_set_tempo_writes_the_tempo_lane_only_while_auto_rec_plays() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, tmp.path(), ProjectDocument::new());
    let set = |app: &mut Desktop, bpm: f64, beat| {
        app.playback.playing = beat > 0.0;
        app.playback.beat = beat;
        result(&call(app, &ctx, "set_tempo", json!({"bpm":bpm}), |_| {}));
    };
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    set(&mut app, 100.0, 0.0);
    let stopped = manifest(&app).clone();
    assert_eq!(stopped["transport"]["bpm"], 100.0);
    assert!(
        stopped["master"]["automation"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );

    set(&mut app, 90.0, 2.0);
    let written = manifest(&app);
    assert_eq!(written["transport"]["bpm"], 100.0);
    assert_eq!(written["master"]["automation"][0]["target"], 6);
    let points = written["master"]["automation"][0]["points"]
        .as_array()
        .unwrap();
    let points: Vec<_> = points
        .iter()
        .map(|point| [&point["beat"], &point["value"]].map(|value| value.as_f64().unwrap()))
        .collect();
    assert_eq!(points, [[0.0, 100.0], [2.0, 100.0], [2.0, 90.0]]);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), &stopped);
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
    // Nota ea4778c2 fills lost input with silence and lands the take
    // (recording/EngineRecording.cpp 351-358), so force a recovery issue that requires review.
    app.recording.test_prevent_auto_apply();
    let reply = reviewed(&mut app, &ctx, "stop", "Approve stop");
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(text(&reply), HostRequestError::TakeNotAdded.message());
    assert!(!app.recording.capturing() && !app.playback.playing);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), before);
    assert!(!session.can_undo());
    assert!(!ndms_recording::recover(&take).unwrap().takes().is_empty());
}

/// Play one block, then advance the input and the recorder by one desktop frame.
fn frame(app: &mut Desktop, ctx: &Context, clock: &mut SteppedClock) {
    clock.step();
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
        .record_gamepad_notes(stepped::host_time(), vec![], false);
    app.recording_tick(ctx);
}

fn frames_until(
    app: &mut Desktop,
    ctx: &Context,
    clock: &mut SteppedClock,
    ready: impl Fn(&mut Desktop) -> bool,
) {
    for _ in 0..2_500 {
        if ready(app) {
            return;
        }
        frame(app, ctx, clock);
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("still waiting: {:?}", app.playback.error);
}

fn play_note(app: &mut Desktop, ctx: &Context, clock: &mut SteppedClock, pitch: u8) {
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
        let now = stepped::host_time();
        app.recording
            .record_gamepad_notes(now, vec![(now, kind)], false);
        frame(app, ctx, clock);
    }
}

fn midi_project() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "sceneCount":3,
            "session":{"launchQuant":0},
            "tracks":vec![json!({"type":1,"armed":true,"instrument":{"kind":0}}); 3]
        }))
        .unwrap()
}

/// Record one note into a slot on each of three tracks.
fn roll_slots(ctx: &Context, root: &Path) -> (Desktop, [TrackId; 3], SteppedClock) {
    let (mut app, tracks, mut clock) = roll_silent_slots(ctx, root);
    play_note(&mut app, ctx, &mut clock, 61);
    (app, tracks, clock)
}

/// Record a slot on each of three tracks against a transport that moves with the frames.
fn roll_silent_slots(ctx: &Context, root: &Path) -> (Desktop, [TrackId; 3], SteppedClock) {
    let mut app = start(ctx, root, midi_project());
    app.mcp.host.allow_recorder = true;
    let session = &app.workspace.as_ref().unwrap().session;
    let tracks = [0, 1, 2].map(|index| session.track_id(index).unwrap());
    let mut clock = SteppedClock::connect(&mut app);
    app.playback.play_recording_test_clock();
    frames_until(&mut app, ctx, &mut clock, |app| {
        app.playback
            .slot_recording_clock(&app.workspace.as_ref().unwrap().session)
            .is_some()
    });
    for (scene, track) in tracks.into_iter().enumerate() {
        app.recording_action(RecordingAction::RecordSlot { track, scene }, ctx);
    }
    assert_eq!(app.recording.active_take_journals().count(), 3);
    frames_until(&mut app, ctx, &mut clock, |app| {
        app.recording
            .slot_indicators()
            .all(|(_, _, pending)| !pending)
    });
    (app, tracks, clock)
}

/// The pitch recorded into each track's only slot, or `None` for a track without one.
fn slot_pitches(app: &Desktop) -> Vec<Option<u64>> {
    manifest(app)["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(scene, track)| {
            let slots = track["sessionSlots"].as_array()?;
            assert_eq!(slots.len(), 1);
            assert_eq!(slots[0]["scene"], scene);
            slots[0]["notes"][0]["pitch"].as_u64()
        })
        .collect()
}

pub(super) fn reply_stamp(reply: &Value) -> &Value {
    &reply["result"]["_meta"]["ndms.dev/projectStamp"]
}

pub(super) fn stamp(app: &Desktop) -> Value {
    json!(app.workspace.as_ref().unwrap().session.stamp())
}

#[test]
fn f2195_stop_halts_playback_and_lands_every_session_slot_like_the_button() {
    let ctx = Context::default();
    for surface in ["screen", "mcp"] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut app, _, mut clock) = roll_slots(&ctx, tmp.path());
        if surface == "screen" {
            app.dispatch(Action::Stop, &ctx);
            settle(&mut app, |app| frame(app, &ctx, &mut clock));
        } else {
            let reply = reviewed_with(
                &mut app,
                &ctx,
                "stop",
                |app| choose(app, &ctx, "Approve stop"),
                |app| frame(app, &ctx, &mut clock),
            );
            assert!(result(&reply).is_null());
            assert_eq!(*reply_stamp(&reply), stamp(&app));
            assert!(!app.recording.capturing());
        }
        assert!(!app.playback.playing, "{surface}");
        assert_eq!(slot_pitches(&app), [Some(61); 3], "{surface}");
        let landed = manifest(&app).clone();
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(manifest(&app), midi_project().manifest(), "{surface}");
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(manifest(&app), &landed, "{surface}");
    }
}

#[test]
fn f2195_recording_stops_answer_once_every_take_they_end_is_in_the_project() {
    let ctx = Context::default();
    for tool in ["stop_session_record", "stop_session_record_slot"] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut app, tracks, mut clock) = roll_slots(&ctx, tmp.path());
        let one = tool == "stop_session_record_slot";
        let args = if one {
            json!({"trackId":tracks[1]})
        } else {
            json!({})
        };
        let reply = reviewed_args(
            &mut app,
            &ctx,
            (tool, args),
            |app| choose(app, &ctx, "Approve stop"),
            |app| frame(app, &ctx, &mut clock),
        );
        assert!(result(&reply).is_null());
        assert_eq!(*reply_stamp(&reply), stamp(&app), "{tool}");
        assert_eq!(app.recording.capturing(), one, "{tool}");
        assert!(app.playback.playing, "{tool}");
        let expected = if one {
            [None, Some(61), None]
        } else {
            [Some(61); 3]
        };
        assert_eq!(slot_pitches(&app), expected, "{tool}");
        app.dispatch(Action::Stop, &ctx);
        settle(&mut app, |app| frame(app, &ctx, &mut clock));
        assert_eq!(slot_pitches(&app), [Some(61); 3], "{tool}");
    }
}

#[test]
fn f2195_a_take_ended_on_screen_during_the_review_lands_once_and_outdates_the_request() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, tmp.path(), hardware_project());
    app.mcp.host.allow_recorder = true;
    let mut input = roll_input(&mut app, &ctx);
    push(&mut app, &ctx, &mut input, 0, [0.125; 2]);
    let reply = reviewed_with(
        &mut app,
        &ctx,
        "stop",
        |app| {
            app.dispatch(Action::Stop, &ctx);
            settle(app, |app| app.recording_tick(&ctx));
            let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
            assert!(!under_review(app));
        },
        |app| app.recording_tick(&ctx),
    );
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let landed = stamp(&app);
    let clips = |app: &Desktop| manifest(app)["tracks"][0]["audioClips"].clone();
    assert_eq!(clips(&app).as_array().unwrap().len(), 1);
    // Nothing is left to approve, so the client's next Stop goes straight through.
    let again = call(&mut app, &ctx, "stop", json!({}), |app| {
        assert!(!under_review(app))
    });
    assert!(result(&again).is_null());
    assert_eq!(*reply_stamp(&again), landed);
    app.dispatch(Action::Undo, &ctx);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2195_closing_the_server_drops_a_review_but_never_a_take() {
    let ctx = Context::default();
    for approved in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = start(&ctx, tmp.path(), hardware_project());
        app.mcp.host.allow_recorder = true;
        let mut input = roll_input(&mut app, &ctx);
        push(&mut app, &ctx, &mut input, 0, [0.125; 2]);
        let take = journal(&app).unwrap().to_owned();
        let address = app.mcp.server.as_ref().unwrap().local_addr();
        app.sync_mcp_grants().unwrap();
        let client = std::thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(address).unwrap();
            let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"stop","arguments":{}}}"#;
            write!(stream, "POST /mcp HTTP/1.1\r\nHost: {address}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut reply = String::new();
            let _ = stream.read_to_string(&mut reply);
            reply
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !under_review(&app) {
            assert!(Instant::now() < deadline);
            app.tick_mcp(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        if approved {
            choose(&mut app, &ctx, "Approve stop");
        }
        app.dispatch(Action::StopMcp, &ctx);
        assert!(!client.join().unwrap().contains(r#""isError":false"#));
        let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
        assert!(!under_review(&app));
        if !approved {
            assert_eq!(journal(&app), Some(take.as_path()));
            assert!(app.recording.can_stop());
            push(&mut app, &ctx, &mut input, 1024, [0.25; 2]);
            app.dispatch(Action::Stop, &ctx);
        }
        settle(&mut app, |app| app.recording_tick(&ctx));
        let clips = &manifest(&app)["tracks"][0]["audioClips"];
        assert_eq!(clips.as_array().unwrap().len(), 1);
        let frames = if approved { 1024 } else { 2048 };
        assert_eq!(clips[0]["lengthFrames"], frames);
    }
}

/// Record MIDI from the stopped transport.
fn roll_midi(ctx: &Context, root: &Path) -> (Desktop, SteppedClock) {
    let mut app = start(ctx, root, midi_project());
    app.mcp.host.allow_recorder = true;
    let workspace = app.workspace.as_mut().unwrap();
    workspace.assets.validation = Some(Ok(48_000 * 60));
    let mut clock = SteppedClock::connect(&mut app);
    app.dispatch(Action::Recording(RecordingAction::Start), ctx);
    frames_until(&mut app, ctx, &mut clock, |app| {
        app.recording.can_retry_take() && app.playback.beat > 0.1
    });
    (app, clock)
}

fn stop_loses_nothing(app: &mut Desktop, ctx: &Context, tick: impl FnMut(&mut Desktop)) {
    let before = stamp(app);
    let reply = reviewed_with(
        app,
        ctx,
        "stop",
        |app| choose(app, ctx, "Approve stop"),
        tick,
    );
    assert!(result(&reply).is_null());
    assert_eq!(*reply_stamp(&reply), before);
    assert_eq!(stamp(app), before);
    assert!(!app.recording.capturing() && !app.playback.playing);
}

#[test]
fn f2195_stopping_an_audio_take_without_input_is_no_loss() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut app = start(&ctx, tmp.path(), hardware_project());
    app.mcp.host.allow_recorder = true;
    let _input = roll_input(&mut app, &ctx);
    stop_loses_nothing(&mut app, &ctx, |app| app.recording_tick(&ctx));
}

#[test]
fn f2195_stopping_slots_without_notes_is_no_loss() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, _, mut clock) = roll_silent_slots(&ctx, tmp.path());
    stop_loses_nothing(&mut app, &ctx, |app| frame(app, &ctx, &mut clock));
}

#[test]
fn f2195_stopping_a_midi_take_without_notes_is_no_loss() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut clock) = roll_midi(&ctx, tmp.path());
    stop_loses_nothing(&mut app, &ctx, |app| frame(app, &ctx, &mut clock));
}

#[test]
fn f2195_stop_reports_a_lost_midi_take_after_its_count_in() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, mut clock) = roll_midi(&ctx, tmp.path());
    play_note(&mut app, &ctx, &mut clock, 64);
    let before = stamp(&app);
    let reply = reviewed_with(
        &mut app,
        &ctx,
        "stop",
        |app| {
            std::fs::remove_dir_all(journal(app).unwrap()).unwrap();
            choose(app, &ctx, "Approve stop");
        },
        |app| frame(app, &ctx, &mut clock),
    );
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(text(&reply), HostRequestError::TakeNotAdded.message());
    assert_eq!(stamp(&app), before);
}

#[test]
fn f2228_a_session_stop_gives_the_owner_time_to_read_the_review() {
    let ctx = Context::default();
    let tmp = tempfile::tempdir().unwrap();
    let (mut app, _, mut clock) = roll_slots(&ctx, tmp.path());
    app.mcp.host.launch = true;
    let mut shown = None;
    let reply = call(&mut app, &ctx, "stop_all_session", json!({}), |app| {
        // Past the time an unreviewed Session command may take.
        if under_review(app)
            && shown.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(6500)
        {
            choose(app, &ctx, "Approve stop");
        }
        frame(app, &ctx, &mut clock);
    });
    assert!(shown.is_some());
    assert!(result(&reply).is_null());
    settle(&mut app, |app| frame(app, &ctx, &mut clock));
    assert_eq!(slot_pitches(&app), [Some(61); 3]);
}

#[test]
fn f2195_stop_reports_a_slot_that_was_lost_beside_one_that_landed() {
    let ctx = Context::default();
    for tool in ["stop", "stop_session_record"] {
        for lost in 0..3 {
            let tmp = tempfile::tempdir().unwrap();
            let (mut app, _, mut clock) = roll_slots(&ctx, tmp.path());
            // A take that notices the loss before the stop has already ended, and the stop
            // answers for the others alone. Lose the journal while the approval is given.
            let reply = reviewed_with(
                &mut app,
                &ctx,
                tool,
                |app| {
                    let journal = app.recording.active_take_journals().nth(lost).unwrap();
                    // The take can still add a file while the others go.
                    while let Err(error) = std::fs::remove_dir_all(journal) {
                        assert_eq!(error.kind(), std::io::ErrorKind::DirectoryNotEmpty);
                    }
                    choose(app, &ctx, "Approve stop");
                },
                |app| frame(app, &ctx, &mut clock),
            );
            assert_eq!(reply["result"]["isError"], true, "{tool} {lost}: {reply}");
            assert_eq!(text(&reply), HostRequestError::TakeNotAdded.message());
            assert_eq!(*reply_stamp(&reply), stamp(&app));
            let mut expected = [Some(61); 3];
            expected[lost] = None;
            assert_eq!(slot_pitches(&app), expected, "{tool}");
        }
    }
}

#[test]
fn f2195_an_arm_button_pressed_during_the_take_does_not_answer_for_it() {
    let ctx = Context::default();
    for skipped in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let mut document = hardware_project().manifest().clone();
        document["tracks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":1,"instrument":{"kind":0}}));
        let document = ProjectDocument::new().with_manifest(document).unwrap();
        let mut app = start(&ctx, tmp.path(), document);
        app.mcp.host.allow_recorder = true;
        let mut input = roll_input(&mut app, &ctx);
        push(&mut app, &ctx, &mut input, 0, [0.125; 2]);
        if skipped {
            // Nota ea4778c2 lands a gap with silence (recording/EngineRecording.cpp 351-358);
            // force a recovery issue that requires owner review so Stop returns TakeNotAdded.
            app.recording.test_prevent_auto_apply();
        }
        let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
        let stamp_before = app.workspace.as_ref().unwrap().session.stamp();
        app.dispatch(
            Action::PanelCommands(stamp_before, vec![Command::SetArmed { track, value: true }]),
            &ctx,
        );
        assert!(manifest(&app)["tracks"][1]["armed"].is_null());
        let reply = reviewed(&mut app, &ctx, "stop", "Approve stop");
        assert_eq!(reply["result"]["isError"], skipped, "{reply}");
        if skipped {
            assert_eq!(text(&reply), HostRequestError::TakeNotAdded.message());
        }
        assert_eq!(*reply_stamp(&reply), stamp(&app));
        assert_eq!(manifest(&app)["tracks"][1]["armed"], true);
        let clips = &manifest(&app)["tracks"][0]["audioClips"];
        assert_eq!(clips.as_array().map_or(0, Vec::len), usize::from(!skipped));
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
    let mut clock = SteppedClock::connect(&mut app);
    let mut transport = |app: &mut Desktop, name, args| {
        result(&call(app, &ctx, name, args, |app| {
            assert!(!under_review(app));
            frame(app, &ctx, &mut clock);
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
    frames_until(&mut app, &ctx, &mut clock, |app| app.playback.beat >= 16.0);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    app.dispatch(Action::Recording(RecordingAction::Start), &ctx);
    frames_until(&mut app, &ctx, &mut clock, |app| {
        journal(app).is_some() && app.recording.can_retry_take()
    });
    let from = app.playback.beat;
    frames_until(&mut app, &ctx, &mut clock, |app| {
        app.playback.beat > from + 0.25
    });
    play_note(&mut app, &ctx, &mut clock, 64);
    let reply = reviewed_with(
        &mut app,
        &ctx,
        "stop",
        |app| choose(app, &ctx, "Approve stop"),
        |app| frame(app, &ctx, &mut clock),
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
