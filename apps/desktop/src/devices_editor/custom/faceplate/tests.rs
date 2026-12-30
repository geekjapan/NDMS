// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::{
    DeviceEditor,
    tests::{frame_with_events_at_height, test_context, text_position},
};
use egui::{Event, Pos2};
use ndms_project::ProjectDocument;
use ndms_session::DeviceKind;

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

struct Card {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    target: Device,
}

fn device(session: &ProjectSession) -> Device {
    let track = session.track_id(0).unwrap();
    let stage = DeviceKind::Audio;
    Device {
        track,
        stage,
        id: session.device_id(track, stage, 0).unwrap(),
    }
}

fn source(session: &ProjectSession) -> Value {
    let review = Review::read(session, device(session)).unwrap();
    serde_json::from_str(&review.source).unwrap()
}

impl Card {
    fn new(controls: Value) -> Self {
        let ctx = test_context();
        ctx.enable_accesskit();
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[{"type":0,"devices":[{"builtinKind":28}]}]
                }))
                .unwrap(),
        );
        let target = device(&session);
        let original = json!({
            "format":"nota.patch", "formatVersion":1, "kind":"audioEffect",
            "blocks":[{"id":"in","type":"audio.in"},{"id":"out","type":"audio.out"}],
            "wires":[{"from":"in.out","to":"out.in"}],
            "params":[{"id":"armed","unit":"toggle"},{"id":"gain","min":0,"max":1},
                {"id":"mix","unit":"%","default":0.25},
                {"id":"mode","choices":["Off","Low","High"]}],
            "card":{"customKey":3,"controls":controls}
        });
        session
            .apply(
                session.stamp(),
                &[Command::SetCustomDeviceSource {
                    device: target.id,
                    source: original.to_string(),
                }],
            )
            .unwrap();
        let mut card = Self {
            ctx,
            editor: DeviceEditor::default(),
            session,
            target,
        };
        card.click("Custom Audio Effect");
        card
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let (output, commands) = frame_with_events_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.target.track,
            events,
            1200.0,
        );
        assert!(commands.len() <= 1);
        if !commands.is_empty() {
            self.session.apply(self.session.stamp(), &commands).unwrap();
        }
        output
    }

    fn click(&mut self, label: &str) {
        let pos = text_position(&self.frame(vec![]).shapes, label);
        self.frame(vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
    }

    fn bounds(&mut self, label: &str) -> Rect {
        let nodes = self
            .frame(vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        let b = nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label) && !n.is_disabled())
            .unwrap_or_else(|| panic!("missing control {label}"))
            .1
            .bounds()
            .unwrap();
        Rect::from_min_max(
            pos2(b.x0 as f32, b.y0 as f32),
            pos2(b.x1 as f32, b.y1 as f32),
        )
    }

    fn drag(&mut self, start: Pos2, delta: egui::Vec2) {
        let stamp = self.session.stamp();
        let end = start + delta;
        self.frame(vec![Event::PointerMoved(start), button(start, true)]);
        self.frame(vec![Event::PointerMoved(end)]);
        assert_eq!(self.session.stamp(), stamp, "dragging stays in the preview");
        self.frame(vec![button(end, false), Event::PointerMoved(start)]);
    }

    fn resize(&mut self, label: &str, delta: egui::Vec2) {
        let grip = self.bounds(label).right_bottom() + vec2(3.0, 3.0);
        self.drag(grip, delta);
    }

    fn check_history(&mut self, original: &Value, expected: &Value) {
        assert_eq!(&source(&self.session), expected);
        self.session.undo(self.session.stamp()).unwrap();
        assert_eq!(&source(&self.session), original);
        self.session.redo(self.session.stamp()).unwrap();
        assert_eq!(&source(&self.session), expected);
    }
}

