// SPDX-License-Identifier: AGPL-3.0-only

use super::{Surface, egui, json, pointer, project};
use ndms_session::{Command, ProjectSession};

impl Surface {
    // A cable leaves and enters its jacks horizontally, so its middle is halfway between them.
    pub(super) fn cable(&self, from: &str, to: &str) -> egui::Pos2 {
        self.bounds(from)
            .center()
            .lerp(self.bounds(to).center(), 0.5)
    }

    pub(super) fn press_at(&mut self, session: &ProjectSession, at: egui::Pos2) -> Vec<Command> {
        let mut commands = Vec::new();
        for events in [
            vec![egui::Event::PointerMoved(at)],
            vec![pointer(at, true)],
            vec![pointer(at, false)],
            vec![],
        ] {
            commands.extend(self.frame(session, events).commands);
        }
        commands
    }

    pub(super) fn delete(&mut self, session: &ProjectSession) -> Vec<Command> {
        let key = egui::Event::Key {
            key: egui::Key::Delete,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(session, vec![key]).commands
    }

    pub(super) fn shows(&self, name: &str) -> bool {
        self.tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(name) || node.value() == Some(name))
    }
}

// Source and target jack, the button in the route's popup, and the project field it owns.
type Route = (&'static str, &'static str, &'static str, &'static str);

const AUDIO: &[Route] = &[
    (
        "Source · Output · Main out",
        "Sink · Input · Audio in",
        "Disconnect",
        "/0/mainOutput",
    ),
    (
        "Source · Output · Send out",
        "Room · Input · Audio in",
        "Disconnect",
        "/0/sends/0",
    ),
    (
        "Source · Output · Sidechain out",
        "Compressor · Sidechain in",
        "Disconnect",
        "/1/devices/0/sidechainSource",
    ),
];

// Each route is made through the same patch as in the app.
fn routed(tracks: serde_json::Value, routes: &[Route]) -> ProjectSession {
    let mut session = ProjectSession::new(project(tracks));
    let mut graph = Surface::new(&session);
    for (from, to, _, _) in routes {
        graph.frame(&session, vec![]);
        let mut commands = graph.patch(
            &session,
            from,
            &to.replace("Gain · CV in", "Gain · CV parameter input"),
        );
        if commands.is_empty() {
            graph.frame(&session, vec![]);
            commands = graph.click(&session, "Gain").commands;
        }
        assert_eq!(commands.len(), 1, "{from} → {to}");
        session.apply(session.stamp(), &commands).unwrap();
    }
    session
}

fn audio() -> ProjectSession {
    let tracks = json!([
        {"type":0, "name":"Source"},
        {"type":0, "name":"Sink", "devices":[{"name":"Compressor", "builtinKind":1}]},
        {"type":2, "name":"Room", "returnIndex":0}
    ]);
    routed(tracks, AUDIO)
}

#[test]
fn f0317_a_click_on_a_cable_inspects_and_disconnects_that_route_alone() {
    let midi: &[Route] = &[(
        "Lead · Input · MIDI out",
        "Voice · MIDI in",
        "Disconnect Lead",
        "/1/midiFromTracks",
    )];
    let cv: &[Route] = &[(
        "Macro 3 · CV out",
        "First Gain · CV in",
        "Remove CV",
        "/0/cvLinks",
    )];
    let keys = json!([
        {"type":1, "name":"Lead"},
        {"type":1, "name":"Layer", "midiFromTracks":[2], "instrument":{"kind":0, "name":"Voice"}},
        {"type":1, "name":"Pads"}
    ]);
    let modulated = json!([
        {"type":0, "name":"Source", "modulators":[{"id":3, "kind":4}]},
        {"type":0, "name":"Target", "devices":[
            {"name":"First Gain", "builtinKind":4, "params":[-7.0, 0.0]}
        ]}
    ]);
    for (mut session, routes) in [
        (audio(), AUDIO),
        (routed(keys, midi), midi),
        (routed(modulated, cv), cv),
    ] {
        let before = session.document().manifest().clone();
        for (from, to, button, field) in routes {
            for with_key in [false, true] {
                let mut graph = Surface::new(&session);
                let at = graph.cable(from, to);
                assert!(graph.press_at(&session, at).is_empty());
                assert!(graph.shows(button), "{from} → {to} opens no route");
                let commands = if with_key {
                    graph.delete(&session)
                } else {
                    graph.click(&session, button).commands
                };
                assert_eq!(commands.len(), 1, "{from} → {to}");
                session.apply(session.stamp(), &commands).unwrap();
                let after = session.document().manifest().clone();
                let mut expected = before.clone();
                *expected["tracks"].pointer_mut(field).unwrap() =
                    after["tracks"].pointer(field).unwrap().clone();
                assert_ne!(after, before, "{from} → {to}");
                assert_eq!(after, expected, "{from} → {to} changed another route");
                session.undo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), &before);
                session.redo(session.stamp()).unwrap();
                assert_eq!(session.document().manifest(), &after);
                session.undo(session.stamp()).unwrap();
            }
        }
    }
}

