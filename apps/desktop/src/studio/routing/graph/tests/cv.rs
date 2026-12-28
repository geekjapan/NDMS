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
