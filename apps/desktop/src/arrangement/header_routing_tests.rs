// SPDX-License-Identifier: AGPL-3.0-only

use egui::accesskit::{self, Toggled};

use super::*;

fn activate(ui: &mut Harness, label: &str) {
    let frame = ui.frame(vec![]);
    ui.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            target: control(&frame, label).0,
            action: accesskit::Action::Click,
            data: None,
        },
    )]);
}

fn contains(frame: &FullOutput, label: &str) -> bool {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label))
}

fn replace_project(ui: &mut Harness, tracks: Value) {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["sceneCount"] = json!(2);
    manifest["tracks"] = tracks;
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    ui.app.browser_visible = false;
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
}

#[test]
fn f0418_arrangement_and_session_share_cue_through_undo_and_reopen() {
    let mut ui = Harness::new(48.);
    replace_project(
        &mut ui,
        json!([
            {"type": 1, "name": "Lead", "mute": true, "mainOutput": 1},
            {"type": 3, "name": "Bus", "cue": true, "solo": true},
            {"type": 2, "name": "Room", "returnIndex": 0}
        ]),
    );
    let initial = ui.frame(vec![]);
    let label = "Cue Lead";
    let cue = control(&initial, label).1;
    assert_eq!(cue.toggled(), Some(Toggled::False));
    assert!(bounds(cue).right() < bounds(control(&initial, "Arrangement arm Lead").1).left());
    assert!(!contains(&initial, "Cue Master"));
    let selected = ui.workspace().arrangement.selection;

    activate(&mut ui, label);
    assert_eq!(ui.workspace().arrangement.selection, selected);
    let document = ui.workspace().session.document();
    let lead = &document.manifest()["tracks"][0];
    assert_eq!(lead["cue"], true);
    assert_eq!(lead["mute"], true);
    assert_eq!(lead["mainOutput"], 1);
    let bundle = tempfile::tempdir().unwrap();
    let path = bundle.path().join("Cue.nota");
    ndms_storage::save_as(document, &path).unwrap();

    ui.app.view = crate::View::Session;
    let frame = ui.frame(vec![]);
    assert_eq!(control(&frame, label).1.toggled(), Some(Toggled::True));
    assert_eq!(
        control(&frame, "Cue Room").1.toggled(),
        Some(Toggled::False)
    );
    activate(&mut ui, label);
    ui.app.view = crate::View::Arrangement;
    let frame = ui.frame(vec![]);
    assert_eq!(control(&frame, label).1.toggled(), Some(Toggled::False));
    activate(&mut ui, "Undo");
    assert_eq!(
        control(&ui.frame(vec![]), label).1.toggled(),
        Some(Toggled::True)
    );

    ui.app.workspace = Some(Workspace::new(
        ProjectDocument::open(&path).unwrap(),
        &ui.ctx,
        false,
    ));
    ui.app.view = crate::View::Session;
    let frame = ui.frame(vec![]);
    assert_eq!(control(&frame, label).1.toggled(), Some(Toggled::True));
    assert_eq!(control(&frame, "Cue Bus").1.toggled(), Some(Toggled::True));
    activate(&mut ui, label);
    activate(&mut ui, "Cue Bus");
    let frame = ui.frame(vec![]);
    assert!(!contains(&frame, label));
    assert!(!contains(&frame, "Cue Room"));
}

#[test]
fn f0442_arrangement_midi_picker_preserves_routes_and_rejects_cycles() {
    let mut ui = Harness::new(48.);
    replace_project(
        &mut ui,
        json!([
            {"type": 1, "name": "Keys"},
            {"type": 1, "name": "Arp"},
            {"type": 1, "name": "Lead", "midiFrom": 0},
            {"type": 0, "name": "Audio"},
        ]),
    );
    // The picker needs a taller row than the default.
    let ws = ui.app.workspace.as_mut().unwrap();
    ws.arrangement.sizing.set_all_heights(&ws.song, 72.);
    let label = "MIDI from for Lead";
    let frame = ui.frame(vec![]);
    let picker = control(&frame, label).1;
    assert_eq!(picker.value(), Some("Keys"));
    assert!(bounds(picker).right() <= bounds(control(&frame, "Lead arrangement lane").1).left());
    assert!(!contains(&frame, "MIDI from for Audio"));
    let selected = ui.workspace().arrangement.selection;
    activate(&mut ui, label);
    activate(&mut ui, "Arp as MIDI source for Lead");
    assert_eq!(ui.workspace().arrangement.selection, selected);
    assert_eq!(
        control(&ui.frame(vec![]), label).1.value(),
        Some("2 MIDI sources")
    );

    let document = ui.workspace().session.document();
    assert_eq!(
        document.manifest()["tracks"][2]["midiFromTracks"],
        json!([0, 1])
    );
    let stamp = ui.workspace().session.stamp();
    activate(&mut ui, label);
    activate(&mut ui, "MIDI from for Arp");
    activate(&mut ui, "Lead as MIDI source for Arp");
    assert_eq!(ui.workspace().session.stamp(), stamp);
    assert!(
        ui.app
            .notice
            .as_ref()
            .is_some_and(|notice| notice.error && notice.message.contains("cycle"))
    );

    let bundle = tempfile::tempdir().unwrap();
    let path = bundle.path().join("Routing.nota");
    ndms_storage::save_as(ui.workspace().session.document(), &path).unwrap();

    activate(&mut ui, "Undo");
    assert_eq!(control(&ui.frame(vec![]), label).1.value(), Some("Keys"));
    assert!(!ui.workspace().session.can_undo());

    ui.app.workspace = Some(Workspace::new(
        ProjectDocument::open(&path).unwrap(),
        &ui.ctx,
        false,
    ));
    let ws = ui.app.workspace.as_mut().unwrap();
    ws.arrangement.sizing.set_all_heights(&ws.song, 72.);
    assert_eq!(
        control(&ui.frame(vec![]), label).1.value(),
        Some("2 MIDI sources")
    );
}

