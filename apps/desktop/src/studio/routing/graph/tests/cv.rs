// SPDX-License-Identifier: AGPL-3.0-only

use super::{Surface, egui, json, project};
use ndms_session::ProjectSession;

#[test]
fn drag_to_labelled_cv_input_reconnect_and_remove_are_undoable() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0,"name":"Source","modulators":[{"id":3,"kind":4}]},
        {"type":0,"name":"Target","devices":[
            {"name":"First Gain","builtinKind":4,"params":[-7.0,0.0]},
            {"name":"Other Gain","builtinKind":4,"params":[-12.0,0.0]}
        ]}
    ])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);

    assert!(
        graph
            .patch(&session, "Macro 3 · CV out", "First Gain · Audio in")
            .is_empty()
    );
    assert!(
        graph
            .patch(
                &session,
                "Macro 3 · CV out",
                "First Gain · CV parameter input"
            )
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let add = graph.click(&session, "Gain");
    assert_eq!(add.commands.len(), 1);
    session.apply(session.stamp(), &add.commands).unwrap();
    let first = session.document().manifest().clone();
    assert_eq!(
        first["tracks"][0]["cvLinks"],
        json!([
            {"source":3,"targetTrack":1,"device":0,"param":0,"base":-7.0}
        ])
    );
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();

    graph.frame(&session, vec![]);
    graph.click(&session, "First Gain · CV in");
    graph.frame(&session, vec![]);
    assert!(graph.click(&session, "Reconnect CV").commands.is_empty());
    graph.frame(&session, vec![]);
    assert!(
        graph
            .click(&session, "Other Gain · CV parameter input")
            .commands
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let reconnect = graph.click(&session, "Gain");
    assert_eq!(reconnect.commands.len(), 1);
    session.apply(session.stamp(), &reconnect.commands).unwrap();
    let second = session.document().manifest().clone();
    assert_eq!(
        second["tracks"][0]["cvLinks"],
        json!([
            {"source":3,"targetTrack":1,"device":1,"param":0,"base":-12.0}
        ])
    );
    graph.frame(&session, vec![]);
    graph.click(&session, "Other Gain · CV in");
    graph.frame(&session, vec![]);
    let remove = graph.click(&session, "Remove CV");
    assert_eq!(remove.commands.len(), 1);
    session.apply(session.stamp(), &remove.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([])
    );

    for expected in [second, first, original] {
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &expected);
    }
}

#[test]
fn labelled_math_and_scope_cv_ports_reject_foreign_sources_and_cycles() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0,"name":"Source","modulators":[{"id":1,"kind":4},{"id":2,"kind":5},{"id":3,"kind":6}]},
        {"type":0,"name":"Other","modulators":[{"id":4,"kind":4}]}
    ])));
    let mut graph = Surface::new(&session);
    let original = session.document().manifest().clone();

    assert!(
        graph
            .patch(&session, "Macro 4 · CV out", "Math 2 · CV A in")
            .is_empty()
    );
    let connect = graph.patch(&session, "Macro 1 · CV out", "Math 2 · CV A in");
    assert_eq!(connect.len(), 1);
    session.apply(session.stamp(), &connect).unwrap();
    graph.frame(&session, vec![]);
    let connect = graph.patch(&session, "Math 2 · CV out", "Scope 3 · CV A in");
    assert_eq!(connect.len(), 1);
    session.apply(session.stamp(), &connect).unwrap();
    graph.frame(&session, vec![]);

    let before = session.stamp();
    let cyclic = graph.patch(&session, "Scope 3 · CV out", "Math 2 · CV B in");
    assert_eq!(cyclic.len(), 1);
    assert!(session.apply(before, &cyclic).is_err());
    assert_eq!(session.stamp(), before);
    let mods = &session.document().manifest()["tracks"][0]["modulators"];
    assert_eq!(mods[1]["inputA"], 1);
    assert_eq!(mods[2]["inputA"], 2);

    graph.click(&session, "Scope 3 · CV A in");
    graph.frame(&session, vec![]);
    let remove = graph.click(&session, "Remove CV");
    assert_eq!(remove.commands.len(), 1);
    session.apply(session.stamp(), &remove.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["modulators"][2]["inputA"],
        -1
    );
    for _ in 0..3 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &original);

    graph.frame(&session, vec![]);
    graph.click(&session, "Macro 1 · CV out");
    graph.frame(
        &session,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(
        graph
            .click(&session, "Math 2 · CV A in")
            .commands
            .is_empty()
    );
}

