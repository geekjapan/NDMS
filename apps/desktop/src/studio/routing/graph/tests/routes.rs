// SPDX-License-Identifier: AGPL-3.0-only
// What a cable's popup changes, after Nota ModularView.GlobalRouting.cs 188-273,
// ModularView.GlobalSidechain.cs 87-150 and ModularView.GlobalCv.cs 167-222 at ea4778c2.

use super::{ProjectDocument, ProjectSession, Surface, accesskit, egui, json, project};
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::Command;
use serde_json::Value;
use std::collections::BTreeMap;

impl Surface {
    fn text(node: &accesskit::Node) -> Option<&str> {
        node.label().or(node.value())
    }

    /// Finds a control by the caption beside it.
    fn field(&self, caption: &str) -> Option<(accesskit::NodeId, &accesskit::Node)> {
        let captions: Vec<_> = self
            .tree
            .nodes
            .iter()
            .filter(|(_, node)| Self::text(node) == Some(caption))
            .map(|(id, _)| *id)
            .collect();
        self.tree
            .nodes
            .iter()
            .find(|(_, node)| node.labelled_by().iter().any(|id| captions.contains(id)))
            .map(|(id, node)| (*id, node))
    }

    fn act(
        &mut self,
        session: &ProjectSession,
        target: accesskit::NodeId,
        action: accesskit::Action,
        data: Option<accesskit::ActionData>,
    ) -> Vec<Command> {
        let request = accesskit::ActionRequest {
            action,
            target,
            data,
        };
        let mut commands = self
            .frame(session, vec![egui::Event::AccessKitActionRequest(request)])
            .commands;
        commands.extend(self.frame(session, vec![]).commands);
        commands
    }

    /// Opens the field under `caption` and returns the choices it offers.
    fn offered(
        &mut self,
        session: &ProjectSession,
        caption: &str,
    ) -> BTreeMap<String, (accesskit::NodeId, bool)> {
        let shown = |surface: &Self| -> Vec<_> {
            surface
                .tree
                .nodes
                .iter()
                .filter(|(_, node)| node.role() == accesskit::Role::Button)
                .filter_map(|(id, node)| Some((*id, node.label()?.to_owned(), !node.is_disabled())))
                .collect()
        };
        let before = shown(self);
        let (list, _) = self
            .field(caption)
            .unwrap_or_else(|| panic!("missing field {caption}"));
        assert!(
            self.act(session, list, accesskit::Action::Click, None)
                .is_empty()
        );
        shown(self)
            .into_iter()
            .filter(|(id, _, _)| !before.iter().any(|(old, _, _)| old == id))
            .map(|(id, label, enabled)| (label, (id, enabled)))
            .collect()
    }

    fn choices(&mut self, session: &ProjectSession, caption: &str) -> Vec<(String, bool)> {
        self.offered(session, caption)
            .into_iter()
            .map(|(label, (_, enabled))| (label, enabled))
            .collect()
    }

    fn choose(&mut self, session: &ProjectSession, caption: &str, choice: &str) -> Vec<Command> {
        let offered = self.offered(session, caption);
        let Some(&(target, true)) = offered.get(choice) else {
            panic!("{caption} offers {offered:?}, not {choice}");
        };
        self.act(session, target, accesskit::Action::Click, None)
    }

    fn enter(&mut self, session: &ProjectSession, name: &str, value: f64) -> Vec<Command> {
        let target = self.node(name).0;
        let data = Some(accesskit::ActionData::NumericValue(value));
        self.act(session, target, accesskit::Action::SetValue, data)
    }

    fn open(session: &ProjectSession, from: &str, to: &str) -> Self {
        let mut graph = Self::new(session);
        graph.open_cable(session, from, to);
        graph
    }

    /// Clicks the cable where no node covers it.
    fn open_cable(&mut self, session: &ProjectSession, from: &str, to: &str) {
        let node = |jack: &str| jack.rsplit_once(" · ").unwrap().0.to_owned();
        let title = format!("{} → {}", node(from), node(to));
        let ends = [from, to].map(|jack| self.bounds(jack).center());
        let cable = super::super::curve(ends[0], ends[1], egui::Stroke::NONE);
        for along in [0.5, 0.35, 0.65, 0.2, 0.8, 0.1, 0.9] {
            assert!(self.press_at(session, cable.sample(along)).is_empty());
            if self.shows(&title) {
                return;
            }
        }
        panic!("no free place on {title}");
    }
}