#[test]
fn f0442_small_arrangement_header_fits_cue_and_keeps_midi_sources_in_the_menu() {
    fn drag(ui: &mut Harness, from: Pos2, to: Pos2) {
        ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
        ui.frame(vec![Event::PointerMoved(to)]);
        ui.frame(vec![pointer(to, false)]);
    }

    let mut ui = Harness::new(48.);
    replace_project(
        &mut ui,
        json!([
            {"type": 1, "name": "Lead", "midiFrom": 1, "cue": true},
            {"type": 1, "name": "Keys"},
        ]),
    );
    let frame = ui.frame(vec![]);
    let divider = bounds(control(&frame, "Arrangement header width").1).center();
    drag(&mut ui, divider, divider - vec2(100.0, 0.0));
    let frame = ui.frame(vec![]);
    let row = bounds(control(&frame, "Arrangement row height for Lead").1).center();
    drag(&mut ui, row, row - vec2(0.0, 80.0));

    let frame = ui.frame(vec![]);
    let lane = bounds(control(&frame, "Lead arrangement lane").1);
    let title = bounds(control(&frame, "Lead").1);
    let cue = bounds(control(&frame, "Cue Lead").1);
    let arm = bounds(control(&frame, "Arrangement arm Lead").1);
    assert_eq!(lane.height(), 30.0);
    assert_eq!(lane.left(), 160.0);
    assert!(title.right() < cue.left() && cue.right() < arm.left() && arm.right() < lane.left());
    assert!(cue.top() >= lane.top() && cue.bottom() < lane.bottom());

    let picker = "MIDI from for Lead";
    assert!(!contains(&frame, picker));
    let pos = title.center();
    for pressed in [true, false] {
        ui.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    assert_eq!(control(&ui.frame(vec![]), picker).1.value(), Some("Keys"));
    activate(&mut ui, picker);
    activate(&mut ui, "Keys as MIDI source for Lead");
    assert_eq!(
        ui.workspace().session.document().manifest()["tracks"][0]["midiFromTracks"],
        json!([])
    );
}

/// ArrangementView.AutoEditor.cs 87-96 shows the target of every open lane.
#[test]
fn f1006_the_smallest_header_with_a_cue_key_still_picks_the_lanes_target() {
    let mut ui = Harness::new(48.);
    replace_project(
        &mut ui,
        json!([
            {"type": 1, "name": "Lead", "cue": true},
            {"type": 1, "name": "Keys"},
        ]),
    );
    let mut drag = |label: &str, by: egui::Vec2| {
        let frame = ui.frame(vec![]);
        let from = bounds(control(&frame, label).1).center();
        ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
        ui.frame(vec![Event::PointerMoved(from + by)]);
        ui.frame(vec![pointer(from + by, false)]);
    };
    drag("Arrangement header width", vec2(-100., 0.));
    drag("Arrangement row height for Lead", vec2(0., -80.));
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    let frame = ui.frame(vec![]);
    let row = bounds(control(&frame, "Lead automation · Volume").1);
    assert_eq!((row.left(), row.height()), (160., 30.));
    let picker = bounds(control(&frame, "Lead automation destination").1);
    let key = bounds(control(&frame, "Lead automation lane").1);
    let cue = bounds(control(&frame, "Cue Lead").1);
    assert!(picker.width() >= 14., "{picker:?}");
    assert!(key.right() <= picker.left() && picker.right() <= cue.left());
    assert!(picker.top() >= row.top() && picker.bottom() <= row.bottom());
}
