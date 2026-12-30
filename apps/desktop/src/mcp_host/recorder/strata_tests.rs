// SPDX-License-Identifier: AGPL-3.0-only

use super::transport_tests::{choose, reply_stamp, reviewed_args, stamp, text, under_review};
use crate::devices_editor::{EffectRequest, EffectTarget};
use crate::mcp_host::appearance::http_tests::{assert_declined, call, result};
use crate::{Action, Desktop, Workspace};
use eframe::egui::Context;
use ndms_mcp::HostRequestError;
use ndms_project::ProjectDocument;
use ndms_session::{DeviceId, DeviceKind};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const BLOCKED: &str = "Only reads, play, stop and seek are available while Strata records a loop";

fn tick(app: &mut Desktop, ctx: &Context) {
    let workspace = app.workspace.as_mut().unwrap();
    app.playback.tick(
        ctx,
        &mut workspace.session,
        &workspace.song.tempo,
        256.0,
        Default::default(),
        |_| {},
    );
    app.recording_tick(ctx);
    app.tick_strata(ctx);
    app.tick_card_job(ctx);
}

#[track_caller]
fn until(app: &mut Desktop, ctx: &Context, ready: impl Fn(&Desktop) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready(app) {
        assert!(Instant::now() < deadline, "{:?}", app.playback.error);
        tick(app, ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn settled(app: &Desktop) -> bool {
    !app.strata_busy()
        && app
            .playback
            .studio_ready(&app.workspace.as_ref().unwrap().session)
}

fn strata(app: &Desktop) -> DeviceId {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    session.device_id(track, DeviceKind::Audio, 0).unwrap()
}

/// Press a button on the card: 0 records, 2 plays and closes the loop, 5 clears it.
fn press(app: &mut Desktop, ctx: &Context, id: u32) {
    let session = &app.workspace.as_ref().unwrap().session;
    let target = EffectTarget {
        stamp: session.stamp(),
        track: session.track_id(0).unwrap(),
        device: strata(app),
        slot: 0,
        request: EffectRequest::DeviceAction(ndms_effects::DeviceAction {
            id,
            index: 0,
            value: 0.0,
        }),
    };
    app.card_request(ctx, target).unwrap();
}

fn looping(app: &Desktop) -> bool {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    app.playback
        .device_meters(session)
        .and_then(|meters| meters.effect(session, track, 0)?.1.strata_status())
        .is_some_and(|status| status.recording)
}

fn stored(app: &Desktop) -> bool {
    let session = &app.workspace.as_ref().unwrap().session;
    session.strata_state(strata(app)).unwrap().is_some()
}

/// Play a held note into an empty Strata.
fn play(ctx: &Context) -> Desktop {
    crate::theme::install_offscreen(ctx, false);
    ctx.enable_accesskit();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":0},
                "midiClips":[{"startBeat":0,"lengthBeats":64,"notes":[
                    {"pitch":60,"start":0,"length":32,"velocity":0.8}
                ]}],
                "devices":[{"builtinKind":15,"params":[100,0,1,0,0,0,0,0]}]}]
        }))
        .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.mcp.port = 0;
    app.mcp.toolsets = "all".into();
    app.mcp.allow_transport = true;
    app.dispatch(Action::StartMcp, ctx);
    app.playback
        .prepare_test_output(ctx, &app.workspace.as_ref().unwrap().session, Some(0.0))
        .unwrap();
    until(&mut app, ctx, |app| {
        app.playback.playing && app.playback.beat > 0.0 && settled(app)
    });
    app
}

/// Play a held note into Strata and record it as the first loop.
fn record_loop(ctx: &Context) -> Desktop {
    let mut app = play(ctx);
    press(&mut app, ctx, 0);
    until(&mut app, ctx, looping);
    app
}

fn at_once(app: &mut Desktop, ctx: &Context, tool: &str, args: Value) -> Value {
    let asked = Instant::now();
    let reply = call(app, ctx, tool, args, |app| {
        assert!(!under_review(app));
        tick(app, ctx);
    });
    assert!(asked.elapsed() < Duration::from_secs(2), "{tool}: {reply}");
    reply
}

