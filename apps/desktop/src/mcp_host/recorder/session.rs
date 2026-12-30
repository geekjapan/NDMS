// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::mcp_host::appearance::http_tests::{self, result};
use crate::record::RecordingAction;
use crate::studio::StudioPlayback;
use crate::{Action, Desktop};
use ndms_project::ProjectDocument;
use ndms_session::TrackId;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

fn fixture(ctx: &Context, root: &Path) -> Desktop {
    fixture_with(ctx, root, json!([]))
}

/// `slots` are the clips that the armed track already has.
fn fixture_with(ctx: &Context, root: &Path, slots: Value) -> Desktop {
    let mut manifest = json!({
        "formatVersion":39,"sceneCount":3,"transport":{"bpm":120},
        "session":{"launchQuant":0,"recordLength":2,"scenes":[{"index":2,"tempo":90}]},
        "tracks":[
            {"type":1,"instrument":{"kind":0},"armed":true,"sessionLandingRules":[{"scene":0,"action":1,"quantBeats":0}]},
            {"type":1,"instrument":{"kind":0},"sessionSlots":[
                {"scene":0,"lengthBeats":4,"launchMode":1,"notes":[{"pitch":60,"length":1}]},
                {"scene":1,"lengthBeats":4,"notes":[]},
                {"scene":2,"lengthBeats":4,"quant":32,"notes":[]}
            ]}
        ]
    });
    if slots != json!([]) {
        manifest["tracks"][0]["sessionSlots"] = slots;
    }
    let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut app = http_tests::start(ctx, root, "core,session", doc);
    app.recording.use_test_recording_input(root);
    app.recording.set_test_count_in(0);
    app.mcp.host.session = true;
    let server = app.mcp.server.as_mut().unwrap();
    server.enable_transport_commands(true);
    app
}

fn tick_player(app: &mut Desktop, ctx: &Context) {
    let ws = app.workspace.as_mut().unwrap();
    let end = ws.end_beat();
    app.playback.tick(
        ctx,
        &mut ws.session,
        &ws.song.tempo,
        end,
        crate::playback::RecordingActivity {
            transport: app.recording.holds_transport(),
            strata: false,
        },
        |_| {},
    );
}

fn tick(app: &mut Desktop, ctx: &Context) {
    tick_player(app, ctx);
    // Advance the synthetic input timestamp even in ticks without MIDI messages.
    app.recording
        .record_gamepad_notes(ndms_io::midi_host_time(), Vec::new(), false);
    app.recording_tick(ctx);
    app.drain_session_events();
}

#[track_caller]
fn until(app: &mut Desktop, ctx: &Context, check: impl Fn(&Desktop) -> bool) {
    // Counted in ticks, which a busy machine delays as much as the audio callback.
    for ticks in 1.. {
        tick(app, ctx);
        if check(app) {
            return;
        }
        assert!(
            ticks < 3_000,
            "playback {:?}, recording {:?}, running {}, held {}, take {}, active {:?}",
            app.playback.error,
            app.recording.slot_indicator(),
            app.playback.playing,
            app.recording.holds_transport(),
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"][0]["sessionSlots"],
            app.playback
                .session_view(&app.workspace.as_ref().unwrap().session)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn connect(app: &mut Desktop, ctx: &Context) {
    let ws = app.workspace.as_ref().unwrap();
    app.playback.connect_recording_test_clock(&ws.session);
    until(app, ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    });
}

fn active(app: &Desktop, track: TrackId, scene: usize) -> bool {
    app.playback
        .session_view(&app.workspace.as_ref().unwrap().session)
        .is_some_and(|v| {
            v.active_slots.iter().any(|s| {
                s.track == track
                    && s.scene == scene
                    && s.state == ndms_mcp::SessionSlotState::Playing
            })
        })
}

fn call(app: &mut Desktop, ctx: &Context, tool: &str, args: Value) -> Value {
    http_tests::call(app, ctx, tool, args, |app| tick(app, ctx))
}

#[test]
fn f2228_an_audio_only_song_reports_its_session_while_it_plays() {
    // SessionPlayer.h keeps an idle player on every track, so EngineSession.cpp can always read it.
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":2,"tracks":[{"type":0}],
            "transport":{"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":4}
        }))
        .unwrap();
    let mut app = http_tests::start(&ctx, directory.path(), "core,session", doc);
    app.mcp.host.session = true;
    connect(&mut app, &ctx);
    app.playback.play_recording_test_clock();
    until(&mut app, &ctx, |app| app.playback.beat > 0.0);
    let view = app
        .playback
        .session_view(&app.workspace.as_ref().unwrap().session)
        .unwrap();
    assert!(view.active_slots.is_empty() && view.position_beats > 0.0);
    let reply = call(&mut app, &ctx, "get_session", json!({}));
    let session = result(&reply);
    assert_eq!(session["playing"], json!([]), "{session}");
}

