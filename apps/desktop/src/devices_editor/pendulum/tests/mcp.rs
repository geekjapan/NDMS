// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Desktop, Workspace, mcp_host};
use ndms_midi::{MidiEvent, MidiEventKind};
use serde_json::Value;

fn start(document: ProjectDocument, ctx: &egui::Context, state: &std::path::Path) -> Desktop {
    let mut app = Desktop::empty(Some(state), vec![]);
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.mcp.toolsets = "instruments".into();
    app.mcp.port = 0;
    app.start_mcp(ctx);
    app
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn call(app: &mut Desktop, ctx: &egui::Context, name: &str, mut args: Value) -> Value {
    let track = json!(session(app).track_id(0).unwrap());
    if name.contains("device") {
        args["device"] = json!({"track":track, "chain":"instrument"});
    } else if name == "set_track_instrument" {
        args["trackId"] = track;
    }
    let reply = mcp_host::test_call(app, ctx, name, args, |_| {});
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn chord(session: &ProjectSession) -> Vec<[f32; 2]> {
    let doc = session.document();
    let mut synth =
        ndms_instruments::Instrument::prepare(doc, &doc.manifest()["tracks"][0], 48_000).unwrap();
    synth.set_transport(0., 24_000., true);
    let notes = [57, 64, 71].map(|pitch| MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::NoteOn {
            note_id: u64::from(pitch),
            pitch,
            velocity: 0.7,
        },
    });
    let mut output = vec![[0.; 2]; 24_000];
    synth.process(&mut output, &notes);
    output
}

#[test]
fn f2204_mcp_pendulum_edit_survives_desktop_history_save_and_playback() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = editor::test_context();
    let mut app = start(Harness::new().session.document().clone(), &ctx, dir.path());
    let before = chord(session(&app));
    let read = |app: &mut Desktop| call(app, &ctx, "get_device_state", json!({"raw":true}));
    let original = read(&mut app);
    let edited = call(
        &mut app,
        &ctx,
        "set_device_params",
        json!({
            "values":{"balls":3,"ratePercent":-60,"division":"1/8","motion":"Bounce","quantize":"Off",
                "sort":"down","spreadPercent":40,"hold":true,"wave":"Saw","scale":"A minor penta","restart":true},
            "raw":[{"id":"tone","value":0.75}]
        }),
    );
    let saved = read(&mut app);
    assert_eq!(edited["readouts"], saved["readouts"]);
    assert_eq!(saved["parameters"][25]["id"], "reset");
    assert_eq!(saved["parameters"][25]["value"], 0.);
    let pcm = chord(session(&app));
    assert!(pcm != before && pcm.iter().flatten().any(|s| s.abs() > 0.01));
    assert_eq!(call(&mut app, &ctx, "undo", json!({})), true);
    assert_eq!(read(&mut app), original);
    assert!(chord(session(&app)) == before);
    assert_eq!(call(&mut app, &ctx, "redo", json!({})), true);
    assert_eq!(read(&mut app), saved);
    let path = dir.path().join("Pendulum.nota");
    ndms_storage::save_as(session(&app).document(), &path).unwrap();
    app.workspace = Some(Workspace::new(
        ProjectDocument::open(&path).unwrap(),
        &ctx,
        false,
    ));
    assert_eq!(read(&mut app), saved);
    assert!(chord(session(&app)) == pcm);
    app.stop_mcp();

    let mut ui = Harness::new();
    ui.session = app.workspace.take().unwrap().session;
    ui.track = ui.session.track_id(0).unwrap();
    ui.press("Pendulum");
    editor::text_position(&ui.frame(vec![]).0, "Ball count · 3");
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
fn wait_for_swing(app: &mut Desktop, ctx: &egui::Context, reached: &dyn Fn(f32) -> bool) -> f32 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let workspace = app.workspace.as_mut().unwrap();
        app.playback.tick(
            ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            64.,
            Default::default(),
            |_| {},
        );
        let track = workspace.session.track_id(0).unwrap();
        let phase = app
            .playback
            .device_meters(&workspace.session)
            .and_then(|meters| meters.pendulum(&workspace.session, track).0)
            .map(|snapshot| snapshot.balls[0].phase);
        if app.playback.playing
            && let Some(phase) = phase
            && reached(phase)
        {
            return phase;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "phase {phase:?}, playing {}",
            app.playback.playing
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f2204_mcp_restart_reaches_the_playing_pendulum_and_its_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = editor::test_context();
    let document = ProjectDocument::new()
        .with_manifest(
            json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":8},
            "midiClips":[{"startBeat":0,"lengthBeats":64,"active":true,"notes":[
                {"pitch":57,"start":0,"length":64,"velocity":0.7},
                {"pitch":64,"start":0,"length":64,"velocity":0.7}]}]}]}),
        )
        .unwrap();
    let mut app = start(document, &ctx, dir.path());
    // Ten seconds per swing keeps a natural wall crossing out of every wait below.
    let slow =
        json!({"values":{"freeSeconds":4,"ratePercent":20,"spreadPercent":0,"motion":"Linear"}});
    call(&mut app, &ctx, "set_device_params", slow.clone());
    app.playback
        .prepare_test_output(&ctx, &app.workspace.as_ref().unwrap().session, Some(0.))
        .unwrap();
    let wait =
        |app: &mut Desktop, reached: &dyn Fn(f32) -> bool| wait_for_swing(app, &ctx, reached);
    let restart = json!({"values":{"restart":true}});

    let swung = wait(&mut app, &|phase| phase > 0.03);
    let stamp = session(&app).stamp();
    call(&mut app, &ctx, "set_device_params", restart.clone());
    wait(&mut app, &|phase| phase < swung);
    assert_eq!(session(&app).stamp(), stamp);

    // The next graph has fresh phases, so a restart sent while it loads is already satisfied.
    let swung = wait(&mut app, &|phase| phase > 0.05);
    for kind in [2, 8] {
        call(&mut app, &ctx, "set_track_instrument", json!({"kind":kind}));
    }
    call(&mut app, &ctx, "set_device_params", slow);
    let replaced = session(&app).stamp();
    call(&mut app, &ctx, "set_device_params", restart.clone());
    assert_eq!(session(&app).stamp(), replaced);
    assert!(wait(&mut app, &|_| true) < swung);
    let swung = wait(&mut app, &|phase| phase > 0.03);
    call(&mut app, &ctx, "set_device_params", restart.clone());
    wait(&mut app, &|phase| phase < swung);

    app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
    wait(&mut app, &|phase| phase > 0.01);
    let before = session(&app).document().manifest().clone();
    call(&mut app, &ctx, "set_device_params", restart);
    let after = session(&app).document().manifest().clone();
    let lanes = after["tracks"][0]["automation"].as_array().unwrap();
    assert_eq!(lanes.len(), 1);
    assert_eq!(lanes[0]["pluginParamId"], "reset");
    let points = lanes[0]["points"].as_array().unwrap();
    let [on, off] = [1, 2].map(|i| points[i]["beat"].as_f64().unwrap());
    assert_eq!(
        [&points[1]["value"], &points[2]["value"]],
        [&json!(1.), &json!(0.)]
    );
    assert!((off - on - 1. / 24_000.).abs() < 1e-9, "{on} {off}");
    assert_eq!(call(&mut app, &ctx, "undo", json!({})), true);
    assert_eq!(session(&app).document().manifest(), &before);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f2204_mcp_edits_leave_the_playing_pendulum_swinging() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = editor::test_context();
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":8},"midiClips":[
                {"startBeat":0,"lengthBeats":64,"active":true,"notes":[
                    {"pitch":57,"start":0,"length":64,"velocity":0.7}]}]},
            {"type":1,"instrument":{"kind":2}}]}))
        .unwrap();
    let mut app = Desktop::empty(Some(dir.path()), vec![]);
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.mcp.toolsets = "instruments,mixer".into();
    app.mcp.port = 0;
    app.start_mcp(&ctx);
    call(
        &mut app,
        &ctx,
        "set_device_params",
        json!({"values":{"freeSeconds":4,"ratePercent":20,"spreadPercent":0,"motion":"Linear"}}),
    );
    app.playback
        .prepare_test_output(&ctx, &app.workspace.as_ref().unwrap().session, Some(0.))
        .unwrap();
    let other = session(&app).track_id(1).unwrap();

    // Ten seconds per swing: a reset ball needs half a second to come back this far.
    let mut phase = wait_for_swing(&mut app, &ctx, &|phase| phase > 0.05);
    for (tool, args) in [
        (
            "set_device_params",
            json!({"raw":[{"id":"tone","value":0.75}]}),
        ),
        (
            "set_device_params",
            json!({"values":{"balls":3,"wave":"Saw"}}),
        ),
        ("undo", json!({})),
        ("redo", json!({})),
        ("set_track_volume", json!({"trackId":other,"volume":0.5})),
        ("set_track_mute", json!({"trackId":other,"mute":true})),
        ("undo", json!({})),
    ] {
        call(&mut app, &ctx, tool, args.clone());
        let next = wait_for_swing(&mut app, &ctx, &|_| true);
        assert!(next >= phase, "{tool} {args}: {phase} to {next}");
        phase = next;
    }

    // The balls keep their place, so a restart sent while the edit loads still has work to do.
    let restart = json!({"values":{"restart":true}});
    let tone = json!({"raw":[{"id":"tone","value":0.25}]});
    call(&mut app, &ctx, "set_device_params", tone);
    call(&mut app, &ctx, "set_device_params", restart);
    wait_for_swing(&mut app, &ctx, &|next| next < phase);

    let swung = wait_for_swing(&mut app, &ctx, &|phase| phase > 0.05);
    let both = json!({"values":{"restart":true,"balls":4}});
    call(&mut app, &ctx, "set_device_params", both);
    wait_for_swing(&mut app, &ctx, &|phase| phase < swung);
}
