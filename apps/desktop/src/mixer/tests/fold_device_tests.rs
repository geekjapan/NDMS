// SPDX-License-Identifier: AGPL-3.0-only

use super::parity_tests::{point, pointer_click};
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
        "devices": [{"builtinKind": 3, "bypassed": true}, {"builtinKind": 1}]
    }]);
    let document = project.with_manifest(manifest).unwrap();
    for (compact, floating) in [(false, false), (true, false), (false, true)] {
        let width = if compact { 520.0 } else { 1000.0 };
        let mut dock = Dock::new(document.clone(), vec2(width, 900.0));
        dock.app.settings.current.arm_on_select = false;
        dock.app.settings.current.dock_sizes =
            serde_json::from_value(json!({"mixer": 350})).unwrap();
        let stamp = dock.session().stamp();
        let track = dock.session().track_id(0).unwrap();
        let initial = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&initial, "Compact")]);
        }
        if floating {
            dock.frame(vec![click(&initial, "Pop out")]);
        }
        let mut frame = dock.frame(vec![]);
        if !named(&frame, "Delay on Lead · Bypassed") {
            dock.frame(vec![click(&frame, "Mixer Devices")]);
            frame = dock.frame(vec![]);
        }
        assert_eq!(named(&frame, "Dock mixer"), floating);
        let delay = "Delay on Lead · Bypassed";
        let synth = "Synth on Lead";
        assert!(named(&frame, "MIDI from for Lead"));
        if compact {
            assert!(!named(&frame, "Chord on Lead"));
            assert!(!named(&frame, synth));
            assert!(!named(&frame, "Compressor on Lead"));
            let midi = control(&frame, "MIDI from for Lead").1.bounds().unwrap();
            let device = control(&frame, delay).1.bounds().unwrap();
            assert!(midi.y1 < device.y0);
            assert!(device.x1 < f64::from(width));
        } else {
            let top = |label| control(&frame, label).1.bounds().unwrap().y0;
            assert!(top("Chord on Lead") < top(synth) && top(synth) < top(delay));
        }

        assert!(!named(&frame, "Enable Synth on Lead"));
        let bounds = |name| control(&frame, name).1.bounds().unwrap();
        let pan = bounds("Lead pan, left to right");
        let gain = bounds("Lead gain, linear multiplier");
        let first = bounds(if compact { delay } else { "Chord on Lead" });
        assert!(pan.y1 <= first.y0 && bounds(delay).y1 <= gain.y0);

        let at = point(&frame, delay);
        let single = pointer_click(&mut dock, at);
        assert!(!named(&single, "Close dock"));
        let opened = pointer_click(&mut dock, at);
        assert_eq!(
            dock.app.workspace.as_ref().unwrap().selected_track(),
            Some(track)
        );
        assert!(named(&opened, "Close dock"));
        assert!(named(&opened, "Feedback"));
        if !compact {
            let mut open_mixer = opened;
            if !named(&open_mixer, "Add device to Lead") {
                dock.frame(vec![click(&open_mixer, "Mixer Devices")]);
                open_mixer = dock.frame(vec![]);
            }
            dock.frame(vec![click(&open_mixer, "Add device to Lead")]);
            let ready = dock.frame(vec![]);
            assert!(named(&ready, "Delay"));
            assert!(!named(&ready, "Feedback"));
            let chord = control(&ready, "Chord on Lead").0;
            dock.frame(vec![action(chord, Action::Focus, None)]);
            dock.frame(vec![key(egui::Key::Enter)]);
            let keyboard = dock.frame(vec![]);
            assert_eq!(
                dock.app.device_editor.palette_anchor(dock.session(), track),
                dock.session()
                    .device_id(track, ndms_session::DeviceKind::Midi, 0)
            );
            assert!(named(&keyboard, "Close dock"));
        }
        assert_eq!(dock.session().stamp(), stamp);
        assert!(!dock.session().can_undo());
    }
}

