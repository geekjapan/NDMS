// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn click_primary(dock: &mut Dock, name: &str, modifiers: egui::Modifiers) -> egui::FullOutput {
    let frame = dock.frame(vec![]);
    let pos = parity_tests::point(&frame, name);
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers,
    };
    dock.frame_with_modifiers(
        vec![egui::Event::PointerMoved(pos), button(true)],
        modifiers,
    );
    dock.frame_with_modifiers(vec![button(false)], modifiers)
}

fn type_text(dock: &mut Dock, text: &str) {
    dock.frame(vec![egui::Event::Text(text.into())]);
}

fn tab(dock: &mut Dock, reverse: bool) -> egui::FullOutput {
    let modifiers = if reverse {
        egui::Modifiers::SHIFT
    } else {
        egui::Modifiers::NONE
    };
    dock.frame_with_modifiers(
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
        modifiers,
    );
    dock.frame(vec![])
}

fn assert_focus(frame: &egui::FullOutput, name: &str) {
    assert_eq!(
        frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        control(frame, name).0,
        "{name} should own the numeric edit"
    );
}

#[test]
fn mixer_gain_field_explains_typed_units_and_keeps_numeric_multiplier_actions() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([{"type": 1, "name": "Keys", "volume": 0.5}]);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 650.0));
    let name = "Keys gain, linear multiplier value";
    let volume = |dock: &Dock| {
        dock.session().document().manifest()["tracks"][0]["volume"]
            .as_f64()
            .unwrap()
    };
    let frame = dock.frame(vec![]);
    let (id, gain) = control(&frame, name);
    assert_eq!(gain.numeric_value(), Some(0.5));
    assert_eq!(gain.value(), Some("−6.0 dB"));
    assert_eq!(
        gain.description(),
        Some("Typed numbers are in dB by default. Add × to enter a multiplier.")
    );

    for (text, expected) in [("0.25", 10.0_f64.powf(0.25 / 20.0)), ("0.25 ×", 0.25)] {
        click_primary(&mut dock, name, egui::Modifiers::NONE);
        assert_focus(&dock.frame(vec![]), name);
        type_text(&mut dock, text);
        dock.frame(vec![key(egui::Key::Enter)]);
        assert_eq!(volume(&dock), expected);
        dock.app.dispatch(crate::Action::Undo, &dock.ctx);
        assert_eq!(volume(&dock), 0.5);
        assert!(!dock.session().can_undo());
    }

    dock.frame(vec![action(
        id,
        Action::SetValue,
        Some(ActionData::NumericValue(0.25)),
    )]);
    assert_eq!(volume(&dock), 0.25);
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("Mixer.nota");
    ndms_storage::save_as(dock.session().document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(reopened.manifest()["tracks"][0]["volume"], 0.25);

    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(volume(&dock), 0.5);
    assert!(!dock.session().can_undo());
}

#[test]
fn f2014_mixer_compact_option_typing_tab_reset_and_undo() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 1, "name": "Keys", "volume": 0.8, "pan": -0.2}
    ]);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 650.0));
    let initial = dock.frame(vec![]);
    dock.frame(vec![click(&initial, "Compact")]);
    let pan = "Keys pan, left to right value";
    let gain = "Keys gain, linear multiplier value";
    let stamp = dock.session().stamp();

    click_primary(&mut dock, "Keys pan, left to right", egui::Modifiers::ALT);
    assert_focus(&dock.frame(vec![]), pan);
    type_text(&mut dock, "L 30");
    assert_eq!(dock.session().stamp(), stamp);
    assert_focus(&tab(&mut dock, false), gain);
    let track = |dock: &Dock| dock.session().document().manifest()["tracks"][0].clone();
    assert_eq!(track(&dock)["pan"], -0.3);

    type_text(&mut dock, "Out −6 dB");
    assert_focus(&tab(&mut dock, true), pan);
    let db_gain = track(&dock)["volume"].as_f64().unwrap();
    assert!((db_gain - 0.501_187_233_6).abs() < 1e-8);
    dock.frame(vec![key(egui::Key::Escape)]);
    for _ in 0..2 {
        click_primary(
            &mut dock,
            "Keys gain, linear multiplier",
            egui::Modifiers::NONE,
        );
    }
    assert_eq!(track(&dock)["volume"], 1.0);

    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(track(&dock)["volume"], db_gain);
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(track(&dock)["volume"], 0.8);
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(track(&dock)["pan"], -0.2);
    assert!(!dock.session().can_undo());
}

