// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use eframe::egui::Context;
use serde_json::{Value, json};

use super::*;

#[test]
fn f2315_parameter_pass_withdraws_script_learn_before_the_next_midi_poll() {
    use crate::{Action, Workspace};
    use ndms_project::ProjectDocument;

    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    app.show_welcome = false;
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    app.playback.beat = 2.0;
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    app.midi_monitor
        .select_script_controller_fixture(session, 1);
    let expected = app
        .midi_monitor
        .script_controller_snapshot(session)
        .unwrap();
    let lease = Arc::new(());
    app.midi_monitor
        .apply_script_controller(
            &MidiControllerAction::SetLearn(true),
            session,
            &expected,
            &lease,
        )
        .unwrap();
    app.poll_midi_controller(&ctx);
    assert!(app.midi_monitor.script_controller_learn_armed());
    app.dispatch(
        Action::ControllerCommands(vec![ndms_session::Command::SetMasterVolume {
            volume: 0.25,
        }]),
        &ctx,
    );
    assert!(app.parameter_recording_pending());
    assert!(!app.recording.busy());
    assert!(app.midi_monitor.script_controller_learn_armed());
    app.poll_midi_controller(&ctx);
    assert!(!app.midi_monitor.script_controller_learn_armed());
    assert!(app.parameter_recording_pending());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn session_selection_http_shares_only_the_current_session_view() {
    use crate::mcp_host::appearance::http_tests;
    use ndms_project::ProjectDocument;

    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(2);
    manifest["tracks"] = json!([{"type":1,"name":"Synthetic MIDI","volume":0.5}]);
    let document = document.with_manifest(manifest).unwrap();
    let mut app = http_tests::start(&ctx, fixture.path(), "controllers", document);
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let tool = "get_session_selection";
    let read = |app: &mut Desktop| http_tests::call(app, &ctx, tool, json!({}), |_| {});
    let none = json!({"kind":"none","track":null,"scene":null});

    app.view = View::Session;
    app.studio.select_slot_for_test(stamp, track, 1);
    assert!(!http_tests::publishes(&mut app, tool));
    http_tests::assert_disabled(&read(&mut app));

    app.mcp.host.controllers.share = true;
    assert!(http_tests::publishes(&mut app, tool));
    assert_eq!(
        http_tests::result(&read(&mut app)),
        json!({"kind":"slot","track":track,"scene":1})
    );
    app.view = View::Arrangement;
    assert_eq!(http_tests::result(&read(&mut app)), none);
    app.view = View::Session;
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);

    app.dispatch(
        crate::Action::Commands(vec![ndms_session::Command::SetVolume {
            track,
            value: 0.25,
        }]),
        &ctx,
    );
    assert_eq!(http_tests::result(&read(&mut app)), none);
    app.mcp.host.controllers.share = false;
    assert!(!http_tests::publishes(&mut app, tool));
    http_tests::assert_disabled(&read(&mut app));
}

fn tick(app: &mut Desktop, ctx: &Context) {
    let workspace = app.workspace.as_mut().unwrap();
    let selected = workspace.selected_track();
    let commands = app.midi_monitor.poll(
        ctx,
        Some(&workspace.session),
        selected,
        true,
        |_, _, _, _| {},
    );
    if !commands.is_empty() {
        let stamp = workspace.session.stamp();
        workspace.session.apply(stamp, &commands).unwrap();
    }
    app.tick_mcp(ctx);
}

