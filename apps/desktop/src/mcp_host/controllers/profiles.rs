// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::{Action, Desktop, mcp_host::appearance::http_tests};

fn start(ctx: &Context, root: &std::path::Path) -> Desktop {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "sceneCount":1, "uid":"bae7b671-91e9-4275-bdb9-7cf8682eb0f6",
            "tracks":[{"type":0,"name":"A","volume":0.75},{"type":0,"name":"B","volume":0.5}]
        }))
        .unwrap();
    let mut app = http_tests::start(ctx, root, "controllers", document);
    app.show_welcome = false;
    app
}

fn call(app: &mut Desktop, ctx: &Context, name: &str, args: Value) -> Value {
    let reply = http_tests::call(app, ctx, name, args, |_| {});
    app.poll_midi_controller(ctx);
    http_tests::result(&reply)
}

fn volumes(app: &Desktop) -> Value {
    let tracks = &app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"];
    json!([tracks[0]["volume"], tracks[1]["volume"]])
}

#[test]
fn mcp_switches_virtual_protocols_and_routes_each_fader_to_its_own_bank() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, root.path());
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(true);
    let inject = |app: &mut Desktop, name, bytes| {
        call(
            app,
            &ctx,
            "controller_inject",
            json!({"portName":name,"bytes":bytes}),
        )
    };
    let set = |app: &mut Desktop, args| call(app, &ctx, "set_controller", args);
    let list = |app: &mut Desktop| call(app, &ctx, "list_controllers", json!({}));
    let profiles = call(&mut app, &ctx, "list_controller_profiles", json!({}));
    for (id, protocol) in [("generic.mackie-control", "mcu"), ("hui", "hui")] {
        assert!(
            profiles["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["id"] == id && p["protocol"] == protocol)
        );
    }

    let uid = inject(&mut app, "A", "");
    let other = inject(&mut app, "B HUI", "");
    let row = set(
        &mut app,
        json!({"portUid":uid, "profileId":"mcu", "pickup":false}),
    );
    assert_eq!(row["profileId"], "generic.mackie-control");
    assert_eq!(row["stage"], "Active");
    let rows = list(&mut app);
    assert_eq!(rows[0], row);
    assert_eq!(rows[1]["portUid"], other);
    assert_eq!(rows[1]["protocol"], "hui");
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    let sent = |app: &mut Desktop, name| {
        call(app, &ctx, "controller_sent", json!({"portName":name}))
            .as_str()
            .unwrap()
            .to_owned()
    };
    let mcu = sent(&mut app, "A");
    assert!(mcu.contains("F0 00 00 66 14 00 F7"));
    assert!(!mcu.contains("F0 00 00 66 14 12"));
    let hui = sent(&mut app, "B HUI");
    assert!(hui.contains("90 00 00"));
    assert!(!hui.contains("F0 00 00 66 05"));
    assert_eq!(sent(&mut app, "A"), "");

    inject(&mut app, "A", "90 31 7F 80 31 00 E0 7F 7F");
    assert_eq!(volumes(&app), json!([0.75, 1.5]));
    assert_eq!(list(&mut app)[0]["bankOrigin"], 1);
    assert!(sent(&mut app, "A").contains("E0 7F 7F"));
    inject(&mut app, "B HUI", "B0 00 00 B0 20 00");
    assert_eq!(volumes(&app), json!([0.0, 1.5]));
    assert!(sent(&mut app, "B HUI").contains("B0 00 00 B0 20 00"));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(volumes(&app), json!([0.75, 1.5]));
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(volumes(&app), json!([0.0, 1.5]));

    let paused = set(
        &mut app,
        json!({"portUid":uid, "enabled":false, "pickup":true}),
    );
    assert_eq!(paused["protocol"], "mcu");
    assert_eq!(paused["stage"], "Matched");
    assert_eq!(paused["pickup"], true);
    let invalid = http_tests::call(
        &mut app,
        &ctx,
        "set_controller",
        json!({
            "portUid":uid, "profileId":"not-loaded", "enabled":true, "pickup":false
        }),
        |_| {},
    );
    assert_eq!(invalid["result"]["isError"], true);
    assert_eq!(list(&mut app)[0], paused);

    let explicit = set(
        &mut app,
        json!({"portUid":uid, "profileId":"arturia.minilab-3-mcu","enabled":true}),
    );
    assert_eq!(explicit["protocol"], "mcu");
    assert_eq!(explicit["bankOrigin"], 0);
    assert_eq!(explicit["pickup"], true);
    let none = set(&mut app, json!({"portUid":other,"profileId":"none"}));
    assert_eq!(none["stage"], "Unmatched");
    inject(&mut app, "B HUI", "B0 00 7F B0 20 7F");
    assert_eq!(volumes(&app), json!([0.0, 1.5]));
    let auto = set(&mut app, json!({"portUid":other,"profileId":"auto"}));
    assert_eq!(auto["protocol"], "hui");
    assert_eq!(list(&mut app)[0], explicit);
    app.mcp.host.controllers.simulate = false;
    assert_eq!(list(&mut app), json!([]));

    let file = root.path().join("Faders.nota");
    let document = app.workspace.as_ref().unwrap().session.document();
    ndms_storage::save_as(document, &file).unwrap();
    let saved = ProjectDocument::open(&file).unwrap();
    assert_eq!(saved.manifest(), document.manifest());
    assert_eq!(saved.manifest()["tracks"][1]["volume"], 1.5);
}

