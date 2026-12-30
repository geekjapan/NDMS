// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn command(key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(Modifiers::COMMAND, key)
}

fn input(binding: KeyboardShortcut) -> InputState {
    let mut input = InputState::default();
    input.focused = true;
    input.events.push(Event::Key {
        key: binding.logical_key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: binding.modifiers,
    });
    input
}

fn propose(
    editor: &mut Editor,
    prefs: &mut Preferences,
    id: Shortcut,
    slot: Slot,
    binding: KeyboardShortcut,
) {
    editor.edit = Some(Edit::Capture(id, slot, None));
    let ctx = Context::default();
    let _ = ctx.run(
        egui::RawInput {
            events: input(binding).events,
            ..Default::default()
        },
        |ctx| {
            editor.capture(ctx, prefs);
            assert!(ctx.input(|input| input.events.is_empty()));
        },
    );
}

#[test]
fn capture_requires_confirmation_and_replace_displaces_only_the_conflicting_slot() {
    let mut prefs = Preferences::default();
    let mut editor = Editor::default();
    let save_keys = (command(Key::S), command(Key::F5));
    propose(
        &mut editor,
        &mut prefs,
        Save,
        Slot::Alternative,
        save_keys.1,
    );
    editor.confirm(&mut prefs);

    propose(
        &mut editor,
        &mut prefs,
        Open,
        Slot::Alternative,
        save_keys.0,
    );
    assert!(prefs.consume(&mut input(save_keys.0), Save));
    assert!(!prefs.consume(&mut input(save_keys.0), Open));
    assert_eq!(
        prefs.conflicts_for(Open, Slot::Alternative, save_keys.0),
        [(Save, Slot::Primary)]
    );
    editor.edit = None;
    assert!(prefs.consume(&mut input(save_keys.0), Save));

    propose(
        &mut editor,
        &mut prefs,
        Open,
        Slot::Alternative,
        save_keys.0,
    );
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
    propose(
        &mut editor,
        &mut prefs,
        Open,
        Slot::Alternative,
        alternative,
    );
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
    for refused in [command(Key::O)]
        .into_iter()
        .chain(cfg!(target_os = "macos").then_some(command(Key::Q)))
    {
        propose(&mut editor, &mut prefs, Open, Slot::Alternative, refused);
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
            propose(&mut editor, &mut prefs, Open, Slot::Alternative, reserved);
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
    propose(
        &mut editor,
        &mut prefs,
        Open,
        Slot::Alternative,
        command(Key::K),
    );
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
                egui::CentralPanel::default().show(ctx, |ui| editor.show(ui, &mut prefs, &[]));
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
        .find(|(_, node)| {
            node.label() == Some("Edited only") && node.role() == egui::accesskit::Role::Switch
        })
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

struct SettingsPane {
    ctx: Context,
    settings: Settings,
    output: egui::FullOutput,
    tools: Vec<PaletteTool>,
    modifiers: Modifiers,
}

impl SettingsPane {
    fn new() -> Self {
        let mut pane = Self {
            ctx: Context::default(),
            settings: Settings::default(),
            output: egui::FullOutput::default(),
            tools: Vec::new(),
            modifiers: Modifiers::NONE,
        };
        pane.ctx.enable_accesskit();
        theme::install_offscreen(&pane.ctx, false);
        pane.settings.open();
        pane.settings.page = Page::Shortcuts;
        pane.frame(vec![]);
        pane.frame(vec![]);
        pane
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 700.0),
                )),
                events,
                modifiers: self.modifiers,
                ..Default::default()
            },
            |ctx| {
                self.settings.capture(ctx, &self.tools);
                self.settings
                    .show(ctx, true, &[], &self.tools, None, |_, _, _| {});
            },
        );
    }

    fn node(&self, label: &str) -> Option<&(egui::accesskit::NodeId, egui::accesskit::Node)> {
        self.output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some(label)
                    || (node.role() == egui::accesskit::Role::Label && node.value() == Some(label))
            })
    }

    fn click(&mut self, label: &str) {
        self.frame(vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target: self
                    .node(label)
                    .unwrap_or_else(|| panic!("Missing control: {label}"))
                    .0,
                data: None,
            },
        )]);
    }

    fn press(&mut self, key: Key, modifiers: Modifiers) {
        self.frame(
            [true, false]
                .map(|pressed| Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .to_vec(),
        );
    }

    fn matches(&self, command_id: Shortcut, binding: KeyboardShortcut) -> bool {
        self.settings
            .preview()
            .consume(&mut input(binding), command_id)
    }
}

