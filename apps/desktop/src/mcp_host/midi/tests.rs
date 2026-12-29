// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::time::{Duration, Instant};

use crate::{
    Desktop, Transition,
    mcp_host::appearance::http_tests,
    settings::{McpListenerPreferences, Settings},
};
use ndms_io::MidiInventory;
use ndms_project::ProjectDocument;
use serde_json::json;

fn port(id: i32) -> MidiPortInfo {
    MidiPortInfo {
        id,
        name: "Twin".into(),
    }
}

fn inventory() -> MidiInventory {
    let devices = || {
        vec![
            port(11),
            port(12),
            port(13),
            port(13),
            MidiPortInfo {
                id: 14,
                name: "Private keyboard".into(),
            },
        ]
    };
    MidiInventory {
        backend: Some("synthetic"),
        inputs: devices(),
        outputs: devices(),
        error: None,
    }
}

#[test]
fn f2315_script_dispatch_and_commit_observe_same_frame_output_withdrawal() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = http_tests::start(
        &egui::Context::default(),
        dir.path(),
        "scripting,arrangement",
        ProjectDocument::new(),
    );
    app.settings.set_midi_inventory(Ok(inventory()));
    app.sync_mcp_grants().unwrap();
    let grant = &mut app.mcp.host.midi;
    grant.sharing = true;
    let mut output = OutputGrant::new(app.settings.current.midi_output(11).unwrap());
    output.edit = true;
    grant.outputs.insert(11, output);
    grant.scripts = ScriptMidiAccess::Edit;
    app.sync_script_views();
    let publication = |app: &Desktop| {
        let workspace = app.workspace.as_ref().unwrap();
        app.mcp
            .server
            .as_ref()
            .unwrap()
            .script_live_publication(&workspace.session)
    };
    let old = publication(&app).unwrap();
    assert!(old.editable_midi_output().is_some());
    assert!(!old.snapshot().unwrap().contains("Twin"));
    app.mcp.host.midi.scripts = ScriptMidiAccess::None;
    app.sync_script_views();
    assert!(publication(&app).is_none() && !old.is_current());
    app.mcp.host.midi.scripts = ScriptMidiAccess::Edit;
    app.sync_script_views();
    let old = publication(&app).unwrap();
    app.settings.set_midi_inventory(Err("Offline".into()));
    app.sync_script_views();
    assert!(publication(&app).is_none() && old.editable_midi_output().is_none());
    app.settings.set_midi_inventory(Ok(inventory()));
    app.sync_script_views();
    assert!(publication(&app).is_none());
    app.stop_mcp();
}

#[test]
fn mcp_external_midi_owner_selection_is_unique_scoped_and_revocable() {
    let mut settings = Settings::default();
    settings.set_midi_inventory(Ok(inventory()));
    let mut grants = Grants {
        sharing: true,
        ..Default::default()
    };
    assert!(settings.current.midi_output(13).is_none());
    for id in 11..=12 {
        grants.outputs.insert(
            id,
            OutputGrant::new(settings.current.midi_output(id).unwrap()),
        );
    }
    grants.sync(1, &settings.current, true, false, std::iter::empty());
    let view = grants.view(&[], true).unwrap();
    assert_eq!(view.selected_outputs.len(), 2);
    let original = view.selected_outputs[0].handle;
    assert_ne!(original, view.selected_outputs[1].handle);
    assert_eq!(grants.playback_ports().count(), 0);
    assert_eq!(grants.script_access(true), ScriptMidiAccess::None);
    grants.outputs.get_mut(&11).unwrap().send = true;
    grants.sync(1, &settings.current, true, true, [12].into_iter());
    assert_eq!(grants.playback_ports().collect::<Vec<_>>(), [(1, 11)]);
    assert_eq!(
        grants.view(&[], false).unwrap().selected_outputs[0].handle,
        original
    );
    grants.scripts = ScriptMidiAccess::Edit;
    assert_eq!(grants.script_access(true), ScriptMidiAccess::Suspended);
    grants.sync(1, &settings.current, true, false, std::iter::empty());
    assert_eq!(grants.script_access(true), ScriptMidiAccess::Edit);
    assert_eq!(grants.script_access(false), ScriptMidiAccess::Suspended);
    grants.sync(2, &settings.current, true, false, std::iter::empty());
    assert_eq!(grants.script_access(true), ScriptMidiAccess::None);
    assert!(grants.view(&[], true).is_none());
    assert_eq!(grants.playback_ports().count(), 0);
    grants.sharing = true;
    grants.outputs.insert(
        11,
        OutputGrant::new(settings.current.midi_output(11).unwrap()),
    );
    grants.sync(2, &settings.current, true, false, std::iter::empty());
    assert_ne!(
        grants.view(&[], true).unwrap().selected_outputs[0].handle,
        original
    );
    grants.sync(2, &settings.current, true, true, [11].into_iter());
    assert!(grants.view(&[], true).unwrap().selected_outputs.is_empty());
}