fn stop(app: &mut Desktop, ctx: &Context, answer: impl FnMut(&mut Desktop)) -> Value {
    reviewed_args(app, ctx, ("stop", json!({})), answer, |app| tick(app, ctx))
}

#[test]
fn f2195_local_clients_read_and_play_while_strata_records_but_cannot_break_the_loop() {
    let ctx = Context::default();
    let mut app = record_loop(&ctx);
    app.mcp.host.allow_recorder = true;
    let before = stamp(&app);
    for (tool, args) in [
        ("get_overview", json!({})),
        ("get_transport", json!({})),
        ("play", json!({})),
        // Nota's Strata ignores the playhead (Strata.cpp:61-63).
        ("seek", json!({"beat":8})),
    ] {
        let reply = at_once(&mut app, &ctx, tool, args);
        result(&reply);
        assert_eq!(*reply_stamp(&reply), before, "{tool}");
    }
    for (tool, args) in [
        ("set_tempo", json!({"bpm":90})),
        ("undo", json!({})),
        ("retry_take", json!({})),
    ] {
        let reply = at_once(&mut app, &ctx, tool, args);
        assert_eq!(text(&reply), BLOCKED, "{tool}: {reply}");
    }
    assert!(looping(&app) && app.playback.playing);
    assert_eq!(stamp(&app), before);
    press(&mut app, &ctx, 2);
    until(&mut app, &ctx, settled);
    assert!(stored(&app));
    result(&at_once(&mut app, &ctx, "set_tempo", json!({"bpm":90})));
}

#[test]
fn the_playhead_moves_on_screen_and_over_mcp_while_strata_records_one_loop() {
    let ctx = Context::default();
    let mut app = record_loop(&ctx);
    let recorded = |app: &Desktop| {
        let session = &app.workspace.as_ref().unwrap().session;
        let meters = app.playback.device_meters(session).unwrap();
        let track = session.track_id(0).unwrap();
        let (_, observer) = meters.effect(session, track, 0).unwrap();
        observer.strata_status().unwrap()
    };
    let (before, take) = (stamp(&app), recorded(&app).take);
    app.dispatch(Action::Seek(20.0), &ctx);
    until(&mut app, &ctx, |app| app.playback.beat >= 20.0);
    assert!(looping(&app) && app.playback.playing);
    result(&at_once(&mut app, &ctx, "seek", json!({"beat":4})));
    until(&mut app, &ctx, |app| {
        (4.0..20.0).contains(&app.playback.beat)
    });
    assert!(looping(&app) && app.playback.playing);
    assert_eq!((stamp(&app), recorded(&app).take), (before, take));
    press(&mut app, &ctx, 2);
    until(&mut app, &ctx, settled);
    assert!(stored(&app));
}