#[test]
fn custom_faceplate_drag_on_device_card_snaps_and_persists_with_undo() {
    let mut card = Card::new(json!([
        {"type":"label","text":"Signal path","x":8,"y":8,"w":112,"h":24,"future":true},
        {"type":"switch","param":"armed","x":8,"y":80,"w":100}
    ]));
    let original = source(&card.session);
    card.click("armed");
    card.click("Edit card");
    let start = card.bounds("Signal path").center();
    card.drag(start, vec2(39.0, 19.0));
    // Card edits stay in a draft until Apply card (Nota CardDesigner.cs:342-346, DeviceEditorWindow.cs:313-329).
    assert_eq!(source(&card.session), original);
    card.click("Apply card");
    let mut moved = original.clone();
    moved["card"]["controls"][0]["x"] = 48.0.into();
    moved["card"]["controls"][0]["y"] = 24.0.into();
    card.check_history(&original, &moved);

    let mut invalid = moved;
    invalid["card"]["controls"][1]["param"] = "unknown".into();
    let stamp = card.session.stamp();
    assert!(
        card.session
            .apply(
                stamp,
                &[Command::SetCustomDeviceSource {
                    device: card.target.id,
                    source: invalid.to_string(),
                }]
            )
            .is_err()
    );
    assert_eq!(card.session.stamp(), stamp);
    let review = Review::read(&card.session, card.target).unwrap();
    assert_eq!(
        review.normalized(&review.validation.as_ref().unwrap().parameters[0]),
        1.0
    );
}

#[test]
fn custom_faceplate_corner_resizes_without_rewriting_other_fields_and_reopens() {
    let mut card = Card::new(json!([
        {"type":"label","text":"Signal path","x":8,"y":8,"w":112,"h":24,"future":true},
        {"type":"switch","param":"armed","x":8,"y":80,"w":100}
    ]));
    let original = source(&card.session);
    card.click("armed");
    card.click("Edit card");
    card.click("Signal path");
    card.resize("Signal path", vec2(39.0, 19.0));
    // Card edits stay in a draft until Apply card (Nota CardDesigner.cs:342-346, DeviceEditorWindow.cs:313-329).
    assert_eq!(source(&card.session), original);
    card.click("Apply card");
    let mut resized = original.clone();
    resized["card"]["controls"][0]["w"] = 152.0.into();
    resized["card"]["controls"][0]["h"] = 40.0.into();
    card.check_history(&original, &resized);
    assert_eq!(card.bounds("Signal path").size(), vec2(152.0, 40.0));

    let tmp = tempfile::tempdir().unwrap();
    let destination = tmp.path().canonicalize().unwrap().join("Card.nota");
    ndms_storage::save_as(card.session.document(), &destination).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&destination).unwrap());
    assert_eq!(source(&reopened), resized);
    let review = Review::read(&reopened, device(&reopened)).unwrap();
    assert_eq!(
        review.normalized(&review.validation.as_ref().unwrap().parameters[0]),
        1.0
    );
}

#[test]
fn custom_faceplate_corner_steps_knobs_and_respects_fixed_heights_and_limits() {
    let mut card = Card::new(json!([
        {"type":"knob","param":"gain","x":8,"y":8,"size":34,"showValue":false},
        {"type":"switch","param":"armed","x":8,"y":80,"w":100,"h":77},
        {"type":"scope","x":8,"y":120,"tap":1}
    ]));
    card.click("Edit card");
    card.click("gain");
    card.resize("gain", vec2(3.0, 18.0));
    assert_eq!(card.bounds("gain").size(), vec2(60.0, 62.0));
    card.resize("gain", vec2(-30.0, -24.0));
    assert_eq!(card.bounds("gain").size(), vec2(52.0, 42.0));
    card.click("armed");
    card.resize("armed", vec2(-150.0, 60.0));
    assert_eq!(card.bounds("armed").size(), vec2(16.0, 30.0));
    card.click("Apply card");
    assert_eq!(source(&card.session)["card"]["controls"][1]["h"], 77);
    let scope = card.bounds("Scope").center();
    card.frame(vec![
        Event::PointerMoved(scope),
        button(scope, true),
        button(scope, false),
    ]);
    card.resize("Scope", vec2(1000.0, 500.0));
    card.click("Apply card");
    let scope = &source(&card.session)["card"]["controls"][2];
    assert_eq!(scope["w"], 680.0);
    assert_eq!(scope["h"], 104.0);
}

impl Card {
    fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        self.frame(
            [true, false]
                .map(|pressed| Event::Key {
                    key,
                    physical_key: None,
                    modifiers,
                    pressed,
                    repeat: false,
                })
                .into(),
        );
    }
}