/// Applies one edit, returns what it made of `field`, and undoes it in one step.
fn edited(session: &mut ProjectSession, commands: &[Command], field: &str) -> Value {
    assert!(!commands.is_empty(), "no edit for {field}");
    let before = session.document().manifest().clone();
    session.apply(session.stamp(), commands).unwrap();
    let after = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let value = after.pointer(field).cloned().unwrap_or(Value::Null);
    let mut expected = before;
    if let Some(slot) = expected.pointer_mut(field) {
        *slot = value.clone();
        assert_eq!(after, expected, "the edit of {field} changed another field");
    }
    value
}

#[test]
fn f0317_a_send_cable_changes_its_return_and_its_level() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Source", "sends":[0.75, 0.0, 0.5, 0.0]},
        {"type":2, "name":"Room", "returnIndex":0},
        {"type":2, "name":"Hall", "returnIndex":1},
        {"type":2, "name":"Echo", "returnIndex":2}
    ])));
    let (from, to) = ("Source · Output · Send out", "Room · Input · Audio in");

    let mut graph = Surface::open(&session, from, to);
    assert_eq!(
        graph.choices(&session, "Destination"),
        [
            ("A · Room".to_owned(), true),
            ("B · Hall".to_owned(), true),
            // Nota refuses a return that the track already feeds (229-235).
            ("C · Echo".to_owned(), false),
        ]
    );
    let mut graph = Surface::open(&session, from, to);
    let commands = graph.choose(&session, "Destination", "B · Hall");
    assert_eq!(
        edited(&mut session, &commands, "/tracks/0/sends"),
        json!([0.0, 0.75, 0.5, 0.0])
    );
    let mut graph = Surface::open(&session, from, to);
    assert!(graph.choose(&session, "Destination", "A · Room").is_empty());

    let mut graph = Surface::open(&session, from, to);
    assert_eq!(graph.node("Send level %").1.numeric_value(), Some(75.0));
    let commands = graph.enter(&session, "Send level %", 40.0);
    assert_eq!(
        edited(&mut session, &commands, "/tracks/0/sends"),
        json!([0.4, 0.0, 0.5, 0.0])
    );
}

fn keyed() -> ProjectSession {
    ProjectSession::new(project(json!([
        {"type":0, "name":"Kick"},
        {"type":0, "name":"Bus", "devices":[
            {"name":"Compressor", "builtinKind":1, "sidechainSource":0, "sidechainPart":-1,
             "sidechainTapPre":false, "sidechainGain":-3.0}
        ]},
        {"type":1, "name":"Drums", "instrument":{"kind":12, "name":"Kit"}}
    ])))
}

#[test]
fn f0317_a_sidechain_cable_changes_source_part_tap_and_gain() {
    let mut session = keyed();
    let (from, to) = ("Kick · Output · Sidechain out", "Compressor · Sidechain in");
    let device = "/tracks/1/devices/0";

    let mut graph = Surface::open(&session, from, to);
    let commands = graph.choose(&session, "Sidechain source", "2 Snare");
    let changed = edited(&mut session, &commands, device);
    assert_eq!(changed["sidechainSource"], 2);
    assert_eq!(changed["sidechainPart"], 1);
    assert_eq!(changed["sidechainGain"], -3.0);

    let mut graph = Surface::open(&session, from, to);
    let commands = graph.click(&session, "Post FX").commands;
    let changed = edited(&mut session, &commands, device);
    assert_eq!(changed["sidechainTapPre"], true);
    assert_eq!(changed["sidechainSource"], 0);

    let mut graph = Surface::open(&session, from, to);
    assert_eq!(graph.node("Key gain dB").1.numeric_value(), Some(-3.0));
    let commands = graph.enter(&session, "Key gain dB", 6.0);
    let changed = edited(&mut session, &commands, device);
    assert_eq!(changed["sidechainGain"], 6.0);
    assert_eq!(changed["sidechainSource"], 0);
    assert_eq!(changed["sidechainTapPre"], false);
}