#[test]
fn f0317_delete_needs_a_clicked_cable_and_nodes_or_empty_space_clear_it() {
    let session = audio();
    let (from, to, button, _) = AUDIO[0];
    let mut graph = Surface::new(&session);
    assert!(graph.delete(&session).is_empty());
    let cable = graph.cable(from, to);
    let empty = graph.bounds("Room · Output").center_bottom() + egui::vec2(0., 200.);
    let node = graph.bounds("Sink · Output").center();
    for elsewhere in [empty, node] {
        graph.press_at(&session, cable);
        assert!(graph.shows(button));
        assert!(graph.press_at(&session, elsewhere).is_empty());
        assert!(!graph.shows(button), "{elsewhere:?}");
        assert!(graph.delete(&session).is_empty(), "{elsewhere:?}");
    }
    // The order of the devices fixes a cable inside a chain.
    let fixed = graph.cable("Sink · Input · Audio out", "Compressor · Audio in");
    graph.press_at(&session, fixed);
    assert!(graph.shows("The device order fixes this connection."));
    assert!(graph.delete(&session).is_empty());
}

// Nota removes both kinds of CV cable in either view (ModularView.cs 2205-2212).
#[test]
fn f0317_delete_removes_parameter_and_math_cv_cables_in_both_views() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Source", "modulators":[{"id":3, "kind":4}, {"id":7, "kind":5}],
         "devices":[{"name":"First Gain", "builtinKind":4, "params":[-7.0, 0.0]}]}
    ])));
    let mut graph = Surface::new(&session);
    let math = graph.patch(&session, "Macro 3 · CV out", "Math 7 · CV A in");
    session.apply(session.stamp(), &math).unwrap();
    graph.frame(&session, vec![]);
    graph.patch(
        &session,
        "Macro 3 · CV out",
        "First Gain · CV parameter input",
    );
    graph.frame(&session, vec![]);
    let link = graph.click(&session, "Gain").commands;
    session.apply(session.stamp(), &link).unwrap();
    let before = session.document().manifest().clone();
    for track_view in [false, true] {
        for target in ["Math 7 · CV A in", "First Gain · CV in"] {
            let mut graph = Surface::new(&session);
            if track_view {
                graph.click(&session, "Track diagram");
                graph.frame(&session, vec![]);
            }
            let at = graph.cable("Macro 3 · CV out", target);
            assert!(graph.press_at(&session, at).is_empty());
            let commands = graph.delete(&session);
            assert_eq!(commands.len(), 1, "{target}, track view {track_view}");
            session.apply(session.stamp(), &commands).unwrap();
            let after = session.document().manifest().clone();
            assert_ne!(after, before, "{target}, track view {track_view}");
            let parameter = target.starts_with("First");
            assert_eq!(
                after["tracks"][0]["cvLinks"] == before["tracks"][0]["cvLinks"],
                !parameter
            );
            assert_eq!(
                after["tracks"][0]["modulators"] == before["tracks"][0]["modulators"],
                parameter
            );
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
        }
    }
}