fn call(app: &mut Desktop, ctx: &Context, name: &str, args: Value) -> Value {
    let endpoint: SocketAddr = app.mcp.server.as_ref().unwrap().local_addr();
    let body = json!({
        "jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args},
    })
    .to_string();
    let caller = std::thread::spawn(move || {
        let timeout = Duration::from_secs(3);
        let mut connection = TcpStream::connect_timeout(&endpoint, timeout).unwrap();
        connection.set_read_timeout(Some(timeout)).unwrap();
        write!(
            connection,
            "POST /mcp HTTP/1.1\r\nHost: {endpoint}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ).unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        let (_, payload) = response.split_once("\r\n\r\n").unwrap();
        serde_json::from_str::<Value>(payload).unwrap()
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while !caller.is_finished() && Instant::now() < deadline {
        tick(app, ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    let reply = caller.join().unwrap();
    tick(app, ctx);
    reply
}

fn result(app: &mut Desktop, ctx: &Context, name: &str, args: Value) -> Value {
    let reply = call(app, ctx, name, args);
    assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn mcp_controller_uses_desktop_mapping_and_focus_without_hardware()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = tempfile::tempdir()?;
    let project = fixture.path().join("Synthetic.nota");
    std::fs::create_dir(&project)?;
    std::fs::write(
        project.join("project.json"),
        json!({
            "formatVersion":39,"sceneCount":1,"tracks":[{
                "type":1,"name":"Fixture","instrument":{"kind":0},
                "volume":0.5,"pan":0.0,"midiEffects":[{"kind":0}],"devices":[{"builtinKind":16}]
            }]
        })
        .to_string(),
    )?;
    let ctx = Context::default();
    let state = fixture.path().join("app-state");
    let mut app = Desktop::initialize(&ctx, vec![], Some(project), Some(state), Default::default());
    app.mcp.port = 0;
    app.mcp.toolsets = "controllers".into();
    app.start_mcp(&ctx);
    let inject = json!({"portName":"Synthetic","bytes":"B0 07 7F"});
    assert!(call(&mut app, &ctx, "controller_inject", inject.clone())["error"].is_object());

    app.mcp.host.controllers = Grants {
        share: true,
        change: true,
        remove: true,
        simulate: true,
        synthetic_test_mode: true,
        ..Default::default()
    };
    app.tick_mcp(&ctx);
    assert_eq!(
        result(&mut app, &ctx, "list_midi_devices", json!({})),
        json!([])
    );
    assert_eq!(
        result(&mut app, &ctx, "controller_inject", inject.clone()),
        "test:Synthetic"
    );
    let devices = result(&mut app, &ctx, "list_midi_devices", json!({}));
    assert_eq!(
        devices,
        json!([{"uid":"test:Synthetic","name":"Synthetic","enabled":true,"overLimit":false}])
    );
    let controllers = result(&mut app, &ctx, "list_controllers", json!({}));
    assert_eq!(controllers[0]["profileId"], "midi-mixer");
    assert_eq!(
        result(&mut app, &ctx, "list_controller_profiles", json!({}))["profiles"][0]["id"],
        controllers[0]["profileId"]
    );
    assert_eq!(
        result(&mut app, &ctx, "get_midi_activity", json!({})),
        json!([{
            "kind":"CC","channel":0,"number":7,"lastValue":127,"count":1
        }])
    );
    let manifest = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]
            .clone()
    };
    assert_eq!(manifest(&app)["volume"], 1.5);

    let sent = json!({"portName":"Synthetic"});
    assert!(
        result(&mut app, &ctx, "controller_sent", sent.clone())
            .as_str()
            .unwrap()
            .contains("B0 07 7F")
    );
    assert_eq!(result(&mut app, &ctx, "controller_sent", sent.clone()), "");
    result(&mut app, &ctx, "clear_midi_activity", json!({}));
    assert_eq!(
        result(&mut app, &ctx, "get_midi_activity", json!({})),
        json!([])
    );

    result(&mut app, &ctx, "set_midi_learn", json!({"armed":true}));
    app.midi_monitor.learn_simulated_pan("Synthetic");
    let learned = json!({"portName":"Synthetic","bytes":"B1 15 7F"});
    result(&mut app, &ctx, "controller_inject", learned.clone());
    let mappings = result(&mut app, &ctx, "get_midi_mappings", json!({}));
    assert_eq!(mappings[0]["number"], 21);
    assert_eq!(mappings[0]["channel"], 1);
    assert_eq!(manifest(&app)["pan"], 0.0);
    assert_eq!(
        result(
            &mut app,
            &ctx,
            "set_midi_mapping_range",
            json!({
                "index":0,"rangeMin":0.25,"rangeMax":0.75,"invert":true
            })
        ),
        true
    );
    result(&mut app, &ctx, "controller_inject", learned.clone());
    result(&mut app, &ctx, "get_midi_activity", json!({}));
    assert_eq!(manifest(&app)["pan"], -0.5);
    assert_eq!(
        result(&mut app, &ctx, "remove_midi_mapping", json!({"index":-1})),
        false
    );
    assert_eq!(
        result(&mut app, &ctx, "remove_midi_mapping", json!({"index":0})),
        true
    );
    app.midi_monitor.learn_simulated_pan("Synthetic");
    result(&mut app, &ctx, "controller_inject", learned);
    assert_eq!(
        result(&mut app, &ctx, "get_midi_mappings", json!({}))
            .as_array()
            .unwrap()
            .len(),
        1
    );
    result(&mut app, &ctx, "clear_midi_mappings", json!({}));
    assert_eq!(
        result(&mut app, &ctx, "get_midi_mappings", json!({})),
        json!([])
    );

    assert_eq!(
        result(&mut app, &ctx, "get_session_selection", json!({}))["kind"],
        "none"
    );
    let focus = result(
        &mut app,
        &ctx,
        "get_controller_focus",
        json!({"portUid":"test:Synthetic"}),
    );
    assert_eq!(focus["section"], "instrument");
    assert_eq!(focus["knobMode"], "Device");
    assert_eq!(
        (&focus["pageCount"], &focus["pageName"]),
        (&json!(2), &json!("Main"))
    );
    assert_eq!(focus["params"].as_array().unwrap().len(), 8);
    let previous = result(
        &mut app,
        &ctx,
        "step_controller_device",
        json!({"direction":-1}),
    );
    assert_eq!(previous["section"], "midi");
    assert_eq!(
        result(
            &mut app,
            &ctx,
            "step_controller_device",
            json!({"direction":-1})
        ),
        previous
    );
    result(
        &mut app,
        &ctx,
        "step_controller_device",
        json!({"direction":1}),
    );
    assert_eq!(
        result(
            &mut app,
            &ctx,
            "step_controller_device",
            json!({"direction":1})
        )["section"],
        "audio"
    );

    let status = result(
        &mut app,
        &ctx,
        "set_controller",
        json!({"portUid":"test:Synthetic","profileId":"none"}),
    );
    assert!(status["profileId"].is_null());
    result(
        &mut app,
        &ctx,
        "set_midi_device_enabled",
        json!({"uid":"test:Synthetic","enabled":false}),
    );
    assert_eq!(
        call(&mut app, &ctx, "controller_inject", inject)["result"]["isError"],
        true
    );
    assert_eq!(
        call(
            &mut app,
            &ctx,
            "set_midi_device_enabled",
            json!({"uid":"private-uid","enabled":true})
        )["result"]["isError"],
        true
    );

    app.mcp.host.controllers.share = false;
    app.tick_mcp(&ctx);
    assert!(call(&mut app, &ctx, "controller_sent", sent)["error"].is_object());
    app.mcp.host.controllers.share = true;
    app.tick_mcp(&ctx);
    assert_eq!(
        result(&mut app, &ctx, "list_midi_devices", json!({})),
        json!([])
    );
    Ok(())
}

#[test]
fn mcp_controller_grant_does_not_follow_later_physical_selection() {
    let mut grants = Grants {
        share: true,
        change: true,
        reload_profiles: true,
        ..Default::default()
    };
    let input = |uid: &str| {
        Some(ControllerInputScope {
            uid: uid.into(),
            connection: 1,
            profile_scope: Some(1),
        })
    };
    let first = grants.sync(input("first"), true, false, Some(1));
    assert_eq!(first.reload_scope, Some(1));
    assert_eq!(grants.physical_uid(), Some("first"));
    grants.scripts = true;
    let second = grants.sync(input("second"), true, false, Some(1));
    assert!(!grants.scripts);
    assert_eq!(second.reload_scope, None);
    assert_eq!(grants.physical_uid(), None);
    grants.sync(input("first"), true, false, None);
    assert_eq!(grants.physical_uid(), None);
    grants.share = false;
    grants.sync(input("first"), true, false, None);
    grants.share = true;
    grants.sync(input("second"), true, false, None);
    assert_eq!(grants.physical_uid(), Some("second"));
}

#[test]
fn mcp_controller_profile_reload_remaps_virtual_inputs_and_reports_failed_files()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = tempfile::tempdir()?;
    let project = fixture.path().join("Synthetic.nota");
    std::fs::create_dir(&project)?;
    let tracks = (0..10)
        .map(|i| json!({"type":1,"name":format!("Track {i}"),"volume":0.5,"pan":0.0}))
        .collect::<Vec<_>>();
    std::fs::write(
        project.join("project.json"),
        json!({"formatVersion":39,"sceneCount":1,"tracks":tracks}).to_string(),
    )?;
    let ctx = Context::default();
    let mut app = Desktop::initialize(
        &ctx,
        vec![],
        Some(project),
        Some(fixture.path().join("state")),
        Default::default(),
    );
    app.mcp.port = 0;
    app.mcp.toolsets = "controllers".into();
    app.start_mcp(&ctx);
    app.mcp.host.controllers = Grants {
        share: true,
        change: true,
        simulate: true,
        synthetic_test_mode: true,
        ..Default::default()
    };
    let reload = "reload_controller_profiles";
    let path = fixture.path().join("fixture.json");
    let document = |number, pickup| {
        json!({
            "format":1,"id":"fixture.surface","name":"Fixture Surface","protocol":"generic",
            "match":{"portNames":["^fixture midi$"]},"pickup":pickup,
            "init":["F0 7E 7F 06 01 F7"],
            "controls":[
                {"role":"fader","index":1,"message":"cc","channel":2,"number":number},
                {"role":"knob","index":1,"message":"cc","channel":2,"number":22,"encoder":"relative-offset"},
                {"role":"mode-pan","message":"note","channel":1,"number":45},
                {"role":"bank-next","message":"note","channel":1,"number":46},
                {"role":"master-fader","message":"cc","channel":2,"number":23,"feedback":{"value":"F0 vv F7"}},
                {"role":"command","command":"edit.undo","message":"note","channel":1,"number":49},
                {"role":"fader","index":2,"message":"cc","channel":2,"number":number},
                {"role":"fader","index":9,"message":"cc","channel":2,"number":28}
            ]
        })
    };
    let save = |number, pickup| std::fs::write(&path, document(number, pickup).to_string());
    save(21, false)?;
    app.midi_monitor.select_profile_files(vec![path.clone()]);
    assert!(call(&mut app, &ctx, reload, json!({}))["error"].is_object());
    app.mcp.host.controllers.reload_profiles = true;
    let listed = result(&mut app, &ctx, reload, json!({}));
    assert_eq!(
        listed["profiles"][1],
        json!({"id":"fixture.surface","name":"Fixture Surface","origin":"user","protocol":"generic","source":""}),
    );
    let warnings = listed["warnings"].as_array().unwrap();
    // Nota reads init without a warning (ControllerProfile.cs:188,313-326).
    assert_eq!(warnings.len(), 4);
    assert!(
        warnings
            .iter()
            .all(|warning| warning.as_str().unwrap().starts_with("fixture.json:"))
    );

    let inject = |app: &mut Desktop, port, bytes| {
        result(
            app,
            &ctx,
            "controller_inject",
            json!({"portName":port,"bytes":bytes}),
        )
    };
    let track = |app: &Desktop, index: usize, key: &str| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][index][key]
            .clone()
    };
    let controller = |app: &mut Desktop, name: &str| {
        result(app, &ctx, "list_controllers", json!({}))
            .as_array()
            .unwrap()
            .iter()
            .find(|profile| profile["portName"] == name)
            .unwrap()
            .clone()
    };

    inject(&mut app, "Fixture MIDI", "B0 07 7F B1 15 7F");
    assert_eq!(track(&app, 0, "volume"), 1.5);
    assert_eq!(track(&app, 1, "volume"), 0.5);
    assert_eq!(
        controller(&mut app, "Fixture MIDI")["profileId"],
        "fixture.surface"
    );
    inject(&mut app, "Other", "B1 15 7F");
    assert_eq!(controller(&mut app, "Other")["profileId"], "midi-mixer");
    // Nota sends init to a matched port, a virtual one included (ControllerService.cs:739).
    for sent in ["F0 7E 7F 06 01 F7", ""] {
        assert_eq!(
            result(
                &mut app,
                &ctx,
                "controller_sent",
                json!({"portName":"Fixture MIDI"})
            ),
            sent
        );
    }

    inject(
        &mut app,
        "Fixture MIDI",
        "90 2E 7F B1 15 40 90 2D 7F B1 16 41 B1 16 41 B1 17 7F 90 31 7F",
    );
    assert_eq!(controller(&mut app, "Fixture MIDI")["bankOrigin"], 2);
    assert_eq!(controller(&mut app, "Fixture MIDI")["knobMode"], "Pan");
    assert_eq!(track(&app, 2, "volume"), (64.0 / 127.0) * 1.5);
    assert_eq!(track(&app, 2, "pan"), 0.03125);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["masterVolume"],
        1.5
    );

    save(24, true)?;
    assert_eq!(
        result(&mut app, &ctx, reload, json!({}))["profiles"][1]["id"],
        "fixture.surface"
    );
    let status = controller(&mut app, "Fixture MIDI");
    assert_eq!(status["bankOrigin"], 0);
    assert_eq!(status["pickup"], true);
    inject(&mut app, "Fixture MIDI", "B1 15 00 B1 18 00");
    assert_eq!(track(&app, 0, "volume"), 1.5);
    inject(&mut app, "Fixture MIDI", "B1 18 7F B1 18 20");
    assert_eq!(track(&app, 0, "volume"), (32.0 / 127.0) * 1.5);

    let set = |app: &mut Desktop, profile: &str| {
        result(
            app,
            &ctx,
            "set_controller",
            json!({"portUid":"test:Fixture MIDI","profileId":profile}),
        )
    };
    assert_eq!(set(&mut app, "none")["profileId"], Value::Null);
    inject(&mut app, "Fixture MIDI", "B1 18 7F");
    assert_eq!(track(&app, 0, "volume"), (32.0 / 127.0) * 1.5);
    assert_eq!(
        set(&mut app, "fixture.surface")["profileId"],
        "fixture.surface"
    );
    std::fs::write(&path, "{invalid")?;
    let rejected = result(&mut app, &ctx, reload, json!({}));
    assert_eq!(
        rejected["warnings"][0],
        "fixture.json: Invalid profile JSON."
    );
    assert_eq!(
        controller(&mut app, "Fixture MIDI")["profileId"],
        Value::Null
    );

    std::fs::remove_file(&path)?;
    let missing = result(&mut app, &ctx, reload, json!({}));
    assert_eq!(
        missing["warnings"][0],
        "fixture.json: Profile file is missing."
    );
    save(24, false)?;
    result(&mut app, &ctx, reload, json!({}));
    assert_eq!(
        controller(&mut app, "Fixture MIDI")["profileId"],
        "fixture.surface"
    );
    app.midi_monitor.select_profile_files(vec![]);
    assert!(call(&mut app, &ctx, reload, json!({}))["error"].is_object());
    assert_eq!(
        controller(&mut app, "Fixture MIDI")["profileId"],
        Value::Null
    );
    inject(&mut app, "X-Touch Mini A", "BA 09 7F BA 09 40");
    assert_eq!(
        controller(&mut app, "X-Touch Mini A")["profileId"],
        "behringer.x-touch-mini"
    );
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["masterVolume"],
        (64.0 / 127.0) * 1.5,
    );
    Ok(())
}

