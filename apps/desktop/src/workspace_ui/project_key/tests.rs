// SPDX-License-Identifier: AGPL-3.0-only

use super::super::*;
use egui::{Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use serde_json::json;

struct TransportUi {
    app: Desktop,
    ctx: Context,
    width: f32,
}

impl TransportUi {
    fn new(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(document, &ctx);
        Self {
            app,
            ctx,
            width: 1200.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(self.width, 640.0))),
            events,
            ..Default::default()
        };
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut input);
        self.ctx.run(input, |ctx| {
            let mut shortcuts = Vec::new();
            self.app.shortcuts(ctx, &mut shortcuts);
            let mut actions = Vec::new();
            self.app.transport(ctx, &mut actions);
            assert!(
                !shortcuts
                    .iter()
                    .any(|action| matches!(action, Action::PlayStop))
            );
            for action in actions.into_iter().chain(shortcuts) {
                self.app.dispatch(action, ctx);
            }
        })
    }

    fn click(&mut self, label: &str) {
        let output = self.frame(vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        let bounds = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some(label))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap_or_else(|| panic!("missing pointer target {label}"));
        let pos = pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos), button(true)]);
        self.frame(vec![button(false)]);
    }

    fn assert_visible(&mut self, label: &str) {
        let output = self.frame(vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.label() == Some(label)),
            "missing {label}"
        );
    }

    fn document(&self) -> &ProjectDocument {
        self.app.workspace.as_ref().unwrap().session.document()
    }

    fn dispatch(&mut self, action: Action) {
        self.app.dispatch(action, &self.ctx);
    }
}

#[test]
fn transport_controls_remain_separate_at_minimum_and_standard_widths() {
    use crate::settings::Language;
    for language in [Language::English, Language::Japanese] {
        for collapsed in [false, true] {
            let mut ui = TransportUi::new(ProjectDocument::new());
            ui.ctx.data_mut(|data| {
                data.insert_temp(egui::Id::new("app-menu-test-platform"), collapsed)
            });
            ui.app.settings.current.language = language;
            for width in [
                940., 1200., 1440., 1519., 1520., 1639., 1640., 1720., 1759., 1760., 1806., 1840.,
                1879., 1880., 1926., 2080.,
            ] {
                ui.width = width;
                ui.frame(vec![]);
                let output = ui.frame(vec![]);
                let tree = output.platform_output.accesskit_update.unwrap();
                let controls: Vec<_> = tree
                    .nodes
                    .iter()
                    .filter_map(|(_, node)| Some((node.label()?, node.bounds()?)))
                    .collect();
                assert!(controls.len() >= 15);
                for (i, (label, r)) in controls.iter().enumerate() {
                    assert!(
                        r.x0 >= 0. && r.x1 <= f64::from(width) && r.y1 <= 86.0,
                        "{width}: {label} {r:?}"
                    );
                    for (other, s) in &controls[..i] {
                        assert!(
                            r.x0 >= s.x1 || s.x0 >= r.x1 || r.y0 >= s.y1 || s.y0 >= r.y1,
                            "{width}: {label} {r:?} overlaps {other} {s:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn f0117_transport_selects_key_switches_mode_and_saves_with_undo() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    ui.frame(vec![]);
    ui.click("Project key · —");
    ui.click("Minor");
    assert!(!ui.app.dirty());
    assert!(ui.document().project_key().is_none());
    ui.click("C# Minor");
    assert!(!egui::Popup::is_any_open(&ui.ctx));
    ui.assert_visible("Project key · C#m");
    assert_eq!(ui.document().manifest()["transport"]["key"], "C#m");

    ui.click("Project key · C#m");
    ui.click("Major");
    assert!(egui::Popup::is_any_open(&ui.ctx));
    ui.assert_visible("Project key · Db");
    assert_eq!(ui.document().manifest()["transport"]["key"], "Db");
    ui.click("Major");
    ui.click("No key");
    ui.assert_visible("Project key · —");
    assert!(ui.document().manifest()["transport"].get("key").is_none());

    ui.dispatch(Action::Undo);
    ui.assert_visible("Project key · Db");
    ui.dispatch(Action::Undo);
    ui.assert_visible("Project key · C#m");
    ui.dispatch(Action::Undo);
    ui.assert_visible("Project key · —");
    ui.dispatch(Action::Redo);
    ui.assert_visible("Project key · C#m");

    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("key.nota");
    assert!(
        ui.app
            .save_as_destination(&ui.ctx, Some(destination.clone()), false, None)
    );
    assert!(!ui.app.dirty());
    assert_eq!(
        ProjectDocument::open(&destination).unwrap().manifest()["transport"]["key"],
        "C#m"
    );
    ui.dispatch(Action::Undo);
    assert!(ui.app.dirty());
    ui.app.perform(Transition::Open(destination), &ui.ctx);
    ui.assert_visible("Project key · C#m");
    assert!(!ui.app.dirty());
}

#[test]
fn f0117_invalid_saved_key_is_unset_and_picker_state_stops_at_project_replacement() {
    let mut ui = TransportUi::new(ProjectDocument::new());
    ui.frame(vec![]);
    ui.click("Project key · —");
    ui.click("Minor");
    assert!(egui::Popup::is_any_open(&ui.ctx));

    let temp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["transport"]["key"] = json!("C##");
    let invalid = document.with_manifest(manifest).unwrap();
    let destination = temp.path().join("invalid-key.nota");
    ndms_storage::save_as(&invalid, &destination).unwrap();
    ui.app.perform(Transition::Open(destination), &ui.ctx);
    ui.assert_visible("Project key · —");
    assert!(!egui::Popup::is_any_open(&ui.ctx));
    assert!(!ui.app.dirty());
    assert_eq!(ui.document().manifest()["transport"]["key"], "C##");

    ui.click("Project key · —");
    ui.click("D Major");
    ui.assert_visible("Project key · D");
    ui.dispatch(Action::Undo);
    assert_eq!(ui.document().manifest()["transport"]["key"], "C##");
    assert!(!ui.app.dirty());
}
