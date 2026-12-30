// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Key, KeyboardShortcut, Modifiers};
use ndms_project::ProjectDocument;
use serde_json::json;

use crate::settings::{Shortcut, Shortcut::*};
use crate::{Action, Desktop, View, Workspace};

const NONE: Modifiers = Modifiers::NONE;

struct Window {
    ctx: Context,
    app: Desktop,
}

impl Window {
    fn new(keys: &[(Shortcut, Modifiers, Key)]) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        app.show_welcome = false;
        app.workspace = Some(Workspace::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0}]}))
                .unwrap(),
            &ctx,
            false,
        ));
        app.view = View::Arrangement;
        for &(id, modifiers, key) in keys {
            app.settings
                .current
                .set_test_shortcut(id, KeyboardShortcut::new(modifiers, key));
        }
        let mut window = Self { ctx, app };
        window.frame(Vec::new(), NONE, |_| {});
        window
    }

    /// The actions that these events start, and the events that stay for the views.
    fn frame(
        &mut self,
        events: Vec<Event>,
        modifiers: Modifiers,
        mut draw: impl FnMut(&Context),
    ) -> (Vec<Action>, Vec<Event>) {
        let mut actions = Vec::new();
        let mut left = Vec::new();
        let mut input = egui::RawInput {
            events,
            modifiers,
            ..Default::default()
        };
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut input);
        let _ = self.ctx.run(input, |ctx| {
            self.app.shortcuts(ctx, &mut actions);
            left = ctx.input(|input| input.events.clone());
            draw(ctx);
        });
        (actions, left)
    }

    fn press(&mut self, modifiers: Modifiers, key: Key) -> (Vec<Action>, Vec<Event>) {
        let result = self.frame(typed(modifiers, key, false), modifiers, |_| {});
        self.release(key);
        result
    }

    /// egui counts a key that is still down as repeating.
    fn release(&mut self, key: Key) {
        let event = Event::Key {
            key,
            physical_key: Some(key),
            pressed: false,
            repeat: false,
            modifiers: NONE,
        };
        self.frame(vec![event], NONE, |_| {});
    }
}

/// A key press as egui-winit reports it, with the text that it types.
fn typed(modifiers: Modifiers, key: Key, repeat: bool) -> Vec<Event> {
    let press = Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat,
        modifiers,
    };
    let text = (!modifiers.command && key.name().len() == 1)
        .then(|| Event::Text(key.name().to_lowercase()));
    std::iter::once(press).chain(text).collect()
}

#[test]
fn f2154_a_command_runs_from_a_letter_a_modified_letter_and_the_named_keys() {
    for (modifiers, key) in [
        (NONE, Key::L),
        (Modifiers::SHIFT, Key::L),
        (Modifiers::ALT, Key::L),
        (Modifiers::COMMAND, Key::W),
        (Modifiers::COMMAND, Key::H),
        (Modifiers::COMMAND, Key::M),
        (NONE, Key::End),
        (NONE, Key::Delete),
        (Modifiers::SHIFT, Key::Tab),
    ] {
        let mut window = Window::new(&[(Save, modifiers, key)]);
        let press = typed(modifiers, key, false);
        let (actions, left) = window.frame(press, modifiers, |_| {});
        assert!(matches!(actions.as_slice(), [Action::Save]), "{key:?}");
        assert!(left.is_empty(), "{key:?} still types {left:?}");
        let held = typed(modifiers, key, true);
        let (actions, _) = window.frame(held, modifiers, |_| {});
        // The menu repeats a chord. A bare key runs its command once per press.
        assert_eq!(
            actions.len(),
            usize::from(modifiers.command || modifiers.alt),
            "{key:?}"
        );
    }
}