// Nota edits the key of an instrument through the same editor, without tap and gain (94, 139-142).
#[test]
fn f0317_an_instrument_key_has_a_cable_that_changes_and_disconnects() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Kick"},
        {"type":0, "name":"Voice"},
        {"type":1, "name":"Keys", "instrument":{"kind":11, "name":"Flux", "sidechainSource":0,
         "sidechainPart":-1}}
    ])));
    let (from, to) = ("Kick · Output · Sidechain out", "Flux · Sidechain in");
    let source = "/tracks/2/instrument/sidechainSource";

    let mut graph = Surface::open(&session, from, to);
    assert!(!graph.shows("Post FX") && !graph.shows("Key gain dB"));
    let commands = graph.choose(&session, "Sidechain source", "Voice");
    assert_eq!(edited(&mut session, &commands, source), 1);
    let mut graph = Surface::open(&session, from, to);
    let commands = graph.click(&session, "Disconnect").commands;
    assert_eq!(edited(&mut session, &commands, source), -1);
    let mut graph = Surface::open(&session, from, to);
    let commands = graph.delete(&session);
    assert_eq!(edited(&mut session, &commands, source), -1);
    let mut graph = Surface::new(&session);
    let commands = graph.patch(&session, "Voice · Output · Sidechain out", to);
    assert_eq!(edited(&mut session, &commands, source), 1);
}

fn racked(owner: &str) -> ProjectSession {
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        name: "Near".into(),
        effects: vec![Child {
            kind: 1,
            ..Default::default()
        }],
        ..Default::default()
    });
    let (doc, path) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0, "name":"Kick"}, {"type":0, "name":"Voice"}, {"type":0, "name":"Bus"}
    ]);
    let bus = json!({
        "devices":[{"builtinKind":5, "name":"Split", "state":path}],
        "nestedSidechains":[{"host":0, "chain":0, "slot":0, "source":0, "part":-1, "tapPre":false}]
    });
    if owner == "master" {
        manifest["master"] = bus;
    } else {
        for (field, value) in bus.as_object().unwrap() {
            manifest["tracks"][2][field] = value.clone();
        }
    }
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

#[test]
fn f0317_a_key_inside_a_rack_changes_and_disconnects_on_tracks_and_master() {
    for owner in ["track", "master"] {
        let mut session = racked(owner);
        let source = if owner == "master" {
            "/master/nestedSidechains/0/source"
        } else {
            "/tracks/2/nestedSidechains/0/source"
        };
        let (from, to) = ("Kick · Output · Sidechain out", "Compressor · Sidechain in");
        let mut graph = Surface::open(&session, from, to);
        assert!(!graph.shows("The device order fixes this connection."));
        let commands = graph.choose(&session, "Sidechain source", "Voice");
        assert_eq!(edited(&mut session, &commands, source), 1, "{owner}");
        for with_key in [false, true] {
            let mut graph = Surface::open(&session, from, to);
            let commands = if with_key {
                graph.delete(&session)
            } else {
                graph.click(&session, "Disconnect").commands
            };
            assert_eq!(edited(&mut session, &commands, source), -1, "{owner}");
        }
        let mut graph = Surface::new(&session);
        let commands = graph.patch(&session, "Voice · Output · Sidechain out", to);
        assert_eq!(edited(&mut session, &commands, source), 1, "{owner}");
    }
}

// The track view edits mode and depth and removes the route, and only the global view
// reconnects it (ModularView.cs 1406-1455, ModularView.GlobalCv.cs 200-216).
#[test]
fn f0317_a_parameter_cv_popup_removes_the_route_in_the_track_diagram() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Source", "modulators":[{"id":3, "kind":4}],
         "cvLinks":[{"source":3, "device":0, "param":0, "depth":0.25}],
         "devices":[{"name":"First Gain", "builtinKind":4}]}
    ])));
    for track_view in [false, true] {
        let mut graph = Surface::new(&session);
        if track_view {
            graph.click(&session, "Track diagram");
            graph.frame(&session, vec![]);
        }
        graph.open_cable(&session, "Macro 3 · CV out", "First Gain · CV in");
        assert_eq!(graph.shows("Reconnect CV"), !track_view);
        assert!(graph.shows("Add"), "track view {track_view}");
        let commands = graph.click(&session, "Remove CV").commands;
        assert_eq!(
            edited(&mut session, &commands, "/tracks/0/cvLinks"),
            json!([])
        );
    }
}