#[test]
fn parameter_output_drag_picks_both_live_endpoints_before_creating_a_route() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0,"name":"Source","devices":[
            {"name":"Sending Gain","builtinKind":4,"params":[-3.0,0.0]}
        ],"modulators":[{"id":1,"kind":5}]},
        {"type":0,"name":"Target","devices":[
            {"name":"Receiving Gain","builtinKind":4,"params":[-12.0,0.0]}
        ]}
    ])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    let source = "Sending Gain · CV out";
    let target = "Receiving Gain · CV parameter input";

    assert!(graph.patch(&session, source, "Math 1 · CV A in").is_empty());
    assert!(
        !graph
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Filter parameters"))
    );

    assert!(graph.patch(&session, source, target).is_empty());
    graph.frame(&session, vec![]);
    assert!(graph.click(&session, "Gain").commands.is_empty());
    graph.frame(&session, vec![]);
    graph.node("CV target parameter");
    let escape = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    assert!(graph.frame(&session, vec![escape]).commands.is_empty());
    graph.frame(&session, vec![]);
    assert!(
        !graph
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Filter parameters"))
    );
    assert_eq!(session.document().manifest(), &original);

    assert!(graph.patch(&session, source, target).is_empty());
    graph.frame(&session, vec![]);
    assert!(graph.click(&session, "Gain").commands.is_empty());
    graph.frame(&session, vec![]);
    let stale_choice = graph.node("Gain").0;
    let track = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::RenameTrack {
                track,
                name: "Updated".into(),
            }],
        )
        .unwrap();
    assert!(
        graph
            .frame(
                &session,
                vec![egui::Event::AccessKitActionRequest(
                    egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Click,
                        target: stale_choice,
                        data: None,
                    }
                )]
            )
            .commands
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let before_route = session.document().manifest().clone();

    assert!(graph.patch(&session, source, target).is_empty());
    graph.frame(&session, vec![]);
    assert!(graph.click(&session, "Gain").commands.is_empty());
    graph.frame(&session, vec![]);
    let edit = graph.click(&session, "Gain");
    assert_eq!(edit.commands.len(), 1);
    session.apply(session.stamp(), &edit.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([
            {"sourceKind":1,"sourceDevice":0,"sourceParam":0,"targetTrack":1,"device":0,"param":0,"base":-12.0}
        ])
    );
    let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    renderer.process(&mut [[0.0; 2]; 128]);
    assert_eq!(
        renderer.cv_audio_parameter(
            ndms_engine::EffectId {
                node: ndms_engine::NodeId::Track(1),
                slot: Some(0),
            },
            None,
            0,
        ),
        Some(9.0)
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before_route);
}

#[track_caller]
fn cv_drop(
    graph: &mut Surface,
    session: &ProjectSession,
    to: egui::Pos2,
    node: &str,
) -> Vec<ndms_session::Command> {
    let from = graph.bounds("Macro 3 · CV out").center();
    let card = egui::Rect::from_min_max(
        graph.bounds(node).min,
        graph.bounds(&format!("Resize {node}")).max,
    );
    assert!(
        card.contains(to),
        "target {to:?} outside the {node} card {card:?}"
    );
    graph.drag(session, from, to)
}