#[test]
fn mcp_can_select_profiles_by_the_uid_of_each_recognized_test_port() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, root.path());
    app.mcp
        .host
        .controllers
        .allow_script_simulation_for_test(true);
    let longest = format!("{} HUI", "A".repeat(76));
    for (name, profile) in [
        (longest.as_str(), "hui"),
        ("MIDIIN3 (MiniLab3)", "arturia.minilab-3-mcu"),
        (
            "KeyLab Essential 61 mk3 MCU/HUI",
            "arturia.keylab-essential-61-mk3",
        ),
    ] {
        let uid = call(
            &mut app,
            &ctx,
            "controller_inject",
            json!({"portName":name, "bytes":""}),
        );
        assert_eq!(uid, format!("test:{name}"));
        let set = |app: &mut Desktop, choice: &str| {
            call(
                app,
                &ctx,
                "set_controller",
                json!({"portUid":uid, "profileId":choice}),
            )
        };
        assert_eq!(set(&mut app, "none")["stage"], "Unmatched");
        assert_eq!(set(&mut app, "auto")["profileId"], profile);
    }
}

fn toggle(app: &mut Desktop, ctx: &Context, label: &str) {
    use eframe::egui::{
        CentralPanel, Event, RawInput,
        accesskit::{Action, ActionRequest},
    };

    let mut frame = |events| {
        app.sync_mcp_grants().unwrap();
        ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    app.mcp
                        .host
                        .controllers
                        .show(ui, false, &app.settings.current)
                });
            },
        )
    };
    let target = frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(id))
        .unwrap_or_else(|| panic!("Missing {label}"));
    frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target,
        data: None,
    })]);
    app.sync_mcp_grants().unwrap();
}