#[test]
fn custom_faceplate_keyboard_nudges_delete_and_deselection_are_local_to_card() {
    use egui::{Key, Modifiers};
    let mut card = Card::new(json!([
        {"type":"label","text":"Title","x":10,"y":5,"w":80,"h":24},
        {"type":"label","text":"Subtitle","x":106,"y":40,"w":72,"h":24}
    ]));
    card.click("Edit card");
    card.click("Title");
    let start = card.bounds("Title");
    card.key(Key::ArrowRight, Modifiers::NONE);
    card.key(Key::ArrowDown, Modifiers::SHIFT);
    card.key(Key::ArrowLeft, Modifiers::SHIFT);
    card.key(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(card.bounds("Title"), start.translate(vec2(7.0, -5.0)));
    card.click("Apply card");
    let before = source(&card.session);
    let mut after = before.clone();
    after["card"]["controls"].as_array_mut().unwrap().remove(0);
    card.key(Key::Delete, Modifiers::NONE);
    assert_eq!(source(&card.session), before);
    card.click("Apply card");
    card.check_history(&before, &after);
    card.click("Subtitle");
    let empty = start.center();
    card.frame(vec![
        Event::PointerMoved(empty),
        button(empty, true),
        button(empty, false),
    ]);
    card.key(Key::Backspace, Modifiers::NONE);
    assert_eq!(source(&card.session), after);
}

#[test]
fn custom_faceplate_drag_aligns_centers_and_right_edges_after_grid_snap() {
    let mut card = Card::new(json!([
        {"type":"label","text":"Title","x":8,"y":8,"w":72,"h":24},
        {"type":"label","text":"Ref","x":69,"y":55,"w":47,"h":32}
    ]));
    card.click("Edit card");
    let start = card.bounds("Title");
    card.drag(start.center(), vec2(32.0, 48.0));
    assert_eq!(card.bounds("Title").right(), card.bounds("Ref").right());
    assert_eq!(card.bounds("Title").top(), card.bounds("Ref").top());
    let pos = card.bounds("Title").left_center() + vec2(6.0, 0.0);
    card.drag(pos, vec2(10.0, 40.0));
    assert_eq!(
        card.bounds("Title").center().x,
        card.bounds("Ref").center().x
    );
}

impl Card {
    fn type_in(&mut self, old: &str, new: &str) {
        let output = self.frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .rev()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == old => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing field {old}"));
        self.frame(vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
        let stamp = self.session.stamp();
        self.key(egui::Key::A, egui::Modifiers::COMMAND);
        self.frame(vec![Event::Paste(new.to_owned())]);
        assert_eq!(stamp, self.session.stamp());
    }
}

#[test]
fn custom_faceplate_inspector_edits_text_and_geometry_without_losing_other_keys() {
    use egui::{Key, Modifiers};
    let mut card = Card::new(json!([
        {"type":"label","text":"Signal path","x":8,"y":8,"w":112,"h":24,"future":true}
    ]));
    card.click("Edit card");
    card.click("Signal path");
    let before = source(&card.session);
    card.type_in("112", "NaN");
    card.key(Key::Enter, Modifiers::NONE);
    assert_eq!(source(&card.session), before);
    card.type_in("112", "147");
    card.key(Key::Enter, Modifiers::NONE);
    assert_eq!(source(&card.session), before);
    card.click("Apply card");
    let mut wider = before.clone();
    wider["card"]["controls"][0]["w"] = 147.0.into();
    card.check_history(&before, &wider);
    card.type_in("Signal path", "Noise gate");
    card.key(Key::Escape, Modifiers::NONE);
    assert_eq!(source(&card.session), wider);
    card.type_in("Signal path", "入力");
    card.click("Apply card");
    card.click("Done editing card");
    let mut changed = wider.clone();
    changed["card"]["controls"][0]["text"] = "入力".into();
    card.check_history(&wider, &changed);
}

#[test]
fn custom_faceplate_inspector_rebinds_parameters_knobs_and_taps() {
    let mut card = Card::new(json!([
        {"type":"knob","param":"armed","x":8,"y":8,"label":"Level","size":36},
        {"type":"scope","tap":1,"x":8,"y":96}
    ]));
    card.click("Edit card");
    card.click("Level");
    card.click("44");
    card.click("Show value");
    assert_eq!(card.bounds("Level").size(), vec2(60.0, 62.0));
    card.click("Apply card");
    let before = source(&card.session);
    card.click("armed");
    card.frame(vec![]);
    card.click("gain");
    card.click("Apply card");
    let mut rebound = before.clone();
    rebound["card"]["controls"][0]["param"] = "gain".into();
    card.check_history(&before, &rebound);
    let scope = card.bounds("Scope").center();
    card.frame(vec![
        Event::PointerMoved(scope),
        button(scope, true),
        button(scope, false),
    ]);
    card.type_in("1", "16");
    card.key(egui::Key::Enter, egui::Modifiers::NONE);
    card.click("Apply card");
    assert_eq!(source(&card.session)["card"]["controls"][1]["tap"], 3);
    card.click("Done editing card");
    let knob = card.bounds("Reset Level");
    card.drag(knob.center(), vec2(0.0, -75.0));
    let review = Review::read(&card.session, card.target).unwrap();
    let params = &review.validation.as_ref().unwrap().parameters;
    assert_eq!(review.normalized(&params[0]), 0.0);
    assert_eq!(review.normalized(&params[1]), 0.5);
}

#[test]
fn custom_faceplate_percentage_and_choice_readouts_follow_the_parameter() {
    let mut card = Card::new(json!([
        {"type":"knob","param":"mix","x":8,"y":8},
        {"type":"knob","param":"mode","x":80,"y":8},
        {"type":"segments","param":"mode","x":8,"y":96,"w":168}
    ]));
    let output = card.frame(vec![]);
    text_position(&output.shapes, "25\u{2009}%");
    card.click("High");
    let review = Review::read(&card.session, card.target).unwrap();
    let params = &review.validation.as_ref().unwrap().parameters;
    assert_eq!(review.normalized(&params[3]), 1.0);
    let output = card.frame(vec![]);
    let knob = card.bounds("Reset mode");
    let high = text_position(&output.shapes, "High");
    assert!(high.y < knob.bottom() + 16.0);
    let mix = card.bounds("Reset mix");
    card.drag(mix.center(), vec2(0.0, -75.0));
    text_position(&card.frame(vec![]).shapes, "75\u{2009}%");
}

#[test]
fn custom_faceplate_choices_work_for_a_toggle_without_explicit_labels() {
    let mut card = Card::new(json!([
        {"type":"segments","param":"armed","x":8,"y":8,"w":144},
        {"type":"menu","param":"armed","x":8,"y":72,"w":144}
    ]));
    card.click("On");
    let read = |card: &Card| {
        let review = Review::read(&card.session, card.target).unwrap();
        review.normalized(&review.validation.as_ref().unwrap().parameters[0])
    };
    assert_eq!(read(&card), 1.0);
    let last = |card: &mut Card, label: &str| {
        let shapes = card.frame(vec![]).shapes;
        let pos = shapes
            .iter()
            .rev()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap();
        card.frame(vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
    };
    last(&mut card, "On");
    card.frame(vec![]);
    last(&mut card, "Off");
    assert_eq!(read(&card), 0.0);
    card.session.undo(card.session.stamp()).unwrap();
    assert_eq!(read(&card), 1.0);
}

#[test]
fn custom_faceplate_short_value_bar_accepts_percentage_entry_and_undo() {
    let mut card = Card::new(json!([
        {"type":"slider","param":"mix","x":8,"y":8,"w":168,"h":18}
    ]));
    card.type_in("25%", "75");
    card.key(egui::Key::Enter, egui::Modifiers::NONE);
    let output = card.frame(vec![]);
    text_position(&output.shapes, "75%");
    let value = |card: &Card| {
        let review = Review::read(&card.session, card.target).unwrap();
        review.normalized(&review.validation.as_ref().unwrap().parameters[2])
    };
    assert_eq!(value(&card), 0.75);
    card.session.undo(card.session.stamp()).unwrap();
    assert_eq!(value(&card), 0.25);
}

#[test]
fn custom_faceplate_palette_places_controls_over_sections_and_filters_parameters() {
    let mut card = Card::new(json!([
        {"type":"section","title":"Background","x":0,"y":0,"w":688,"h":224}
    ]));
    card.click("Edit card");
    let before = source(&card.session);
    let canvas = card.bounds("Background");
    card.click("Add control");
    card.click("Label");
    assert_eq!(source(&card.session), before);
    card.click("Apply card");
    let mut with_label = before.clone();
    with_label["card"]["controls"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"label","x":16.0,"y":24.0,"w":120,"h":16,"text":"Label"}));
    card.check_history(&before, &with_label);
    card.click("Find controls or parameters");
    card.frame(vec![Event::Text("MiX".into())]);
    let output = card.frame(vec![]);
    assert!(crate::devices_editor::tests::find_text_position(&output.shapes, "Segments").is_none());
    let at = text_position(&output.shapes, "mix");
    card.drag(at, canvas.min + vec2(85.0, 90.0) - at);
    card.click("Apply card");
    let after = source(&card.session);
    let control = &after["card"]["controls"][2];
    assert_eq!(control["type"], "knob");
    assert_eq!(control["param"], "mix");
    assert_eq!(control["x"], 88.0);
    assert_eq!(control["y"], 88.0);
    card.check_history(&with_label, &after);
    card.frame(vec![]);
    card.key(egui::Key::Delete, egui::Modifiers::NONE);
    card.click("Apply card");
    assert_eq!(source(&card.session), with_label);
}

#[test]
fn custom_faceplate_auto_arrange_replaces_the_layout_as_one_undoable_edit() {
    let mut card = Card::new(json!([{"type":"meter","tap":2,"future":true}]));
    let before = source(&card.session);
    card.click("Edit card");
    card.click("Arrange parameters");
    assert_eq!(source(&card.session), before);
    card.click("Apply card");
    let arranged = source(&card.session);
    let controls = arranged["card"]["controls"].as_array().unwrap();
    assert_eq!(controls.len(), 5);
    assert_eq!(controls[0]["type"], "section");
    assert_eq!(controls[1]["type"], "switch");
    assert_eq!(controls[2]["size"], 34);
    assert_eq!(controls[4]["type"], "segments");
    assert_eq!(arranged["card"]["customKey"], 3);
    card.check_history(&before, &arranged);
}

#[test]
fn custom_faceplate_preview_shows_widgets_without_changing_their_values() {
    let mut card = Card::new(json!([
        {"type":"knob","param":"mix","x":8,"y":8,"size":44},
        {"type":"segments","param":"mode","x":8,"y":100,"w":180}
    ]));
    card.click("Edit card");
    let stamp = card.session.stamp();
    let output = card.frame(vec![]);
    text_position(&output.shapes, "25\u{2009}%");
    card.click("High");
    assert_eq!(card.session.stamp(), stamp);
    let start = card.bounds("mix").center();
    card.drag(start, vec2(24.0, 24.0));
    card.click("Apply card");
    let review = Review::read(&card.session, card.target).unwrap();
    let params = &review.validation.as_ref().unwrap().parameters;
    assert_eq!(review.normalized(&params[2]), 0.25);
    assert_eq!(review.normalized(&params[3]), 0.0);
    assert_eq!(source(&card.session)["card"]["controls"][0]["x"], 32.0);
    card.click("Done editing card");
    card.click("High");
    let review = Review::read(&card.session, card.target).unwrap();
    assert_eq!(review.normalized(&params[3]), 1.0);
}

#[test]
fn custom_faceplate_segments_fit_their_height_in_the_desktop_theme() {
    let mut card = Card::new(json!([
        {"type":"segments","param":"mode","x":8,"y":8,"w":184}
    ]));
    crate::theme::install_offscreen(&card.ctx, false);
    card.frame(vec![]);
    let output = card.frame(vec![]);
    let first = text_position(&output.shapes, "Off");
    for name in ["Off", "Low", "High"] {
        let pos = text_position(&output.shapes, name);
        assert!(
            (pos.y - first.y).abs() <= 1.0,
            "{name} is at {pos:?}, first is at {first:?}"
        );
        let edge = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == name => {
                    Some((t.pos.y + t.galley.size().y, s.clip_rect.bottom()))
                }
                _ => None,
            })
            .unwrap();
        assert!(edge.0 <= edge.1 + 1.0, "{name} clipped at {edge:?}");
    }
}