/// A seek ends an automation pass, and storing that pass would replace the graph under the loop.
#[test]
fn a_seek_that_would_write_automation_waits_for_the_strata_loop() {
    let ctx = Context::default();
    let mut app = play(&ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    let gain = ndms_session::Command::SetVolume { track, value: 0.5 };
    app.dispatch(Action::ControllerCommands(vec![gain]), &ctx);
    press(&mut app, &ctx, 0);
    until(&mut app, &ctx, looping);
    let before = stamp(&app);
    assert!(app.parameter_recording_pending());
    app.dispatch(Action::Seek(20.0), &ctx);
    let reply = at_once(&mut app, &ctx, "seek", json!({"beat":20}));
    assert_eq!(text(&reply), crate::FINISH_STRATA);
    assert!(app.playback.beat < 20.0 && looping(&app));
    assert_eq!(stamp(&app), before);
}

#[test]
fn f2195_an_approved_stop_answers_once_the_strata_loop_is_stored() {
    let ctx = Context::default();
    let mut app = record_loop(&ctx);
    let refused = at_once(&mut app, &ctx, "stop", json!({}));
    assert_eq!(text(&refused), BLOCKED);
    app.mcp.host.allow_recorder = true;
    assert_declined(&stop(&mut app, &ctx, |app| choose(app, &ctx, "Decline")));
    assert!(looping(&app) && app.playback.playing);
    let reply = stop(&mut app, &ctx, |app| choose(app, &ctx, "Approve stop"));
    assert!(result(&reply).is_null());
    assert!(!app.playback.playing && !app.strata_busy());
    assert!(stored(&app));
    assert_eq!(*reply_stamp(&reply), stamp(&app));
    app.dispatch(Action::Undo, &ctx);
    assert!(!stored(&app));
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    app.dispatch(Action::Redo, &ctx);
    assert!(stored(&app));
}

#[test]
fn f2195_a_stop_approved_for_one_strata_loop_does_not_reach_the_next() {
    let ctx = Context::default();
    let mut app = record_loop(&ctx);
    app.mcp.host.allow_recorder = true;
    let late = stop(&mut app, &ctx, |app| {
        for (id, ready) in [
            (2, settled as fn(&Desktop) -> bool),
            (5, settled),
            (0, looping),
        ] {
            press(app, &ctx, id);
            until(app, &ctx, ready);
        }
        let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
        assert!(!under_review(app));
    });
    assert_eq!(late["result"]["isError"], true, "{late}");
    assert!(looping(&app) && app.playback.playing);
}

#[test]
fn f2195_stop_reports_a_strata_loop_that_could_not_be_stored() {
    let ctx = Context::default();
    let mut app = record_loop(&ctx);
    app.mcp.host.allow_recorder = true;
    let before = stamp(&app);
    let reply = stop(&mut app, &ctx, |app| {
        choose(app, &ctx, "Approve stop");
        // The output is replaced before the loop can be read back.
        app.playback.replace_project();
    });
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(text(&reply), HostRequestError::LoopNotStored.message());
    assert_eq!(stamp(&app), before);
    assert!(!stored(&app) && !app.strata_busy());
}

/// Record in a Strata inside an Audio Rack, whose commands bypass the insert's queue.
#[test]
fn an_approved_stop_stores_a_loop_recorded_inside_a_rack() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains = vec![Chain {
        effects: vec![Child {
            kind: 15,
            ..Child::default()
        }],
        ..Chain::default()
    }];
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let document = document
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":0},
                "midiClips":[{"startBeat":0,"lengthBeats":64,"notes":[
                    {"pitch":60,"start":0,"length":32,"velocity":0.8}
                ]}],
                "devices":[{"builtinKind":5,"state":state}]}]
        }))
        .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.mcp.port = 0;
    app.mcp.toolsets = "all".into();
    app.mcp.allow_transport = true;
    app.mcp.host.allow_recorder = true;
    app.dispatch(Action::StartMcp, &ctx);
    app.playback
        .prepare_test_output(&ctx, &app.workspace.as_ref().unwrap().session, Some(0.0))
        .unwrap();
    until(&mut app, &ctx, |app| {
        app.playback.playing && app.playback.beat > 0.0 && settled(app)
    });
    let session = &app.workspace.as_ref().unwrap().session;
    let device = strata(&app);
    let target = ndms_session::StrataTarget::Rack {
        rack: device,
        outer_chain: None,
        chain: 0,
        slot: 0,
    };
    let request = EffectTarget {
        stamp: session.stamp(),
        track: session.track_id(0).unwrap(),
        device,
        slot: 0,
        request: EffectRequest::RackStrata {
            target,
            rack: ndms_engine::RackAddress::Audio(0),
            bypassed: false,
            action: ndms_effects::DeviceAction {
                id: 0,
                index: 0,
                value: 0.0,
            },
        },
    };
    app.card_request(&ctx, request).unwrap();
    let recording = |app: &Desktop| {
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        app.playback
            .device_meters(session)
            .and_then(|meters| {
                let address = ndms_engine::RackAddress::Audio(0);
                meters
                    .rack_effect(session, track, address, 0, 0)?
                    .observer
                    .strata_status()
            })
            .is_some_and(|status| status.recording)
    };
    until(&mut app, &ctx, recording);
    let refused = at_once(&mut app, &ctx, "undo", json!({}));
    assert_eq!(text(&refused), BLOCKED);

    let reply = stop(&mut app, &ctx, |app| choose(app, &ctx, "Approve stop"));
    assert!(result(&reply).is_null());
    assert!(!app.playback.playing && !app.strata_busy());
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.strata_state(target).unwrap().is_some());
}
