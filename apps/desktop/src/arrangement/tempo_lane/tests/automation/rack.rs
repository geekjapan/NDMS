// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

fn rack(doc: &ProjectDocument, kind: RackKind, chain: Chain) -> (ProjectDocument, String) {
    let mut state = RackState::empty(kind);
    state.chains.push(chain);
    doc.with_plugin_state(&state.encode().unwrap()).unwrap()
}

fn child(kind: i32) -> Child {
    Child {
        kind,
        ..Default::default()
    }
}

#[test]
fn f1004_rack_first_lane_uses_child_range_and_cannot_edit_the_parent() {
    let (doc, state) = rack(
        &ProjectDocument::new(),
        RackKind::Audio,
        Chain {
            effects: vec![child(4)],
            ..Default::default()
        },
    );
    let lane = json!({"target":2,"deviceIndex":0,"paramIndex":0,"chain":0,"slot":0,
        "points":[{"beat":2,"value":-12.},{"beat":4,"value":12.}]});
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"name":"Bus","type":3,"devices":[{"builtinKind":5,"state":state}],
        "automation":[{"target":1,"points":[]},lane,{"target":0,"points":[{"beat":0,"value":1}]}]}]);
    manifest["master"] = json!({"devices":[{"builtinKind":5,"state":state}], "automation":[lane]});
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    let mods = Modifiers::COMMAND | Modifiers::SHIFT;
    ui.frame(vec![key(egui::Key::A, mods)], mods);
    let shown = ui.frame(vec![], Modifiers::NONE);
    let canvas = rect(&shown, "Bus automation · Gain");
    rect(&shown, "Master automation · Gain");
    for (beat, level) in [(2., -0.5), (4., 0.5)] {
        let expected = at(canvas, beat, level);
        assert!(
            shown.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Circle(c) if c.center.distance(expected)<1.)
            )
        );
    }
    // ArrangementView.Automation.cs:495-500 writes the points of the nested lane itself.
    let before = ui.session().document().manifest().clone();
    for add in [true, false] {
        let points = if add {
            ui.double_click(at(canvas, 3., 0.));
            json!([[2., -12.], [3., 0.], [4., 12.]])
        } else {
            ui.drag(at(canvas, 2., -0.5), at(canvas, 3., 0.), Modifiers::NONE);
            json!([[3., 0.], [4., 12.]])
        };
        let mut edited = ui.session().document().manifest().clone();
        let child = &mut edited["tracks"][0]["automation"][1]["points"];
        let written = child.as_array().unwrap().iter();
        assert_eq!(
            json!(
                written
                    .map(|p| [p["beat"].as_f64(), p["value"].as_f64()])
                    .collect::<Vec<_>>()
            ),
            points
        );
        *child = lane["points"].clone();
        assert_eq!(edited, before);
        ui.app.dispatch(Action::Undo, &ui.ctx);
        ui.frame(vec![], Modifiers::NONE);
    }
    assert!(!ui.session().can_undo());
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["automation"][1],
        lane
    );
    open_picker(&mut ui, "Bus automation · Gain");
    let frame = ui.frame(vec![], Modifiers::NONE);
    let child_entry = rect(&frame, "Audio Effect Rack / Utility · Gain, automated");
    let volume = rect(&frame, "Volume, automated");
    assert!(child_entry.bottom() <= volume.top());
    ui.click(volume.center(), PointerButton::Primary);
    let frame = ui.frame(vec![], Modifiers::NONE);
    let row = rect(&frame, "Bus automation · Volume");
    ui.double_click(at(row, 3., 0.25));
    let saved = ui.session().document().manifest()["tracks"][0]["automation"].clone();
    assert_eq!(saved[2]["points"].as_array().unwrap().len(), 2);
    assert_eq!(saved[1], lane);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(!ui.session().can_undo());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["automation"],
        saved
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Rack.nota");
    ndms_storage::save_as(ui.session().document(), &path).unwrap();
    let mut reopened = Harness::new(ProjectDocument::open(&path).unwrap());
    reopened
        .app
        .dispatch(Action::ToggleAutomationMode, &reopened.ctx);
    rect(
        &reopened.frame(vec![], Modifiers::NONE),
        "Bus automation · Gain",
    );
    assert_eq!(
        reopened.session().document().manifest()["tracks"][0]["automation"],
        saved
    );
}