#[test]
fn f2372_knob_context_menu_reveals_its_automation_and_records_a_drag() {
    use crate::{Action, Desktop, Workspace, control_automation};
    use ndms_session::AutomationTarget;

    let mut card = Card::new(json!([{"type":"knob","param":"mix","x":8,"y":8}]));
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(
        card.session.document().clone(),
        &card.ctx,
        false,
    ));
    let session = &app.workspace.as_ref().unwrap().session;
    card.target = device(session);
    let mut editor = DeviceEditor::default();
    let mut frame = |app: &mut Desktop, events| {
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let (output, commands) = frame_with_events_at_height(
            &card.ctx,
            &mut editor,
            session,
            card.target.track,
            events,
            1200.,
        );
        app.record_parameter_drags(&card.ctx);
        if !commands.is_empty() {
            app.dispatch(Action::PanelCommands(stamp, commands), &card.ctx);
        }
        output
    };
    let label = text_position(&frame(&mut app, vec![]).shapes, "Custom Audio Effect");
    frame(
        &mut app,
        vec![
            Event::PointerMoved(label),
            button(label, true),
            button(label, false),
        ],
    );
    let output = frame(&mut app, vec![]);
    let bounds = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some("Reset mix"))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    let knob = pos2(
        (bounds.x0 + bounds.x1) as f32 / 2.,
        (bounds.y0 + bounds.y1) as f32 / 2.,
    );
    let secondary = |pressed| Event::PointerButton {
        pos: knob,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        &mut app,
        vec![Event::PointerMoved(knob), secondary(true), secondary(false)],
    );
    let show = text_position(&frame(&mut app, vec![]).shapes, "Show automation");
    frame(
        &mut app,
        vec![
            Event::PointerMoved(show),
            button(show, true),
            button(show, false),
        ],
    );
    let (stamp, request) = control_automation::take(&card.ctx).unwrap();
    let control_automation::Request::Show(track, target) = request else {
        panic!("Show automation")
    };
    assert_eq!(track, Some(card.target.track));
    assert_eq!(
        target,
        AutomationTarget::Device {
            device: card.target.id,
            param: 2
        }
    );
    let workspace = app.workspace.as_mut().unwrap();
    assert_eq!(stamp, workspace.session.stamp());
    assert!(workspace.arrangement.reveal_automation_control(
        &workspace.session,
        &workspace.song,
        track,
        target
    ));

    app.dispatch(Action::ToggleTempoRecording, &card.ctx);
    app.playback.playing = true;
    app.playback.beat = 1.;
    frame(
        &mut app,
        vec![Event::PointerMoved(knob), button(knob, true)],
    );
    frame(&mut app, vec![Event::PointerMoved(knob + vec2(30., 0.))]);
    app.playback.beat = 2.;
    let end = knob + vec2(75., 0.);
    frame(&mut app, vec![Event::PointerMoved(end), button(end, false)]);
    let session = &app.workspace.as_ref().unwrap().session;
    let lane = &session.document().manifest()["tracks"][0]["automation"][0];
    assert_eq!(lane["paramIndex"], 2);
    let points = lane["points"].as_array().unwrap();
    assert!(
        points
            .iter()
            .any(|p| p["beat"] == 1. && (p["value"].as_f64().unwrap() - 0.45).abs() < 1e-6),
        "{points:?}"
    );
    assert_eq!(points.last().unwrap()["value"], 0.75);
    app.dispatch(Action::Undo, &card.ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        card.session.document().manifest()
    );
}

