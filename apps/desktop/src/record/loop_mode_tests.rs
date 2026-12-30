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
fn f0148_recording_count_in_survives_restart_without_a_project_edit() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    app.recording.reveal();
    let mut store = Store::default();
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    for (label, bars) in [("2 bars", 2), ("1 bar", 1), ("4 bars", 4), ("Off", 0)] {
        let output = frame(&mut app, &ctx, vec![]);
        assert!(
            !output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("3 bars"))
        );
        frame(&mut app, &ctx, vec![click(&output, label)]);
        assert_eq!(app.recording.settings.count_in_bars, bars);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        eframe::App::save(&mut app, &mut store);
        let reopened = Desktop::initialize_preferences(
            &ctx,
            None,
            Preferences::load(Some(&store)),
            Some(&store),
        );
        assert_eq!(reopened.recording.settings.count_in_bars, bars);
    }
}

#[test]
fn f0148_restored_count_in_accepts_only_the_original_range() {
    let selected = |stored: Option<&str>| {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut store = Store::default();
        if let Some(value) = stored {
            store
                .0
                .insert("preferences".into(), format!("(count_in_bars: {value})"));
        }
        let mut app = Desktop::initialize_preferences(
            &ctx,
            None,
            Preferences::load(Some(&store)),
            Some(&store),
        );
        app.show_welcome = false;
        app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
        app.recording.reveal();
        let output = frame(&mut app, &ctx, vec![]);
        let choices = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .filter(|(_, node)| node.toggled() == Some(egui::accesskit::Toggled::True))
            .filter_map(|(_, node)| node.label().map(str::to_owned))
            .filter(|label| label == "Off" || label.contains("bar"))
            .collect::<Vec<_>>();
        (app.recording.count_in_bars(), choices.join(","))
    };
    for (stored, bars, label) in [
        (None, 0, "Off"),
        (Some("2"), 2, "2 bars"),
        // Nota keeps an edited settings file's 3 bars without a matching choice.
        (Some("3"), 3, ""),
        (Some("9"), 4, "4 bars"),
        (Some("-1"), 0, "Off"),
        (Some("\"two\""), 0, "Off"),
    ] {
        assert_eq!(selected(stored), (bars, label.to_owned()), "{stored:?}");
    }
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
