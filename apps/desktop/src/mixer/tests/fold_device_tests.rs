// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn named(output: &egui::FullOutput, name: &str) -> bool {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(name))
}

#[test]
fn folding_nested_mixer_strips_preserves_selection_and_controls() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 3, "name": "Outer", "editLink": true},
        {"type": 3, "name": "Inner", "groupId": 0},
        {"type": 1, "name": "Lead", "groupId": 1},
        {"type": 0, "name": "Dry"},
        {"type": 2, "name": "Room", "returnIndex": 0}
    ]);
    let mut dock = Dock::new(
        project.with_manifest(manifest).unwrap(),
        vec2(1440.0, 720.0),
    );
    let stamp = dock.session().stamp();
    let lead = dock.session().track_id(2).unwrap();
    dock.app.settings.current.arm_on_select = false;
    let initial = dock.frame(vec![]);
    let lead_strip = control(&initial, "Mixer · Lead").0;
    let room_strip = control(&initial, "Mixer · Room").0;
    assert!(named(&initial, "MIDI from for Lead"));

    let selected = dock.frame(vec![click(&initial, "Mixer · Lead")]);
    dock.frame(vec![click(&selected, "Collapse Inner")]);
    let inner_folded = dock.frame(vec![]);
    assert!(!named(&inner_folded, "Mixer · Lead"));
    assert!(named(&inner_folded, "Mixer · Inner"));

    dock.frame(vec![click(&inner_folded, "Collapse Outer")]);
    let outer_folded = dock.frame(vec![]);
    assert!(!named(&outer_folded, "Mixer · Inner"));
    assert!(named(&outer_folded, "Mixer · Dry"));
    assert_eq!(control(&outer_folded, "Mixer · Room").0, room_strip);
    assert_eq!(
        dock.app.workspace.as_ref().unwrap().selected_track(),
        Some(lead)
    );

    dock.frame(vec![click(&outer_folded, "Pop out")]);
    let floating = dock.frame(vec![]);
    assert!(named(&floating, "Dock mixer"));
    assert!(named(&floating, "Expand Outer"));
    assert!(!named(&floating, "Mixer · Inner"));
    dock.frame(vec![click(&floating, "Dock mixer")]);
    let redocked = dock.frame(vec![]);
    dock.frame(vec![click(&redocked, "Expand Outer")]);
    let restored = dock.frame(vec![]);
    assert!(named(&restored, "Expand Inner"));
    assert!(!named(&restored, "Mixer · Lead"));
    dock.frame(vec![click(&restored, "Expand Inner")]);
    let expanded = dock.frame(vec![]);
    assert_eq!(control(&expanded, "Mixer · Lead").0, lead_strip);
    assert!(named(&expanded, "MIDI from for Lead"));
    assert!(named(&expanded, "Sends for Dry"));
    assert_eq!(dock.session().stamp(), stamp);
    assert!(!dock.session().can_undo());
}

#[test]
fn mixer_devices_open_the_current_card_without_editing_the_chain() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 1,
        "name": "Lead",
        "midiEffects": [{"kind": 1}],
        "instrument": {"kind": 0},
        "devices": [{"builtinKind": 3, "bypassed": true}]
    }]);
    let document = project.with_manifest(manifest).unwrap();
    for (compact, floating) in [(false, false), (true, false), (false, true)] {
        let width = if compact { 520.0 } else { 1000.0 };
        let mut dock = Dock::new(document.clone(), vec2(width, 720.0));
        dock.app.settings.current.arm_on_select = false;
        let stamp = dock.session().stamp();
        let track = dock.session().track_id(0).unwrap();
        let initial = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&initial, "Compact")]);
        }
        if floating {
            dock.frame(vec![click(&initial, "Pop out")]);
        }
        let frame = dock.frame(vec![]);
        assert_eq!(named(&frame, "Dock mixer"), floating);
        let delay = "Delay on Lead · Bypassed";
        let synth = "Synth on Lead";
        assert!(named(&frame, "MIDI from for Lead"));
        if compact {
            assert!(!named(&frame, "Chord on Lead"));
            assert!(!named(&frame, synth));
            let midi = control(&frame, "MIDI from for Lead").1.bounds().unwrap();
            let device = control(&frame, delay).1.bounds().unwrap();
            assert!(midi.y1 < device.y0);
            assert!(device.x1 < f64::from(width));
        } else {
            let top = |label| control(&frame, label).1.bounds().unwrap().y0;
            assert!(top("Chord on Lead") < top(synth) && top(synth) < top(delay));
        }

        dock.frame(vec![click(&frame, delay)]);
        let opened = dock.frame(vec![]);
        assert_eq!(
            dock.app.workspace.as_ref().unwrap().selected_track(),
            Some(track)
        );
        assert!(dock.app.inspector == crate::Inspector::Devices);
        assert!(named(&opened, "Feedback"));
        if !compact {
            dock.frame(vec![click(&opened, "Add device to Lead")]);
            let ready = dock.frame(vec![]);
            assert!(named(&ready, "Delay"));
            assert!(!named(&ready, "Feedback"));
        }
        assert_eq!(dock.session().stamp(), stamp);
        assert!(!dock.session().can_undo());
    }
}