/// PreferencesWindow.Shortcuts.cs 361-404 and Shortcut.cs 109-134.
#[test]
fn f1984_each_key_of_a_shortcut_has_its_own_cap() {
    let mut pane = SettingsPane::new();
    let painted = |pane: &SettingsPane, name: &str| -> Vec<String> {
        let bounds = pane.node(name).unwrap().1.bounds().unwrap();
        let rect = egui::Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        );
        let mut texts: Vec<_> = pane
            .output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if rect.contains(text.visual_bounding_rect().center()) => {
                    Some((text.pos.x, text.galley.text().to_owned()))
                }
                _ => None,
            })
            .collect();
        texts.sort_by(|a, b| a.0.total_cmp(&b.0));
        texts.into_iter().map(|(_, text)| text).collect()
    };
    let ctx = pane.ctx.clone();
    let caps = |modifiers: &[Modifiers], key: &str| -> Vec<String> {
        modifiers
            .iter()
            .map(|&modifier| ctx.format_modifiers(modifier))
            .chain([key.to_owned()])
            .collect()
    };
    let key = ctx.format_shortcut(&command(Key::O));
    let open = format!("Open project… · Primary shortcut · {key}");
    assert_eq!(painted(&pane, &open), caps(&[Modifiers::COMMAND], "O"));
    let empty = "Open project… · Alternative shortcut · —";
    assert_eq!(painted(&pane, empty), ["+"]);

    pane.click(empty);
    let new = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT, Key::J);
    pane.press(new.logical_key, new.modifiers);
    pane.frame(vec![]);
    let expected = caps(
        if cfg!(target_os = "macos") {
            &[Modifiers::ALT, Modifiers::COMMAND]
        } else {
            &[Modifiers::COMMAND, Modifiers::ALT]
        },
        "J",
    );
    let text = ctx.format_shortcut(&new);
    assert_eq!(painted(&pane, &text), expected, "the proposed key");
    pane.press(Key::Enter, Modifiers::NONE);
    pane.frame(vec![]);
    let saved = format!("Open project… · Alternative shortcut · {text}");
    assert_eq!(painted(&pane, &saved), expected);
}

#[test]
fn settings_buttons_apply_and_reload_a_secondary_binding_and_conflict_replacement() {
    let mut pane = SettingsPane::new();
    assert_eq!(
        pane.node("Quit NDMS").unwrap().1.role(),
        egui::accesskit::Role::Label
    );
    let quit_key = pane.ctx.format_shortcut(&command(Key::Q));
    assert_eq!(
        pane.node(&format!("Quit NDMS · Primary shortcut · {quit_key}"))
            .is_none(),
        cfg!(target_os = "macos")
    );

    pane.click("Open project… · Alternative shortcut · —");
    pane.press(Key::S, Modifiers::COMMAND);
    pane.press(Key::Enter, Modifiers::NONE);
    assert!(pane.matches(Save, command(Key::S)));
    assert!(!pane.matches(Open, command(Key::S)));
    pane.click("Replace");
    pane.click("Apply");

    let mut storage = super::super::tests::Store::default();
    eframe::set_value(&mut storage, "preferences", &pane.settings.current);
    let restored = Preferences::load(Some(&storage));
    assert!(restored.consume(&mut input(command(Key::S)), Open));
    assert!(restored.consume(&mut input(command(Key::O)), Open));
    assert!(!restored.consume(&mut input(command(Key::S)), Save));
}

#[test]
fn settings_capture_commits_on_return_and_cancels_on_escape_or_leaving_the_row() {
    let mut pane = SettingsPane::new();
    let open_alt = "Open project… · Alternative shortcut · —";
    let alternate = command(Key::K);
    for reason in ["Focus loss", "Outside click", "Escape"] {
        pane.click(open_alt);
        pane.press(Key::K, Modifiers::COMMAND);
        assert!(pane.node("Confirm").is_some());
        match reason {
            "Focus loss" => pane.frame(vec![Event::WindowFocused(false)]),
            "Outside click" => {
                let rect = pane.node("Keyboard shortcuts").unwrap().1.bounds().unwrap();
                let pos = egui::pos2(
                    ((rect.x0 + rect.x1) / 2.0) as f32,
                    ((rect.y0 + rect.y1) / 2.0) as f32,
                );
                let pointer = |pressed| Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                pane.frame(vec![Event::PointerMoved(pos), pointer(true)]);
                pane.frame(vec![pointer(false)]);
            }
            _ => pane.press(Key::Escape, Modifiers::NONE),
        }
        assert!(pane.settings.is_open(), "{reason}");
        assert!(pane.node("Confirm").is_none(), "{reason}");
        assert!(!pane.matches(Open, alternate));
    }

    pane.click(open_alt);
    pane.press(Key::K, Modifiers::COMMAND);
    pane.press(Key::Enter, Modifiers::NONE);
    assert!(pane.matches(Open, alternate));
    pane.click("Reset");
    assert!(!pane.matches(Open, alternate));
    pane.frame(vec![]);

    pane.click(open_alt);
    pane.press(Key::K, Modifiers::COMMAND);
    pane.click("Confirm");
    pane.frame(vec![]);
    let glyph = pane.ctx.format_shortcut(&alternate);
    pane.click(&format!("Open project… · Alternative shortcut · {glyph}"));
    pane.click("Clear");
    assert!(!pane.matches(Open, alternate));
    assert!(pane.matches(Open, command(Key::O)));
}