#[test]
fn f1018_rack_picker_keeps_midi_instrument_and_nested_drum_destinations_distinct() {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 36,
        effects: vec![child(4)],
        ..Default::default()
    });
    let mut instruments = RackState::empty(RackKind::Instrument);
    instruments.chains = vec![
        Chain {
            instrument: child(0),
            midi: vec![child(2)],
            ..Default::default()
        },
        Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Default::default()
            },
            ..Default::default()
        },
    ];
    let (doc, instrument) = ProjectDocument::new()
        .with_plugin_state(&instruments.encode().unwrap())
        .unwrap();
    let (doc, midi) = rack(
        &doc,
        RackKind::Midi,
        Chain {
            midi: vec![child(2)],
            ..Default::default()
        },
    );
    let mut manifest = doc.manifest().clone();
    let points = json!([{"beat":0,"value":0.5}]);
    manifest["tracks"] = json!([{"name":"Keys","type":1,"instrument":{"kind":3,"state":instrument},
    "midiEffects":[{"kind":6,"state":midi}], "automation":[
        {"target":2,"deviceIndex":-100001,"chain":2,"slot":0,"paramIndex":0,"points":points},
        {"target":3,"deviceIndex":-1,"chain":0,"slot":-1,"paramIndex":-1,"pluginParamId":"cutoff","points":points},
        {"target":4,"deviceIndex":-1,"chain":0,"slot":-1000,"paramIndex":2,"points":points},
        {"target":4,"deviceIndex":-1000,"chain":0,"slot":-1000,"paramIndex":0,"points":points},
        {"target":2,"deviceIndex":-100001,"chain":0,"slot":0,"paramIndex":0,"points":points},
        {"target":2,"deviceIndex":-100001,"chain":0,"slot":0,"paramIndex":0,"points":[{"beat":1,"value":1.5}]},
        {"target":2,"deviceIndex":-100001,"chain":0,"slot":0,"paramIndex":1,"suppressRead":true,"points":points}
    ]}]);
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    let mut name = "Cutoff";
    for (label, next) in [
        (
            "Instrument Rack / Scale · Transpose, automated",
            "Transpose",
        ),
        ("MIDI Effect Rack / Scale · Root, automated", "Root"),
        ("Drum Rack / Utility · Gain, automated", "Gain"),
        ("Instrument Rack / Synth · Cutoff, automated", "Cutoff"),
    ] {
        open_picker(&mut ui, &format!("Keys automation · {name}"));
        let frame = ui.frame(vec![], Modifiers::NONE);
        let entry = rect(&frame, label);
        assert!(entry.bottom() <= rect(&frame, "Volume").top());
        assert_eq!(
            frame
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .filter(|(_, node)| node.label().is_some_and(|s| s.ends_with(", automated")))
                .count(),
            4
        );
        ui.click(entry.center(), PointerButton::Primary);
        rect(
            &ui.frame(vec![], Modifiers::NONE),
            &format!("Keys automation · {next}"),
        );
        name = next;
    }
    assert!(!ui.session().can_undo());

    // Nota's CommitAutoImpl writes the points of a picked nested lane back to that lane.
    let before = ui.session().document().manifest()["tracks"][0]["automation"].clone();
    open_picker(&mut ui, "Keys automation · Cutoff");
    let frame = ui.frame(vec![], Modifiers::NONE);
    let entry = rect(&frame, "Instrument Rack / Scale · Transpose, automated");
    ui.click(entry.center(), PointerButton::Primary);
    let row = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Keys automation · Transpose",
    );
    ui.double_click(at(row, 3., 0.25));
    let mut edited = ui.session().document().manifest()["tracks"][0]["automation"].clone();
    assert_eq!(edited[2]["points"].as_array().unwrap().len(), 2);
    edited[2]["points"] = before[2]["points"].clone();
    assert_eq!(edited, before);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["automation"],
        before
    );
}