#[test]
fn f1028_pressing_a_custom_knob_keeps_the_value_it_caught() {
    use crate::{Action, Desktop, Workspace};

    let mut card = Card::new(json!([{"type":"knob","param":"mix","x":8,"y":8}]));
    let mut manifest = card.session.document().manifest().clone();
    manifest["tracks"][0]["automation"] = json!([{"target":2,"deviceIndex":0,"paramIndex":2,
        "points":[{"beat":0.,"value":0.2},{"beat":4.,"value":0.8}]}]);
    let document = card.session.document().with_manifest(manifest).unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, &card.ctx, false));
    app.playback.beat = 2.;
    card.target = device(&app.workspace.as_ref().unwrap().session);
    let mut editor = DeviceEditor::default();
    let mut frame = |app: &mut Desktop, events| {
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let (output, commands) = frame_with_events_at_height(
            &card.ctx,
            &mut editor,
            session,
            card.target.track,
            events,
            1200.,
        );
        app.record_parameter_drags(&card.ctx);
        if !commands.is_empty() {
            app.dispatch(Action::PanelCommands(stamp, commands), &card.ctx);
        }
        app.finish_parameter_pointer(&card.ctx);
        output
    };
    let label = text_position(&frame(&mut app, vec![]).shapes, "Custom Audio Effect");
    frame(
        &mut app,
        vec![
            Event::PointerMoved(label),
            button(label, true),
            button(label, false),
        ],
    );
    let bounds = frame(&mut app, vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some("Reset mix"))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    let knob = pos2(
        (bounds.x0 + bounds.x1) as f32 / 2.,
        (bounds.y0 + bounds.y1) as f32 / 2.,
    );
    let session = |app: &Desktop| {
        let session = &app.workspace.as_ref().unwrap().session;
        let review = Review::read(session, device(session)).unwrap();
        let mix = &review.validation.as_ref().unwrap().parameters[2];
        (session.has_automation_overrides(), review.normalized(mix))
    };
    let before = session(&app);
    frame(
        &mut app,
        vec![Event::PointerMoved(knob), button(knob, true)],
    );
    assert_eq!(session(&app), before);
    frame(&mut app, vec![button(knob, false)]);
    let (overridden, mix) = session(&app);
    assert!(overridden);
    assert!((mix - 0.5).abs() < 1e-6, "{mix}");
}

