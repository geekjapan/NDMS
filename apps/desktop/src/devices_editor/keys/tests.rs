// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, Modifiers, Pos2, epaint::ClippedShape};
use ndms_project::ProjectDocument;
use ndms_session::{
    DeviceKind, ProjectSession, TrackId,
    preset::{self, PresetTarget},
};
use serde_json::{Value, json};

use super::*;
use crate::devices_editor::{DeviceEditor, tests as editor};

struct Harness {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
}

impl Harness {
    fn new(preset_id: &str) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type":1, "name":"Electric piano track", "instrument":{"kind":16}}],
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let preset = preset::factory_catalog()
            .iter()
            .find(|p| p.id == preset_id)
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: preset.patch(true).unwrap(),
                    tag: Some((preset.id.clone(), preset.name().into())),
                }],
            )
            .unwrap();
        let mut harness = Self {
            ctx: editor::test_context(),
            editor: DeviceEditor::default(),
            session,
            track,
        };
        let (closed, _) = harness.frame(vec![]);
        let title = editor::text_position(&closed, "Keys");
        harness.click(title);
        harness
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

    fn click(&mut self, at: Pos2) -> Vec<Command> {
        self.frame(vec![
            Event::PointerMoved(at),
            button(at, true),
            button(at, false),
        ])
        .1
    }

    fn apply(&mut self, edits: &[Command]) {
        self.session.apply(self.session.stamp(), edits).unwrap();
    }

    fn set(&mut self, id: &str, value: f64) {
        let device = self
            .session
            .device_id(self.track, DeviceKind::Instrument, 0)
            .unwrap();
        self.apply(&[Command::SetDeviceParameter {
            device,
            index: index(id),
            value,
        }]);
    }
}

fn index(id: &str) -> usize {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == KIND)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == id)
        .unwrap()
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn bounds(shapes: &[ClippedShape], height: f32) -> Rect {
    shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(shape)
                if shape.fill == theme::WELL && (shape.rect.height() - height).abs() < 0.1 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("missing pickup plot")
}

fn instrument(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["instrument"]
}

fn values(session: &ProjectSession) -> Vec<f32> {
    ndms_instruments::read_parameter_values(session.document(), instrument(session)).unwrap()
}

#[test]
fn pickup_drag_previews_and_saves_both_axes_with_one_undo() {
    let mut ui = Harness::new("keys/Bark Lead");
    let (open, _) = ui.frame(vec![]);
    editor::text_position(&open, "Pickup · Tine");
    editor::text_position(&open, "H1–H8");
    editor::text_position(&open, "Bark H2 -7 dB");
    let plot = bounds(&open, HEIGHT).shrink(8.0);
    let end = plot.left_top() + egui::vec2(0.2 * plot.width(), 0.75 * plot.height());
    let start = plot.center();
    let before = values(&ui.session);
    assert!(
        ui.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    let (preview, edits) = ui.frame(vec![Event::PointerMoved(end)]);
    assert!(edits.is_empty());
    editor::text_position(&preview, "Sym -60% · Dist 75%");
    assert!(preview.iter().any(|shape| matches!(&shape.shape,
        Shape::Circle(circle) if circle.stroke.color == theme::AMBER && circle.center.distance(end) < 0.2
    )));
    assert_eq!(values(&ui.session), before);

    let (_, edits) = ui.frame(vec![button(end, false)]);
    assert_eq!(edits.len(), 2);
    ui.apply(&edits);
    let after = values(&ui.session);
    let mut expected = before.clone();
    expected[index("sym")] = 0.2;
    expected[index("dist")] = 0.75;
    for (actual, expected) in after.iter().zip(expected) {
        assert!((actual - expected).abs() < 1e-5);
    }
    assert_eq!(instrument(&ui.session)["preset"]["id"], "keys/Bark Lead");
    assert!(preset::state(&ui.session, ui.track, DeviceKind::Instrument, 0).modified);
    ui.session.undo(ui.session.stamp()).unwrap();
    assert_eq!(values(&ui.session), before);
    assert!(!preset::state(&ui.session, ui.track, DeviceKind::Instrument, 0).modified);
    ui.session.redo(ui.session.stamp()).unwrap();

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("keys.nota");
    ndms_storage::save_as(ui.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), after);
    assert_eq!(instrument(&reopened)["preset"]["id"], "keys/Bark Lead");
}

#[test]
fn pickup_cancels_on_session_changes_and_pointer_loss() {
    let mut ui = Harness::new("keys/200A Classic");
    let (open, _) = ui.frame(vec![]);
    editor::text_position(&open, "Pickup · Reed");
    editor::text_position(&open, "Bark H2 -120 dB");
    let start = bounds(&open, HEIGHT).center();
    let end = start + egui::vec2(30.0, -22.0);
    let before = values(&ui.session);

    for stale in [true, false] {
        assert!(
            ui.frame(vec![Event::PointerMoved(start), button(start, true)])
                .1
                .is_empty()
        );
        assert!(ui.frame(vec![Event::PointerMoved(end)]).1.is_empty());
        if stale {
            ui.apply(&[Command::RenameTrack {
                track: ui.track,
                name: "Renamed".into(),
            }]);
        } else {
            assert!(ui.frame(vec![Event::PointerGone]).1.is_empty());
        }
        assert!(ui.frame(vec![button(end, false)]).1.is_empty());
        assert_eq!(values(&ui.session), before);
    }
    let outside = start + egui::vec2(250.0, 85.0);
    assert!(
        ui.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    assert!(ui.frame(vec![Event::PointerMoved(outside)]).1.is_empty());
    let (_, edits) = ui.frame(vec![button(outside, false)]);
    ui.apply(&edits);
    let after = values(&ui.session);
    assert_eq!(after[index("sym")], 1.0);
    assert_eq!(after[index("dist")], 1.0);
}

#[test]
fn compact_pickup_and_clav_positions_use_the_saved_model() {
    let mut ui = Harness::new("keys/D6 Funk");
    ui.set("view", 1.0);
    let (open, _) = ui.frame(vec![]);
    editor::text_position(&open, "Pickup · Clav");
    assert!(editor::find_text_position(&open, "H1–H8").is_none());
    assert!(ui.click(bounds(&open, 60.0).center()).is_empty());

    let before = values(&ui.session);
    let lower = editor::text_position(&open, "Lower");
    let edits = ui.click(lower);
    assert_eq!(edits.len(), 1);
    ui.apply(&edits);
    let mut expected = before;
    expected[index("pupos")] = 1.0;
    assert_eq!(values(&ui.session), expected);

    ui.set("model", 1.0 / 3.0);
    let (suitcase, _) = ui.frame(vec![]);
    editor::text_position(&suitcase, "Pickup · Suitcase");
    let plot = bounds(&suitcase, 60.0).shrink(8.0);
    let edits = ui.click(plot.right_top());
    ui.apply(&edits);
    let after = values(&ui.session);
    assert_eq!(after[index("sym")], 1.0);
    assert_eq!(after[index("dist")], 0.0);
}
