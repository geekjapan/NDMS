// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn open(ui: &mut DesktopWindows, detach_first: bool) -> (ViewportId, ViewportId) {
    let track = ui.app.workspace.as_ref().unwrap().selected_track().unwrap();
    ui.app.edit(&ui.ctx, |session| {
        session.add_modulator(session.stamp(), track, 6)?;
        Ok(session.stamp())
    });
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Track diagram");
    let detach = |ui: &mut DesktopWindows| {
        ui.click(ROOT, "Open Modular window");
        ui.root
            .viewport_output
            .iter()
            .find_map(|(id, out)| {
                (out.builder.title.as_deref() == Some("Modular · NDMS")).then_some(*id)
            })
            .unwrap()
    };
    let owner = if detach_first { detach(ui) } else { ROOT };
    ui.click(owner, "Scope 0 · Scope settings");
    ui.click(owner, "Open Scope window");
    let scope = *ui
        .children
        .borrow()
        .output
        .keys()
        .find(|id| **id != owner)
        .unwrap();
    let modular = if detach_first { owner } else { detach(ui) };
    (modular, scope)
}

fn transport_keys() -> Vec<Event> {
    vec![
        key(Key::Space, Modifiers::NONE),
        key(Key::Enter, Modifiers::NONE),
        key(Key::R, Modifiers::COMMAND),
        key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT),
        key(Key::M, Modifiers::COMMAND),
    ]
}

fn observe(ui: &mut DesktopWindows, input: RawInput) -> Vec<&'static str> {
    let mut actions = Vec::new();
    ui.frame_with(input, |_, action, _| {
        actions.push(match action {
            Action::PlayStop => "Play",
            Action::Stop => "Stop",
            Action::Recording(crate::record::RecordingAction::Toggle) => "Record",
            Action::ToggleAutomationMode => "Automation",
            Action::ToggleMetronome => "Click",
            Action::Undo => "Undo",
            Action::ClipClipboard(_) => "Clipboard",
            _ => "Other",
        })
    });
    actions.sort_unstable();
    actions
}

#[test]
fn f0157_modular_and_main_owned_scope_dispatch_each_transport_key_once() {
    let mut ui = DesktopWindows::new();
    let (modular, scope) = open(&mut ui, false);
    for id in [ROOT, modular, scope] {
        assert_eq!(
            observe(&mut ui, raw(id, true, transport_keys())),
            ["Automation", "Click", "Play", "Record", "Stop"],
            "{id:?}"
        );
        assert!(observe(&mut ui, raw(id, true, transport_keys())).is_empty());
    }
}

#[test]
fn f0157_modular_owned_scope_keeps_keys_local() {
    let mut ui = DesktopWindows::new();
    let (_, scope) = open(&mut ui, true);
    let mut events = transport_keys();
    events.extend([
        key(Key::Z, Modifiers::COMMAND),
        key(Key::S, Modifiers::NONE),
        Event::Copy,
    ]);
    assert!(observe(&mut ui, raw(scope, true, events)).is_empty());
    assert_eq!(ui.app.playback.keyboard_pitches(), 0);
}

#[test]
fn f0157_modular_scope_and_parent_transfer_and_release_typing_notes() {
    let mut ui = DesktopWindows::new();
    let (modular, scope) = open(&mut ui, false);
    for (id, button, pitch) in [
        (modular, Key::A, 60),
        (scope, Key::S, 62),
        (ROOT, Key::D, 64),
    ] {
        ui.frame(raw(id, true, vec![key(button, Modifiers::NONE)]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 1 << pitch);
    }
    ui.idle(scope);
    assert_eq!(ui.app.playback.keyboard_pitches(), 0);
    for id in [scope, modular] {
        ui.frame(raw(id, true, vec![key(Key::F, Modifiers::NONE)]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 1 << 65);
        let mut release = key(Key::F, Modifiers::SHIFT);
        if let Event::Key { pressed, .. } = &mut release {
            *pressed = false;
        }
        ui.frame(raw(id, true, vec![release]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 0);
    }
}

#[test]
fn f0157_modular_and_scope_clipboard_and_history_use_one_parent_edit() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "MIDI clip");
    let (modular, scope) = open(&mut ui, false);
    let count = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["midiClips"]
            .as_array()
            .unwrap()
            .len()
    };
    ui.frame(raw(
        modular,
        true,
        vec![Event::Copy, key(Key::C, Modifiers::COMMAND)],
    ));
    ui.frame(raw(
        scope,
        true,
        vec![Event::Paste(String::new()), key(Key::V, Modifiers::COMMAND)],
    ));
    assert_eq!(count(&ui), 2);
    ui.shortcut(modular, Key::Z, Modifiers::COMMAND);
    assert_eq!(count(&ui), 1);
    ui.shortcut(scope, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(count(&ui), 2);
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
    assert_eq!(count(&ui), 1);
}

fn editing_keys() -> Vec<Event> {
    let mut events = transport_keys();
    events.extend([
        key(Key::Z, Modifiers::COMMAND),
        key(Key::S, Modifiers::NONE),
        Event::Paste("test".into()),
    ]);
    events
}

#[test]
fn f0157_modular_search_keeps_text_and_enter_local() {
    let mut ui = DesktopWindows::new();
    let (modular, _) = open(&mut ui, false);
    let target = ui.inspect(modular, |out| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.role() == egui::accesskit::Role::TextInput)
            .unwrap()
            .0
    });
    ui.frame(raw(
        modular,
        true,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Focus,
            target,
            data: None,
        })],
    ));
    ui.frame(raw(modular, true, vec![Event::Text("Keys".into())]));
    ui.inspect(modular, |out| {
        assert_eq!(
            out.platform_output.accesskit_update.as_ref().unwrap().focus,
            target
        );
        control(out, "Keys");
    });
    assert!(observe(&mut ui, raw(modular, true, editing_keys())).is_empty());
    assert_eq!(ui.app.playback.keyboard_pitches(), 0);
}

#[test]
fn f0157_modular_and_scope_ignore_ime_focus_loss_minimize_and_settings() {
    let mut ui = DesktopWindows::new();
    let (modular, scope) = open(&mut ui, false);
    for id in [modular, scope] {
        for ime in [
            Some(egui::ImeEvent::Preedit("あ".into())),
            None,
            Some(egui::ImeEvent::Commit("あ".into())),
        ] {
            let events = ime
                .into_iter()
                .map(Event::Ime)
                .chain(editing_keys())
                .collect();
            assert!(observe(&mut ui, raw(id, true, events)).is_empty());
            assert_eq!(ui.app.playback.keyboard_pitches(), 0);
        }
        let mut minimized = raw(id, true, editing_keys());
        minimized.viewports.get_mut(&id).unwrap().minimized = Some(true);
        assert!(observe(&mut ui, minimized).is_empty());
        let mut blurred = raw(id, true, editing_keys());
        blurred.events.push(Event::WindowFocused(false));
        assert!(observe(&mut ui, blurred).is_empty());
        assert!(observe(&mut ui, raw(id, false, editing_keys())).is_empty());
    }
    ui.app.settings.open();
    for id in [modular, scope] {
        assert!(observe(&mut ui, raw(id, true, editing_keys())).is_empty());
    }
}
