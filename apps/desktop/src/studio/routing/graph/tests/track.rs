// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::DeviceKind;

use super::{ProjectSession, Surface, accesskit, json, project};

#[test]
fn track_diagram_edits_the_selected_chain_and_undo_restores_it() {
    let mut session = ProjectSession::new(project(json!([
        {"type": 0, "name": "Unrelated", "devices": [
            {"name": "Other Gain", "builtinKind": 4}
        ]},
        {"type": 1, "name": "Keys",
         "midiEffects": [
             {"name": "Transpose", "kind": 0},
             {"name": "Velocity", "kind": 1}
         ],
         "instrument": {"name": "Lead", "kind": 0},
         "devices": [{"name": "Gain", "builtinKind": 4}]
        }
    ])));
    let track = session.track_id(1).unwrap();
    let transpose = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let initial = session.document().manifest().clone();
    let mut canvas = Surface::new(&session);
    canvas.selected = Some(track);
    assert!(canvas.click(&session, "Track diagram").commands.is_empty());
    canvas.frame(&session, vec![]);
    assert_eq!(
        canvas.node("Bypass Lead").1.role(),
        accesskit::Role::CheckBox
    );
    assert_eq!(
        canvas.node("Bypass Gain").1.role(),
        accesskit::Role::CheckBox
    );
    assert!(!canvas.tree.nodes.iter().any(|(_, node)| {
        node.label()
            .is_some_and(|label| label.contains("Other Gain"))
    }));
    assert!(!session.is_dirty());

    let edit = canvas.click(&session, "Bypass Transpose");
    assert_eq!(edit.commands.len(), 1);
    session.apply(session.stamp(), &edit.commands).unwrap();
    canvas.frame(&session, vec![]);
    assert_eq!(
        canvas.node("Bypass Transpose").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert_eq!(
        session.document().manifest()["tracks"][1]["midiEffects"][0]["bypassed"],
        true
    );

    assert!(
        canvas
            .click(&session, "Order Transpose")
            .commands
            .is_empty()
    );
    canvas.frame(&session, vec![]);
    assert!(canvas.node("Move earlier").1.is_disabled());
    let edit = canvas.click(&session, "Move later");
    assert_eq!(edit.commands.len(), 1);
    session.apply(session.stamp(), &edit.commands).unwrap();
    canvas.frame(&session, vec![]);
    assert_eq!(
        session.device_id(track, DeviceKind::Midi, 1),
        Some(transpose)
    );
    assert!(canvas.bounds("Velocity").left() < canvas.bounds("Transpose").left());
    assert_eq!(
        canvas.node("Bypass Transpose").1.toggled(),
        Some(accesskit::Toggled::True)
    );

    session.undo(session.stamp()).unwrap();
    canvas.frame(&session, vec![]);
    assert!(canvas.bounds("Transpose").left() < canvas.bounds("Velocity").left());
    session.undo(session.stamp()).unwrap();
    canvas.frame(&session, vec![]);
    assert_eq!(
        canvas.node("Bypass Transpose").1.toggled(),
        Some(accesskit::Toggled::False)
    );
    assert_eq!(session.document().manifest(), &initial);
}

#[test]
fn track_diagram_cannot_enable_a_bypassed_hosted_plugin() {
    let session = ProjectSession::new(project(json!([
        {"type": 0, "devices": [
            {"name": "Hosted", "pluginId": "test-only", "bypassed": true}
        ]}
    ])));
    let mut canvas = Surface::new(&session);
    canvas.click(&session, "Track diagram");
    canvas.frame(&session, vec![]);
    assert!(canvas.node("Bypass Hosted").1.is_disabled());
    assert!(canvas.click(&session, "Bypass Hosted").commands.is_empty());
    assert!(!session.is_dirty());
}

#[test]
fn track_diagram_can_follow_an_incoming_cv_route_to_its_source_track() {
    let session = ProjectSession::new(project(json!([
        {"type": 0, "name": "Receiver", "devices": [
            {"name": "Driven Gain", "builtinKind": 4}
        ]},
        {"type": 0, "name": "Control",
         "modulators": [{"kind": 0, "id": 1}],
         "cvLinks": [{"source": 1, "targetTrack": 0, "device": 0, "param": 0, "depth": 0.25}]
        }
    ])));
    let mut canvas = Surface::new(&session);
    canvas.click(&session, "Track diagram");
    canvas.frame(&session, vec![]);
    assert!(
        !canvas
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("LFO 1"))
    );
    canvas.click(&session, "Driven Gain · CV in");
    canvas.frame(&session, vec![]);
    assert_eq!(
        canvas.node("CV depth · LFO 1 → Gain").1.numeric_value(),
        Some(0.25)
    );
    let edit = canvas.click(&session, "Go to source · Control / LFO 1");
    assert_eq!(edit.select_track, session.track_id(1));
    assert!(edit.commands.is_empty());
    canvas.selected = edit.select_track;
    canvas.frame(&session, vec![]);
    assert_eq!(canvas.node("LFO 1").1.role(), accesskit::Role::Button);
    assert!(
        !canvas
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Driven Gain"))
    );
    assert!(!session.is_dirty());
}