#[test]
fn f2372_card_shows_an_approved_touch_then_returns_to_the_saved_knob() {
    use crate::custom_devices::{Action, Notice};
    use crate::{Desktop, Workspace};

    let card = Card::new(json!([{"type":"knob","param":"mix","x":8,"y":8}]));
    let mut app = Desktop::empty(None, vec![]);
    let ctx = &card.ctx;
    app.workspace = Some(Workspace::new(card.session.document().clone(), ctx, false));
    let session = &app.workspace.as_ref().unwrap().session;
    let target = device(session);
    let stamp = session.stamp();
    let review = Review::read(session, target).unwrap();
    let Some(Notice::Approved { telemetry, .. }) = app
        .playback
        .apply_custom_action(session, Action::Approve { stamp, review })
        .unwrap()
    else {
        panic!("approval failed")
    };
    let mut editor = Editor::default();
    telemetry.preview_parameters([(2, 0.75)].into_iter());
    for (playing, label) in [(true, "75\u{2009}%"), (false, "25\u{2009}%")] {
        app.playback.playing = playing;
        let mut commands = Vec::new();
        let output = ctx.run(Default::default(), |ctx| {
            app.publish_graph_recording(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, session, target, Some(&telemetry), &mut commands);
            });
        });
        assert!(commands.is_empty());
        text_position(&output.shapes, label);
    }
}