#[test]
fn f2228_capture_scene_inserts_an_empty_row_when_the_playing_song_has_nothing_to_launch() {
    // EngineSessionScenes.cpp:260-300 inserts the row and copies the playing clips, if any.
    // Only a song without audio or instrument tracks has no Session clock to read.
    for track in [json!({"type":0}), json!({"type":2,"returnIndex":0})] {
        capture_empty_scene(track);
    }
}

fn capture_empty_scene(track: Value) {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":2,"tracks":[track],
            "transport":{"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":4},
            "session":{"scenes":[{"index":1,"name":"Drop"}]}
        }))
        .unwrap();
    let mut app = http_tests::start(&ctx, directory.path(), "core,session", doc);
    app.mcp.host.allow_recorder = true;
    connect(&mut app, &ctx);
    app.playback.play_recording_test_clock();
    until(&mut app, &ctx, |app| app.playback.beat > 0.0);
    let reply = transport_tests::reviewed_args(
        &mut app,
        &ctx,
        ("capture_scene", json!({"at":1})),
        |app| transport_tests::choose(app, &ctx, "Capture scene"),
        |app| {
            tick(app, &ctx);
            app.tick_mcp_scene_capture(&ctx);
        },
    );
    result(&reply);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let manifest = session.document().manifest();
    assert_eq!(manifest["sceneCount"], 3);
    assert_eq!(manifest["session"]["scenes"][0]["index"], 2);
    assert!(app.playback.playing);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["sceneCount"], 2);
    assert!(!session.can_undo());
}

#[test]
fn f2228_http_and_local_launch_share_a_connected_clock_and_queue() {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = fixture(&ctx, directory.path());
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(1).unwrap();
    let stamp = session.stamp();
    let slot = |scene| json!({"trackId":track,"scene":scene});
    assert!(!http_tests::publishes(&mut app, "launch_slot"));
    app.mcp.host.launch = true;
    assert_eq!(
        call(&mut app, &ctx, "launch_slot", slot(0))["result"]["isError"],
        true
    );
    assert!(!app.playback.playing && !app.playback.connecting_output());
    connect(&mut app, &ctx);
    assert_eq!(
        call(&mut app, &ctx, "launch_scene", json!({"scene":3}))["result"]["isError"],
        true
    );
    assert!(!app.playback.playing);
    for local in [false, true] {
        if local {
            app.dispatch(
                Action::Studio(StudioPlayback::LaunchSlot { track, scene: 0 }),
                &ctx,
            );
        } else {
            result(&call(&mut app, &ctx, "launch_slot", slot(0)));
        }
        until(&mut app, &ctx, |app| active(app, track, 0));
        assert!(app.playback.playing);
        result(&call(&mut app, &ctx, "launch_slot", slot(2)));
        let view = result(&call(&mut app, &ctx, "get_session", json!({})));
        assert_eq!(view["filledSlots"][0]["state"], "playing");
        assert_eq!(view["filledSlots"][2]["state"], "queued");
        for expected in [true, false] {
            assert_eq!(
                result(&call(&mut app, &ctx, "cancel_slot_launch", slot(2))),
                expected
            );
        }
        assert!(active(&app, track, 0));
        result(&call(&mut app, &ctx, "release_slot", slot(0)));
        until(&mut app, &ctx, |app| !active(app, track, 0));
        app.playback.stop();
        result(&call(&mut app, &ctx, "launch_scene", json!({"scene":1})));
        until(&mut app, &ctx, |app| active(app, track, 1));
        result(&call(&mut app, &ctx, "back_to_arrangement", json!({})));
        until(&mut app, &ctx, |app| !active(app, track, 1));
        app.playback.stop();
        until(&mut app, &ctx, |app| {
            !app.playback
                .studio_runtime(&app.workspace.as_ref().unwrap().session, false)
                .launch
                .unwrap()
                .playing
        });
    }
    app.mcp.host.launch = false;
    assert!(!http_tests::publishes(&mut app, "launch_slot"));
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

fn review(app: &mut Desktop, ctx: &Context, tool: &str, args: Value, approve: bool) -> Value {
    ctx.enable_accesskit();
    let mut seen = false;
    let reply = http_tests::call(app, ctx, tool, args, |app| {
        if app.mcp.host.recorder.0.is_some() {
            assert!(!seen);
            seen = true;
            let label = if !approve {
                "Decline"
            } else if tool.starts_with("record_") {
                "Approve recording"
            } else {
                "Approve stop"
            };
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
                .find_map(|(id, node)| (node.label() == Some(label)).then_some(id))
                .expect("recording approval button");
            frame(vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target,
                    data: None,
                },
            )]);
        }
        tick(app, ctx);
    });
    assert!(seen, "{reply}");
    reply
}