#[test]
fn f2154_a_text_field_and_an_open_menu_keep_the_keys_they_need() {
    let mut window = Window::new(&[
        (Save, NONE, Key::L),
        (OpenMenu, NONE, Key::B),
        (CommandPalette, NONE, Key::N),
        (ToggleAssistant, Modifiers::ALT, Key::I),
    ]);
    let mut text = String::new();
    let field = |ctx: &Context, text: &mut String| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add(egui::TextEdit::singleline(text).id(egui::Id::new("field")));
        });
    };
    window
        .ctx
        .memory_mut(|memory| memory.request_focus(egui::Id::new("field")));
    window.frame(Vec::new(), NONE, |ctx| field(ctx, &mut text));
    for key in [Key::L, Key::B, Key::N] {
        let (actions, _) = window.frame(typed(NONE, key, false), NONE, |ctx| field(ctx, &mut text));
        assert!(actions.is_empty(), "{key:?}");
    }
    assert_eq!(text, "lbn");
    let alt = typed(Modifiers::ALT, Key::I, false);
    let (actions, _) = window.frame(alt, Modifiers::ALT, |ctx| field(ctx, &mut text));
    assert!(matches!(actions.as_slice(), [Action::ToggleAssistant]));
    assert_eq!(text, "lbn");

    let mut window = Window::new(&[(Save, NONE, Key::L)]);
    egui::Popup::open_id(&window.ctx, egui::Id::new("a menu"));
    let (actions, left) = window.press(NONE, Key::L);
    assert!(actions.is_empty());
    assert_eq!(left.len(), 2);
}

#[test]
fn f2154_a_focused_button_answers_enter_and_space_before_a_command() {
    for key in [Key::Enter, Key::Space] {
        let mut window = Window::new(&[(Save, NONE, key)]);
        for id in [Play, Stop] {
            window.app.settings.current.clear_test_shortcut(id);
        }
        let mut clicks = 0;
        let mut button = |ctx: &Context| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let button = ui.button("Freeze");
                clicks += usize::from(button.clicked());
                button.request_focus();
            });
        };
        window.frame(Vec::new(), NONE, &mut button);
        window.frame(Vec::new(), NONE, &mut button);
        let (actions, _) = window.frame(typed(NONE, key, false), NONE, &mut button);
        assert!(actions.is_empty(), "{key:?}");
        assert_eq!(clicks, 1);
        window.release(key);
        // That frame drew no button, and egui drops the focus of a widget that is gone.
        assert_eq!(window.ctx.memory(|memory| memory.focused()), None);
        let (actions, _) = window.press(NONE, key);
        assert!(matches!(actions.as_slice(), [Action::Save]), "{key:?}");
    }
}

#[test]
fn f2043_escape_runs_its_command_once_cancel_has_another_key() {
    let mut window = Window::new(&[(EditCancel, NONE, Key::End), (Stop, NONE, Key::Escape)]);
    let escapes = |events: &[Event]| {
        let escape = |event: &&Event| {
            matches!(
                event,
                Event::Key {
                    key: Key::Escape,
                    ..
                }
            )
        };
        events.iter().filter(escape).count()
    };
    let (actions, left) = window.press(NONE, Key::Escape);
    assert!(matches!(actions.as_slice(), [Action::Stop]));
    assert_eq!(escapes(&left), 0);
    let (actions, left) = window.press(NONE, Key::End);
    assert!(actions.is_empty());
    assert_eq!(escapes(&left), 1, "the views cancel on Escape");
}

/// CommandCatalog.cs:37 and :44. The two shared one key, and the selection chose between them.
#[test]
fn f2043_export_and_split_have_a_key_each() {
    let mut window = Window::new(&[]);
    let (actions, _) = window.press(Modifiers::COMMAND | Modifiers::SHIFT, Key::E);
    assert!(matches!(actions.as_slice(), [Action::Export]));
    let (actions, _) = window.press(Modifiers::COMMAND, Key::E);
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::Export))
    );
    let prefs = &window.app.settings.current;
    let split = KeyboardShortcut::new(Modifiers::COMMAND, Key::E);
    assert!(prefs.bindings(EditSplit).contains(&Some(split)));
}