#[test]
fn f2356_card_shows_knobs_immediately_without_inspecting_source() {
    let ctx = test_context();
    ctx.enable_accesskit();
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "devices": [{"builtinKind": 28}]}]
            }))
            .unwrap(),
    );
    let target = device(&session);
    let source = r#"export default device({
      kind: "audio",
      name: "Gain",
      params: {
        gain: db(0, -24, 24),
        cutoff: hz(1000, 20, 20000),
      },
      process(l, r) { return [l, r]; },
    });"#;
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device: target.id,
                source: source.into(),
            }],
        )
        .unwrap();
    let mut editor = DeviceEditor::default();
    let (output, _) =
        frame_with_events_at_height(&ctx, &mut editor, &session, target.track, vec![], 900.0);
    let pos = text_position(&output.shapes, "Custom Audio Effect");
    let _ = frame_with_events_at_height(
        &ctx,
        &mut editor,
        &session,
        target.track,
        vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ],
        900.0,
    );
    let (output, _) =
        frame_with_events_at_height(&ctx, &mut editor, &session, target.track, vec![], 900.0);
    // Parameters appear immediately on the card without clicking "Inspect saved source".
    text_position(&output.shapes, "gain");
    text_position(&output.shapes, "cutoff");
}

#[test]
fn f2379_card_sections_render_as_headed_columns_on_live_card() {
    let ctx = test_context();
    ctx.enable_accesskit();
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "devices": [{"builtinKind": 28}]}]
            }))
            .unwrap(),
    );
    let target = device(&session);
    let patch = json!({
        "format": "nota.patch",
        "formatVersion": 1,
        "kind": "audioEffect",
        "blocks": [{"id": "in", "type": "audio.in"}, {"id": "out", "type": "audio.out"}],
        "wires": [{"from": "in.out", "to": "out.in"}],
        "params": [
            {"id": "drive", "min": 0, "max": 1},
            {"id": "tone", "min": 0, "max": 1},
            {"id": "output", "min": 0, "max": 1}
        ],
        "card": {
            "sections": [
                {"title": "Input Stage", "params": ["drive"]},
                {"title": "Filter", "params": ["tone"]}
            ]
        }
    });
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device: target.id,
                source: patch.to_string(),
            }],
        )
        .unwrap();
    let mut editor = Editor::default();
    let mut commands = Vec::new();
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let (shown, apply_live) = editor.show(ui, &session, target, None, &mut commands);
            assert!(shown);
            assert!(apply_live.is_none());
        });
    });
    let input_heading = text_position(&output.shapes, "Input Stage");
    let filter_heading = text_position(&output.shapes, "Filter");
    let drive = text_position(&output.shapes, "drive");
    let tone = text_position(&output.shapes, "tone");
    let output_param = text_position(&output.shapes, "output");
    // Sections sit side by side with their parameters underneath, and unlisted params follow.
    assert!(input_heading.x < filter_heading.x);
    assert!(drive.y > input_heading.y);
    assert!(tone.y > filter_heading.y);
    assert!(output_param.x > filter_heading.x);
}

