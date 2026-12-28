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