#[test]
fn tool_keyboard_shortcuts_persist_by_id_and_ask_before_taking_a_key() {
    let mut pane = SettingsPane::new();
    let session = ndms_session::ProjectSession::new(ndms_project::ProjectDocument::new());
    let mut tool = PaletteTool::synthetic_form(
        &session,
        serde_json::from_value(serde_json::json!({"name":"Synthetic timing"})).unwrap(),
    );
    tool.stable_id = Some([1; 16]);
    pane.tools.push(tool.clone());
    pane.frame(vec![]);
    pane.ctx
        .memory_mut(|memory| memory.request_focus(egui::Id::new("ndms.shortcut-filter")));
    pane.frame(vec![Event::Text("Synthetic timing".into())]);
    assert!(pane.node("Your tools").is_some());
    pane.click("Synthetic timing · Primary shortcut · —");

    // Nota.App/PreferencesWindow.Shortcuts.cs 465-483 & ShortcutConfirmation.cs 14:
    // a tool may replace another non-fixed binding via Replace, while Enter does not auto-replace.
    pane.press(Key::S, Modifiers::COMMAND);
    // A tool's row offers Replace like any other (PreferencesWindow.Shortcuts.cs:483).
    assert!(pane.node("Confirm").is_none());
    assert!(!pane.node("Replace").unwrap().1.is_disabled());
    pane.press(Key::Enter, Modifiers::NONE);
    assert!(pane.matches(Save, command(Key::S)));
    pane.click("Replace");
    pane.frame(vec![]);
    assert!(pane.matches(UserTool([1; 16]), command(Key::S)));
    assert!(!pane.matches(Save, command(Key::S)));
    let replaced = format!(
        "Synthetic timing · Primary shortcut · {}",
        pane.ctx.format_shortcut(&command(Key::S))
    );
    pane.click(&replaced);
    pane.press(Key::K, Modifiers::COMMAND);
    pane.press(Key::Enter, Modifiers::NONE);
    pane.click("Apply");
    assert!(pane.matches(UserTool([1; 16]), command(Key::K)));

    let mut storage = super::super::tests::Store::default();
    eframe::set_value(&mut storage, "preferences", &pane.settings.current);
    let mut restored = Preferences::load(Some(&storage));
    let key = command(Key::K);
    assert!(
        restored
            .consume_tool_shortcut(&mut input(key), &[])
            .is_none()
    );
    tool.title = "Renamed tool".into();
    assert_eq!(
        restored.consume_tool_shortcut(&mut input(key), &[tool.clone()]),
        Some(0)
    );

    let mut other = tool.clone();
    other.stable_id = Some([2; 16]);
    restored.set_test_tool_shortcut([2; 16], key);
    let mut event = input(key);
    assert!(
        restored
            .consume_tool_shortcut(&mut event, &[tool.clone(), other])
            .is_none()
    );
    assert_eq!(event.events.len(), 1);
    restored.reset_shortcut(UserTool([2; 16]));
    let mut repeat = input(key);
    if let Event::Key { repeat, .. } = &mut repeat.events[0] {
        *repeat = true;
    }
    assert!(
        restored
            .consume_tool_shortcut(&mut repeat, &[tool])
            .is_none()
    );
}

#[test]
fn f0120_pause_binding_can_be_remapped_and_round_tripped_independently() {
    let mut prefs = Preferences::default();
    let mut editor = Editor::default();
    let shift_space = KeyboardShortcut::new(Modifiers::SHIFT, Key::Space);
    let space = KeyboardShortcut::new(Modifiers::NONE, Key::Space);
    let replacement = KeyboardShortcut::new(Modifiers::SHIFT, Key::F8);
    assert!(prefs.consume(&mut input(shift_space), PlayPause));
    assert!(!prefs.consume(&mut input(shift_space), Play));
    propose(
        &mut editor,
        &mut prefs,
        PlayPause,
        Slot::Primary,
        replacement,
    );
    editor.confirm(&mut prefs);

    let mut storage = super::super::tests::Store::default();
    eframe::set_value(&mut storage, "preferences", &prefs);
    let loaded = Preferences::load(Some(&storage));
    assert!(loaded.consume(&mut input(replacement), PlayPause));
    assert!(!loaded.consume(&mut input(shift_space), PlayPause));
    assert!(loaded.consume(&mut input(space), Play));
    assert!(loaded.consume(&mut input(command(Key::Q)), Quit));
}