#[test]
fn mcp_requires_fresh_sharing_when_the_same_input_reconnects_between_polls() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = start(&ctx, root.path());
    let connect = |app: &mut Desktop| {
        let session = &app.workspace.as_ref().unwrap().session;
        app.midi_monitor
            .select_script_controller_fixture(session, 1);
    };
    let share = "Share this controller input, loaded profile information, and the Session and device selections";
    let change = "Allow MIDI Learn and controller changes";
    let list = |app: &mut Desktop| call(app, &ctx, "list_controllers", json!({}));
    connect(&mut app);
    assert!(!http_tests::publishes(&mut app, "list_controllers"));
    toggle(&mut app, &ctx, share);
    let ports = list(&mut app);
    assert_eq!(ports[0]["portName"], "Selected MIDI controller");
    assert!(!ports.to_string().contains("Synthetic input"));
    let uid = &ports[0]["portUid"];
    assert!(!http_tests::publishes(&mut app, "set_controller"));
    toggle(&mut app, &ctx, change);
    let original = call(
        &mut app,
        &ctx,
        "set_controller",
        json!({
            "portUid":uid, "profileId":"mcu", "pickup":true
        }),
    );
    assert_eq!(original["profileId"], "generic.mackie-control");
    connect(&mut app);
    assert_eq!(list(&mut app), json!([]));
    let rejected = http_tests::call(
        &mut app,
        &ctx,
        "set_controller",
        json!({
            "portUid":uid, "profileId":"none", "enabled":false
        }),
        |_| {},
    );
    assert_eq!(rejected["result"]["isError"], true);
    toggle(&mut app, &ctx, share);
    toggle(&mut app, &ctx, share);
    assert_eq!(list(&mut app), json!([original]));
    assert!(!http_tests::publishes(&mut app, "set_controller"));
}

#[test]
fn list_controllers_names_every_connected_port_only_while_the_owner_shares_the_names() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = start(&ctx, root.path());
    let port = |id, name: &str| ndms_io::MidiPortInfo {
        id,
        name: name.into(),
    };
    app.settings.set_midi_inventory(Ok(ndms_io::MidiInventory {
        backend: Some("synthetic"),
        inputs: vec![
            port(7, "Synthetic keys"),
            port(1, "Synthetic input 1"),
            port(9, "X-Touch MIDI"),
        ],
        outputs: vec![],
        error: None,
    }));
    let session = &app.workspace.as_ref().unwrap().session;
    app.midi_monitor
        .select_script_controller_fixture(session, 1);
    let share = "Share this controller input, loaded profile information, and the Session and device selections";
    let names = "Share the names of all MIDI controller ports, including ports connected later";
    let list = |app: &mut Desktop| call(app, &ctx, "list_controllers", json!({}));
    toggle(&mut app, &ctx, share);
    let hidden = list(&mut app);
    assert_eq!(hidden.as_array().unwrap().len(), 1);
    assert_eq!(hidden[0]["portName"], "Selected MIDI controller");

    toggle(&mut app, &ctx, names);
    let shown = list(&mut app);
    let rows = shown.as_array().unwrap();
    let name = |row: &Value| row["portName"].as_str().unwrap().to_owned();
    assert_eq!(
        rows.iter().map(name).collect::<Vec<_>>(),
        ["Synthetic input 1", "Synthetic keys", "X-Touch MIDI"]
    );
    assert_eq!(rows[0]["portUid"], hidden[0]["portUid"]);
    assert_eq!(rows[0]["enabled"], true);
    assert_eq!(
        (&rows[1]["enabled"], &rows[1]["stage"]),
        (&json!(false), &json!("Unmatched"))
    );
    assert_eq!(rows[1]["profileId"], Value::Null);
    assert_eq!(rows[2]["stage"], "Matched");
    assert_eq!(rows[2]["protocol"], "mcu");
    assert!(rows.iter().all(|row| row["outputUid"] == ""));
    let devices = call(&mut app, &ctx, "list_midi_devices", json!({}));
    assert_eq!(devices.as_array().unwrap().len(), 1);
    assert_eq!(devices[0]["name"], "Synthetic input 1");

    // Seeing a port does not let a client use it.
    toggle(&mut app, &ctx, "Allow MIDI Learn and controller changes");
    let set = json!({"portUid":rows[2]["portUid"],"enabled":true});
    let reply = http_tests::call(&mut app, &ctx, "set_controller", set, |_| {});
    assert_eq!(reply["result"]["isError"], true);
    let set = json!({"portUid":rows[0]["portUid"],"pickup":false});
    let changed = call(&mut app, &ctx, "set_controller", set);
    assert_eq!(changed["portName"], "Synthetic input 1");

    toggle(&mut app, &ctx, names);
    let mut hidden_again = list(&mut app);
    hidden_again[0]["pickup"] = hidden[0]["pickup"].clone();
    assert_eq!(hidden_again, hidden);
    toggle(&mut app, &ctx, names);
    toggle(&mut app, &ctx, share);
    toggle(&mut app, &ctx, share);
    assert_eq!(list(&mut app)[0]["portName"], "Selected MIDI controller");
}