#[test]
fn scrolling_devices_on_a_return_keeps_its_add_slot_and_fader_fixed() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 2,
        "name": "Room",
        "returnIndex": 0,
        "devices": [
            {"builtinKind": 3}, {"builtinKind": 0},
            {"builtinKind": 2}, {"builtinKind": 1}
        ]
    }]);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(900.0, 760.0));
    dock.app.settings.current.arm_on_select = false;
    let short = dock.frame(vec![]);
    assert!(!named(&short, "Add device to Room"));
    control(&short, "Reset Room meter peak hold");
    dock.app.settings.current.dock_sizes = serde_json::from_value(json!({"mixer": 360})).unwrap();
    let frame = dock.frame(vec![]);
    let slot = "Add device to Room";
    let gain = "Room gain, linear multiplier";
    let delay = "Delay on Room";
    let compressor_switch = "Enable Compressor on Room";
    let original_slot = point(&frame, slot);
    let original_gain = point(&frame, gain);
    let delay = point(&frame, delay);
    dock.frame(vec![egui::Event::PointerMoved(delay)]);
    let mut scrolled = dock.frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -96.0),
        modifiers: egui::Modifiers::NONE,
    }]);
    for _ in 0..24 {
        scrolled = dock.frame(vec![]);
    }
    assert_eq!(point(&scrolled, slot), original_slot);
    assert_eq!(point(&scrolled, gain), original_gain);
    let switch = point(&scrolled, compressor_switch);
    assert!(
        delay.y < switch.y && switch.y < original_slot.y,
        "{delay:?} {switch:?} {original_slot:?}"
    );
    let toggled = pointer_click(&mut dock, switch);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["devices"][3]["bypassed"],
        true,
        "Compressor switch at {switch:?}"
    );
    assert_eq!(
        control(&toggled, compressor_switch).1.toggled(),
        Some(accesskit::Toggled::False)
    );
    assert_eq!(point(&toggled, gain), original_gain);
}

fn scattered() -> ProjectDocument {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1, "name":"Lead", "groupId":4},
        {"type":2, "name":"Echo", "returnIndex":1},
        {"type":3, "name":"Outer"},
        {"type":0, "name":"Dry"},
        {"type":3, "name":"Inner", "groupId":2},
        {"type":2, "name":"Room", "returnIndex":0},
        {"type":0, "name":"Perc", "groupId":2}
    ]);
    project.with_manifest(manifest).unwrap()
}

#[test]
fn f0383_scattered_tracks_keep_hierarchy_and_bus_targets() {
    let mut dock = Dock::new(scattered(), vec2(1780., 990.));
    let frame = dock.frame(vec![]);
    let x = ["Outer", "Inner", "Lead", "Perc", "Dry", "Echo", "Room"]
        .map(|name| point(&frame, &format!("Mixer · {name}")).x);
    assert!(x.windows(2).all(|pair| pair[0] < pair[1]), "{x:?}");
    assert!(x[6] < point(&frame, "Master gain").x);
    dock.frame(vec![click(&frame, "Sends for Lead")]);
    let popup = dock.frame(vec![]);
    let send = control(&popup, "Lead to Echo send gain").0;
    assert!(named(&popup, "Lead to Room send gain"));
    dock.frame(vec![action(
        send,
        Action::SetValue,
        Some(ActionData::NumericValue(0.75)),
    )]);
    let tracks = &dock.session().document().manifest()["tracks"];
    assert_eq!(tracks[0]["sends"][1], 0.75);
    assert_eq!(tracks[0]["sends"][0], 0.);
    assert_eq!(tracks[2]["sends"], Value::Null);
    assert!(!dock.session().can_undo());
    let routed = dock.session().document().manifest().clone();
    dock.frame(vec![key(egui::Key::Escape)]);
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Arm Lead")]);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["armed"],
        true
    );
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(dock.session().document().manifest(), &routed);
    dock.app.dispatch(crate::Action::Redo, &dock.ctx);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["armed"],
        true
    );
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["sends"][1],
        0.75
    );
}

