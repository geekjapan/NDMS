// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, Modifiers, Pos2, epaint::ClippedShape};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use super::*;
use crate::devices_editor::{DeviceEditor, tests as editor};

struct Harness {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
}

impl Harness {
    fn new() -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type":1, "instrument":{"kind":8}}]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        Self {
            ctx: editor::test_context(),
            editor: DeviceEditor::default(),
            session,
            track,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        editor::frame_with_events(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.track,
            events,
        )
    }

    fn click(&mut self, pos: Pos2) -> Vec<Command> {
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos), button(true), button(false)])
            .1
    }

    fn press(&mut self, label: &str) {
        let shapes = self.frame(vec![]).0;
        let commands = self.click(editor::text_position(&shapes, label));
        if !commands.is_empty() {
            self.session
                .apply_manual(self.session.stamp(), &commands)
                .unwrap();
        }
    }

    fn values(&self) -> Vec<f32> {
        let document = self.session.document();
        ndms_instruments::read_parameter_values(
            document,
            &document.manifest()["tracks"][0]["instrument"],
        )
        .unwrap()
    }
}

#[test]
fn pendulum_footers_restore_humanize_and_reset_only_spread_in_one_edit() {
    let mut ui = Harness::new();
    ui.press("Pendulum");
    ui.press("+");
    assert_eq!(ui.values()[0], 0.75);
    ui.press("Voice");
    ui.press("Bell");
    assert_eq!(ui.values()[15], 1.0);
    let wave = editor::text_position(&ui.frame(vec![]).0, "Wave");
    ui.frame(vec![
        Event::PointerMoved(wave),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -500.0),
            modifiers: Modifiers::NONE,
        },
    ]);
    let device = ui
        .session
        .device_id(ui.track, DeviceKind::Instrument, 0)
        .unwrap();
    let edits = [
        (8, 0.7),
        (13, 0.8),
        (19, 0.9),
        (20, 0.67),
        (23, 0.3),
        (24, 0.6),
    ]
    .map(|(index, value)| Command::SetDeviceParameter {
        device,
        index,
        value,
    });
    ui.session.apply(ui.session.stamp(), &edits).unwrap();
    let custom = ui.values();
    let voice = ui.frame(vec![]).0;
    assert!(editor::find_text_position(&voice, "Reset phase").is_none());
    ui.press("Humanize");
    assert_eq!(ui.values()[20], 0.0);
    ui.press("Humanize");
    assert_eq!(ui.values(), custom);
    ui.press("Reset spread and scale");
    let reset = ui.values();
    assert_eq!(reset[0], 0.75);
    assert_eq!(reset[15], 1.0);
    assert_eq!(
        [8, 13, 19, 20, 23, 24].map(|i| reset[i]),
        [0.25, 0.3, 0.35, 0.2, 0.0, 0.0]
    );
    ui.session.undo(ui.session.stamp()).unwrap();
    assert_eq!(ui.values(), custom);
    ui.session.redo(ui.session.stamp()).unwrap();
    assert_eq!(ui.values(), reset);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Pendulum.nota");
    ndms_storage::save_as(ui.session.document(), &path).unwrap();
    ui.session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(ui.values(), reset);
}

#[test]
fn pendulum_card_opens_tabs_and_undo_restores_parameters() {
    let mut ui = Harness::new();
    let (closed, _) = ui.frame(vec![]);
    ui.click(editor::text_position(&closed, "Pendulum"));
    let (balls, _) = ui.frame(vec![]);
    editor::text_position(&balls, "Rate (%)");
    editor::text_position(&balls, "Reset phase");
    let commands = ui.click(editor::text_position(&balls, "Hold"));
    let device = ui
        .session
        .device_id(ui.track, DeviceKind::Instrument, 0)
        .unwrap();
    assert!(matches!(commands.as_slice(),
        [Command::SetDeviceParameter { device: target, index: 21, value: 1.0 }] if *target == device
    ));
    ui.session.apply(ui.session.stamp(), &commands).unwrap();
    assert_eq!(ui.values()[21], 1.0);
    let (balls, _) = ui.frame(vec![]);
    assert!(ui.click(editor::text_position(&balls, "Voice")).is_empty());
    let (voice, _) = ui.frame(vec![]);
    let wave = editor::text_position(&voice, "Wave");
    ui.frame(vec![
        Event::PointerMoved(wave),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -500.0),
            modifiers: Modifiers::NONE,
        },
    ]);
    let (voice, _) = ui.frame(vec![]);
    editor::text_position(&voice, "Humanize (%)");
    editor::text_position(&voice, "Pan spread (%)");
    editor::text_position(&voice, "Scale");
    ui.session.undo(ui.session.stamp()).unwrap();
    assert_eq!(ui.values()[21], 0.0);
}