#[test]
fn f2043_quit_is_rebindable_off_macos_and_still_uses_the_dirty_exit_guard() {
    let mut prefs = Preferences::default();
    let mut editor = Editor::default();
    let quit = command(Key::Q);
    let save = command(Key::S);
    let alternate = command(Key::F8);

    propose(&mut editor, &mut prefs, Quit, Slot::Primary, save);
    assert_eq!(
        prefs.conflicts_for(Quit, Slot::Primary, save),
        [(Save, Slot::Primary)]
    );
    assert!(prefs.consume(&mut input(save), Save));
    assert!(!prefs.consume(&mut input(save), Quit));
    editor.confirm(&mut prefs);
    propose(&mut editor, &mut prefs, Quit, Slot::Alternative, alternate);
    editor.confirm(&mut prefs);

    if !cfg!(target_os = "macos") {
        let os_close = KeyboardShortcut::new(Modifiers::ALT, Key::F4);
        propose(&mut editor, &mut prefs, Quit, Slot::Alternative, os_close);
        editor.confirm(&mut prefs);
        assert!(prefs.consume(&mut input(alternate), Quit));
        assert!(!prefs.consume(&mut input(os_close), Quit));
    }
    let mut storage = super::super::tests::Store::default();
    eframe::set_value(&mut storage, "preferences", &prefs);
    let restored = Preferences::load(Some(&storage));

    let active = if cfg!(target_os = "macos") {
        assert!(restored.consume(&mut input(save), Save));
        assert!(!restored.consume(&mut input(alternate), Quit));
        let lock_screen = KeyboardShortcut::new(
            Modifiers::COMMAND | Modifiers::MAC_CMD | Modifiers::CTRL,
            Key::Q,
        );
        assert!(!restored.consume(&mut input(lock_screen), Quit));
        quit
    } else {
        assert!(!restored.consume(&mut input(quit), Quit));
        assert!(!restored.consume(&mut input(save), Save));
        assert!(restored.consume(&mut input(alternate), Quit));
        save
    };

    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    let mut app = crate::Desktop::empty(None, vec![]);
    app.settings.current = restored;
    let mut workspace = crate::Workspace::new(ndms_project::ProjectDocument::new(), &ctx, false);
    workspace.session.mark_recovered();
    app.workspace = Some(workspace);

    let platform_modifiers = if cfg!(target_os = "macos") {
        Modifiers::COMMAND | Modifiers::MAC_CMD
    } else {
        Modifiers::COMMAND | Modifiers::CTRL
    };
    let output = ctx.run(
        egui::RawInput {
            events: input(KeyboardShortcut::new(
                platform_modifiers,
                active.logical_key,
            ))
            .events,
            ..Default::default()
        },
        |ctx| {
            assert_eq!(
                app.settings.current.label(ctx, Quit),
                ctx.format_shortcut(&active)
            );
            let mut actions = Vec::new();
            app.shortcuts(ctx, &mut actions);
            assert_eq!(actions.len(), 1);
            app.dispatch(actions.pop().unwrap(), ctx);
        },
    );
    assert!(matches!(
        app.modal,
        Some(crate::Modal::Changes(crate::Transition::Quit))
    ));
    assert!(
        !output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
    );
}

#[test]
fn envelope_shortcuts_are_assignable_persistent_and_ask_before_taking_the_palette_chord() {
    let mut pane = SettingsPane::new();
    pane.ctx
        .memory_mut(|memory| memory.request_focus(egui::Id::new("ndms.shortcut-filter")));
    pane.frame(vec![Event::Text("reverse envelope time".into())]);
    pane.click("Reverse envelope time · Primary shortcut · —");
    let chord = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT, Key::R);
    pane.press(chord.logical_key, chord.modifiers);
    pane.click("Confirm");
    pane.click("Apply");

    let mut store = super::super::tests::Store::default();
    eframe::set_value(&mut store, "preferences", &pane.settings.current);
    let mut prefs = Preferences::load(Some(&store));
    assert_eq!(
        prefs.envelope_bindings(),
        [(EnvelopeCommand::ReverseTime, chord)]
    );
    assert!(
        serde_json::to_string(&prefs)
            .unwrap()
            .contains("envelope.reverseTime")
    );
    let mut editor = Editor::default();
    let reserved = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    propose(
        &mut editor,
        &mut prefs,
        EnvelopeReverseTime,
        Slot::Alternative,
        reserved,
    );
    // Nota refuses only the system's keys (KeyBindings.cs:133) and asks for the others.
    assert_eq!(
        prefs.conflicts_for(EnvelopeReverseTime, Slot::Alternative, reserved),
        [(CommandPalette, Slot::Primary)]
    );
    assert_eq!(
        prefs.envelope_bindings(),
        [(EnvelopeCommand::ReverseTime, chord)]
    );
}

