// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn command(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND, key)
}

fn input(binding: KeyboardShortcut) -> InputState {
    let mut input = InputState::default();
    input.events.push(Event::Key {
        key: binding.logical_key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: binding.modifiers,
    });
    input
}

fn propose(editor: &mut Editor, id: Shortcut, slot: Slot, binding: KeyboardShortcut) {
    editor.edit = Some(Edit::Capture(id, slot, None));
    let ctx = Context::default();
    let _ = ctx.run(
        egui::RawInput {
            events: input(binding).events,
            ..Default::default()
        },
        |ctx| {
            editor.capture(ctx);
            assert!(ctx.input(|input| input.events.is_empty()));
        },
    );
}

#[test]
fn capture_requires_confirmation_and_replace_displaces_only_the_conflicting_slot() {
    let mut prefs = Preferences::default();
    let mut editor = Editor::default();
    let save_keys = (command(Key::S), command(Key::F5));
    propose(&mut editor, Save, Slot::Alternative, save_keys.1);
    editor.confirm(&mut prefs);

    propose(&mut editor, Open, Slot::Alternative, save_keys.0);
    assert!(prefs.consume(&mut input(save_keys.0), Save));
    assert!(!prefs.consume(&mut input(save_keys.0), Open));
    assert_eq!(
        prefs.conflicts_for(Open, Slot::Alternative, save_keys.0),
        [(Save, Slot::Primary)]
    );
    editor.edit = None;
    assert!(prefs.consume(&mut input(save_keys.0), Save));

    propose(&mut editor, Open, Slot::Alternative, save_keys.0);
    editor.confirm(&mut prefs);
    let encoded = serde_json::to_string(&prefs).unwrap();
    let mut prefs: Preferences = serde_json::from_str(&encoded).unwrap();
    assert!(!prefs.consume(&mut input(save_keys.0), Save));
    assert!(prefs.consume(&mut input(save_keys.1), Save));
    assert!(prefs.consume(&mut input(save_keys.0), Open));
    assert!(prefs.consume(&mut input(command(Key::O)), Open));

    editor.edit = Some(Edit::Reset(Save));
    editor.confirm(&mut prefs);
    assert!(prefs.consume(&mut input(save_keys.0), Save));
    assert!(!prefs.consume(&mut input(save_keys.0), Open));
    assert!(!prefs.consume(&mut input(save_keys.1), Save));
    assert!(!prefs.is_edited(Save));
    assert!(!prefs.is_edited(Open));
}

#[test]
fn cleared_primary_and_alternative_survive_storage_and_reset_leaves_other_settings() {
    let mut prefs = Preferences {
        classic: true,
        ..Default::default()
    };
    let mut editor = Editor::default();
    let alternative = KeyboardShortcut::new(Modifiers::NONE, Key::F6);
    propose(&mut editor, Open, Slot::Alternative, alternative);
    editor.confirm(&mut prefs);
    editor.edit = Some(Edit::Capture(Open, Slot::Primary, None));
    editor.clear(&mut prefs);

    let mut store = super::super::tests::Store::default();
    eframe::set_value(&mut store, "preferences", &prefs);
    let mut prefs = Preferences::load(Some(&store));
    assert!(!prefs.consume(&mut input(command(Key::O)), Open));
    assert!(!prefs.consume_file_command(&mut input(alternative), Open, true));
    assert!(prefs.consume_file_command(&mut input(alternative), Open, false));
    assert!(prefs.is_edited(Open));

    editor.edit = Some(Edit::ResetAll);
    editor.confirm(&mut prefs);
    assert!(prefs.classic);
    assert!(prefs.consume(&mut input(command(Key::O)), Open));
    assert!(!prefs.consume(&mut input(alternative), Open));
    assert!(!commands().any(|(id, ..)| prefs.is_edited(id)));
    let json = serde_json::to_value(prefs).unwrap();
    assert!(json.get("shortcuts").is_none());
    assert!(json.get("alternate_shortcuts").is_none());
    assert!(json.get("cleared_shortcuts").is_none());
}

#[test]
fn reserved_and_duplicate_chords_cannot_change_dispatch() {
    let mut prefs = Preferences::default();
    let mut editor = Editor::default();
    for refused in [command(Key::Q), command(Key::O)] {
        propose(&mut editor, Open, Slot::Alternative, refused);
        editor.confirm(&mut prefs);
        assert!(!prefs.is_edited(Open));
        assert!(prefs.consume(&mut input(command(Key::O)), Open));
        assert!(prefs.consume(&mut input(command(Key::Q)), Quit));
    }
    if cfg!(target_os = "macos") {
        for reserved in [
            command(Key::Space),
            KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Num3),
        ] {
            propose(&mut editor, Open, Slot::Alternative, reserved);
            editor.confirm(&mut prefs);
            assert!(!prefs.is_edited(Open));
        }
    }
}

#[test]
fn search_matches_localized_action_names_and_alternate_chords() {
    let ctx = Context::default();
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    let mut prefs = Preferences {
        language: Language::Japanese,
        ..Default::default()
    };
    let mut editor = Editor::default();
    propose(&mut editor, Open, Slot::Alternative, command(Key::K));
    editor.confirm(&mut prefs);
    assert!(prefs.matches_search(&ctx, Open, "Open project…", "プロジェクト"));
    assert!(prefs.matches_search(
        &ctx,
        Open,
        "Open project…",
        if cfg!(target_os = "macos") {
            "cmd k"
        } else {
            "ctrl k"
        }
    ));
    assert!(!prefs.matches_search(&ctx, Open, "Open project…", "Ctrl+Shift+K"));
    assert!(prefs.is_edited(Open));
}

#[test]
fn edited_only_toggle_filters_the_visible_settings_rows() {
    use egui::accesskit::{Action, ActionRequest};

    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut prefs = Preferences::default();
    prefs.set_slot(Open, Slot::Alternative, Some(command(Key::K)));
    let mut editor = Editor::default();
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 500.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.show(ui, &mut prefs));
            },
        )
    };
    let before = frame(vec![]);
    let toggle = before
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Edited only"))
        .unwrap()
        .0;
    let draw = |output: &egui::FullOutput, label| {
        output.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label),
        )
    };
    assert!(draw(&before, "New project"));
    assert!(draw(&before, "Open project…"));
    let after = frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target: toggle,
        data: None,
    })]);
    assert!(!draw(&after, "New project"));
    assert!(draw(&after, "Open project…"));
}