// Nota offers the other modulators of the track as the source (GlobalCv.cs 176-191).
#[test]
fn f0317_a_math_input_cable_changes_its_source_in_the_routing_graph_alone() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Source", "modulators":[
            {"id":3, "kind":4}, {"id":5, "kind":0}, {"id":7, "kind":5}
        ]}
    ])));
    let mut graph = Surface::new(&session);
    let link = graph.patch(&session, "Macro 3 · CV out", "Math 7 · CV A in");
    session.apply(session.stamp(), &link).unwrap();
    let before = session.document().manifest().clone();

    let mut graph = Surface::open(&session, "Macro 3 · CV out", "Math 7 · CV A in");
    let commands = graph.choose(&session, "CV source", "LFO 5");
    session.apply(session.stamp(), &commands).unwrap();
    assert_ne!(session.document().manifest(), &before);
    Surface::open(&session, "LFO 5 · CV out", "Math 7 · CV A in");
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);

    let mut graph = Surface::new(&session);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    graph.open_cable(&session, "Macro 3 · CV out", "Math 7 · CV A in");
    assert!(graph.shows("Remove CV"));
    assert!(graph.field("CV source").is_none());
}

// A field in the popup takes the focus from the cable. Its keys then edit the field alone.
#[test]
fn f0317_typing_a_level_keeps_the_popup_and_its_cable() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Source", "sends":[0.75, 0.0, 0.0, 0.0]},
        {"type":2, "name":"Room", "returnIndex":0}
    ])));
    let mut graph = Surface::open(
        &session,
        "Source · Output · Send out",
        "Room · Input · Audio in",
    );
    let at = graph.bounds("Send level %").center();
    assert!(graph.press_at(&session, at).is_empty());
    assert!(graph.shows("Send level %"));
    let mut commands = graph.delete(&session);
    commands.extend(
        graph
            .frame(&session, vec![egui::Event::Text("40".into())])
            .commands,
    );
    let enter = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    commands.extend(graph.frame(&session, vec![enter]).commands);
    commands.extend(graph.frame(&session, vec![]).commands);
    assert_eq!(
        edited(&mut session, &commands, "/tracks/0/sends"),
        json!([0.4, 0.0, 0.0, 0.0])
    );
}

// The mode list opens beside the popup and leaves it open.
#[test]
fn f0317_the_mode_of_a_cv_route_is_chosen_with_the_pointer() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0, "name":"Source", "modulators":[{"id":3, "kind":4}],
         "cvLinks":[{"source":3, "device":0, "param":0, "depth":0.25}],
         "devices":[{"name":"First Gain", "builtinKind":4}]}
    ])));
    let mut graph = Surface::open(&session, "Macro 3 · CV out", "First Gain · CV in");
    let at = graph.bounds("Add").center();
    assert!(graph.press_at(&session, at).is_empty());
    assert!(graph.shows("Remove CV"));
    let at = graph.bounds("Multiply").center();
    let commands = graph.press_at(&session, at);
    assert_eq!(
        edited(&mut session, &commands, "/tracks/0/cvLinks/0/mode"),
        1
    );
    assert!(!graph.shows("Remove CV"));
}

// The cable of a part leaves the part (ModularGlobalGraph.cs 417-425).
#[test]
fn f0317_the_key_of_one_part_leaves_that_part() {
    let mut rack = RackState::empty(RackKind::Instrument);
    for name in ["Low", "High"] {
        rack.chains.push(Chain {
            name: name.into(),
            ..Default::default()
        });
    }
    let (doc, path) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1, "name":"Layers", "instrument":{"kind":3, "name":"Split", "state":path}},
        {"type":0, "name":"Bus", "devices":[
            {"name":"Compressor", "builtinKind":1, "sidechainSource":0, "sidechainPart":1,
             "sidechainTapPre":false}
        ]}
    ]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let (from, to) = ("High · Out · Sidechain out", "Compressor · Sidechain in");
    let mut graph = Surface::open(&session, from, to);
    let commands = graph.click(&session, "Disconnect").commands;
    let changed = edited(&mut session, &commands, "/tracks/1/devices/0");
    assert_eq!(changed["sidechainSource"], -1);
    assert!(changed["sidechainPart"].is_null());
}