#[test]
fn f0268_grid_shortcuts_can_be_reassigned_and_reloaded_by_command_id() {
    let mut store = super::super::tests::Store::default();
    for (name, key, id) in [
        ("Narrow grid", Key::Num1, "grid.narrower"),
        ("Widen grid", Key::Num2, "grid.wider"),
        ("Triplets", Key::Num3, "grid.triplets"),
        ("Snap to grid", Key::Num4, "grid.snap"),
        ("Adaptive grid", Key::Num5, "grid.adaptive"),
    ] {
        let mut pane = SettingsPane::new();
        pane.ctx
            .memory_mut(|memory| memory.request_focus(egui::Id::new("ndms.shortcut-filter")));
        pane.frame(vec![Event::Text(name.to_lowercase())]);
        let default = pane.ctx.format_shortcut(&command(key));
        pane.click(&format!("{name} · Primary shortcut · {default}"));
        pane.press(Key::F6, Modifiers::NONE);
        pane.click("Confirm");
        pane.click(&format!("{name} · Alternative shortcut · —"));
        pane.press(Key::F7, Modifiers::NONE);
        pane.click("Confirm");
        pane.click("Apply");
        eframe::set_value(&mut store, "preferences", &pane.settings.current);
        let loaded = Preferences::load(Some(&store));
        let shortcut: Shortcut = serde_json::from_value(serde_json::json!(id)).unwrap();
        assert!(!loaded.consume(&mut input(command(key)), shortcut));
        for binding in [Key::F6, Key::F7] {
            assert!(loaded.consume(
                &mut input(KeyboardShortcut::new(Modifiers::NONE, binding)),
                shortcut
            ));
        }
        // KeyBindings.cs:133 refuses only the system's keys. The palette's asks to be replaced.
        let palette = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
        assert!(valid_capture(shortcut, Slot::Alternative, palette));
        assert_eq!(
            loaded.conflicts_for(shortcut, Slot::Alternative, palette),
            [(CommandPalette, Slot::Primary)]
        );
    }
}

#[test]
fn f0268_older_profiles_keep_primary_and_alternative_bindings_on_grid_keys() {
    let mut store = super::super::tests::Store::default();
    let mut prefs = Preferences::default();
    prefs.set_slot(Export, Slot::Primary, Some(command(Key::Num1)));
    prefs.set_slot(
        EnvelopeReverseTime,
        Slot::Alternative,
        Some(command(Key::Num4)),
    );
    eframe::set_value(&mut store, "preferences", &prefs);
    let loaded = Preferences::load(Some(&store));
    for (existing, grid, key) in [
        (Export, GridNarrower, Key::Num1),
        (EnvelopeReverseTime, GridSnap, Key::Num4),
    ] {
        assert!(loaded.consume(&mut input(command(key)), existing));
        assert!(!loaded.consume(&mut input(command(key)), grid));
    }
    assert!(loaded.consume(&mut input(command(Key::Num3)), GridTriplets));
}

#[test]
fn session_step_shortcuts_start_unbound_and_survive_capture_apply_and_reload() {
    let mut pane = SettingsPane::new();
    let mut store = super::super::tests::Store::default();
    let reserved = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    for (id, name, key, stored) in [
        (
            SessionSelectUp,
            "Select previous scene",
            Key::I,
            "session.selectUp",
        ),
        (
            SessionSelectDown,
            "Select next scene",
            Key::K,
            "session.selectDown",
        ),
        (
            SessionSelectLeft,
            "Select previous track",
            Key::J,
            "session.selectLeft",
        ),
        (
            SessionSelectRight,
            "Select next track",
            Key::L,
            "session.selectRight",
        ),
    ] {
        let shortcut = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT, key);
        assert!(pane.settings.current.label(&pane.ctx, id).is_empty());
        for slot in Slot::ALL {
            // KeyBindings.cs:133 refuses only the system's keys. The palette's asks first.
            assert!(valid_capture(id, slot, reserved));
            assert_eq!(
                pane.settings.current.conflicts_for(id, slot, reserved),
                [(CommandPalette, Slot::Primary)]
            );
        }
        pane.ctx
            .memory_mut(|memory| memory.request_focus(egui::Id::new("ndms.shortcut-filter")));
        pane.frame(vec![Event::Text(name.to_lowercase())]);
        pane.click(&format!("{name} · Primary shortcut · —"));
        pane.press(key, shortcut.modifiers);
        pane.click("Confirm");
        pane.click("Apply");
        eframe::set_value(&mut store, "preferences", &pane.settings.current);
        let prefs = Preferences::load(Some(&store));
        assert_eq!(prefs.slot_binding(id, Slot::Primary), Some(shortcut));
        assert!(serde_json::to_string(&prefs).unwrap().contains(stored));
        pane = SettingsPane::new();
    }
}

