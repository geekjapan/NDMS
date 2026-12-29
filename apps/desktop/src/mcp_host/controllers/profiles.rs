// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::{Action, Desktop, mcp_host::appearance::http_tests};

fn start(ctx: &Context, root: &std::path::Path) -> Desktop {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "sceneCount":1,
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
                CentralPanel::default().show(ctx, |ui| app.mcp.host.controllers.show(ui, false));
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