#[test]
fn resized_track_nodes_keep_their_dimensions_and_chain_order_through_reorder_and_undo() {
    let mut session = ProjectSession::new(project(json!([
        {"type": 1, "name": "Keys", "midiEffects": [
            {"name": "First", "kind": 0}, {"name": "Second", "kind": 4}
        ]}
    ])));
    let mut canvas = Surface::new(&session);
    canvas.click(&session, "Track diagram");
    canvas.frame(&session, vec![]);

    let original = canvas.bounds("First");
    let header = original.center();
    assert!(
        canvas
            .drag(&session, header, header + super::egui::vec2(0.0, 30.0))
            .is_empty()
    );
    let grip = canvas.bounds("Resize First").center();
    assert!(
        canvas
            .drag(&session, grip, grip + super::egui::vec2(115.0, 47.0))
            .is_empty()
    );
    let resized = canvas.bounds("First");
    let resized_grip = canvas.bounds("Resize First");
    assert!(resized.width() > original.width());
    assert!(resized.top() > original.top());
    assert!(resized.right() < canvas.bounds("Second").left());

    canvas.click(&session, "Order First");
    canvas.frame(&session, vec![]);
    let edit = canvas.click(&session, "Move later");
    session.apply(session.stamp(), &edit.commands).unwrap();
    canvas.frame(&session, vec![]);
    let moved = canvas.bounds("First");
    assert!(canvas.bounds("Second").right() < moved.left());
    assert_eq!(moved.width(), resized.width());
    assert_eq!(moved.top(), resized.top());
    assert_eq!(
        canvas.bounds("Resize First").bottom() - moved.top(),
        resized_grip.bottom() - resized.top()
    );
    assert!(canvas.bounds("Bypass Second").right() < canvas.bounds("Bypass First").left());

    session.undo(session.stamp()).unwrap();
    canvas.frame(&session, vec![]);
    assert_eq!(canvas.bounds("First"), resized);
    assert_eq!(canvas.bounds("Resize First"), resized_grip);
    assert!(canvas.bounds("First").right() < canvas.bounds("Second").left());
}

#[test]
fn track_diagram_names_new_midi_effect_controls_using_their_registered_kind() {
    use ndms_midi_effects::MidiEffectKind;
    use ndms_session::Command;

    let mut session = ProjectSession::new(project(json!([{"type": 1, "name": "Keys"}])));
    let track = session.track_id(0).unwrap();
    let devices = [MidiEffectKind::Arpeggiator, MidiEffectKind::Velocity];
    let commands = devices
        .into_iter()
        .enumerate()
        .map(|(index, kind)| Command::InsertDevice {
            track,
            kind: DeviceKind::Midi,
            builtin_kind: kind as i32,
            index,
        })
        .collect::<Vec<_>>();
    session.apply(session.stamp(), &commands).unwrap();

    let mut canvas = Surface::new(&session);
    canvas.click(&session, "Track diagram");
    canvas.frame(&session, vec![]);
    for name in ["Arpeggiator", "Velocity"] {
        assert_eq!(
            canvas.node(&format!("Bypass {name}")).1.role(),
            accesskit::Role::CheckBox
        );
        assert_eq!(
            canvas.node(&format!("Order {name}")).1.role(),
            accesskit::Role::Button
        );
    }

    let edit = canvas.click(&session, "Bypass Velocity");
    session.apply(session.stamp(), &edit.commands).unwrap();
    let effects = &session.document().manifest()["tracks"][0]["midiEffects"];
    assert_eq!(effects[0]["bypassed"], false);
    assert_eq!(effects[1]["bypassed"], true);
}

#[test]
fn modular_card_size_and_position_survive_reopen_without_changing_detail() {
    let root = tempfile::tempdir().unwrap();
    let bundle = root.path().canonicalize().unwrap().join("Cards.nota");
    let saved = ndms_storage::save_as(
        &project(json!([{
            "type": 0,
            "name": "Track",
            "devices": [{"builtinKind": 19, "name": "Shutter"}]
        }])),
        &bundle,
    )
    .unwrap();
    let mut session = ProjectSession::new(saved);
    let initial = session.document().manifest().clone();
    let mut canvas = Surface::new(&session);
    canvas.click(&session, "Track diagram");
    canvas.frame(&session, vec![]);
    assert_eq!(
        canvas.node("Shutter · S").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    let small = canvas.bounds("Shutter");
    canvas.click(&session, "Shutter · L");
    canvas.frame(&session, vec![]);
    assert!(canvas.bounds("Shutter").width() > small.width());
    assert_eq!(canvas.node("Pattern").1.role(), accesskit::Role::Button);

    canvas.click(&session, "Shutter · XS");
    canvas.frame(&session, vec![]);
    canvas.click(&session, "Parameters");
    canvas.frame(&session, vec![]);
    canvas.frame(&session, vec![]);
    let control = canvas.node("Floor").0;
    let edit = canvas.frame(
        &session,
        vec![super::egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::SetValue,
                target: control,
                data: Some(accesskit::ActionData::NumericValue(0.5)),
            },
        )],
    );
    assert_eq!(edit.commands.len(), 1);
    session.apply(session.stamp(), &edit.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["params"][5],
        0.5
    );
    session.undo(session.stamp()).unwrap();

    canvas.frame(&session, vec![]);
    let header = canvas.bounds("Shutter");
    let from = header.left_center() + super::egui::vec2(20.0, 0.0);
    assert!(
        canvas
            .drag(&session, from, from + super::egui::vec2(10.0, 28.0))
            .is_empty()
    );
    let moved = canvas.bounds("Shutter");
    assert!(moved.top() > header.top());
    assert_eq!(session.document().manifest(), &initial);
    canvas.studio.save_routing_layout(&session).unwrap();

    let reopened = ProjectSession::new(super::ProjectDocument::open(&bundle).unwrap());
    let mut canvas = Surface::new(&reopened);
    canvas.click(&reopened, "Track diagram");
    canvas.frame(&reopened, vec![]);
    assert_eq!(
        canvas.node("Shutter · XS").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert_eq!(canvas.bounds("Shutter"), moved);
}