#[test]
fn f0383_folds_follow_the_project_in_both_views_without_editing_audio() {
    let mut dock = Dock::new(scattered(), vec2(1760., 1150.));
    let initial = dock.frame(vec![]);
    let lead = dock.session().track_id(0).unwrap();
    let stamp = dock.session().stamp();
    dock.frame(vec![click(&initial, "Mixer · Lead")]);
    let frame = dock.frame(vec![]);
    assert!(named(&frame, "Lead arrangement lane"));
    dock.frame(vec![click(&frame, "Collapse Inner")]);
    let frame = dock.frame(vec![]);
    assert!(!named(&frame, "Lead arrangement lane"));
    assert!(named(&frame, "Perc arrangement lane"));
    dock.frame(vec![click(&frame, "Collapse Outer in Arrangement")]);
    let frame = dock.frame(vec![]);
    for label in [
        "Inner arrangement lane",
        "Perc arrangement lane",
        "Mixer · Inner",
        "Mixer · Lead",
    ] {
        assert!(!named(&frame, label), "{label}");
    }
    assert!(named(&frame, "Expand Outer"));
    assert!(named(&frame, "Mixer · Room"));
    assert_eq!(
        dock.app.workspace.as_ref().unwrap().selected_track(),
        Some(lead)
    );
    assert_eq!(dock.session().stamp(), stamp);
    assert!(!dock.session().can_undo());
    let root = tempfile::tempdir().unwrap();
    let saved = root.path().join("Folds.nota");
    assert!(dock.app.save_to(&dock.ctx, &saved, false));
    let mut reopened = Dock::new(ProjectDocument::open(&saved).unwrap(), dock.screen.size());
    let frame = reopened.frame(vec![]);
    assert!(!named(&frame, "Mixer · Inner"));
    assert!(!named(&frame, "Perc arrangement lane"));
    reopened.frame(vec![click(&frame, "Expand Outer in Arrangement")]);
    let frame = reopened.frame(vec![]);
    assert!(named(&frame, "Expand Inner"));
    assert!(named(&frame, "Perc arrangement lane"));
    assert!(!named(&frame, "Lead arrangement lane"));
    reopened.frame(vec![click(&frame, "Expand Inner")]);
    let frame = reopened.frame(vec![]);
    assert!(named(&frame, "Lead arrangement lane"));
    assert!(named(&frame, "Mixer · Lead"));
    assert_eq!(
        reopened.session().document().manifest()["tracks"],
        scattered().manifest()["tracks"]
    );
    assert!(!reopened.session().can_undo());
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn f0383_imports_only_valid_group_indices_and_remembers_explicit_expansion() {
    let root = tempfile::tempdir().unwrap();
    let saved = root.path().join("Legacy.nota");
    ndms_storage::save_as(&scattered(), &saved).unwrap();
    let legacy = br#"{"collapsedGroups":[-1,0,1,4,99],"headerWidth":225}"#;
    std::fs::write(saved.join("track-view.json"), legacy).unwrap();
    let open = |path: &std::path::Path| {
        Dock::new(ProjectDocument::open(path).unwrap(), vec2(1760., 1150.))
    };
    let mut dock = open(&saved);
    let frame = dock.frame(vec![]);
    assert!(named(&frame, "Expand Inner"));
    assert!(!named(&frame, "Lead arrangement lane"));
    assert!(named(&frame, "Mixer · Echo"));
    let copy = root.path().join("Copy.nota");
    assert!(dock.app.save_to(&dock.ctx, &copy, false));
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Expand Inner")]);
    assert!(!dock.session().is_dirty());
    assert!(dock.app.save_working_copy(&dock.ctx));
    let frame = open(&copy).frame(vec![]);
    assert!(named(&frame, "Lead arrangement lane"));
    assert!(named(&frame, "Mixer · Lead"));
    assert_eq!(
        std::fs::read(saved.join("track-view.json")).unwrap(),
        legacy
    );
}