#[test]
fn f2379_editing_card_stays_in_draft_and_keeps_approved_device_running() {
    use crate::custom_devices::{Action, Notice};
    use crate::{Desktop, Workspace};

    let card = Card::new(json!([
        {"type": "label", "text": "Title", "x": 8, "y": 8, "w": 80, "h": 24},
        {"type": "knob", "param": "gain", "x": 8, "y": 48}
    ]));
    let ctx = card.ctx.clone();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(card.session.document().clone(), &ctx, false));
    let target = {
        let session = &app.workspace.as_ref().unwrap().session;
        device(session)
    };
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let review = Review::read(&app.workspace.as_ref().unwrap().session, target).unwrap();
    let Some(Notice::Approved { telemetry, .. }) = app
        .playback
        .apply_custom_action(
            &app.workspace.as_ref().unwrap().session,
            Action::Approve { stamp, review },
        )
        .unwrap()
    else {
        panic!("approval failed");
    };
    let mut editor = Editor::default();
    let mut run = |app: &mut Desktop, events: Vec<Event>| {
        let mut commands = Vec::new();
        let mut apply_live = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                let session = &app.workspace.as_ref().unwrap().session;
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (_, live_source) =
                        editor.show(ui, session, target, Some(&telemetry), &mut commands);
                    apply_live = live_source;
                });
            },
        );
        assert!(commands.is_empty());
        (output, apply_live)
    };
    let (output, _) = run(&mut app, vec![]);
    let edit_pos = text_position(&output.shapes, "Edit card");
    run(
        &mut app,
        vec![
            Event::PointerMoved(edit_pos),
            button(edit_pos, true),
            button(edit_pos, false),
        ],
    );
    let (output, _) = run(&mut app, vec![]);
    let title = text_position(&output.shapes, "Title");
    let end = title + vec2(32.0, 16.0);
    run(
        &mut app,
        vec![Event::PointerMoved(title), button(title, true)],
    );
    run(&mut app, vec![Event::PointerMoved(end)]);
    let (_, apply_live) = run(&mut app, vec![button(end, false)]);
    assert!(apply_live.is_none());
    // Moving a control stays in draft: session stamp and approval stay untouched.
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    let current = Review::read(session, target).unwrap();
    assert!(
        app.playback
            .custom_approvals()
            .telemetry(&current, session.stamp())
            .is_some()
    );

    // Applying the card saves the new layout while preserving approval via OwnEdit::Card.
    let (output, _) = run(&mut app, vec![]);
    let apply_pos = text_position(&output.shapes, "Apply card");
    let (_, apply_live) = run(
        &mut app,
        vec![
            Event::PointerMoved(apply_pos),
            button(apply_pos, true),
            button(apply_pos, false),
        ],
    );
    let new_source = apply_live.expect("Apply card should request Action::ApplyCard");
    let edit = Command::SetCustomDeviceSource {
        device: target.id,
        source: new_source,
    };
    let session = &app.workspace.as_ref().unwrap().session;
    let preview = session
        .preview(session.stamp(), std::slice::from_ref(&edit))
        .unwrap();
    assert!(
        app.playback
            .custom_approvals()
            .cover_own_edit(
                session,
                target.id,
                preview.document(),
                crate::custom_devices::OwnEdit::Card,
            )
            .is_some()
    );
    app.dispatch(crate::Action::Commands(vec![edit]), &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_ne!(session.stamp(), stamp);
    let current = Review::read(session, target).unwrap();
    assert!(
        app.playback
            .custom_approvals()
            .telemetry(&current, session.stamp())
            .is_some()
    );
}