#[test]
fn modular_node_actions_duplicate_and_remove_through_session_history() {
    let mut session = ProjectSession::new(project(json!([{
        "type": 0,
        "devices": [{"builtinKind": 4, "name": "Utility", "params": [3.0]}]
    }])));
    let original = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut canvas = Surface::new(&session);
    canvas.click(&session, "Track diagram");
    canvas.frame(&session, vec![]);
    canvas.click(&session, "Actions Utility");
    canvas.frame(&session, vec![]);
    let duplicate = canvas.click(&session, "Duplicate");
    session.apply(session.stamp(), &duplicate.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][1]["params"][0],
        3.0
    );
    assert_ne!(session.device_id(track, DeviceKind::Audio, 1), Some(id));
    session.undo(session.stamp()).unwrap();
    canvas.frame(&session, vec![]);

    canvas.click(&session, "Actions Utility");
    canvas.frame(&session, vec![]);
    let remove = canvas.click(&session, "Remove");
    session.apply(session.stamp(), &remove.commands).unwrap();
    assert!(session.device_id(track, DeviceKind::Audio, 0).is_none());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(id));
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn f2154_main_modular_fit_and_bypass_alternate_keys_respect_focus_and_undo() {
    use crate::{Action, Desktop, View, Workspace};
    use eframe::egui::{self, Event, Key, Modifiers};
    let ctx = egui::Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.view = View::Modular;
    app.workspace = Some(Workspace::new(
        project(
            json!([{"type":0,"name":"Test","devices":[{"builtinKind":4,"name":"Gain"},{"builtinKind":4,"name":"Other"}]}]),
        ),
        &ctx,
        false,
    ));
    let ws = app.workspace.as_ref().unwrap();
    let before = ws.session.document().manifest().clone();
    let mut surface = Surface::new(&ws.session);
    surface.click(&ws.session, "Track diagram");
    surface.frame(&ws.session, vec![]);
    surface.click(&ws.session, "Gain");
    let chord = |key| egui::KeyboardShortcut::new(Modifiers::NONE, key);
    app.settings.current = serde_json::from_value(
        json!({"shortcuts":{"modular.fit":chord(Key::F6),"modular.bypass":chord(Key::F7)}}),
    )
    .unwrap();
    let press = |app: &mut Desktop, surface: &mut Surface, key| {
        std::mem::swap(&mut app.studio, &mut surface.studio);
        let mut actions = vec![];
        let _ = surface.ctx.run(
            egui::RawInput {
                events: [true, false]
                    .map(|pressed| Event::Key {
                        key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    })
                    .into(),
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx, &mut actions),
        );
        for action in actions {
            app.dispatch(action, &surface.ctx);
        }
        std::mem::swap(&mut app.studio, &mut surface.studio);
        surface.frame(&app.workspace.as_ref().unwrap().session, vec![]);
    };
    for key in [Key::B, Key::F] {
        press(&mut app, &mut surface, key);
    }
    assert!(!surface.studio.routing.fit);
    app.ime_active = true;
    press(&mut app, &mut surface, Key::F7);
    app.ime_active = false;
    press(&mut app, &mut surface, Key::F6);
    assert!(surface.studio.routing.fit);
    assert!(surface.studio.routing.canvas_transform.scaling > 0.);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    press(&mut app, &mut surface, Key::F7);
    let after = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    assert_eq!(after["tracks"][0]["devices"][0]["bypassed"], true);
    assert_eq!(
        after["tracks"][0]["devices"][1],
        before["tracks"][0]["devices"][1]
    );
    app.dispatch(Action::Undo, &surface.ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    app.dispatch(Action::Redo, &surface.ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &after
    );
    surface.click(&app.workspace.as_ref().unwrap().session, "Fit");
    assert!(!surface.studio.routing.fit);
}
