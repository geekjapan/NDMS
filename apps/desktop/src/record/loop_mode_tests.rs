// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action as AccessAction, ActionRequest};
use egui::{Event, FullOutput, Key, Modifiers, RawInput};

#[derive(Default)]
struct Store(std::collections::BTreeMap<String, String>);

impl eframe::Storage for Store {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

pub(super) fn click(output: &FullOutput, label: &str) -> Event {
    let target = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
        .unwrap_or_else(|| panic!("missing {label}"));
    Event::AccessKitActionRequest(ActionRequest {
        target,
        action: AccessAction::Click,
        data: None,
    })
}

pub(super) fn frame(app: &mut Desktop, ctx: &Context, events: Vec<Event>) -> FullOutput {
    ctx.run(
        RawInput {
            events,
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            egui::CentralPanel::default().show(ctx, |ui| {
                app.recording.show(
                    ui,
                    app.workspace.as_ref(),
                    &app.playback,
                    &app.settings,
                    &mut actions,
                );
            });
            app.shortcuts(ctx, &mut actions);
            for action in actions {
                app.dispatch(action, ctx);
            }
        },
    )
}

#[test]
fn f0700_recording_menu_and_shortcut_share_the_persisted_mode() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    assert!(!app.recording.loop_record_replace());

    let output = frame(&mut app, &ctx, vec![]);
    let output = frame(
        &mut app,
        &ctx,
        vec![click(&output, "MIDI loop recording mode · Overdub")],
    );
    frame(&mut app, &ctx, vec![click(&output, "Replace")]);
    assert!(app.recording.loop_record_replace());

    let shortcut = || Event::Key {
        key: Key::R,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
    };
    frame(&mut app, &ctx, vec![shortcut()]);
    assert!(!app.recording.loop_record_replace());
    frame(&mut app, &ctx, vec![shortcut()]);
    assert!(!app.recording.loop_record_replace());

    let output = frame(&mut app, &ctx, vec![]);
    let output = frame(
        &mut app,
        &ctx,
        vec![click(&output, "MIDI loop recording mode · Overdub")],
    );
    frame(&mut app, &ctx, vec![click(&output, "Replace")]);
    let mut storage = Store::default();
    eframe::App::save(&mut app, &mut storage);
    let mut reopened = RecordingState::default();
    reopened.restore_loop_record_mode(Some(&storage));
    assert!(reopened.loop_record_replace());

    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!session.is_dirty());
    assert!(!app.recording.busy());
}

#[test]
fn recording_toggle_cancels_authorization_without_a_take() {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    let workspace = Workspace::new(ProjectDocument::new(), &ctx, false);
    let stamp = workspace.session.stamp();
    let (_permission, receiver) = mpsc::channel();
    app.recording.phase = Phase::Authorizing(receiver, stamp, Intent::Existing);
    app.workspace = Some(workspace);

    app.dispatch(Action::Recording(RecordingAction::Toggle), &ctx);

    assert!(app.recording.open);
    assert!(!app.recording.busy());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}