#[test]
fn f2043_palette_key_capture_changes_the_opener_after_restart() {
    let mut pane = SettingsPane::new();
    pane.ctx
        .memory_mut(|m| m.request_focus(egui::Id::new("ndms.shortcut-filter")));
    pane.frame(vec![Event::Text("command palette".into())]);
    let old = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    pane.click(&format!(
        "Command palette… · Primary shortcut · {}",
        pane.ctx.format_shortcut(&old)
    ));
    pane.press(Key::K, Modifiers::COMMAND);
    pane.click("Confirm");
    pane.click("Apply");
    let mut store = super::super::tests::Store::default();
    eframe::set_value(&mut store, "preferences", &pane.settings.current);
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.settings.current = Preferences::load(Some(&store));
    let ctx = Context::default();
    app.workspace = Some(crate::Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    app.show_welcome = false;
    for (binding, focused, ime, opens) in [
        (old, true, false, false),
        (command(Key::K), false, false, false),
        (command(Key::K), true, true, false),
        (command(Key::K), true, false, true),
    ] {
        let mut actions = Vec::new();
        app.ime_active = ime;
        let _ = ctx.run(
            egui::RawInput {
                events: [true, false]
                    .map(|pressed| Event::Key {
                        key: binding.logical_key,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers: binding.modifiers,
                    })
                    .to_vec(),
                focused,
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx, &mut actions),
        );
        assert_eq!(
            matches!(actions.as_slice(), [crate::Action::TogglePalette]),
            opens
        );
    }
}

#[test]
fn f2043_editor_scope_conflicts_and_modified_keys_survive_preferences_storage() {
    let mut pane = SettingsPane::new();
    pane.ctx
        .memory_mut(|memory| memory.request_focus(egui::Id::new("ndms.shortcut-filter")));
    pane.frame(vec![Event::Text("roll.transposeUp".into())]);
    let default = KeyboardShortcut::new(Modifiers::NONE, Key::ArrowUp);
    pane.click(&format!(
        "Transpose up · Primary shortcut · {}",
        pane.ctx.format_shortcut(&default)
    ));
    pane.press(Key::K, Modifiers::COMMAND | Modifiers::ALT);
    pane.click("Confirm");
    pane.click("Apply");
    let mut store = super::super::tests::Store::default();
    eframe::set_value(&mut store, "preferences", &pane.settings.current);
    let prefs = Preferences::load(Some(&store));
    assert_eq!(
        prefs.bindings(RollTransposeUp)[0],
        Some(KeyboardShortcut::new(
            Modifiers::COMMAND | Modifiers::ALT,
            Key::K
        ))
    );
    assert_eq!(prefs.bindings(EnvelopeMoveUp)[0], Some(default));
    assert!(prefs.reset_conflicts(RollTransposeUp).is_empty());
    assert_eq!(
        prefs.conflicts_for(
            RollTransposeUp,
            Slot::Alternative,
            KeyboardShortcut::new(Modifiers::NONE, Key::ArrowRight)
        ),
        vec![(RollMoveRight, Slot::Primary)]
    );
}

#[test]
fn f2154_mouse_reference_filters_by_gesture_category_and_action_and_hides_for_edited_only() {
    let ctx = Context::default();
    let mut prefs = Preferences::default();
    let mut editor = Editor::default();
    let mut visible = |filter: &str, edited, label: &str| {
        editor.filter = filter.into();
        editor.edited_only = edited;
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| editor.show(ui, &mut prefs, &[]));
        });
        output.shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.text().contains(label)))
    };
    assert!(visible("panel edge", false, "Reset panel size"));
    assert!(visible(
        "arrangement linked drag",
        false,
        "Create linked copies"
    ));
    assert!(visible(
        "piano roll velocity wheel",
        false,
        "Change note velocity"
    ));
    assert!(!visible("panel edge", true, "Reset panel size"));
    for (filter, action) in [
        ("linked group arm", "Act on that clip or track alone"),
        ("section marker", "Move only the section marker"),
        ("copy clip slot", "Copy it to another slot"),
        ("accent step pattern", "Toggle its accent"),
        ("wheel pattern velocity", "Nudge step velocity"),
        ("rhythm quiet", "Toggle the step, its accent or a quiet hit"),
        ("spectrum peak", "Add a narrow band at the peak"),
        ("consort jack", "Remove its cables"),
        ("device onto a track", "Move it there, Alt to copy"),
        ("demo input wheel", "Step through the demo tracks"),
        ("unwarped grid", "Change the Arrangement grid"),
        (
            "automation range drag",
            "Raise or lower the whole range, Shift for fine control",
        ),
        (
            "right-click selected headers",
            "Open commands for all selected tracks",
        ),
        (
            "return headers",
            "Select several returns to resize together",
        ),
        ("return or master edge", "Resize that row"),
        ("alt+click height", "Set every track to that height"),
        ("section edge", "Resize the section by bars"),
        (
            "renaming a section",
            "Keep or discard the name, empty for an automatic name",
        ),
        ("audio clip out", "Take the clip as a sample"),
        ("session ←", "Move between slots and scenes"),
        (
            "stretch note edge",
            "Stretch the selected notes, Shift to leave the grid",
        ),
        (
            "click empty grid preferences",
            "Add a note when single click is set in Preferences",
        ),
        ("lane × piano", "Add or remove a controller lane"),
        (
            "envelope point toggle",
            "Add a point to the selection or toggle it",
        ),
        (
            "dragging envelope points",
            "Hold one axis, move finely or ignore the grid",
        ),
        ("audio clip editor playhead", "Seek or scrub in Arrangement"),
        (
            "click a device copy",
            "Select it for copy, cut, duplicate and delete",
        ),
        ("delete device", "Remove the selected devices"),
        ("delete eq band", "Remove the selected bands"),
        (
            "tab typing value",
            "Set it, cancel it or move to the next value",
        ),
        ("main out", "Set the track's output"),
        ("sidechain out", "Key the device from the track"),
        ("midi out instrument", "Play the instrument from that track"),
        ("send out return", "Turn the send on"),
        ("cv out header", "Modulate a parameter"),
        ("click a cv out", "Choose the parameter to modulate"),
        (
            "click a cable delete",
            "Show its route, then Delete to disconnect it",
        ),
        ("right-click output", "Disconnect one of its cables"),
        ("preview play button", "Play or stop the selected sample"),
    ] {
        assert!(visible(filter, false, action), "{filter}");
        assert!(!visible(filter, true, action), "{filter}");
    }
    assert!(!visible("signal cable", false, "Change the connection"));
    for (filter, action) in [
        ("gamepad face", "C4  D4  E4  F4"),
        ("gamepad triggers", "G4  A4  B4  C5"),
        ("gamepad octave", "Octave ±1"),
        ("gamepad velocity", "Velocity ±10"),
        (
            "gamepad button learn",
            "Operate the control assigned with MIDI Learn",
        ),
        (
            "gamepad sticks",
            "Move the control assigned with MIDI Learn",
        ),
    ] {
        assert_eq!(
            visible(filter, false, action),
            cfg!(target_os = "macos"),
            "{filter}"
        );
    }
    assert_eq!(
        visible("press and release", false, "Open the menu"),
        cfg!(not(target_os = "macos"))
    );
}

