// SPDX-License-Identifier: AGPL-3.0-only
// Expected items and flow follow Nota ModularView.cs:1253-1325, 1412-1444 and
// ModularView.Cards.cs:225-247 at ea4778c2.

use super::{Language, ProjectSession, Surface, egui, json, project};
use ndms_session::Command;

fn secondary_click(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            pressed: true,
            button: egui::PointerButton::Secondary,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos,
            pressed: false,
            button: egui::PointerButton::Secondary,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

fn right_click(graph: &mut Surface, session: &ProjectSession, control: &str) {
    let pos = graph.studio.routing.canvas_transform * graph.bounds(control).center();
    graph.frame(session, secondary_click(pos));
    graph.frame(session, vec![]);
}

fn open_utility_parameters(graph: &mut Surface, session: &ProjectSession, title: &str) {
    graph.click(session, &format!("{title} · XS"));
    graph.frame(session, vec![]);
    let grip = graph.bounds(&format!("Resize {title}")).center();
    let grip = graph.studio.routing.canvas_transform * grip;
    assert!(
        graph
            .drag(session, grip, grip + egui::vec2(40.0, 140.0))
            .is_empty()
    );
    graph.frame(session, vec![]);
    graph.click(session, "Parameters");
    graph.frame(session, vec![]);
    graph.frame(session, vec![]);
}

#[track_caller]
fn apply(session: &mut ProjectSession, commands: &[Command]) {
    assert_eq!(commands.len(), 1, "{commands:?}");
    session.apply(session.stamp(), commands).unwrap();
}

#[test]
fn f0317_right_click_modulates_edits_and_removes_on_track_and_master() {
    let document = project(json!([
        {
            "type": 1,
            "name": "Lead",
            "instrument": {"kind": 6, "name": "Volt"},
            "midiEffects": [{"kind": 4, "name": "Velocity"}],
            "modulators": [{"id": 1, "kind": 0}],
            "devices": [{"name": "Utility", "builtinKind": 4, "params": [-6.0, 0.25]}]
        },
        {
            "type": 0,
            "name": "Other",
            "modulators": [{"id": 2, "kind": 4}]
        }
    ]));
    let mut manifest = document.manifest().clone();
    manifest["master"]["devices"] = json!([
        {"name": "Master Gain", "builtinKind": 4, "params": [-3.0, 0.0]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let original = session.document().manifest().clone();
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.click(&session, "Track diagram");
    graph.frame(&session, vec![]);
    open_utility_parameters(&mut graph, &session, "Utility");

    // Unlinked parameter offers same-track modulator, parameter source and cross-track modulators.
    right_click(&mut graph, &session, "Gain");
    assert!(graph.has("Modulate with LFO 1"));
    assert!(graph.has("Modulate from a parameter…"));
    assert!(graph.has("Modulate from another track ⏵"));
    assert!(!graph.has("Remove modulation"));
    let connect = graph.click(&session, "Modulate with LFO 1").commands;
    apply(&mut session, &connect);
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"source":1,"targetTrack":-1,"device":0,"param":0,"base":-6.0}])
    );

    // Linked parameter offers Edit modulation and Remove modulation.
    graph.frame(&session, vec![]);
    right_click(&mut graph, &session, "Gain");
    assert!(graph.has("Edit modulation · LFO 1…"));
    assert!(graph.has("Remove modulation"));
    assert!(!graph.has("Modulate with LFO 1"));
    assert!(
        graph
            .click(&session, "Edit modulation · LFO 1…")
            .commands
            .is_empty()
    );
    graph.frame(&session, vec![]);
    assert!(graph.has("LFO 1 → Gain"));

    // Depth and mode edits keep the link editor window open.
    let depth = graph.enter(&session, "CV depth · LFO 1 → Gain", -0.4);
    apply(&mut session, &depth);
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"][0]["depth"],
        -0.4
    );
    graph.frame(&session, vec![]);
    assert!(graph.has("LFO 1 → Gain"));
    graph.click(&session, "CV mode");
    graph.frame(&session, vec![]);
    let mode = graph.click(&session, "Multiply").commands;
    apply(&mut session, &mode);
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"][0]["mode"],
        1
    );
    graph.frame(&session, vec![]);
    assert!(graph.has("LFO 1 → Gain"));

    // Removing modulation from the link editor clears the cable and closes the window.
    let remove = graph.click(&session, "Remove modulation").commands;
    apply(&mut session, &remove);
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([])
    );
    graph.frame(&session, vec![]);
    assert!(!graph.has("LFO 1 → Gain"));

    // Modulate from a parameter opens the source picker and excludes Gain itself.
    right_click(&mut graph, &session, "Gain");
    assert!(
        graph
            .click(&session, "Modulate from a parameter…")
            .commands
            .is_empty()
    );
    graph.frame(&session, vec![]);
    graph.node("CV source parameter");
    graph.frame(&session, vec![egui::Event::Text("Gain".into())]);
    assert!(graph.has("No matching parameters"));
    for _ in 0..4 {
        graph.frame(
            &session,
            vec![egui::Event::Key {
                key: egui::Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    graph.frame(&session, vec![egui::Event::Text("Balance".into())]);
    let from_param = graph
        .frame(
            &session,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .commands;
    apply(&mut session, &from_param);
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"sourceKind":1,"sourceDevice":0,"sourceParam":1,"targetTrack":-1,"device":0,"param":0,"base":-6.0}])
    );
    graph.frame(&session, vec![]);
    right_click(&mut graph, &session, "Gain");
    assert!(graph.has("Edit modulation · Utility · Balance…"));
    let remove = graph.click(&session, "Remove modulation").commands;
    apply(&mut session, &remove);
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([])
    );

    // Modulate from another track names the source track on the Edit item.
    graph.frame(&session, vec![]);
    right_click(&mut graph, &session, "Gain");
    graph.click(&session, "Modulate from another track ⏵");
    graph.frame(&session, vec![]);
    let cross = graph.click(&session, "Macro 2").commands;
    apply(&mut session, &cross);
    assert_eq!(
        session.document().manifest()["tracks"][1]["cvLinks"],
        json!([{"source":2,"targetTrack":0,"device":0,"param":0,"base":-6.0}])
    );
    graph.frame(&session, vec![]);
    right_click(&mut graph, &session, "Gain");
    assert!(graph.has("Edit modulation · Macro 2 (Other)…"));
    let remove = graph.click(&session, "Remove modulation").commands;
    apply(&mut session, &remove);
    assert_eq!(
        session.document().manifest()["tracks"][1]["cvLinks"],
        json!([])
    );

    // MIDI effects offer Reset to default + modulation items; instruments keep their card menu.
    graph.frame(&session, vec![]);
    right_click(&mut graph, &session, "Drive");
    assert!(graph.has("Reset to default"));
    assert!(graph.has("Modulate with LFO 1"));
    let midi_connect = graph.click(&session, "Modulate with LFO 1").commands;
    apply(&mut session, &midi_connect);
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"],
        json!([{"source":1,"targetTrack":-1,"targetKind":2,"device":0,"param":0,"base":1.0}])
    );
    graph.frame(&session, vec![]);

    let grip = graph.studio.routing.canvas_transform * graph.bounds("Resize Volt").center();
    assert!(
        graph
            .drag(&session, grip, grip + egui::vec2(0.0, 154.0))
            .is_empty()
    );
    graph.frame(&session, vec![]);
    right_click(&mut graph, &session, "Cutoff");
    assert!(!graph.has("Modulate with LFO 1"));
    assert!(!graph.has("Modulate from a parameter…"));

    // Master track diagram cards also open the modulation menu.
    graph.selected = Some(ndms_session::TrackId::MASTER);
    graph.frame(&session, vec![]);
    open_utility_parameters(&mut graph, &session, "Master Gain");
    right_click(&mut graph, &session, "Gain");
    assert!(graph.has("Modulate from a parameter…"));
    assert!(graph.has("Modulate from another track ⏵"));
    graph.click(&session, "Modulate from another track ⏵");
    graph.frame(&session, vec![]);
    let master_connect = graph.click(&session, "LFO 1").commands;
    apply(&mut session, &master_connect);
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"][1],
        json!({"source":1,"targetTrack":-2,"device":0,"param":0,"base":-3.0})
    );

    for _ in 0..10 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn f0317_right_click_modulation_menu_translates_to_japanese_and_respects_lock() {
    let mut session = ProjectSession::new(project(json!([{
        "type": 1,
        "name": "Track",
        "instrument": {"kind": 6},
        "midiEffects": [{"kind": 4, "name": "Velocity"}]
    }])));
    let mut graph = Surface::new(&session);
    graph.ctx.style_mut(|style| style.animation_time = 0.0);
    graph.language = Language::Japanese;
    graph.frame(&session, vec![]);
    graph.click(&session, "トラックの配線図");
    graph.frame(&session, vec![]);

    // With no modulators and no output-capable effects, the empty hint appears disabled.
    right_click(&mut graph, &session, "Drive");
    assert!(graph.has("先に LFO を追加してください"));
    assert!(graph.node("先に LFO を追加してください").1.is_disabled());

    // Add a modulator and Utility effect and verify Japanese labels and Escape dismissal.
    let track = session.track_id(0).unwrap();
    let mut manifest = session.document().manifest().clone();
    manifest["tracks"][0]["modulators"] = json!([{"id": 1, "kind": 0}]);
    manifest["tracks"][0]["devices"] = json!([{"name": "Utility", "builtinKind": 4}]);
    session = ProjectSession::new(session.document().clone().with_manifest(manifest).unwrap());
    graph.selected = session.track_id(0);
    assert!(track != ndms_session::TrackId::MASTER);
    graph.frame(&session, vec![]);
    open_utility_parameters(&mut graph, &session, "Utility");

    right_click(&mut graph, &session, "Gain");
    assert!(graph.has("LFO 1 で変調"));
    assert!(graph.has("パラメーターで変調…"));
    let connect = graph.click(&session, "LFO 1 で変調").commands;
    apply(&mut session, &connect);

    graph.frame(&session, vec![]);
    right_click(&mut graph, &session, "Gain");
    assert!(graph.has("変調を編集 · LFO 1…"));
    assert!(graph.has("変調を外す"));
    assert!(
        graph
            .click(&session, "変調を編集 · LFO 1…")
            .commands
            .is_empty()
    );
    graph.frame(&session, vec![]);
    assert!(graph.has("LFO 1 → Gain"));
    assert!(graph.has("加算"));
    assert!(graph.has("変調を外す"));

    // Escape closes the link editor without removing the cable.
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
    graph.frame(&session, vec![]);
    assert!(!graph.has("LFO 1 → Gain"));
    assert_eq!(
        session.document().manifest()["tracks"][0]["cvLinks"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Locked diagram refuses the menu.
    graph.editable = false;
    graph.frame(&session, vec![]);
    right_click(&mut graph, &session, "Gain");
    assert!(!graph.has("変調を編集 · LFO 1…"));
    assert!(!graph.has("変調を外す"));
}