#[test]
fn f2014_mixer_master_menu_rejects_nonfinite_and_stale_drafts() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["master"]["pan"] = json!(0.25);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 620.0));
    let open = |dock: &mut Dock| {
        let menu = automation_menu(dock, "Master gain");
        dock.frame(vec![click(&menu, "Type value…")]);
        assert_focus(&dock.frame(vec![]), "Master gain");
    };
    let initial = dock.session().stamp();
    for invalid in ["NaN", "inf", "1e999 dB", "6/0 dB", "6 ms"] {
        open(&mut dock);
        type_text(&mut dock, invalid);
        dock.frame(vec![key(egui::Key::Enter)]);
        assert_eq!(dock.session().stamp(), initial, "{invalid}");
    }
    open(&mut dock);
    type_text(&mut dock, "−∞ dB");
    let workspace = dock.app.workspace.as_mut().unwrap();
    workspace
        .session
        .apply(initial, &[Command::SetMasterPan { pan: -0.5 }])
        .unwrap();
    let now = dock.session().stamp();
    dock.frame(vec![key(egui::Key::Enter)]);
    assert_eq!(dock.session().stamp(), now);

    open(&mut dock);
    type_text(&mut dock, "−∞ dB");
    dock.frame(vec![key(egui::Key::Enter)]);
    assert_eq!(
        dock.session().document().manifest()["transport"]["masterVolume"],
        0.0
    );
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(dock.session().document().manifest()["master"]["pan"], -0.5);
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(dock.session().document().manifest()["master"]["pan"], 0.25);
    assert!(!dock.session().can_undo());
}

#[test]
fn f2014_mixer_send_and_cue_keep_independent_units() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 0, "name": "Guide", "cue": true},
        {"type": 2, "name": "Room", "returnIndex": 0}
    ]);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 620.0));
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Sends for Guide")]);
    let send = "Guide to Room send gain";
    click_primary(&mut dock, send, egui::Modifiers::NONE);
    assert_focus(&dock.frame(vec![]), send);
    type_text(&mut dock, "125 %");
    dock.frame(vec![key(egui::Key::Enter)]);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["sends"][0],
        1.25
    );

    dock.frame(vec![key(egui::Key::Escape)]);
    click_primary(&mut dock, "Cue gain", egui::Modifiers::ALT);
    assert_focus(&dock.frame(vec![]), "Cue gain value");
    type_text(&mut dock, "0.25 ×");
    dock.frame(vec![key(egui::Key::Enter)]);
    assert_eq!(
        dock.session().document().manifest()["mixer"]["cueVolume"],
        0.25
    );
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["sends"][0],
        1.25
    );
    // Neither adds a step (EngineTypes.h:133, MixerView.Cue.cs:102).
    assert!(!dock.session().can_undo());
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(
        control(&dock.frame(vec![]), "Cue gain value")
            .1
            .numeric_value(),
        Some(0.25)
    );
}