#[test]
fn mcp_midi_input_handles_change_on_selection_project_switch_and_revocation() {
    let mut settings = Settings::default();
    for id in 11..=14 {
        settings.current.set_performance_midi_input(id, true);
    }
    settings.set_midi_inventory(Ok(inventory()));
    let mut grants = Grants {
        sharing: true,
        editing: true,
        ..Default::default()
    };
    let view = |grants: &mut Grants, settings: &Settings, generation, idle| {
        grants.sync(
            generation,
            &settings.current,
            true,
            false,
            std::iter::empty(),
        );
        grants.view(&settings.selected_midi_sources(), idle)
    };
    assert!(settings.current.midi_input(13).is_none());
    for id in 11..=12 {
        grants.inputs.insert(
            id,
            SharedPort::new(settings.current.midi_input(id).unwrap()),
        );
    }
    let original = view(&mut grants, &settings, 1, true).unwrap();
    assert_eq!(original.selected_inputs.len(), 2);
    let left = original.selected_inputs[0].handle;
    let right = original.selected_inputs[1].handle;
    assert_ne!(left, right);
    settings.current.set_performance_midi_input(11, false);
    let changed = view(&mut grants, &settings, 1, false).unwrap();
    assert!(!changed.allow_input_edit);
    assert_eq!(changed.selected_inputs[0].handle, right);
    settings.current.set_performance_midi_input(11, true);
    assert_eq!(
        view(&mut grants, &settings, 1, true)
            .unwrap()
            .selected_inputs
            .len(),
        1
    );
    grants.inputs.insert(
        11,
        SharedPort::new(settings.current.midi_input(11).unwrap()),
    );
    let restored = view(&mut grants, &settings, 1, true).unwrap();
    assert_ne!(restored.selected_inputs[1].handle, left);
    assert_eq!(restored.selected_inputs[0].handle, right);
    assert!(view(&mut grants, &settings, 2, true).is_none());
    grants.sharing = true;
    grants.inputs.insert(
        12,
        SharedPort::new(settings.current.midi_input(12).unwrap()),
    );
    let switched = view(&mut grants, &settings, 2, true)
        .unwrap()
        .selected_inputs[0]
        .handle;
    assert_ne!(switched, right);
    grants.sharing = false;
    assert!(view(&mut grants, &settings, 2, true).is_none());
    grants.sharing = true;
    grants.inputs.insert(
        12,
        SharedPort::new(settings.current.midi_input(12).unwrap()),
    );
    assert_ne!(
        view(&mut grants, &settings, 2, true)
            .unwrap()
            .selected_inputs[0]
            .handle,
        switched
    );
}