#[test]
fn f2154_mouse_reference_is_translated_to_japanese() {
    use super::reference::GROUPS;
    let missing: Vec<_> = GROUPS
        .iter()
        .flat_map(|(group, rows)| rows.iter().map(|(_, action)| action).chain([group]))
        // Pitch names read the same in both languages.
        .filter(|label| !label.starts_with("C4") && !label.starts_with("G4"))
        .filter(|label| Language::Japanese.text(label) == **label)
        .collect();
    assert!(missing.is_empty(), "{missing:#?}");
}

#[test]
fn f2154_context_bindings_are_independent_searchable_resettable_and_reload_both_slots() {
    let ctx = Context::default();
    let mut prefs = Preferences::default();
    let mut editor = Editor::default();
    for (index, name) in [
        "edit.cancel",
        "view.cycleDetailTab",
        "session.launchSelection",
        "session.rename",
        "devices.group",
        "devices.ungroup",
        "roll.joinNotes",
        "roll.splitNotes",
        "modular.fit",
        "modular.bypass",
    ]
    .into_iter()
    .enumerate()
    {
        let id: Shortcut = serde_json::from_value(serde_json::json!(name)).unwrap();
        assert!(
            shortcut_commands()
                .any(|(other, label)| other == id && prefs.matches_search(&ctx, id, label, name))
        );
        let key = [
            Key::R,
            Key::T,
            Key::Y,
            Key::U,
            Key::I,
            Key::J,
            Key::K,
            Key::L,
            Key::O,
            Key::N,
        ][index];
        let pair = [
            Modifiers::COMMAND | Modifiers::ALT,
            Modifiers::COMMAND | Modifiers::SHIFT | Modifiers::ALT,
        ]
        .map(|m| KeyboardShortcut::new(m, key));
        for (slot, binding) in Slot::ALL.into_iter().zip(pair) {
            propose(&mut editor, &mut prefs, id, slot, binding);
            editor.confirm(&mut prefs);
        }
        let mut store = super::super::tests::Store::default();
        eframe::set_value(&mut store, "preferences", &prefs);
        let mut loaded = Preferences::load(Some(&store));
        assert_eq!(loaded.bindings(id), pair.map(Some), "{name}");
        loaded.reset_shortcut(id);
        assert!(!loaded.is_edited(id));
        assert_eq!(loaded.bindings(id), Preferences::default().bindings(id));
    }
    for id in [GroupTracks, UngroupTracks, Rename, ClipToolHoldSecondary] {
        assert!(!prefs.is_edited(id));
    }
}