#[test]
fn f2272_owner_selects_named_inputs_independently_and_recovers_a_waiting_port() {
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = start(&ctx, root.path());
    for id in 1..=18 {
        app.settings.current.set_performance_midi_input(id, true);
    }
    let inventory = || ndms_io::MidiInventory {
        backend: Some("synthetic"),
        inputs: (1..=18)
            .map(|id| ndms_io::MidiPortInfo {
                id,
                name: if matches!(id, 1 | 2 | 17) {
                    "Twin"
                } else {
                    "Unshared"
                }
                .into(),
            })
            .collect(),
        outputs: vec![],
        error: None,
    };
    let list = |app: &mut Desktop| call(app, &ctx, "list_midi_devices", json!({}));
    let set = |app: &mut Desktop, uid: &Value, enabled: bool| {
        http_tests::call(
            app,
            &ctx,
            "set_midi_device_enabled",
            json!({"uid":uid,"enabled":enabled}),
            |_| {},
        )
    };
    app.settings.set_midi_inventory(Ok(inventory()));
    let share = "Share this controller input, loaded profile information, and the Session and device selections";
    toggle(&mut app, &ctx, share);
    assert_eq!(list(&mut app), json!([]));
    for id in [1, 2, 17] {
        toggle(
            &mut app,
            &ctx,
            &format!("Share activity and listening for Twin ({id})"),
        );
    }
    let devices = list(&mut app);
    assert_eq!(devices.as_array().unwrap().len(), 3);
    assert!(!devices.to_string().contains("Unshared"));
    for row in devices.as_array().unwrap() {
        assert_eq!(row["name"], "Twin");
        assert_eq!(row["enabled"], true);
    }
    assert_eq!(devices[0]["overLimit"], false);
    assert_eq!(devices[2]["overLimit"], true);
    let first = &devices[0]["uid"];
    let second = &devices[1]["uid"];
    assert_ne!(first, second);
    http_tests::assert_disabled(&set(&mut app, first, false));
    toggle(&mut app, &ctx, "Allow MIDI Learn and controller changes");
    http_tests::result(&set(&mut app, first, false));
    let promoted = list(&mut app);
    assert_eq!(promoted[0]["enabled"], false);
    assert_eq!(promoted[1], devices[1]);
    assert_eq!(promoted[2]["overLimit"], false);
    assert_eq!(
        app.settings
            .current
            .approved_midi_ports()
            .collect::<Vec<_>>(),
        (2..=17).collect::<Vec<_>>()
    );
    let saved = serde_json::to_value(&app.settings.current).unwrap();
    let reopened: crate::settings::Preferences = serde_json::from_value(saved).unwrap();
    assert!(reopened.midi_devices().is_none());
    assert_eq!(
        reopened.selected_midi_ports().collect::<Vec<_>>(),
        (2..=18).collect::<Vec<_>>()
    );
    http_tests::result(&set(&mut app, first, true));
    assert_eq!(list(&mut app)[0]["overLimit"], true);
    toggle(&mut app, &ctx, "Share activity and listening for Twin (1)");
    assert_eq!(set(&mut app, first, false)["result"]["isError"], true);
    let mut changed = inventory();
    changed.inputs[1].name = "Unshared replacement".into();
    changed.inputs.push(changed.inputs[16].clone());
    app.settings.set_midi_inventory(Ok(changed));
    assert_eq!(list(&mut app), json!([]));
    app.settings.set_midi_inventory(Ok(inventory()));
    assert_eq!(list(&mut app), json!([]));
    toggle(&mut app, &ctx, "Share activity and listening for Twin (2)");
    assert_ne!(list(&mut app)[0]["uid"], *second);
    app.settings
        .set_midi_inventory(Err("Scan failed".to_owned()));
    app.settings.set_midi_inventory(Ok(inventory()));
    assert_eq!(list(&mut app), json!([]));
    toggle(&mut app, &ctx, "Share activity and listening for Twin (2)");
    assert_eq!(set(&mut app, second, false)["result"]["isError"], true);
    app.settings.current.set_performance_midi_input(2, false);
    assert_eq!(list(&mut app), json!([]));
    app.settings.current.set_performance_midi_input(2, true);
    assert_eq!(list(&mut app), json!([]));
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    app.stop_mcp();
}