fn toggle(app: &mut Desktop, ctx: &egui::Context, label: &str) {
    use egui::{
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
                    app.mcp.host.show(
                        ui,
                        app.mcp.server.as_mut().unwrap(),
                        &app.recording,
                        &app.playback,
                        &app.settings.current,
                    );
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
fn f2269_scoped_port_picker_routes_twins_and_forgets_replaced_devices() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":19,"externalMidi":{"channel":4}},
        "midiInputs":[{"uid":midi_source_uid(14),"name":"Private keyboard","channels":1}]}]
    })).unwrap();
    let mut app = http_tests::start(&ctx, dir.path(), "mixer,arrangement", document);
    for id in 11..=14 {
        app.settings.current.set_performance_midi_input(id, true);
    }
    app.settings.set_midi_inventory(Ok(inventory()));
    assert_eq!(app.settings.midi_input_label(11), "Twin (11)");
    assert_eq!(app.settings.midi_input_label(12), "Twin (12)");
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let call = |app: &mut Desktop, name, args| http_tests::call(app, &ctx, name, args, |_| {});
    let get = |app: &mut Desktop| {
        http_tests::result(&call(app, "get_track_midi_input", json!({"trackId":track})))
    };
    let list = |app: &mut Desktop| http_tests::result(&call(app, "list_midi_outputs", json!({})));
    toggle(&mut app, &ctx, "Share saved MIDI routes");
    let private = get(&mut app);
    assert_eq!(private["selectedInputs"], json!([]));
    assert!(!private.to_string().contains("Private"));
    for label in [
        "Share MIDI input Twin (11)",
        "Share MIDI input Twin (12)",
        "Share MIDI output Twin (11)",
        "Share MIDI output Twin (12)",
        "Allow route edits to Twin (12)",
        "Allow MIDI input edits while stopped",
    ] {
        toggle(&mut app, &ctx, label);
    }
    let inputs = get(&mut app)["selectedInputs"].clone();
    let outputs = list(&mut app);
    for devices in [&inputs, &outputs] {
        assert_eq!(devices.as_array().unwrap().len(), 2);
        assert_eq!(devices[0]["name"], "Twin");
        assert_eq!(devices[1]["name"], "Twin");
        assert_ne!(devices[0]["uid"], devices[1]["uid"]);
        assert!(!devices.to_string().contains("Private"));
    }
    http_tests::result(&call(
        &mut app,
        "set_track_midi_input",
        json!({"trackId":track,"inputs":[
            {"uid":inputs[0]["uid"],"channels":[1,7]},
            {"uid":inputs[1]["uid"],"channels":[16]}
        ]}),
    ));
    let set = |app: &mut Desktop, uid: &serde_json::Value| {
        call(
            app,
            "set_external_midi",
            json!({"trackId":track,"outputUid":uid,"channel":"keep"}),
        )
    };
    let denied = |reply: serde_json::Value| {
        assert!(
            reply["result"]["isError"] == true || reply["error"].is_object(),
            "{reply}"
        )
    };
    denied(set(&mut app, &outputs[0]["uid"]));
    http_tests::result(&set(&mut app, &outputs[1]["uid"]));
    let session = &mut app.workspace.as_mut().unwrap().session;
    let configured = session.document().manifest()["tracks"][0].clone();
    assert_eq!(configured["instrument"]["externalMidi"]["outputUid"], "12");
    assert_eq!(configured["midiInputs"][0]["uid"], midi_source_uid(11));
    assert_eq!(configured["midiInputs"][1]["channels"], 32768);
    let path = dir.path().join("Routing.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    assert_eq!(
        ProjectDocument::open(&path).unwrap().manifest()["tracks"][0],
        configured
    );
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiInputs"][0]["name"],
        "Private keyboard"
    );
    for _ in 0..2 {
        session.redo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest()["tracks"][0], configured);
    let mut changed = inventory();
    changed.inputs[1].name = "Replacement".into();
    changed.outputs.remove(1);
    app.settings.set_midi_inventory(Ok(changed));
    assert_eq!(get(&mut app)["selectedInputs"], json!([inputs[0]]));
    assert_eq!(list(&mut app), json!([outputs[0]]));
    app.settings.set_midi_inventory(Ok(inventory()));
    assert_eq!(list(&mut app), json!([outputs[0]]));
    toggle(&mut app, &ctx, "Share MIDI input Twin (12)");
    toggle(&mut app, &ctx, "Share MIDI output Twin (12)");
    toggle(&mut app, &ctx, "Allow route edits to Twin (12)");
    assert_ne!(get(&mut app)["selectedInputs"][1]["uid"], inputs[1]["uid"]);
    assert_ne!(list(&mut app)[1]["uid"], outputs[1]["uid"]);
    denied(set(&mut app, &outputs[1]["uid"]));
    // Two inventory refreshes can arrive before the next MCP request.
    let mut unplugged = inventory();
    unplugged.inputs.remove(1);
    unplugged.outputs.remove(1);
    app.settings.set_midi_inventory(Ok(unplugged));
    app.settings.set_midi_inventory(Ok(inventory()));
    assert_eq!(get(&mut app)["selectedInputs"], json!([inputs[0]]));
    assert_eq!(list(&mut app), json!([outputs[0]]));
    toggle(&mut app, &ctx, "Share MIDI output Twin (11)");
    assert!(!http_tests::publishes(&mut app, "list_midi_outputs"));
    toggle(&mut app, &ctx, "Share saved MIDI routes");
    http_tests::assert_disabled(&call(&mut app, "list_midi_outputs", json!({})));
    app.stop_mcp();
}