#[test]
fn send_context_menu_resets_and_types_without_an_undo_step() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 0, "name": "Guide", "sends": [0.6, 0, 0, 0]},
        {"type": 0, "name": "Keys", "sends": [0.4, 0, 0, 0]},
        {"type": 2, "name": "Room", "returnIndex": 0}
    ]);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 620.0));
    let send = "Guide to Room send gain";
    let gain = |dock: &Dock| {
        dock.session().document().manifest()["tracks"][0]["sends"][0]
            .as_f64()
            .unwrap()
    };
    let frame = dock.frame(vec![]);
    parity_tests::pointer_click(&mut dock, parity_tests::point(&frame, "Sends for Guide"));

    let menu = automation_menu(&mut dock, send);
    let frame =
        parity_tests::pointer_click(&mut dock, parity_tests::point(&menu, "Reset to default"));
    assert_eq!(gain(&dock), 0.0);
    control(&frame, send);
    parity_tests::pointer_click(&mut dock, parity_tests::point(&frame, "Undo"));
    assert_eq!(gain(&dock), 0.0);
    assert!(dock.session().is_dirty());
    assert!(!dock.session().can_undo());

    let visible = |frame: &egui::FullOutput, label| {
        frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(label))
    };
    let frame = dock.frame(vec![]);
    parity_tests::pointer_click(&mut dock, parity_tests::point(&frame, "Sends for Guide"));
    let menu = automation_menu(&mut dock, send);
    let frame =
        parity_tests::pointer_click(&mut dock, parity_tests::point(&menu, "Sends for Keys"));
    let keys_send = "Keys to Room send gain";
    control(&frame, keys_send);
    assert!(!visible(&frame, "Type value…"));
    let menu = automation_menu(&mut dock, keys_send);
    control(&menu, "Reset to default");
    dock.frame(vec![key(egui::Key::Escape)]);
    let frame = dock.frame(vec![]);
    assert!(!visible(&frame, keys_send));
    assert!(!visible(&frame, "Reset to default"));
    let frame =
        parity_tests::pointer_click(&mut dock, parity_tests::point(&frame, "Sends for Guide"));
    assert!(!visible(&frame, "Type value…"));
    automation_menu(&mut dock, send);
    let frame = parity_tests::pointer_click(&mut dock, pos2(1.0, 1.0));
    assert!(!visible(&frame, send));
    assert!(!visible(&frame, "Type value…"));
    assert_eq!(
        dock.session().document().manifest()["tracks"][1]["sends"][0],
        0.4
    );
    assert!(!dock.session().can_undo());

    parity_tests::pointer_click(&mut dock, parity_tests::point(&frame, "Sends for Guide"));
    let menu = automation_menu(&mut dock, send);
    let frame = parity_tests::pointer_click(&mut dock, parity_tests::point(&menu, "Type value…"));
    assert_focus(&frame, send);
    type_text(&mut dock, "125 %");
    dock.frame(vec![key(egui::Key::Enter)]);
    let frame = dock.frame(vec![]);
    assert_eq!(gain(&dock), 1.25);
    control(&frame, send);
    parity_tests::pointer_click(&mut dock, parity_tests::point(&frame, "Undo"));
    assert_eq!(gain(&dock), 1.25);
    assert!(!dock.session().can_undo());
}

#[test]
fn mixer_entry_distinguishes_retyped_rounded_label_from_untouched_value() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 1, "name": "Keys", "volume": 0.0005, "pan": 0.004}
    ]);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 650.0));
    let initial = dock.frame(vec![]);
    dock.frame(vec![click(&initial, "Compact")]);
    for (rail, property, original, text) in [
        ("Keys gain, linear multiplier", "volume", 0.0005, "−∞ dB"),
        ("Keys pan, left to right", "pan", 0.004, "C"),
    ] {
        let read = |dock: &Dock| {
            dock.session().document().manifest()["tracks"][0][property]
                .as_f64()
                .unwrap()
        };
        click_primary(&mut dock, rail, egui::Modifiers::ALT);
        assert_focus(&dock.frame(vec![]), &format!("{rail} value"));
        dock.frame(vec![key(egui::Key::Enter)]);
        assert_eq!(read(&dock), original);
        assert!(!dock.session().can_undo());

        click_primary(&mut dock, rail, egui::Modifiers::ALT);
        assert_focus(&dock.frame(vec![]), &format!("{rail} value"));
        if property == "volume" {
            type_text(&mut dock, text);
            assert_eq!(read(&dock), original);
            dock.frame(vec![key(egui::Key::Enter)]);
        } else {
            dock.frame(vec![egui::Event::Paste(text.into()), key(egui::Key::Enter)]);
        }
        assert_eq!(read(&dock), 0.0, "{property}");
        dock.app.dispatch(crate::Action::Undo, &dock.ctx);
        assert_eq!(read(&dock), original);
        assert!(!dock.session().can_undo());
    }
}