#[test]
fn f2272_disjoint_activity_expires_on_revoke_and_native_disconnect() {
    use ndms_io::{MidiEvent, MidiInputPoll};
    let root = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = start(&ctx, root.path());
    for id in [21, 22] {
        app.settings.current.set_performance_midi_input(id, true);
    }
    app.settings.set_midi_inventory(Ok(ndms_io::MidiInventory {
        backend: Some("synthetic"),
        inputs: [21, 22]
            .into_iter()
            .map(|id| ndms_io::MidiPortInfo {
                id,
                name: "Pad".into(),
            })
            .collect(),
        outputs: vec![],
        error: None,
    }));
    let share = "Share this controller input, loaded profile information, and the Session and device selections";
    let list = |app: &mut Desktop| call(app, &ctx, "list_midi_devices", json!({}));
    let activity = |app: &mut Desktop| call(app, &ctx, "get_midi_activity", json!({}));
    let send = |app: &Desktop, id, word| {
        app.mcp.host.controllers.performance.inject(
            id,
            MidiInputPoll::Event(MidiEvent::new(ndms_io::midi_host_time(), &[word]).unwrap()),
        );
    };
    toggle(&mut app, &ctx, share);
    toggle(&mut app, &ctx, "Allow MIDI Learn and controller changes");
    toggle(&mut app, &ctx, "Share activity and listening for Pad (21)");
    toggle(&mut app, &ctx, "Share activity and listening for Pad (22)");
    let devices = list(&mut app);
    let a = &devices[0]["uid"];
    let b = &devices[1]["uid"];
    send(&app, 21, 0x20b0_0a7f);
    send(&app, 21, 0x20b0_0a43);
    send(&app, 22, 0x20b0_0a0b);
    assert_eq!(
        activity(&mut app),
        json!([
            {"uid":a,"kind":"CC","channel":0,"number":10,"lastValue":67,"count":2},
            {"uid":b,"kind":"CC","channel":0,"number":10,"lastValue":11,"count":1}
        ])
    );
    call(&mut app, &ctx, "clear_midi_activity", json!({}));
    assert_eq!(activity(&mut app), json!([]));
    send(&app, 21, 0x2091_3c6f);
    send(&app, 22, 0x2091_3c49);
    toggle(&mut app, &ctx, "Share activity and listening for Pad (21)");
    assert_eq!(
        activity(&mut app),
        json!([
            {"uid":b,"kind":"Note","channel":1,"number":60,"lastValue":73,"count":1}
        ])
    );
    app.mcp
        .host
        .controllers
        .performance
        .inject(22, MidiInputPoll::Disconnected);
    assert_eq!(list(&mut app), json!([]));
    assert_eq!(activity(&mut app), json!([]));
    toggle(&mut app, &ctx, "Share activity and listening for Pad (22)");
    assert_ne!(list(&mut app)[0]["uid"], *b);
    assert_eq!(activity(&mut app), json!([]));
    send(&app, 22, 0x2091_3c02);
    toggle(&mut app, &ctx, share);
    toggle(&mut app, &ctx, share);
    assert_eq!(activity(&mut app), json!([]));
    assert_eq!(list(&mut app), json!([]));
    app.stop_mcp();
}