/// The listener comes back with the next project. The ports chosen for the last one do not.
#[test]
fn f2269_port_choices_end_with_the_project_while_the_listener_returns() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = http_tests::start(
        &ctx,
        dir.path(),
        "mixer,arrangement",
        ProjectDocument::new(),
    );
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    app.settings.current.mcp_listener = Some(McpListenerPreferences {
        port: 0,
        toolsets: "mixer,arrangement".into(),
        keep_on: Some(address.port()),
    });
    app.settings.set_midi_inventory(Ok(inventory()));
    let choices = [
        "Share saved MIDI routes",
        "Share MIDI output Twin (11)",
        "Share MIDI output Twin (12)",
    ];
    for label in choices {
        toggle(&mut app, &ctx, label);
    }
    let list = |app: &mut Desktop| {
        http_tests::result(&http_tests::call(
            app,
            &ctx,
            "list_midi_outputs",
            json!({}),
            |_| {},
        ))
    };
    let before = list(&mut app);
    assert_eq!(before.as_array().unwrap().len(), 2);

    app.perform(Transition::New, &ctx);
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.mcp.server.is_none() {
        assert!(Instant::now() < deadline, "the listener did not return");
        app.restore_listeners(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.mcp.server.as_ref().unwrap().local_addr(), address);
    app.sync_mcp_grants().unwrap();
    assert!(!http_tests::publishes(&mut app, "list_midi_outputs"));

    // Choosing one port again shares that port only, under a new ID.
    for label in &choices[..2] {
        toggle(&mut app, &ctx, label);
    }
    let after = list(&mut app);
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_ne!(after[0]["uid"], before[0]["uid"]);
    app.stop_mcp();
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn f2272_link_a_device_to_its_track_handle_only_with_both_grants() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":0}}]
        }))
        .unwrap();
    let mut app = http_tests::start(&ctx, dir.path(), "mixer,controllers", document);
    for id in [11, 12] {
        app.settings.current.set_performance_midi_input(id, true);
    }
    app.settings.set_midi_inventory(Ok(inventory()));
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let call = |app: &mut Desktop, name, args| {
        http_tests::result(&http_tests::call(app, &ctx, name, args, |_| {}))
    };
    let devices = |app: &mut Desktop| call(app, "list_midi_devices", json!({}));
    toggle(&mut app, &ctx, "Share saved MIDI routes");
    toggle(&mut app, &ctx, "Share MIDI input Twin (12)");
    toggle(&mut app, &ctx, "Allow MIDI input edits while stopped");
    toggle(
        &mut app,
        &ctx,
        "Share this controller input, loaded profile information, and the Session and device selections",
    );
    assert_eq!(devices(&mut app), json!([]));
    toggle(&mut app, &ctx, "Share activity and listening for Twin (11)");
    toggle(&mut app, &ctx, "Share activity and listening for Twin (12)");
    let rows = devices(&mut app);
    assert!(rows[0].get("routeUid").is_none());
    let route = &rows[1]["routeUid"];
    assert!(route.is_string());
    let inputs = call(&mut app, "get_track_midi_input", json!({"trackId":track}));
    assert_eq!(inputs["selectedInputs"][0]["uid"], *route);
    call(
        &mut app,
        "set_track_midi_input",
        json!({"trackId":track, "uid":route, "channel":6}),
    );
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["midiInputs"][0]["uid"],
        midi_source_uid(12)
    );
    toggle(&mut app, &ctx, "Share MIDI input Twin (12)");
    let unlinked = devices(&mut app);
    assert_eq!(unlinked[1]["uid"], rows[1]["uid"]);
    assert!(unlinked[1].get("routeUid").is_none());
    toggle(&mut app, &ctx, "Share MIDI input Twin (12)");
    assert_ne!(devices(&mut app)[1]["routeUid"], *route);
    toggle(&mut app, &ctx, "Share activity and listening for Twin (12)");
    assert_eq!(devices(&mut app), json!([rows[0]]));
    app.stop_mcp();
}
