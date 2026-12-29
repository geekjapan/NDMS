// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;

fn project(ctx: &Context, track: Value) -> Desktop {
    let mut app = desktop(ctx);
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
        .unwrap();
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.device_editor.palette_catalog_fixture = vec![PluginDescriptor {
        id: PluginId::Vst3([9; 16]),
        name: "Synthetic prism".into(),
        vendor: Some("Fixture".into()),
        category: None,
        instrument: true,
        version: 1,
    }];
    app
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn reopened(app: &Desktop) -> ProjectDocument {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("palette.nota");
    ndms_storage::save_as(session(app).document(), &path).unwrap();
    ProjectDocument::open(&path).unwrap()
}

fn click(app: &mut Desktop, ctx: &Context, label: &str) {
    let (nodes, _) = frame(app, ctx, vec![]);
    let target = nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
        .unwrap_or_else(|| panic!("missing {label}"));
    let (_, actions) = frame(
        app,
        ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target,
            data: None,
        })],
    );
    for action in actions {
        app.dispatch(action, ctx);
    }
}

fn review(app: &mut Desktop, ctx: &Context, modifiers: Modifiers) {
    let stamp = session(app).stamp();
    let (_, actions) = frame(app, ctx, vec![key(Key::Enter, modifiers)]);
    for action in actions {
        app.dispatch(action, ctx);
    }
    assert_eq!(session(app).stamp(), stamp);
    let (nodes, _) = frame(app, ctx, vec![]);
    node(&nodes, "Replace");
    node(&nodes, "Cancel");
}

#[test]
fn external_instrument_requires_confirmation_and_round_trips_in_one_edit() {
    let ctx = Context::default();
    let mut app = project(
        &ctx,
        json!({
            "type":1,"name":"Keys","instrument":{"kind":6,"params":[0.26,0.73],"presetName":"My tone"},
            "devices":[{"builtinKind":4}],"automation":[
                {"target":3,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.5}]},
                {"target":2,"deviceIndex":0,"paramIndex":0,"points":[{"beat":1,"value":0.7}]}
            ]
        }),
    );
    let before = session(&app).document().manifest().clone();
    let track = session(&app).track_id(0).unwrap();
    let old = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("+synthetic prism".into())],
    );
    node(&nodes, "→ Keys · replace Volt");
    review(&mut app, &ctx, Modifiers::NONE);
    click(&mut app, &ctx, "Cancel");
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());
    review(&mut app, &ctx, Modifiers::NONE);
    click(&mut app, &ctx, "Replace");
    assert!(app.palette.is_none());
    let after = session(&app).document().manifest().clone();
    let mut expected = before.clone();
    expected["tracks"][0]["instrument"] = json!({
        "kind":-1, "pluginId":PluginId::Vst3([9;16]),"pluginName":"Synthetic prism","bypassed":true
    });
    expected["tracks"][0]["automation"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    assert_eq!(after, expected);
    assert_eq!(reopened(&app).manifest()["tracks"], after["tracks"]);
    assert!(app.device_editor.poll_runtime_approval().is_none());
    let new = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    assert_ne!(old, new);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert_eq!(
        session(&app).device_id(track, DeviceKind::Instrument, 0),
        Some(old)
    );
    assert!(!session(&app).can_undo());
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
    assert_eq!(
        session(&app).device_id(track, DeviceKind::Instrument, 0),
        Some(new)
    );
}

#[test]
fn replacement_rechecks_catalog_and_project_after_review() {
    for changed_project in [false, true] {
        let ctx = Context::default();
        let mut app = project(
            &ctx,
            json!({"type":1,"name":"Keys","instrument":{"kind":-1,
            "pluginId":PluginId::Vst2(412),"pluginName":"Old prism","bypassed":true}}),
        );
        open(&mut app, &ctx);
        let (nodes, _) = frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("+synthetic prism".into())],
        );
        node(&nodes, "→ Keys · replace Old prism");
        review(&mut app, &ctx, Modifiers::NONE);
        if changed_project {
            let track = session(&app).track_id(0).unwrap();
            app.dispatch(
                Action::Commands(vec![ndms_session::Command::RenameTrack {
                    track,
                    name: "Edited".into(),
                }]),
                &ctx,
            );
        } else {
            app.device_editor.palette_catalog_fixture[0].version += 1;
        }
        let before = session(&app).document().manifest().clone();
        click(&mut app, &ctx, "Replace");
        assert_eq!(session(&app).document().manifest(), &before);
        let (nodes, _) = frame(&mut app, &ctx, vec![]);
        node(
            &nodes,
            if changed_project {
                "The project changed before the palette item could be inserted."
            } else {
                "The plug-in is no longer available in the approved catalog."
            },
        );
    }
}

#[test]
fn replacing_hosted_or_custom_instruments_preserves_original_data_on_undo() {
    for (current, label) in [
        (
            json!({"kind":-1, "pluginName":"Old prism", "pluginId":PluginId::Vst2(33),
            "bypassed":true, "opaqueState":{"futureFlag":true}}),
            "Old prism",
        ),
        (
            json!({"kind":20,"bypassed":true,"params":[0.42]}),
            "Custom Instrument",
        ),
    ] {
        let ctx = Context::default();
        let mut app = project(&ctx, json!({"type":1,"name":"Keys","instrument":current}));
        let before = session(&app).document().manifest().clone();
        open(&mut app, &ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("+volt".into())]);
        node(&nodes, &format!("→ Keys · replace {label}"));
        review(&mut app, &ctx, Modifiers::SHIFT);
        click(&mut app, &ctx, "Replace");
        assert_eq!(
            session(&app).document().manifest()["tracks"][0]["instrument"],
            json!({"kind":6})
        );
        let (nodes, _) = frame(&mut app, &ctx, vec![]);
        node(&nodes, "→ Keys · replace Volt");
        frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert_eq!(reopened(&app).manifest()["tracks"], before["tracks"]);
        assert!(!session(&app).can_undo());
    }
}