#[test]
fn f2315_mapping_reads_preserve_learn_and_exclude_simulated_bindings_from_edits() {
    use ndms_project::ProjectDocument;

    let session = ProjectSession::new(ProjectDocument::new());
    let mut monitor = Monitor::default();
    monitor.select_script_controller_fixture(&session, 1);
    let uid = monitor.mcp_input(&session).unwrap();
    let mut grants = Grants::default();
    grants.set_script_controls_fixture(&monitor, &session, false, true, true);
    let arm = grants.controller_run(&monitor, &session).unwrap();
    grants
        .confirm_script_controller(
            &mut monitor,
            &session,
            &arm,
            &MidiControllerAction::SetLearn(true),
        )
        .unwrap();
    grants.set_script_controls_fixture(&monitor, &session, true, true, true);
    monitor.sync_script_learn(grants.script_controls.as_ref().map(|grant| &grant.lease));
    assert!(monitor.script_controller_learn_armed());

    let inject = || ControllerAction::Inject {
        port: "Test port".into(),
        packets: vec![[0xb0, 21, 127]],
    };
    monitor.mcp(&inject(), &session, Some(&uid)).unwrap();
    monitor.poll(
        &Context::default(),
        Some(&session),
        None,
        true,
        |_, _, _, _| {},
    );
    monitor
        .mcp(&ControllerAction::ArmLearn(true), &session, None)
        .unwrap();
    monitor.learn_simulated_pan("Test port");
    monitor.mcp(&inject(), &session, Some(&uid)).unwrap();
    monitor.poll(
        &Context::default(),
        Some(&session),
        None,
        true,
        |_, _, _, _| {},
    );
    let read_all = |monitor: &mut Monitor| {
        monitor
            .mcp(&ControllerAction::Mappings, &session, Some(&uid))
            .unwrap()
    };
    let simulated = read_all(&mut monitor);
    assert_eq!(simulated[0]["number"], 21);
    let snapshot = grants
        .script_snapshot(&mut monitor, &session, || json!(null))
        .unwrap();
    assert_eq!(snapshot.mappings.as_array().unwrap().len(), 1);
    assert_eq!(snapshot.mappings[0]["number"], 21);
    assert_eq!(snapshot.mappings[0]["selectedInput"], false);
    let run = grants.controller_run(&monitor, &session).unwrap();
    assert!(
        grants
            .confirm_script_controller(
                &mut monitor,
                &session,
                &run,
                &MidiControllerAction::RemoveMapping(0)
            )
            .is_err()
    );
    assert_eq!(read_all(&mut monitor), simulated);
    monitor.seed_script_controller_fixture(&session);
    let snapshot = grants
        .script_snapshot(&mut monitor, &session, || json!(null))
        .unwrap();
    assert_eq!(snapshot.mappings.as_array().unwrap().len(), 2);
    assert_eq!(snapshot.mappings[0]["number"], 12);
    assert_eq!(snapshot.mappings[0]["selectedInput"], true);
    assert_eq!(snapshot.mappings[1]["number"], 21);
    assert_eq!(snapshot.mappings[1]["selectedInput"], false);
    assert_eq!(read_all(&mut monitor).as_array().unwrap().len(), 2);
}