#[test]
fn modular_cv_drop_links_the_visible_xs_parameter_and_undoes_once() {
    let mut session = ProjectSession::new(project(json!([{
        "type": 0, "name": "Track", "modulators": [{"id": 3, "kind": 4}],
        "devices": [{"name": "Utility", "builtinKind": 4, "params": [-7.0, 0.2]}]
    }])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    graph.click(&session, "Utility · XS");
    graph.frame(&session, vec![]);
    let grip = graph.bounds("Resize Utility").center();
    assert!(
        graph
            .drag(&session, grip, grip + egui::vec2(40.0, 136.0))
            .is_empty()
    );
    graph.frame(&session, vec![]);
    graph.click(&session, "Parameters");
    graph.frame(&session, vec![]);
    graph.frame(&session, vec![]);

    let to = graph.bounds("Balance").center();
    let commands = cv_drop(&mut graph, &session, to, "Utility");
    assert_eq!(commands.len(), 1);
    assert!(
        !graph
            .tree
            .nodes
            .iter()
            .any(|(_, node)| { node.label() == Some("Filter parameters") })
    );
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"source":3,"targetTrack":-1,"device":0,"param":1,"base":0.2}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn modular_cv_drop_uses_the_shutter_control_binding_and_rejects_stale_release() {
    use ndms_session::Command;

    let mut session = ProjectSession::new(project(json!([{
        "type": 0, "name": "Track", "modulators": [{"id": 3, "kind": 4}],
        "devices": [{"name": "Shutter", "builtinKind": 19, "params": [0.4]}]
    }])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);

    let grip = graph.bounds("Resize Shutter").center();
    assert!(
        graph
            .drag(&session, grip, grip + egui::vec2(0.0, 80.0))
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let to = graph.bounds("Threshold dB").center();
    let commands = cv_drop(&mut graph, &session, to, "Shutter");
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"source":3,"targetTrack":-1,"device":0,"param":0,"base":0.4}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    graph.frame(&session, vec![]);

    let from = graph.bounds("Macro 3 · CV out").center();
    let to = graph.bounds("Threshold dB").center();
    for events in [
        vec![egui::Event::PointerMoved(from)],
        vec![super::pointer(from, true)],
        vec![egui::Event::PointerMoved(to)],
    ] {
        assert!(graph.frame(&session, events).commands.is_empty());
    }
    assert!(graph.studio.routing.patch.is_some());
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track: session.track_id(0).unwrap(),
                name: "Renamed".into(),
            }],
        )
        .unwrap();
    assert!(
        graph
            .frame(&session, vec![super::pointer(to, false)])
            .commands
            .is_empty()
    );
    assert!(session.document().manifest()["tracks"][0]["cvLinks"].is_null());
}

#[test]
fn modular_cv_drop_resolves_each_fusion_pad_region() {
    let mut session = ProjectSession::new(project(json!([{
        "type": 0, "name": "Track", "modulators": [{"id": 3, "kind": 4}],
        "devices": [{"name": "Fusion", "builtinKind": 29, "params": [0.0, 0.0, 0.25, 0.75]}]
    }])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    for (fraction, parameter) in [(0.25, 3), (0.75, 2)] {
        let pad = graph.bounds("Fusion morph and crossfade pad").shrink(8.0);
        let target = egui::pos2(egui::lerp(pad.x_range(), fraction), pad.top() + 16.0);
        let commands = cv_drop(&mut graph, &session, target, "Fusion");
        assert_eq!(commands.len(), 1);
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["param"],
            parameter
        );
        graph.frame(&session, vec![]);
    }
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn modular_cv_drop_skips_hidden_and_disabled_controls_but_keeps_node_picker() {
    let session = ProjectSession::new(project(json!([{
        "type": 0, "name": "Track", "modulators": [{"id": 3, "kind": 4}],
        "devices": [{"name": "Utility", "builtinKind": 4}]
    }])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    graph.click(&session, "Utility · XS");
    graph.frame(&session, vec![]);
    let grip = graph.bounds("Resize Utility").center();
    assert!(
        graph
            .drag(&session, grip, grip + egui::vec2(40.0, 136.0))
            .is_empty()
    );
    graph.frame(&session, vec![]);
    graph.click(&session, "Parameters");
    graph.frame(&session, vec![]);
    graph.frame(&session, vec![]);

    let to = graph.bounds("Gain").center();
    graph.editable = false;
    graph.frame(&session, vec![]);
    assert!(cv_drop(&mut graph, &session, to, "Utility").is_empty());
    graph.frame(&session, vec![]);
    graph.node("CV target parameter");

    graph.frame(
        &session,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    graph.editable = true;
    graph.frame(&session, vec![]);
    graph.click(&session, "Parameters");
    graph.frame(&session, vec![]);
    graph.frame(&session, vec![]);
    assert!(
        !graph
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Gain"))
    );
    assert!(cv_drop(&mut graph, &session, to, "Utility").is_empty());
    graph.frame(&session, vec![]);
    graph.node("CV target parameter");
    assert_eq!(session.document().manifest(), &original);
}
