// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::{Key, KeyboardShortcut};

fn press(ui: &mut Harness, key: Key, modifiers: Modifiers) {
    let events = [true, false]
        .into_iter()
        .map(|pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        })
        .collect();
    ui.frame_with_modifiers(events, modifiers);
}

fn focus_clip(ui: &mut Harness) {
    let at = bounds(control(&ui.frame(vec![]), "Phrase").1).center();
    clip_press(ui, at, Modifiers::NONE);
    ui.frame(vec![pointer(at, false)]);
    assert!(ui.workspace().arrangement.clip_edit_focused(&ui.ctx));
}

fn data(ui: &Harness) -> &serde_json::Value {
    ui.workspace().session.document().manifest()
}

#[test]
fn f2043_focused_arrangement_moves_and_duplicates_only_with_the_saved_bindings() {
    let mut ui = Harness::new(48.);
    let mods = Modifiers::COMMAND | Modifiers::ALT;
    let key = |key| KeyboardShortcut::new(mods, key);
    ui.app.settings.current = serde_json::from_value(json!({
        "shortcuts":{"arr.nudgeRight":key(Key::K),"edit.duplicate":key(Key::T)},
        "alternate_shortcuts":{"edit.duplicate":key(Key::Y)}
    }))
    .unwrap();
    let before = data(&ui).clone();
    press(&mut ui, Key::T, mods);
    assert_eq!(data(&ui), &before);
    focus_clip(&mut ui);
    press(&mut ui, Key::D, Modifiers::COMMAND);
    press(&mut ui, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(data(&ui), &before);
    assert!(ui.workspace().arrangement.clip_edit_focused(&ui.ctx));
    press(&mut ui, Key::K, mods);
    assert!(ui.authored_start() > 1.);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(data(&ui), &before);
    for shortcut in [Key::T, Key::Y] {
        focus_clip(&mut ui);
        press(&mut ui, shortcut, mods);
        assert_eq!(ui.workspace().song.tracks[0].clips.len(), 2);
        let duplicated = data(&ui).clone();
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(data(&ui), &before);
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(data(&ui), &duplicated);
        ui.app.dispatch(Action::Undo, &ui.ctx);
    }
}

#[test]
fn f2043_remapped_clipboard_ignores_native_cut_and_paste_events_after_reassignment() {
    let mut ui = Harness::new(48.);
    let mods = Modifiers::COMMAND | Modifiers::ALT;
    let key = |key| KeyboardShortcut::new(mods, key);
    ui.app.settings.current = serde_json::from_value(json!({
        "shortcuts":{"edit.cut":key(Key::T),"edit.paste":key(Key::Y)}
    }))
    .unwrap();
    focus_clip(&mut ui);
    let before = data(&ui).clone();
    ui.frame(vec![Event::Cut]);
    assert_eq!(data(&ui), &before);
    press(&mut ui, Key::T, mods);
    assert!(ui.workspace().song.tracks[0].clips.is_empty());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    focus_clip(&mut ui);
    ui.app.playback.beat = 9.;
    ui.frame(vec![Event::Paste("unrelated text".into())]);
    assert_eq!(data(&ui), &before);
    press(&mut ui, Key::Y, mods);
    assert_eq!(ui.workspace().song.tracks[0].clips.len(), 2);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(data(&ui), &before);
}

#[test]
fn f1880_selected_time_range_supports_palette_duplicate_and_insert_silence() {
    for command in ["edit.duplicateTime", "edit.insertSilence"] {
        let mut ui = Harness::new(48.);
        ui.screen.max.y = 1180.;
        let initial = ui.frame(vec![]);
        let a = bounds(control(&initial, "Phrase").1);
        let b = bounds(control(&initial, "Alternate").1);
        let start = b.center() + vec2(49., 0.);
        let end = a.center() - vec2(49., 0.);
        clip_press(&mut ui, start, Modifiers::SHIFT);
        ui.frame_with_modifiers(vec![Event::PointerMoved(end)], Modifiers::SHIFT);
        ui.frame_with_modifiers(vec![pointer(end, false)], Modifiers::SHIFT);
        assert!(ui.workspace().arrangement.has_time_selection());
        let before = data(&ui).clone();
        press(&mut ui, Key::P, Modifiers::COMMAND | Modifiers::SHIFT);
        ui.frame(vec![]);
        ui.frame(vec![Event::Text(format!(">{command}"))]);
        press(&mut ui, Key::Enter, Modifiers::NONE);
        let changed = data(&ui).clone();
        assert_ne!(changed, before, "{command}");
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(data(&ui), &before);
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(data(&ui), &changed);
    }
}

#[test]
fn f2154_cancel_only_clears_the_focused_clip_and_preserves_the_selected_track() {
    let mut ui = Harness::new(48.);
    let shortcut = |key| KeyboardShortcut::new(Modifiers::NONE, key);
    ui.app.settings.current = serde_json::from_value(json!({
        "shortcuts":{"edit.cancel":shortcut(Key::F6)},
        "alternate_shortcuts":{"edit.cancel":shortcut(Key::F7)}
    }))
    .unwrap();
    let before = data(&ui).clone();
    for key in [Key::F6, Key::F7] {
        focus_clip(&mut ui);
        let selection = ui.workspace().arrangement.selection.unwrap();
        assert_eq!(selection.clip, Some(0));
        press(&mut ui, Key::Escape, Modifiers::NONE);
        assert_eq!(ui.workspace().arrangement.selection.unwrap().clip, Some(0));
        assert!(ui.workspace().arrangement.clip_edit_focused(&ui.ctx));
        press(&mut ui, key, Modifiers::NONE);
        let after = ui.workspace().arrangement.selection.unwrap();
        assert_eq!(after.track, selection.track);
        assert_eq!(after.clip, None);
    }
    ui.app.settings.current = Default::default();
    focus_clip(&mut ui);
    press(&mut ui, Key::Escape, Modifiers::NONE);
    assert_eq!(ui.workspace().arrangement.selection.unwrap().clip, None);
    assert_eq!(data(&ui), &before);
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f2154_rebinding_both_delete_keys_preserves_other_tracks_and_history() {
    let mut ui = Harness::new(48.);
    let key = |k| KeyboardShortcut::new(Modifiers::NONE, k);
    ui.app.settings.current = serde_json::from_value(json!({
        "shortcuts":{"edit.delete":key(Key::F6)},
        "alternate_shortcuts":{"edit.delete":key(Key::F7)}
    }))
    .unwrap();
    let before = data(&ui).clone();
    for new in [Key::F6, Key::F7] {
        focus_clip(&mut ui);
        for old in [Key::Delete, Key::Backspace] {
            press(&mut ui, old, Modifiers::NONE);
            assert_eq!(data(&ui), &before);
        }
        press(&mut ui, new, Modifiers::NONE);
        assert!(ui.workspace().song.tracks[0].clips.is_empty());
        let deleted = data(&ui).clone();
        assert_eq!(deleted["tracks"][1], before["tracks"][1]);
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(data(&ui), &before);
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(data(&ui), &deleted);
        ui.app.dispatch(Action::Undo, &ui.ctx);
    }
}