#[test]
fn f2228_session_controls_during_an_approved_fixed_take_preserve_the_recording_and_landing() {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = fixture(&ctx, directory.path());
    app.mcp.host.allow_recorder = true;
    app.mcp.host.launch = true;
    connect(&mut app, &ctx);
    app.playback.play_recording_test_clock();
    until(&mut app, &ctx, |app| {
        app.playback
            .studio_runtime(&app.workspace.as_ref().unwrap().session, false)
            .launch
            .unwrap()
            .playing
    });
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.document().manifest().clone();
    let armed = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let start = |app: &mut Desktop, approve| {
        review(
            app,
            &ctx,
            "record_session_scene",
            json!({"scene":0}),
            approve,
        )
    };
    http_tests::assert_declined(&start(&mut app, false));
    assert!(!app.recording.busy());
    assert_eq!(result(&start(&mut app, true)), json!(armed));
    until(&mut app, &ctx, |app| {
        app.recording.slot_indicator() == Some((armed, 0, false))
    });
    send_note(&mut app, true);
    let view = result(&call(&mut app, &ctx, "get_session", json!({})));
    assert_eq!(view["filledSlots"][0]["state"], "recording");
    assert_eq!(
        call(
            &mut app,
            &ctx,
            "clear_session_slot",
            json!({"trackId":other,"scene":0})
        )["result"]["isError"],
        true
    );
    result(&call(
        &mut app,
        &ctx,
        "launch_slot",
        json!({"trackId":other,"scene":0}),
    ));
    until(&mut app, &ctx, |app| active(app, other, 0));
    result(&call(&mut app, &ctx, "stop_slot", json!({"trackId":other})));
    until(&mut app, &ctx, |app| !active(app, other, 0));
    send_note(&mut app, false);
    assert_eq!(
        call(&mut app, &ctx, "launch_scene", json!({"scene":2}))["result"]["isError"],
        true
    );
    result(&call(&mut app, &ctx, "launch_scene", json!({"scene":0})));
    until(&mut app, &ctx, |app| active(app, other, 0));
    result(&call(&mut app, &ctx, "stop_scene", json!({"scene":0})));
    until(&mut app, &ctx, |app| !active(app, other, 0));
    assert!(app.recording.capturing());
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    until(&mut app, &ctx, |app| {
        !app.recording.busy() && active(app, other, 1)
    });
    let session = &mut app.workspace.as_mut().unwrap().session;
    let after = session.document().manifest().clone();
    let take = &after["tracks"][0]["sessionSlots"][0];
    assert_eq!(take["scene"], 0);
    assert_eq!(take["lengthBeats"], 2.);
    assert_eq!(take["notes"][0]["pitch"], 66);
    let file = directory.path().join("Take.nota");
    ndms_storage::save_as(session.document(), &file).unwrap();
    assert_eq!(
        ProjectDocument::open(&file).unwrap().manifest()["tracks"],
        after["tracks"]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn f2228_session_controls_accepted_as_a_take_ends_are_answered_before_it_lands() {
    for (tool, args) in [
        ("launch_slot", json!({"trackId":0,"scene":0})),
        ("launch_scene", json!({"scene":0})),
        ("stop_scene", json!({"scene":0})),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = fixture(&ctx, directory.path());
        app.mcp.host.allow_recorder = true;
        app.mcp.host.launch = true;
        connect(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let armed = session.track_id(0).unwrap();
        let other = session.track_id(1).unwrap();
        let mut args = args;
        if args.get("trackId").is_some() {
            args["trackId"] = json!(other);
        }
        result(&review(
            &mut app,
            &ctx,
            "record_session_slot",
            json!({"trackId":armed,"scene":0}),
            true,
        ));
        until(&mut app, &ctx, |app| {
            app.recording.slot_indicator() == Some((armed, 0, false))
        });
        send_note(&mut app, true);
        result(&call(&mut app, &ctx, "get_session", json!({})));
        send_note(&mut app, false);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        let (mut sent, mut ended) = (false, false);
        let reply = http_tests::call(&mut app, &ctx, tool, args, |app| {
            if app.playback.pending_mcp_session_request() && !sent {
                sent = true;
                app.stop_slot_capture(None);
            }
            if ended {
                // The take is ready to land, and the callback's answer has not been read yet.
                app.recording_tick(&ctx);
                tick_player(app, &ctx);
            } else if sent {
                app.recording
                    .record_gamepad_notes(ndms_io::midi_host_time(), Vec::new(), false);
                ended = app.recording_tick_until_take_ends(&ctx);
            } else {
                tick(app, &ctx);
            }
        });
        assert!(ended, "{tool}: {reply}");
        assert_eq!(reply["result"]["isError"], json!(false), "{tool}: {reply}");
        until(&mut app, &ctx, |app| {
            !app.recording.busy() && app.workspace.as_ref().unwrap().session.stamp() != stamp
        });
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(
            session.document().manifest()["tracks"][0]["sessionSlots"][0]["notes"][0]["pitch"],
            66,
            "{tool}"
        );
    }
}

/// Nota has no window in which it refuses a launch, SessionTools.cs lines 307 to 321. The launch
/// comes after the take, so it also replaces the clip that the take would start.
#[test]
fn f2228_a_launch_while_an_ended_take_is_written_plays_and_replaces_its_landing() {
    for (tool, args) in [
        ("launch_slot", json!({"trackId":0,"scene":1})),
        ("launch_scene", json!({"scene":1})),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let slots = json!([{"scene":1,"lengthBeats":4,"notes":[{"pitch":64,"length":1}]}]);
        let mut app = fixture_with(&ctx, directory.path(), slots);
        app.mcp.host.allow_recorder = true;
        app.mcp.host.launch = true;
        connect(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let armed = session.track_id(0).unwrap();
        let mut args = args;
        if args.get("trackId").is_some() {
            args["trackId"] = json!(armed);
        }
        result(&review(
            &mut app,
            &ctx,
            "record_session_slot",
            json!({"trackId":armed,"scene":0}),
            true,
        ));
        until(&mut app, &ctx, |app| {
            app.recording.slot_indicator() == Some((armed, 0, false))
        });
        send_note(&mut app, true);
        result(&call(&mut app, &ctx, "get_session", json!({})));
        send_note(&mut app, false);
        app.dispatch(Action::Recording(RecordingAction::StopSlot(armed)), &ctx);
        let deadline = Instant::now() + Duration::from_secs(6);
        while !app.recording_tick_until_take_ends(&ctx) {
            assert!(Instant::now() < deadline, "the take never ended");
            app.recording
                .record_gamepad_notes(ndms_io::midi_host_time(), Vec::new(), false);
            tick_player(&mut app, &ctx);
        }
        assert!(app.recording.only_writing_slot_takes());

        let mut sent = false;
        let reply = http_tests::call(&mut app, &ctx, tool, args, |app| {
            sent |= app.playback.pending_mcp_session_request();
            if sent {
                app.recording_tick(&ctx);
            }
            tick_player(app, &ctx);
        });
        assert_eq!(reply["result"]["isError"], json!(false), "{tool}: {reply}");
        until(&mut app, &ctx, |app| {
            !app.recording.holds_transport() && active(app, armed, 1)
        });
        assert!(!active(&app, armed, 0), "{tool}");
        let session = &app.workspace.as_ref().unwrap().session;
        let slots = &session.document().manifest()["tracks"][0]["sessionSlots"];
        let take = slots
            .as_array()
            .unwrap()
            .iter()
            .find(|slot| slot["scene"] == 0)
            .unwrap_or_else(|| panic!("{tool} lost the take: {slots}"));
        assert_eq!(take["notes"][0]["pitch"], 66, "{tool}");
    }
}

fn send_note(app: &mut Desktop, on: bool) {
    use ndms_midi::MidiEventKind;
    let event = if on {
        MidiEventKind::NoteOn {
            pitch: 66,
            velocity: 0.6,
            note_id: 1,
        }
    } else {
        MidiEventKind::NoteOff {
            pitch: 66,
            velocity: 0,
            note_id: 1,
        }
    };
    let now = ndms_io::midi_host_time();
    app.recording
        .record_gamepad_notes(now, vec![(now, event)], false);
}

#[test]
fn f2228_only_a_recording_stop_fires_the_landing_rule_and_playback_stops_suppress_it() {
    for tool in [
        "stop_session_record_slot",
        "stop_slot",
        "stop_all_session",
        "back_to_arrangement",
        "studio",
        "stop",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = fixture(&ctx, directory.path());
        app.mcp.host.allow_recorder = true;
        app.mcp.host.launch = true;
        connect(&mut app, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let armed = session.track_id(0).unwrap();
        let other = session.track_id(1).unwrap();
        let before = session.document().manifest().clone();
        result(&call(
            &mut app,
            &ctx,
            "launch_slot",
            json!({"trackId":other,"scene":0}),
        ));
        until(&mut app, &ctx, |app| active(app, other, 0));
        result(&review(
            &mut app,
            &ctx,
            "record_session_slot",
            json!({"trackId":armed,"scene":0}),
            true,
        ));
        until(&mut app, &ctx, |app| {
            app.recording.slot_indicator() == Some((armed, 0, false))
        });
        send_note(&mut app, true);
        let land = tool == "stop_session_record_slot";
        let params = if land || tool == "stop_slot" {
            json!({"trackId":armed})
        } else {
            json!({})
        };
        if tool != "studio" {
            http_tests::assert_declined(&review(&mut app, &ctx, tool, params.clone(), false));
            assert!(app.recording.capturing() && active(&app, other, 0));
        } else {
            result(&call(&mut app, &ctx, "get_session", json!({})));
        }
        send_note(&mut app, false);
        if tool == "studio" {
            app.dispatch(Action::Studio(StudioPlayback::StopAll), &ctx);
        } else {
            result(&review(&mut app, &ctx, tool, params, true));
        }
        until(&mut app, &ctx, |app| {
            !app.recording.holds_transport()
                && (tool != "stop_slot" || active(app, other, 0))
                && (!land || active(app, other, 1))
                && app
                    .playback
                    .studio_ready(&app.workspace.as_ref().unwrap().session)
        });
        assert_eq!(active(&app, other, 1), land, "{tool}");
        assert_eq!(active(&app, other, 0), tool == "stop_slot", "{tool}");
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(
            session.document().manifest()["tracks"][0]["sessionSlots"][0]["notes"][0]["pitch"],
            66,
            "{tool}"
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn f2195_a_transport_stop_cannot_interrupt_a_session_stop_that_is_landing_the_take() {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = fixture(&ctx, directory.path());
    app.mcp.host.allow_recorder = true;
    app.mcp.host.launch = true;
    connect(&mut app, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let armed = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    result(&review(
        &mut app,
        &ctx,
        "record_session_slot",
        json!({"trackId":armed,"scene":0}),
        true,
    ));
    until(&mut app, &ctx, |app| {
        app.recording.slot_indicator() == Some((armed, 0, false))
    });
    send_note(&mut app, true);
    result(&call(&mut app, &ctx, "get_session", json!({})));
    send_note(&mut app, false);

    let mut transport = None;
    let session_stop = http_tests::call(&mut app, &ctx, "stop_all_session", json!({}), |app| {
        if app.mcp.host.recorder.0.is_some() {
            super::transport_tests::choose(app, &ctx, "Approve stop");
        }
        // Playback has not ticked yet, so its answer to the Session stop is still pending.
        if transport.is_none() && app.playback.pending_mcp_session_request() {
            transport = Some(http_tests::call(app, &ctx, "stop", json!({}), |app| {
                app.recording_tick(&ctx);
                let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
                assert!(app.mcp.host.recorder.0.is_none());
            }));
            assert!(app.playback.pending_mcp_session_request());
            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(session.document().manifest(), &before);
        }
        tick(app, &ctx);
    });
    assert_eq!(transport.unwrap()["result"]["isError"], true);
    result(&session_stop);
    until(&mut app, &ctx, |app| !app.recording.holds_transport());
    assert!(app.playback.playing);
    result(&call(&mut app, &ctx, "stop", json!({})));
    until(&mut app, &ctx, |app| !app.playback.playing);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let slots = &session.document().manifest()["tracks"][0]["sessionSlots"];
    assert_eq!(slots.as_array().unwrap().len(), 1);
    assert_eq!(slots[0]["notes"][0]["pitch"], 66);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn f2228_replacing_an_authorization_on_the_same_track_invalidates_a_pending_stop() {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = fixture(&ctx, directory.path());
    app.mcp.host.allow_recorder = true;
    app.mcp.host.launch = true;
    connect(&mut app, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let armed = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let old = app.recording.test_pending_slot(stamp, armed, 0);
    assert_eq!(
        call(&mut app, &ctx, "launch_scene", json!({"scene":0}))["result"]["isError"],
        true
    );
    assert!(!app.playback.playing);
    let mut new = None;
    let reply = http_tests::call(
        &mut app,
        &ctx,
        "stop_session_record_slot",
        json!({"trackId":armed}),
        |app| {
            if app.mcp.host.recorder.0.is_some() {
                assert!(new.is_none());
                new = Some(app.recording.test_pending_slot(stamp, armed, 0));
                let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
            }
        },
    );
    assert_eq!(reply["result"]["isError"], true);
    assert!(old.send(Ok(())).is_err());
    assert!(app.recording.capturing());
    result(&review(
        &mut app,
        &ctx,
        "stop_session_record_slot",
        json!({"trackId":armed}),
        true,
    ));
    assert!(new.unwrap().send(Ok(())).is_err());
    assert!(!app.recording.capturing());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn f2228_moving_onto_a_playing_slot_replaces_the_graph_and_survives_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = fixture(&ctx, directory.path());
    app.mcp.host.launch = true;
    connect(&mut app, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.document().manifest().clone();
    let track = session.track_id(1).unwrap();
    let source = session.session_clip_id(track, 0).unwrap();
    let destination = session.session_clip_id(track, 1).unwrap();
    result(&call(
        &mut app,
        &ctx,
        "launch_slot",
        json!({"trackId":track,"scene":1}),
    ));
    until(&mut app, &ctx, |app| active(app, track, 1));
    assert_eq!(
        result(&call(
            &mut app,
            &ctx,
            "copy_session_slot",
            json!({"srcTrackId":track,"srcScene":0,"dstTrackId":track,"dstScene":1,"move":true})
        )),
        true
    );
    until(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    });
    assert_eq!(
        result(&call(&mut app, &ctx, "get_session", json!({})))["filledSlots"][0]["state"],
        "filled"
    );
    let after_move = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    result(&call(
        &mut app,
        &ctx,
        "set_session_notes",
        json!({"trackId":track,"scene":1,
        "notes":[{"pitch":60,"start":0,"velocity":0.75,"length":0.25}]}),
    ));
    until(&mut app, &ctx, |app| {
        app.playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
    });
    result(&call(
        &mut app,
        &ctx,
        "launch_slot",
        json!({"trackId":track,"scene":1}),
    ));
    until(&mut app, &ctx, |app| active(app, track, 1));
    app.playback.stop();
    let session = &mut app.workspace.as_mut().unwrap().session;
    let after = session.document().manifest().clone();
    assert_eq!(session.session_clip_id(track, 0), None);
    assert_ne!(session.session_clip_id(track, 1), Some(destination));
    let file = directory.path().join("Moved.nota");
    ndms_storage::save_as(session.document(), &file).unwrap();
    let reopened = ProjectDocument::open(&file).unwrap();
    assert_eq!(reopened.manifest()["tracks"], after["tracks"]);
    let moved = reopened.manifest()["tracks"][1]["sessionSlots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["scene"] == 1)
        .unwrap();
    assert_eq!(moved["launchMode"], 1);
    assert_eq!(moved["notes"][0]["length"], 0.25);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after_move);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.session_clip_id(track, 0), Some(source));
    assert_eq!(session.session_clip_id(track, 1), Some(destination));
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}

#[test]
fn f2228_revoke_before_a_launch_receipt_does_not_start_the_clock() {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = fixture(&ctx, directory.path());
    app.mcp.host.launch = true;
    connect(&mut app, &ctx);
    let epoch = app.playback.transport_epoch;
    let reply = http_tests::call(&mut app, &ctx, "launch_scene", json!({"scene":0}), |app| {
        if app.mcp.host.launch && epoch != app.playback.transport_epoch {
            app.mcp.host.launch = false;
            app.sync_mcp_grants().unwrap();
        }
        tick(app, &ctx);
    });
    assert!(!app.mcp.host.launch);
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    // A new host request gives the silent callback time to publish its receipt.
    result(&call(&mut app, &ctx, "get_session", json!({})));
    assert!(!app.playback.playing);
}

#[test]
fn f2228_stop_all_after_the_take_commits_withdraws_its_waiting_landing() {
    let directory = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = fixture(&ctx, directory.path());
    app.mcp.host.allow_recorder = true;
    app.mcp.host.launch = true;
    connect(&mut app, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let armed = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    result(&call(
        &mut app,
        &ctx,
        "launch_slot",
        json!({"trackId":other,"scene":0}),
    ));
    until(&mut app, &ctx, |app| active(app, other, 0));
    result(&review(
        &mut app,
        &ctx,
        "record_session_slot",
        json!({"trackId":armed,"scene":0}),
        true,
    ));
    until(&mut app, &ctx, |app| {
        app.recording.slot_indicator() == Some((armed, 0, false))
    });
    send_note(&mut app, true);
    result(&call(&mut app, &ctx, "get_session", json!({})));
    send_note(&mut app, false);
    until(&mut app, &ctx, |app| !app.recording.busy());
    assert!(app.recording.holds_transport());
    // Let the new graph become available before the next landing check.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !app
        .playback
        .studio_ready(&app.workspace.as_ref().unwrap().session)
    {
        tick_player(&mut app, &ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    result(&http_tests::call(
        &mut app,
        &ctx,
        "stop_all_session",
        json!({}),
        |app| tick_player(app, &ctx),
    ));
    assert!(!app.recording.holds_transport());
    assert!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .session_clip_id(armed, 0)
            .is_some()
    );
    until(&mut app, &ctx, |app| !active(app, other, 0));
    assert!(!active(&app, other, 1));
}
