// SPDX-License-Identifier: AGPL-3.0-only

use super::{Surface, egui, json, project};
use ndms_session::{Command, CvDevice, DeviceKind, ProjectSession};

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
fn modular_cv_drop_respects_the_visible_card_when_nodes_overlap() {
    use super::super::{Placement, model::NodeId};

    let mut session = ProjectSession::new(project(json!([{
        "type": 0, "name": "Track",
        "modulators": [{"id": 3, "kind": 4}, {"id": 4, "kind": 5}],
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

    let math = NodeId::Modulator(session.track_id(0), 4);
    let utility = NodeId::Device(
        session
            .device_id(
                session.track_id(0).unwrap(),
                ndms_session::DeviceKind::Audio,
                0,
            )
            .unwrap(),
    );
    let place_math =
        |graph: &mut Surface, session: &ProjectSession, position: egui::Pos2, front| {
            let origin = graph.studio.routing.viewport.unwrap().4;
            let layout = graph.studio.routing.layout.as_mut().unwrap();
            layout.canvas_placements.insert(math);
            layout.track_positions.insert(
                math,
                Placement {
                    position: (position - origin).to_pos2(),
                    size: egui::vec2(164.0, 120.0),
                },
            );
            graph.studio.routing.front = Some(front);
            graph.frame(session, vec![]);
            graph.frame(session, vec![]);
        };

    let target = graph.bounds("Balance").center();
    let port_offset = graph.bounds("Math 4 · CV A in").center() - graph.bounds("Math 4").min;
    place_math(&mut graph, &session, target - port_offset, utility);
    assert_eq!(graph.bounds("Math 4 · CV A in").center(), target);
    let card_bounds = graph.bounds("Utility");
    let commands = cv_drop(&mut graph, &session, target, "Utility");
    assert_eq!(graph.bounds("Utility"), card_bounds);
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"source":3,"targetTrack":-1,"device":0,"param":1,"base":0.2}])
    );
    assert!(session.document().manifest()["tracks"][0]["modulators"][1]["inputA"].is_null());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);

    for (port, field) in [("A", "inputA"), ("B", "inputB")] {
        let caption = format!("Math 4 · CV {port} in");
        let offset = graph.bounds(&caption).center() - graph.bounds("Math 4").min;
        place_math(
            &mut graph,
            &session,
            target - offset + egui::vec2(3.0, 0.0),
            math,
        );
        assert!(target.x < graph.bounds("Math 4").left());
        assert!(graph.bounds(&caption).contains(target));
        assert!(graph.bounds("Balance").contains(target));
        let commands = cv_drop(&mut graph, &session, target, "Utility");
        assert_eq!(commands.len(), 1);
        session.apply(session.stamp(), &commands).unwrap();
        let track = &session.document().manifest()["tracks"][0];
        assert_eq!(track["modulators"][1][field], 3);
        assert!(track["cvLinks"].is_null());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
    }

    place_math(&mut graph, &session, target - egui::vec2(75.0, 50.0), math);
    assert!(cv_drop(&mut graph, &session, target, "Utility").is_empty());
    graph.frame(&session, vec![]);
    assert!(
        !graph
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("CV target parameter"))
    );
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
    for batched_release in [false, true] {
        graph.frame(&session, vec![]);
        let from = graph.bounds("Macro 3 · CV out").center();
        let to = graph.bounds("Threshold dB").center();
        let commands = if batched_release {
            for events in [
                vec![egui::Event::PointerMoved(from)],
                vec![super::pointer(from, true)],
            ] {
                assert!(graph.frame(&session, events).commands.is_empty());
            }
            graph
                .frame(
                    &session,
                    vec![egui::Event::PointerMoved(to), super::pointer(to, false)],
                )
                .commands
        } else {
            cv_drop(&mut graph, &session, to, "Shutter")
        };
        assert_eq!(commands.len(), 1, "batched release: {batched_release}");
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"],
            json!([{"source":3,"targetTrack":-1,"device":0,"param":0,"base":0.4}])
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
    }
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
fn modular_cv_drop_links_compact_width_value_and_label_and_undoes() {
    let mut session = ProjectSession::new(project(json!([{
        "type": 0, "name": "Track", "modulators": [{"id": 1, "kind": 0}],
        "devices": [{"name": "Utility", "builtinKind": 4, "params": [0.0, 0.0, 125.0]}]
    }])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    let grip = graph.bounds("Resize Utility").center();
    assert!(
        graph
            .drag(&session, grip, grip + egui::vec2(0.0, 100.0))
            .is_empty()
    );

    graph.frame(&session, vec![]);
    let plot = graph
        .bounds("Stereo field · Drag sideways for balance or vertically for width · Double-click to reset")
        .center();
    assert!(
        graph
            .frame(
                &session,
                vec![
                    egui::Event::PointerMoved(plot),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -250.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            )
            .commands
            .is_empty()
    );
    for _ in 0..12 {
        graph.frame(&session, vec![]);
    }

    for caption in [false, true] {
        graph.frame(&session, vec![]);
        let target = if caption {
            graph
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Width %" => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect("visible compact Width caption")
        } else {
            graph.bounds("Width %").center()
        };
        let commands = graph.drag(&session, graph.bounds("LFO 1 · CV out").center(), target);
        assert_eq!(commands.len(), 1, "{caption:?} at {target:?}: {commands:?}");
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"],
            json!([{"source":1,"targetTrack":-1,"device":0,"param":2,"base":125.0}])
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
    }
}

#[test]
fn modular_cv_drop_links_the_chamber_damping_handle_and_undoes() {
    let mut params = vec![0.0; 20];
    params[19] = 0.5;
    let mut session = ProjectSession::new(project(json!([{
        "type": 0, "name": "Track", "modulators": [{"id": 1, "kind": 0}],
        "devices": [{"name": "Chamber", "builtinKind": 20, "params": params}]
    }])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    assert_eq!(
        graph.node("Chamber · S").1.toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    graph.click(&session, "Chamber · L");
    graph.frame(&session, vec![]);
    graph.click(&session, "Algorithm");
    graph.frame(&session, vec![]);
    let decay = graph.bounds("Decay time by frequency · Drag a band or the damping line");
    // At 0.5 the logarithmic damping cutoff is 3 kHz.
    let x = ((3000.0_f32 / 20.0).log10() / 3.0) * (decay.width() - 12.0);
    let damping = egui::pos2(decay.left() + 6.0 + x, decay.bottom() - 19.0);
    let commands = graph.drag(&session, graph.bounds("LFO 1 · CV out").center(), damping);
    assert_eq!(commands.len(), 1, "{commands:?}");
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"source":1,"targetTrack":-1,"device":0,"param":19,"base":0.5}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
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
fn modular_cv_drop_finds_each_stage_of_an_envelope_graph() {
    // ModularRegionTargets.cs:41 with VoltEnv.cs:178-186.
    let mut session = ProjectSession::new(project(json!([{
        "type": 1, "name": "Track", "modulators": [{"id": 3, "kind": 4}],
        "instrument": {"kind": 0, "name": "Synth"}
    }])));
    let parameters = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == 0)
        .unwrap()
        .parameters;
    let track = session.track_id(0).unwrap();
    let whole_card = Command::SetDeviceParameter {
        device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
        index: parameters.iter().position(|p| p.id == "view").unwrap(),
        value: 0.0,
    };
    session.apply(session.stamp(), &[whole_card]).unwrap();
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    let grip = graph.bounds("Resize Synth").center();
    assert!(
        graph
            .drag(&session, grip, grip + egui::vec2(0.0, 48.0))
            .is_empty()
    );
    graph.click(&session, "Env");
    graph.frame(&session, vec![]);
    let plot = |graph: &Surface| {
        let (_, readout) = (graph.tree.nodes.iter())
            .find(|(_, node)| {
                node.value()
                    .is_some_and(|text| text.starts_with("A ") && text.contains("  ·  D "))
            })
            .expect("envelope readout");
        let readout = readout.bounds().unwrap();
        let card = graph.bounds("Resize Synth");
        // 100 px of graph above its readout, with 29 px of level names at the left.
        egui::Rect::from_min_max(
            egui::pos2(readout.x0 as f32 + 29.0, readout.y0 as f32 - 90.0),
            egui::pos2(card.left() - 8.0, readout.y0 as f32 - 30.0),
        )
    };
    let names = ["attack", "decay", "sustain", "release"];
    for (stage, name) in names.into_iter().enumerate() {
        let plot = plot(&graph);
        let quarter = (stage as f32 + 0.5) / 4.0;
        let target = egui::pos2(egui::lerp(plot.x_range(), quarter), plot.center().y);
        let commands = cv_drop(&mut graph, &session, target, "Synth");
        assert_eq!(commands.len(), 1, "{name}");
        session.apply(session.stamp(), &commands).unwrap();
        let links = session.document().manifest()["tracks"][0]["cvLinks"].clone();
        let index = links.as_array().unwrap().last().unwrap()["param"].as_u64();
        assert_eq!(parameters[index.unwrap() as usize].id, name);
        graph.frame(&session, vec![]);
    }
    for _ in names {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn modular_cv_drop_links_both_keys_pickup_parameters_and_changes_audio() {
    let mut session = ProjectSession::new(project(json!([{
        "type": 1, "name": "Track", "modulators": [{"id": 3, "kind": 4, "depth": -1.0}],
        "instrument": {"kind": 16, "name": "Keys"},
        "automation": [{"target": 3, "deviceIndex": -1, "pluginParamId": "sym",
            "points": [{"beat": 0, "value": 0.6}]}],
        "midiClips": [{"startBeat": 0, "lengthBeats": 1,
            "notes": [{"pitch": 57, "start": 0, "length": 0.5, "velocity": 0.9}]}]
    }])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    let grip = graph.bounds("Resize Keys").center();
    assert!(
        graph
            .drag(&session, grip, grip + egui::vec2(40.0, 136.0))
            .is_empty()
    );

    graph.frame(&session, vec![]);
    graph.frame(
        &session,
        vec![
            egui::Event::PointerMoved(graph.bounds("Keys").center() + egui::vec2(0.0, 220.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -60.0),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    for _ in 0..12 {
        graph.frame(&session, vec![]);
    }

    let render = |session: &ProjectSession| {
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        let mut frames = [[0.0; 2]; 1024];
        renderer.process_offline(&mut frames).unwrap();
        (frames, renderer.instrument_automation_value(0, 8))
    };
    let (baseline, symmetry_lane) = render(&session);
    // Keeping the lane at the preset value isolates the audio change caused by CV.
    assert_eq!(symmetry_lane, Some(0.6));
    assert!(baseline.iter().any(|frame| frame[0].abs() > 0.001));

    for (control, parameter, base, side, on_plot) in [
        ("Pickup distance", 9, 0.4_f32, 1.0, false),
        ("Pickup distance", 9, 0.4, 1.0, true),
        ("Pickup symmetry", 8, 0.6, -1.0, false),
        ("Pickup symmetry", 8, 0.6, -1.0, true),
    ] {
        graph.frame(&session, vec![]);
        let target = if on_plot {
            let plot = graph
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(shape)
                        if shape.fill == crate::theme::role("BgSunken")
                            && (shape.rect.height() - 104.0).abs() < 0.1 =>
                    {
                        Some(shape.rect)
                    }
                    _ => None,
                })
                .expect("visible Keys pickup plot");
            plot.center() + egui::vec2(side * plot.width() / 4.0, 0.0)
        } else {
            graph.bounds(control).center()
        };
        let commands = cv_drop(&mut graph, &session, target, "Keys");
        assert_eq!(commands.len(), 1, "{control}, on pickup plot: {on_plot}");
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"],
            json!([{"source":3,"targetKind":1,"targetTrack":-1,"device":-1,"param":parameter,
                "base":f64::from(base)}])
        );
        let (modulated, applied_lane) = render(&session);
        assert_eq!(
            applied_lane,
            if parameter == 8 { None } else { symmetry_lane }
        );
        let peak_delta = modulated
            .iter()
            .flatten()
            .zip(baseline.iter().flatten())
            .map(|(wet, dry)| (wet - dry).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            peak_delta > 0.001,
            "{control} CV peak PCM delta: {peak_delta}"
        );
        eprintln!("{control} CV peak PCM delta: {peak_delta} (on plot: {on_plot})");
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert_eq!(render(&session), (baseline, symmetry_lane));
    }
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

#[test]
fn modular_cv_drops_on_volt_and_velocity_controls_and_changes_rendered_audio() {
    for (device, control, kind, slot, parameter, track_device) in [
        (
            "Volt",
            // VoltSynth.cpp:172-184
            "Filter 1 Freq",
            1,
            -1,
            16,
            json!({
                "instrument":{"kind":6,"name":"Volt"},
                "automation":[{"target":3, "deviceIndex":-1, "pluginParamId":"fil1freq",
                    "points":[{"beat":0,"value":0.55}]}]
            }),
        ),
        (
            "Velocity",
            "Drive",
            2,
            0,
            0,
            json!({"midiEffects":[{"kind":4}]}),
        ),
    ] {
        let mut track = json!({
            "type":1, "name":"Track", "modulators":[{"id":3,"kind":4,"depth":-1.0}],
            "midiClips":[{"startBeat":0, "lengthBeats":1,
                "notes":[{"pitch":69,"start":0,"length":0.5,"velocity":0.65}]}]
        });
        track
            .as_object_mut()
            .unwrap()
            .extend(track_device.as_object().unwrap().clone());
        let mut session = ProjectSession::new(project(json!([track])));
        let original = session.document().manifest().clone();
        let mut graph = Surface::new(&session);
        graph.ctx.style_mut(|style| style.animation_time = 0.0);
        graph.click(&session, "Track diagram");
        graph.frame(&session, vec![]);
        let grip = graph.bounds(&format!("Resize {device}")).center();
        assert!(
            graph
                .drag(&session, grip, grip + egui::vec2(0.0, 154.0))
                .is_empty()
        );
        graph.frame(&session, vec![]);
        let render = |session: &ProjectSession| {
            let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
            let mut frames = [[0.0; 2]; 1024];
            renderer.process(&mut frames);
            frames
        };
        let dry = render(&session);
        assert!(dry.iter().any(|frame| frame[0].abs() > 0.001));
        if graph.bounds(control).center().y > graph.bounds(&format!("Resize {device}")).bottom() {
            let pointer = graph.bounds(device).center() + egui::vec2(0.0, 240.0);
            graph.frame(
                &session,
                vec![
                    egui::Event::PointerMoved(pointer),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -160.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            for _ in 0..15 {
                graph.frame(&session, vec![]);
            }
        }
        let to = graph.bounds(control).center();
        let commands = cv_drop(&mut graph, &session, to, device);
        assert_eq!(commands.len(), 1, "{device} should admit a direct CV drop");
        session.apply(session.stamp(), &commands).unwrap();

        let row = &session.document().manifest()["tracks"][0]["cvLinks"][0];
        assert_eq!(
            (
                row["targetKind"].as_i64(),
                row["device"].as_i64(),
                row["param"].as_i64()
            ),
            (Some(kind), Some(slot), Some(parameter))
        );
        let wet = render(&session);
        assert!(
            wet.iter()
                .zip(dry)
                .any(|(a, b)| (a[0] - b[0]).abs() > 0.001),
            "{device} CV should change audio"
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert_eq!(render(&session), dry);
    }
}

#[test]
fn modular_cv_picker_reconnects_between_instrument_and_midi_effect() {
    let mut session = ProjectSession::new(project(json!([{
        "type":1, "name":"Track", "modulators":[{"id":3,"kind":4}],
        "instrument":{"kind":6,"name":"Volt"}, "midiEffects":[{"kind":4}]
    }])));
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    assert!(
        graph
            .patch(&session, "Macro 3 · CV out", "Volt · CV parameter input")
            .is_empty()
    );
    graph.frame(&session, vec![]);
    graph.frame(&session, vec![egui::Event::Text("filter 1 freq".into())]);
    // VoltSynth's own name for the control (ModularView.Picker.cs:22-26).
    let add = graph.click(&session, "Filter 1 Freq");
    assert_eq!(add.commands.len(), 1);
    session.apply(session.stamp(), &add.commands).unwrap();
    let volt = session.document().manifest().clone();

    graph.frame(&session, vec![]);
    graph.click(&session, "Volt · CV in");
    graph.frame(&session, vec![]);
    assert!(graph.click(&session, "Reconnect CV").commands.is_empty());
    graph.frame(&session, vec![]);
    assert!(
        graph
            .click(&session, "Velocity · CV parameter input")
            .commands
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let edit = graph.click(&session, "Drive");
    assert_eq!(edit.commands.len(), 1);
    session.apply(session.stamp(), &edit.commands).unwrap();
    let velocity = session.document().manifest().clone();
    assert_eq!(
        velocity["tracks"][0]["cvLinks"],
        json!([
            {"source":3, "targetTrack":-1, "targetKind":2, "device":0, "param":0, "base":1.0}
        ])
    );

    graph.frame(&session, vec![]);
    graph.click(&session, "Velocity · CV in");
    graph.frame(&session, vec![]);
    let remove = graph.click(&session, "Remove CV");
    assert_eq!(remove.commands.len(), 1);
    session.apply(session.stamp(), &remove.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([])
    );

    for expected in [velocity, volt, original] {
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &expected);
    }
}

#[test]
fn modular_cv_picker_offers_arpeggiator_lanes_and_rack_macros_by_name() {
    let mut state = ndms_racks::RackState::empty(ndms_racks::RackKind::Midi);
    state.macro_names[2] = "Spread".into();
    let (project, reference) = project(json!([]))
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([{
        "type":1, "name":"Track", "modulators":[{"id":3,"kind":4}], "instrument":{"kind":0},
        "midiEffects":[{"kind":0}, {"kind":6,"name":"Voices","state":reference}]
    }]);
    let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
    let mut graph = Surface::new(&session);
    for (row, device, name, address) in [
        (0, "Arpeggiator", "Vel 7", (0, 19)),
        (1, "Voices", "Spread", (1, 2)),
    ] {
        assert!(
            graph
                .patch(
                    &session,
                    "Macro 3 · CV out",
                    &format!("{device} · CV parameter input")
                )
                .is_empty()
        );
        graph.frame(&session, vec![]);
        graph.frame(&session, vec![egui::Event::Text(name.to_lowercase())]);
        let add = graph.click(&session, name);
        assert_eq!(add.commands.len(), 1, "{device}");
        session.apply(session.stamp(), &add.commands).unwrap();
        let link = &session.document().manifest()["tracks"][0]["cvLinks"][row];
        assert_eq!(
            (&link["device"], &link["param"]),
            (&json!(address.0), &json!(address.1))
        );
        graph.frame(&session, vec![]);
    }
}

#[test]
fn a_running_plugin_instrument_offers_its_own_control_names_and_current_values() {
    use crate::studio::CvPort;

    let mut session = ProjectSession::new(project(json!([{
        "type":1, "name":"Track", "modulators":[{"id":3,"kind":4}],
        "instrument":{"kind":-1,"pluginId":"vst3:4e444d53544553544e4f544556335431","name":"Synthetic"}
    }])));
    let device = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let mut graph = Surface::new(&session);
    assert!(!graph.has("Synthetic · CV parameter input"), "not loaded");

    let port = |index, name: &str, value| CvPort {
        index,
        name: name.into(),
        value,
    };
    // Position 1 is missing because the plug-in gave no usable value for it.
    let ports = [
        port(0, "Level", 0.5),
        port(2, "Tone", 0.125),
        port(3, "Tone", 0.75),
    ];
    graph
        .devices
        .cv_ports
        .insert(CvDevice::Track { id: device }, ports.into());
    graph.frame(&session, vec![]);
    assert!(
        graph
            .patch(
                &session,
                "Macro 3 · CV out",
                "Synthetic · CV parameter input"
            )
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let add = graph.click(&session, "Tone (2)");
    assert_eq!(add.commands.len(), 1);
    session.apply(session.stamp(), &add.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"source":3,"targetTrack":-1,"targetKind":1,"device":-1,"param":3,"base":0.75}])
    );

    graph.frame(&session, vec![]);
    graph.click(&session, "Synthetic · CV in");
    graph.frame(&session, vec![]);
    graph.node("CV depth · Macro 3 → Tone");
    assert!(graph.click(&session, "Reconnect CV").commands.is_empty());
    graph.frame(&session, vec![]);
    graph.click(&session, "Synthetic · CV in");
    graph.frame(&session, vec![]);
    let edit = graph.click(&session, "Level");
    session.apply(session.stamp(), &edit.commands).unwrap();
    let link = &session.document().manifest()["tracks"][0]["cvLinks"][0];
    assert_eq!((&link["param"], &link["base"]), (&json!(0), &json!(0.5)));

    // An unloaded plug-in keeps its cable, which can still be removed.
    graph.devices.cv_ports.clear();
    graph.frame(&session, vec![]);
    graph.click(&session, "Synthetic · CV in");
    graph.frame(&session, vec![]);
    graph.node("CV depth · Macro 3 → Parameter 1");
    let remove = graph.click(&session, "Remove CV");
    session.apply(session.stamp(), &remove.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([])
    );
}

#[test]
fn shutter_map_offers_pattern_out_only_as_a_source_and_changes_the_synth_audio() {
    let mut params: Vec<_> = ndms_effects::builtin_parameters(19)
        .unwrap()
        .iter()
        .map(|p| p.default)
        .collect();
    params[6] = 0.0;
    params[16] = 1.0;
    params[17] = 0.0;
    params[22] = 0.0;
    params[28] = 0.0;
    params[29] = 1.0;
    let mut session = ProjectSession::new(project(json!([
        {"type":0,"name":"Source","devices":[{"name":"Shutter","builtinKind":19,"params":params}]},
        {"type":1,"name":"Target","instrument":{"kind":6},"devices":[
            {"name":"Utility","builtinKind":4,"params":[0.0,-1.0]}],
            "midiClips":[{"startBeat":0,"lengthBeats":1,
             "notes":[{"pitch":60,"start":0,"length":0.5,"velocity":0.8}]}]}
    ])));
    let render = |session: &ProjectSession| {
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48000).unwrap();
        let mut audio = [[0.0; 2]; 4800];
        renderer.process(&mut audio);
        audio
    };
    let dry = render(&session);
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    assert!(
        graph
            .patch(&session, "Shutter · CV out", "Utility · CV parameter input")
            .is_empty()
    );
    graph.frame(&session, vec![]);
    graph.frame(&session, vec![egui::Event::Text("Pattern Out".into())]);
    assert!(graph.click(&session, "Pattern Out").commands.is_empty());
    graph.frame(&session, vec![]);
    let add = graph.click(&session, "Balance");
    assert_eq!(add.commands.len(), 1);
    session.apply(session.stamp(), &add.commands).unwrap();
    let linked = session.document().manifest().clone();
    assert_eq!(
        linked["tracks"][0]["cvLinks"],
        json!([
            {"sourceKind":1,"sourceDevice":0,"sourceParam":27,"targetTrack":1,"device":0,"param":1,"base":-1.0}
        ])
    );
    let wet = render(&session);
    let peak =
        |frames: &[[f32; 2]], side: usize| frames.iter().map(|f| f[side].abs()).fold(0.0, f32::max);
    assert_eq!(peak(&dry, 1), 0.0);
    assert!(peak(&wet[1900..2500], 0) > 0.001);
    assert!(peak(&wet[4000..], 1) > 0.001);
    assert!(peak(&wet[4000..], 0) < peak(&wet[4000..], 1) * 0.05);
    graph.frame(&session, vec![]);
    graph.click(&session, "Utility · CV in");
    graph.frame(&session, vec![]);
    let remove = graph.click(&session, "Remove CV");
    session.apply(session.stamp(), &remove.commands).unwrap();
    assert_eq!(render(&session), dry);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &linked);
    assert_eq!(render(&session), wet);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(render(&session), wet);
    let mut graph = Surface::new(&session);
    assert!(
        graph
            .patch(&session, "Utility · CV out", "Shutter · CV parameter input")
            .is_empty()
    );
    graph.frame(&session, vec![]);
    graph.click(&session, "Gain");
    graph.frame(&session, vec![]);
    graph.node("CV target parameter");
    graph.frame(&session, vec![egui::Event::Text("Pattern Out".into())]);
    assert!(
        !graph
            .tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Pattern Out"))
    );
}

// ModularView.GlobalCv.cs patches the devices inside racks from the global view.
#[test]
fn global_cv_reaches_devices_in_racks_and_follows_them_back() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    let child = |kind| Child {
        kind,
        ..Default::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 60,
        instrument: child(6),
        effects: vec![child(2)],
        ..Default::default()
    });
    let mut keys = RackState::empty(RackKind::Instrument);
    keys.chains.push(Chain {
        instrument: child(0),
        midi: vec![child(4)],
        effects: vec![child(4)],
        ..Default::default()
    });
    keys.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        },
        ..Default::default()
    });
    let mut bus = RackState::empty(RackKind::Audio);
    bus.chains.push(Chain {
        effects: vec![child(19), child(3)],
        ..Default::default()
    });
    let (document, keys) = ndms_project::ProjectDocument::new()
        .with_plugin_state(&keys.encode().unwrap())
        .unwrap();
    let (document, bus) = document.with_plugin_state(&bus.encode().unwrap()).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Keys","modulators":[{"id":3,"kind":4}],
        "instrument":{"kind":3,"name":"Split","state":keys}}]);
    manifest["master"]["devices"] = json!([{"builtinKind":5,"name":"Bus","state":bus}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.click(&session, "Fit");

    let choose = |graph: &mut Surface, session: &ProjectSession, parameter: &str| {
        graph.frame(session, vec![]);
        graph.click(session, parameter).commands
    };
    let cables = [
        ("Velocity", "Drive", json!([2, -1, 0, -1000])),
        ("Synth", "Cutoff", json!([1, -1, 0, -1])),
        ("Utility", "Gain", json!([null, -1, 0, 0])),
        ("Volt", "Filter 1 Freq", json!([1, -100_001, 0, -1])),
        ("Reverb", "Size", json!([null, -100_001, 0, 0])),
        ("Delay", "Feedback", json!([null, 0, 0, 1])),
    ];
    for (index, (device, parameter, end)) in cables.into_iter().enumerate() {
        graph.frame(&session, vec![]);
        graph.click(&session, "Macro 3 · CV out");
        graph.frame(&session, vec![]);
        graph.click(&session, &format!("{device} · CV parameter input"));
        let commands = choose(&mut graph, &session, parameter);
        assert_eq!(commands.len(), 1, "{device}");
        session.apply(session.stamp(), &commands).unwrap();
        let row = &session.document().manifest()["tracks"][0]["cvLinks"][index];
        assert_eq!(
            json!([
                row["targetKind"],
                row["device"],
                row["targetChain"],
                row["targetSlot"]
            ]),
            end,
            "{device}"
        );
    }
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();

    // A saved cable is drawn on the device in the rack, and can be cut there.
    graph.frame(&session, vec![]);
    graph.click(&session, "Reverb · CV in");
    graph.frame(&session, vec![]);
    let commands = graph.click(&session, "Remove CV").commands;
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    let left = session.document().manifest()["tracks"][0]["cvLinks"].clone();
    assert_eq!(left.as_array().unwrap().len(), 5);
    assert!(
        left.as_array()
            .unwrap()
            .iter()
            .all(|row| row["targetSlot"] != 0 || row["device"] != -100_001)
    );

    // Shutter plays its pattern into the next device of the same chain.
    graph.frame(&session, vec![]);
    graph.click(&session, "Shutter · CV out");
    graph.frame(&session, vec![]);
    graph.click(&session, "Pattern Out");
    graph.frame(&session, vec![]);
    graph.click(&session, "Delay · CV in");
    let commands = choose(&mut graph, &session, "Dry/Wet");
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    let row = &session.document().manifest()["master"]["cvLinks"][0];
    assert_eq!(
        json!([
            row["sourceKind"],
            row["sourceDevice"],
            row["sourceChain"],
            row["sourceSlot"]
        ]),
        json!([1, 0, 0, 0])
    );
    while session.can_undo() {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn a_running_plugin_in_a_rack_chain_or_on_a_nested_pad_takes_a_cable() {
    use crate::studio::CvPort;
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    const PLUGIN: &str = "vst3:4e444d53544553544e4f544556335431";
    let holding = |kind, instrument| {
        let mut rack = RackState::empty(kind);
        rack.chains.push(Chain {
            instrument,
            ..Chain::default()
        });
        rack
    };
    for (outer, host) in [(None, -1), (Some(0), -100_000)] {
        let mut child = Child {
            plugin_id: PLUGIN.into(),
            payload: Payload::Bytes(b"program".to_vec()),
            ..Child::default()
        };
        if outer.is_some() {
            child = Child {
                kind: 4,
                payload: Payload::Rack(Box::new(holding(RackKind::Drum, child))),
                ..Child::default()
            };
        }
        let state = holding(RackKind::Instrument, child).encode().unwrap();
        let (document, state) = ndms_project::ProjectDocument::new()
            .with_plugin_state(&state)
            .unwrap();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{
            "type":1, "name":"Track", "modulators":[{"id":3,"kind":4}],
            "instrument":{"kind":3,"state":state}
        }]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let rack = session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let mut graph = Surface::new(&session);
        let input = format!("{PLUGIN} · CV parameter input");
        assert!(!graph.has(&input), "not loaded");

        let device = CvDevice::Rack {
            rack,
            outer,
            chain: 0,
            stage: DeviceKind::Instrument,
            slot: 0,
            kind_id: -1,
        };
        let ports = [("Level", 0.5), ("Tone", 0.75)];
        let ports = ports
            .iter()
            .enumerate()
            .map(|(index, &(name, value))| CvPort {
                index,
                name: name.into(),
                value,
            });
        graph.devices.cv_ports.insert(device, ports.collect());
        graph.frame(&session, vec![]);
        assert!(graph.patch(&session, "Macro 3 · CV out", &input).is_empty());
        graph.frame(&session, vec![]);
        let add = graph.click(&session, "Tone");
        session.apply(session.stamp(), &add.commands).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["cvLinks"],
            json!([{
                "source":3, "targetTrack":-1, "targetKind":1, "device":host,
                "targetChain":0, "targetSlot":-1, "param":1, "base":0.75
            }])
        );
        graph.frame(&session, vec![]);
        graph.click(&session, &format!("{PLUGIN} · CV in"));
        graph.frame(&session, vec![]);
        graph.node("CV depth · Macro 3 → Tone");
    }
}

#[test]
fn a_running_plugin_effect_on_a_track_and_the_master_offers_names_and_values() {
    use crate::studio::CvPort;

    let document = project(json!([{
        "type":0, "name":"Track", "modulators":[{"id":3,"kind":4}],
        "devices":[{"builtinKind":-1,"pluginId":"vst3:4e444d53544553544e4f544556335431","pluginName":"Synthetic"}]
    }]));
    let mut manifest = document.manifest().clone();
    manifest["master"]["devices"] = json!([
        {"builtinKind":-1,"pluginId":"vst3:4e444d53544553544e4f544556335431","pluginName":"Master Synth"}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track_device = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let master_device = CvDevice::Master {
        index: 0,
        kind_id: -1,
    };
    let mut graph = Surface::new(&session);
    assert!(!graph.has("Synthetic · CV parameter input"), "not loaded");
    assert!(
        !graph.has("Master Synth · CV parameter input"),
        "not loaded"
    );

    let port = |index, name: &str, value| CvPort {
        index,
        name: name.into(),
        value,
    };
    let ports = [
        port(0, "Level", 0.5),
        port(2, "Tone", 0.125),
        port(3, "Tone", 0.75),
    ];
    graph
        .devices
        .cv_ports
        .insert(CvDevice::Track { id: track_device }, ports.into());
    graph
        .devices
        .cv_ports
        .insert(master_device, [port(0, "Drive", 0.25)].into());
    graph.frame(&session, vec![]);

    // Plug-in effects are targets only, never CV sources.
    assert!(!graph.has("Synthetic · CV out"));
    assert!(!graph.has("Master Synth · CV out"));

    assert!(
        graph
            .patch(
                &session,
                "Macro 3 · CV out",
                "Synthetic · CV parameter input"
            )
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let add = graph.click(&session, "Tone (2)");
    assert_eq!(add.commands.len(), 1);
    session.apply(session.stamp(), &add.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"source":3,"targetTrack":-1,"device":0,"param":3,"base":0.75}])
    );

    graph.frame(&session, vec![]);
    assert!(
        graph
            .patch(
                &session,
                "Macro 3 · CV out",
                "Master Synth · CV parameter input"
            )
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let add_master = graph.click(&session, "Drive");
    assert_eq!(add_master.commands.len(), 1);
    session
        .apply(session.stamp(), &add_master.commands)
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"][1],
        json!({"source":3,"targetTrack":-2,"device":0,"param":0,"base":0.25})
    );

    // The routing list shows the plug-in parameter names while loaded.
    graph.click(&session, "Routing graph");
    graph.frame(&session, vec![]);
    assert!(graph.has("Macro 3 → Track / Synthetic · Tone"));
    assert!(graph.has("Macro 3 → Master / Master Synth · Drive"));

    // An unloaded plug-in keeps its cables, falls back to Parameter N, and can be removed.
    graph.devices.cv_ports.clear();
    graph.frame(&session, vec![]);
    assert!(graph.has("Macro 3 → Track / Synthetic · Parameter 4"));
    assert!(graph.has("Macro 3 → Master / Master Synth · Parameter 1"));
    graph.click(&session, "Routing graph");
    graph.frame(&session, vec![]);
    graph.click(&session, "Synthetic · CV in");
    graph.frame(&session, vec![]);
    graph.node("CV depth · Macro 3 → Parameter 4");
    let remove = graph.click(&session, "Remove CV");
    session.apply(session.stamp(), &remove.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_custom_audio_and_midi_effect_offer_named_knobs_in_the_cv_picker() {
    use ndms_session::Command;

    let mut session = ProjectSession::new(project(json!([{
        "type":1, "name":"Track", "instrument":{"kind":6}, "modulators":[{"id":3,"kind":4}]
    }])));
    let track = session.track_id(0).unwrap();
    for (kind, source) in [
        (
            DeviceKind::Audio,
            "export default device({name:'Trim',params:{gain:percent(50),level:number(1,0,4)},\
             process(l,r){return [l*gain*level,r*gain*level];}});",
        ),
        (
            DeviceKind::Midi,
            "export default device({name:'Lift',kind:'midi',params:{shift:percent(50)},\
             onNote(n){send({...n,pitch:n.pitch+shift*12});}});",
        ),
    ] {
        session
            .apply(
                session.stamp(),
                &[Command::InsertCustomDevice {
                    track: Some(track),
                    kind,
                    index: 0,
                    source: source.into(),
                    samples: vec![],
                }],
            )
            .unwrap();
    }
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["devices"][0]["name"] = json!("Trim");
    manifest["tracks"][0]["midiEffects"][0]["name"] = json!("Lift");
    let mut session =
        ProjectSession::new(session.document().clone().with_manifest(manifest).unwrap());
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    assert!(!graph.has("Trim · CV out"));
    assert!(!graph.has("Lift · CV out"));

    assert!(
        graph
            .patch(&session, "Macro 3 · CV out", "Trim · CV parameter input")
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let add_audio = graph.click(&session, "level");
    assert_eq!(add_audio.commands.len(), 1);
    session.apply(session.stamp(), &add_audio.commands).unwrap();
    graph.frame(&session, vec![]);

    assert!(
        graph
            .patch(&session, "Macro 3 · CV out", "Lift · CV parameter input")
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let add_midi = graph.click(&session, "shift");
    assert_eq!(add_midi.commands.len(), 1);
    session.apply(session.stamp(), &add_midi.commands).unwrap();

    let links = &session.document().manifest()["tracks"][0]["cvLinks"];
    assert_eq!(links[0]["base"], 0.25);
    assert_eq!(links[1]["targetKind"], 2);
    assert_eq!(links[1]["base"], 0.5);

    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn f2154_a_click_on_a_cv_out_leads_to_the_choice_of_a_parameter() {
    let mut session = ProjectSession::new(project(json!([{
        "type":1, "name":"Track", "modulators":[{"id":3,"kind":4}],
        "instrument":{"kind":6,"name":"Volt"}
    }])));
    let mut graph = Surface::new(&session);
    let out = graph.click(&session, "Macro 3 · CV out");
    assert!(out.commands.is_empty());
    graph.frame(&session, vec![]);
    let input = graph.click(&session, "Volt · CV parameter input");
    assert!(input.commands.is_empty());
    graph.frame(&session, vec![]);
    graph.frame(&session, vec![egui::Event::Text("filter 1 freq".into())]);
    let choice = graph.click(&session, "Filter 1 Freq");
    assert_eq!(choice.commands.len(), 1);
    session.apply(session.stamp(), &choice.commands).unwrap();
    let links = &session.document().manifest()["tracks"][0]["cvLinks"];
    assert_eq!(links.as_array().unwrap().len(), 1);
    assert_eq!(links[0]["source"], 3);
}

#[cfg(unix)]
#[test]
fn playback_plugin_cv_ports_connect_track_inserts_master_and_rack_plugins_in_modular() {
    use ndms_plugins::{BinaryFormat, ParameterInfo, PluginId, StagedBinary};
    use ndms_session::{Command, RackEdit, RackHostedAddress};

    let root = tempfile::tempdir().unwrap();
    let path = root
        .path()
        .join(if cfg!(windows) { "Test.dll" } else { "Test.so" });
    std::fs::write(&path, b"synthetic identity only").unwrap();
    let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve();

    let track_fx = PluginId::Vst2(101);
    let master_fx = PluginId::Vst2(102);
    let rack_fx = PluginId::Vst2(103);
    let rack_inst = PluginId::Vst2(104);
    let document = project(json!([
        {
            "type": 0,
            "name": "Track",
            "modulators": [{"id": 3, "kind": 4}],
            "devices": [
                {"pluginName": "Track FX", "builtinKind": -1, "pluginId": track_fx, "bypassed": false}
            ]
        },
        {
            "type": 1,
            "name": "Synth",
            "instrument": {"kind": 3}
        }
    ]));
    let mut manifest = document.manifest().clone();
    manifest["master"]["devices"] = json!([
        {"pluginName": "Master FX", "builtinKind": -1, "pluginId": master_fx, "bypassed": false}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let synth_track = session.track_id(1).unwrap();

    // Add an Audio Rack with a hosted audio effect on Track 0 and a hosted instrument in Track 1's rack.
    session
        .apply(
            session.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 5,
                index: 1,
            }],
        )
        .unwrap();
    let audio_rack = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let inst_rack = session
        .device_id(synth_track, DeviceKind::Instrument, 0)
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditRack {
                    rack: audio_rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: None,
                    },
                },
                Command::EditRack {
                    rack: audio_rack,
                    edit: RackEdit::AddHostedEffect {
                        chain: 0,
                        plugin_id: rack_fx,
                    },
                },
                Command::EditRack {
                    rack: audio_rack,
                    edit: RackEdit::ActivateHostedChild {
                        chain: 0,
                        slot: Some(0),
                        plugin_id: rack_fx,
                    },
                },
                Command::EditRack {
                    rack: inst_rack,
                    edit: RackEdit::AddHostedInstrumentChain {
                        plugin_id: rack_inst,
                    },
                },
                Command::EditRack {
                    rack: inst_rack,
                    edit: RackEdit::ActivateHostedChild {
                        chain: 0,
                        slot: None,
                        plugin_id: rack_inst,
                    },
                },
            ],
        )
        .unwrap();

    let track_device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut playback = crate::playback::Playback::default();
    playback
        .approve_hosted(
            &session,
            crate::devices_editor::HostedApproval {
                stamp: session.stamp(),
                track,
                device: track_device,
                plugin_id: track_fx,
                binary: Some(binary.clone()),
            },
        )
        .unwrap();
    playback
        .set_master_hosted(
            &session,
            session.stamp(),
            0,
            master_fx,
            Some(Some(binary.clone())),
            true,
        )
        .unwrap();
    for (owner_track, rack, rack_slot, slot, plugin) in [
        (track, audio_rack, Some(1), Some(0), rack_fx),
        (synth_track, inst_rack, None, None, rack_inst),
    ] {
        playback
            .set_rack_hosted(
                &session,
                crate::devices_editor::RackHostedRequest {
                    stamp: session.stamp(),
                    track: owner_track,
                    rack,
                    rack_slot,
                    address: RackHostedAddress {
                        drum: None,
                        chain: 0,
                        slot,
                    },
                    plugin,
                    enabled: true,
                },
                Some(binary.clone()),
            )
            .unwrap();
    }

    let param = |id, name: &str| ParameterInfo {
        id,
        name: name.into(),
        min: 0.0,
        max: 1.0,
        default: 0.5,
    };
    playback.install_test_cv_workers(&session, |id| match id {
        id if id == track_fx => vec![(param(0, "Track Cutoff"), 0.375)],
        id if id == master_fx => vec![(param(0, "Master Ceiling"), 0.625)],
        id if id == rack_fx => vec![(param(0, "Rack Mix"), 0.25)],
        id if id == rack_inst => vec![(param(0, "Rack Timbre"), 0.75)],
        other => panic!("unexpected plugin {other}"),
    });

    // Collect CV ports through the real Playback::plugin_cv_ports path (no manual injection).
    let collected = playback.plugin_cv_ports(&session);
    assert_eq!(collected.len(), 4, "collected={collected:?}");
    assert!(
        collected.values().all(|ports| !ports.is_empty()),
        "empty ports in collected={collected:?}"
    );
    let mut graph = Surface::new(&session);
    graph.devices.cv_ports = collected;
    graph.frame(&session, vec![]);

    let rack_fx_input = format!("{rack_fx} · CV parameter input");
    let rack_inst_input = format!("{rack_inst} · CV parameter input");
    for (target_input, param_name) in [
        ("Track FX · CV parameter input", "Track Cutoff"),
        ("Master FX · CV parameter input", "Master Ceiling"),
        (rack_fx_input.as_str(), "Rack Mix"),
        (rack_inst_input.as_str(), "Rack Timbre"),
    ] {
        assert!(graph.has(target_input), "missing {target_input}");
        assert!(
            graph
                .click(&session, "Macro 3 · CV out")
                .commands
                .is_empty()
        );
        graph.frame(&session, vec![]);
        assert!(graph.click(&session, target_input).commands.is_empty());
        graph.frame(&session, vec![]);
        let commands = graph.click(&session, param_name).commands;
        assert_eq!(commands.len(), 1, "failed to connect {param_name}");
        session.apply(session.stamp(), &commands).unwrap();
        graph.devices.cv_ports = playback.plugin_cv_ports(&session);
        graph.frame(&session, vec![]);
    }

    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([
            {"source": 3, "targetTrack": -1, "device": 0, "param": 0, "base": 0.375},
            {"source": 3, "targetTrack": -2, "device": 0, "param": 0, "base": 0.625},
            {"source": 3, "targetTrack": -1, "device": 1, "targetChain": 0, "targetSlot": 0, "param": 0, "base": 0.25},
            {"source": 3, "targetTrack": 1, "targetKind": 1, "device": -1, "targetChain": 0, "targetSlot": -1, "param": 0, "base": 0.75}
        ])
    );
}

#[test]
fn a_custom_effect_in_a_rack_offers_named_knobs_and_initial_base_in_modular() {
    use std::sync::Arc;

    use ndms_session::{Command, RackEdit, preset::CustomPreset};

    let source = "export default device({name:'Trim',params:{gain:percent(50),level:number(1,0,4)},\
                  process(l,r){return [l*gain*level,r*gain*level];}});";
    let mut source_session = ProjectSession::new(project(json!([{"type": 0}])));
    let source_track = source_session.track_id(0).unwrap();
    source_session
        .apply(
            source_session.stamp(),
            &[Command::InsertCustomDevice {
                track: Some(source_track),
                kind: DeviceKind::Audio,
                index: 0,
                source: source.into(),
                samples: vec![],
            }],
        )
        .unwrap();
    let preset = Arc::new(
        CustomPreset::capture(&source_session, source_track, DeviceKind::Audio, 0).unwrap(),
    );

    let mut session = ProjectSession::new(project(json!([{
        "type": 1, "name": "Track", "instrument": {"kind": 6}, "modulators": [{"id": 3, "kind": 4}]
    }])));
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 5,
                index: 0,
            }],
        )
        .unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditRack {
                    rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: None,
                    },
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::AddCustomPreset { chain: 0, preset },
                },
            ],
        )
        .unwrap();
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    assert!(graph.has("Custom · CV parameter input"));
    assert!(!graph.has("Custom · CV out"));

    assert!(
        graph
            .patch(&session, "Macro 3 · CV out", "Custom · CV parameter input")
            .is_empty()
    );
    graph.frame(&session, vec![]);
    let add = graph.click(&session, "level");
    assert_eq!(add.commands.len(), 1);
    session.apply(session.stamp(), &add.commands).unwrap();

    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{
            "source": 3,
            "targetTrack": -1,
            "device": 0,
            "targetChain": 0,
            "targetSlot": 0,
            "param": 1,
            "base": 0.25
        }])
    );

    graph.frame(&session, vec![]);
    graph.click(&session, "Custom · CV in");
    graph.frame(&session, vec![]);
    graph.node("CV depth · Macro 3 → level");
    graph.click(&session, "Routing graph");
    graph.frame(&session, vec![]);
    assert!(graph.has("CV depth from Macro 3 to Rack · Custom level"));

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
}
