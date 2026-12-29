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

    inject(&mut app, "A", "90 31 7F 80 31 00 E0 7F 7F");
    assert_eq!(volumes(&app), json!([0.75, 1.5]));
    assert_eq!(list(&mut app)[0]["bankOrigin"], 1);
    inject(&mut app, "B HUI", "B0 00 00 B0 20 00");
    assert_eq!(volumes(&app), json!([0.0, 1.5]));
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
