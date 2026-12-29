// SPDX-License-Identifier: AGPL-3.0-only

use super::{ProjectSession, StudioInput, Surface, accesskit, egui, json, pointer, project};

impl Surface {
    pub(super) fn has(&self, name: &str) -> bool {
        self.tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(name) || node.value() == Some(name))
    }

    fn query(&mut self, session: &ProjectSession, query: &str) -> StudioInput {
        let bounds = self
            .tree
            .nodes
            .iter()
            .find(|(_, node)| node.role() == accesskit::Role::TextInput)
            .and_then(|(_, node)| node.bounds())
            .expect("graph search input");
        let pos = egui::pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        self.frame(
            session,
            vec![egui::Event::PointerMoved(pos), pointer(pos, true)],
        );
        self.frame(session, vec![pointer(pos, false)]);
        self.frame(
            session,
            vec![
                egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
                egui::Event::Text(query.into()),
            ],
        )
    }

    fn draws_wire(&self, from: egui::Pos2, to: egui::Pos2) -> bool {
        self.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::CubicBezier(wire) if wire.points[0] == from && wire.points[3] == to)
        })
    }
}

#[test]
fn search_finds_an_offscreen_device_and_its_track() {
    let mut tracks = (0..12).map(|_| json!({"type":0})).collect::<Vec<_>>();
    tracks.push(
        json!({"type":0,"name":"Bräss Bus","devices":[{"name":"Velvet Gain","builtinKind":4}]}),
    );
    let session = ProjectSession::new(project(json!(tracks)));
    let mut canvas = Surface::new(&session);
    assert!(!canvas.has("Velvet Gain"));
    let edit = canvas.query(&session, "VeLvEt");
    assert!(edit.commands.is_empty());
    assert_eq!(edit.select_track, session.track_id(12));
    assert!(canvas.has("Velvet Gain"));
    let edit = canvas.query(&session, "BRÄSS");
    assert_eq!(edit.select_track, session.track_id(12));
    assert!(canvas.has("Bräss Bus · Input"));
    assert!(canvas.query(&session, "not in graph").commands.is_empty());
    assert!(canvas.has("No matching nodes"));
    assert!(!session.is_dirty());
}

#[test]
fn selected_paths_hide_siblings_and_never_patch_their_ports() {
    let mut session = ProjectSession::new(project(json!([
        {"type":0,"name":"Source","mainOutput":2},
        {"type":0,"name":"Sibling","mainOutput":2},
        {"type":0,"name":"Sum"},
        {"type":2,"name":"Room","returnIndex":0}
    ])));
    let before = session.document().manifest().clone();
    let mut canvas = Surface::new(&session);
    let source = canvas.bounds("Source · Output · Send out").center();
    let hidden_target = canvas.bounds("Room · Input · Audio in").center();
    canvas.click(&session, "Source · Output");
    assert!(canvas.click(&session, "Selected paths").commands.is_empty());
    assert!(canvas.has("Sum · Input"));
    assert!(canvas.has("Source · Input"));
    assert!(!canvas.has("Sibling · Output"));
    assert!(!canvas.has("Room · Input"));
    assert!(canvas.drag(&session, source, hidden_target).is_empty());
    assert_eq!(session.document().manifest(), &before);

    assert_eq!(
        canvas.query(&session, "Sibling").select_track,
        session.track_id(1)
    );
    assert!(canvas.has("Sibling · Output"));
    assert!(!canvas.has("Source · Output"));

    canvas.click(&session, "Selected paths");
    assert!(canvas.has("Source · Output"));
    assert_eq!(
        canvas.bounds("Room · Input · Audio in").center(),
        hidden_target
    );
    let commands = canvas.drag(&session, source, hidden_target);
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["sends"][0], 1.0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn signal_filters_hide_ports_and_valid_cv_routes_remain_inspectable() {
    let project = project(json!([
        {"type":1,"name":"Keys","midiEffects":[{"name":"Transpose","kind":0}],"instrument":{"kind":0,"name":"Lead"}},
        {"type":0,"name":"Control","modulators":[
            {"kind":0,"id":1},{"kind":5,"id":2,"inputA":1},{"kind":6,"id":3,"inputA":2}
        ],"cvLinks":[
            {"source":2,"targetTrack":2,"device":0,"param":0,"depth":0.25},
            {"source":1,"targetTrack":2,"device":1,"param":200},
            {"source":1,"targetTrack":-2,"device":0,"param":0}
        ]},
        {"type":0,"name":"Receiver","devices":[{"name":"Driven Gain","builtinKind":4},{"name":"Other Gain","builtinKind":4}]}
    ]));
    let mut manifest = project.manifest().clone();
    manifest["master"]["devices"] = json!([{"name":"Final Gain","builtinKind":4}]);
    manifest["master"]["cvLinks"] = json!([
        {"sourceKind":1,"sourceDevice":0,"sourceParam":0,"targetTrack":2,"device":0,"param":1,"depth":0.75}
    ]);
    let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
    let mut canvas = Surface::new(&session);
    let lfo = canvas.bounds("LFO 1 · CV out").center();
    let math_in = canvas.bounds("Math 2 · CV A in").center();
    let math = canvas.bounds("Math 2 · CV out").center();
    let driven = canvas.bounds("Driven Gain · CV in").center();
    let scope = canvas.bounds("Scope 3 · CV A in").center();
    let master = canvas.bounds("Final Gain · CV in").center();
    assert!(canvas.draws_wire(lfo, math_in));
    assert!(canvas.draws_wire(math, scope));
    assert!(canvas.draws_wire(math, driven));
    assert!(canvas.draws_wire(lfo, master));
    assert!(canvas.draws_wire(canvas.bounds("Final Gain · CV out").center(), driven));
    assert!(!canvas.has("Other Gain · CV in"));

    assert!(canvas.click(&session, "Audio").commands.is_empty());
    assert!(canvas.has("Transpose · MIDI in"));
    assert!(!canvas.has("Driven Gain · Audio in"));
    assert!(canvas.draws_wire(math, driven));
    assert!(canvas.click(&session, "MIDI").commands.is_empty());
    // An Arpeggiator takes CV as every MIDI effect does (EngineCvTopology.cpp:73-76).
    assert!(!canvas.has("Transpose · MIDI in"));
    assert!(canvas.has("Transpose · CV parameter input"));
    assert!(canvas.has("Driven Gain · CV in"));
    assert!(canvas.click(&session, "CV").commands.is_empty());
    assert!(!canvas.has("Transpose"));
    assert!(!canvas.has("Math 2"));
    assert!(!canvas.has("Driven Gain"));
    assert!(!canvas.draws_wire(math, driven));
    assert!(!session.is_dirty());

    canvas.click(&session, "CV");
    canvas.click(&session, "Driven Gain · CV in");
    canvas.frame(&session, vec![]);
    let (target, node) = canvas.node("CV depth · Math 2 → Gain");
    assert_eq!(node.numeric_value(), Some(0.25));
    assert_eq!(
        canvas
            .node("CV depth · Final Gain · Gain → Balance")
            .1
            .numeric_value(),
        Some(0.75)
    );
    let edit = canvas.frame(
        &session,
        vec![egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                target,
                action: accesskit::Action::SetValue,
                data: Some(accesskit::ActionData::NumericValue(-0.5)),
            },
        )],
    );
    assert_eq!(edit.commands.len(), 1);
    session.apply(session.stamp(), &edit.commands).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][1]["cvLinks"][0]["depth"],
        -0.5
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][1]["cvLinks"][0]["depth"],
        0.25
    );
}