/// KeyBindings.cs:124: every key but the system's and the ones that walk a list.
#[test]
fn f2154_the_page_takes_any_key_and_keeps_it_after_a_restart() {
    let bare = Modifiers::NONE;
    for (key, modifiers) in [
        (Key::L, bare),
        (Key::L, Modifiers::SHIFT),
        (Key::L, Modifiers::ALT),
        (Key::Space, Modifiers::SHIFT | Modifiers::ALT),
        (Key::Enter, Modifiers::ALT),
        (Key::Tab, Modifiers::COMMAND),
        (Key::Delete, Modifiers::SHIFT),
        (Key::End, bare),
        (Key::Comma, bare),
        (Key::W, Modifiers::COMMAND),
        (Key::H, Modifiers::COMMAND | Modifiers::SHIFT),
        (Key::M, Modifiers::COMMAND),
    ] {
        let mut pane = SettingsPane::new();
        pane.ctx
            .memory_mut(|memory| memory.request_focus(egui::Id::new("ndms.shortcut-filter")));
        pane.frame(vec![Event::Text("open project".into())]);
        pane.click("Open project… · Alternative shortcut · —");
        pane.press(key, modifiers);
        // A key that another command has asks to be replaced.
        let button = ["Confirm", "Replace"].map(|name| pane.node(name).map(|_| name));
        let button = button.into_iter().flatten().next().unwrap();
        assert!(!pane.node(button).unwrap().1.is_disabled(), "{key:?}");
        pane.click(button);
        pane.click("Apply");
        let mut store = super::super::tests::Store::default();
        eframe::set_value(&mut store, "preferences", &pane.settings.current);
        let loaded = Preferences::load(Some(&store));
        let binding = KeyboardShortcut::new(modifiers, key);
        assert_eq!(loaded.bindings(Open)[1], Some(binding), "{key:?}");
        assert!(loaded.consume(&mut input(binding), Open), "{key:?}");
    }
}

#[test]
fn f2154_the_page_takes_clipboard_keys_a_note_key_and_escape_from_its_button() {
    let open = |filter: &str, row: &str| {
        let mut pane = SettingsPane::new();
        pane.ctx
            .memory_mut(|memory| memory.request_focus(egui::Id::new("ndms.shortcut-filter")));
        pane.frame(vec![Event::Text(filter.into())]);
        pane.click(row);
        pane
    };
    // egui-winit reports ⌘C as a copy. Taking it from Copy asks first.
    let mut pane = open("open project", "Open project… · Alternative shortcut · —");
    pane.modifiers = Modifiers::COMMAND;
    pane.frame(vec![Event::Copy]);
    pane.modifiers = Modifiers::NONE;
    pane.frame(vec![]);
    pane.click("Replace");
    pane.click("Apply");
    assert_eq!(
        pane.settings.current.bindings(Open)[1],
        Some(command(Key::C))
    );
    assert_eq!(pane.settings.current.bindings(EditCopy), [None, None]);

    let mut pane = open("note c4", "Note C4 · Primary shortcut · A");
    pane.press(Key::Comma, Modifiers::SHIFT);
    pane.click("Confirm");
    pane.click("Apply");
    let comma = KeyboardShortcut::new(Modifiers::SHIFT, Key::Comma);
    assert_eq!(pane.settings.current.piano_keys()[0], Some(comma));

    let mut pane = open("open project", "Open project… · Alternative shortcut · —");
    pane.click("Assign Esc");
    pane.frame(vec![]);
    pane.click("Replace");
    pane.click("Apply");
    let escape = KeyboardShortcut::new(Modifiers::NONE, Key::Escape);
    assert_eq!(pane.settings.current.bindings(Open)[1], Some(escape));
    assert_eq!(pane.settings.current.bindings(EditCancel), [None, None]);
}

#[test]
fn f2154_the_page_says_why_it_refuses_a_key() {
    let mut pane = SettingsPane::new();
    pane.ctx
        .memory_mut(|memory| memory.request_focus(egui::Id::new("ndms.shortcut-filter")));
    pane.frame(vec![Event::Text("modular".into())]);
    pane.click("Fit Modular nodes to view · Alternative shortcut · —");
    pane.press(Key::Space, Modifiers::NONE);
    assert!(pane.node("This key moves the selection here").is_some());
    assert!(pane.node("Confirm").unwrap().1.is_disabled());
    #[cfg(target_os = "linux")]
    {
        pane.press(Key::F2, Modifiers::COMMAND | Modifiers::ALT);
        assert!(pane.node("Reserved shortcut · Linux").is_some());
        assert!(pane.node("Confirm").unwrap().1.is_disabled());
    }
}
