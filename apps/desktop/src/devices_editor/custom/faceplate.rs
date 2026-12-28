// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use eframe::egui::{self, Align2, FontId, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use ndms_custom::{Curve, Parameter, ProgramDescription};
use ndms_engine::custom::CustomTelemetry;
use ndms_session::device_patch::faceplate::{self, Control, ControlKind, GRID, HEIGHT, WIDTH};
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

use crate::custom_devices::{Device, Review};
use crate::{theme, workspace_ui::project_focus};

#[derive(Default)]
pub(super) struct Editor {
    snapshot: Option<Result<Snapshot, String>>,
    editing: bool,
    selected: Option<usize>,
}

struct Snapshot {
    review: Arc<Review>,
    device: Device,
    card: Value,
    controls: Option<Vec<Control>>,
}

const TYPES: [(ControlKind, &str); 10] = [
    (ControlKind::Knob, "Knob"),
    (ControlKind::Slider, "Value bar"),
    (ControlKind::Switch, "Switch"),
    (ControlKind::Segments, "Segments"),
    (ControlKind::Menu, "Dropdown"),
    (ControlKind::Number, "Number"),
    (ControlKind::Label, "Label"),
    (ControlKind::Section, "Section"),
    (ControlKind::Meter, "Meter"),
    (ControlKind::Scope, "Scope"),
];

impl Snapshot {
    fn read(session: &ProjectSession, device: Device) -> Result<Self, String> {
        let review = Review::read(session, device)?;
        let program = review.validation.as_ref().map_err(Clone::clone)?;
        let card = faceplate::read(&review.source).map_err(|err| err.to_string())?;
        let controls =
            faceplate::controls(&card, &program.parameters).map_err(|err| err.to_string())?;
        Ok(Self {
            review,
            device,
            card,
            controls,
        })
    }

    fn program(&self) -> &ProgramDescription {
        self.review
            .validation
            .as_ref()
            .expect("validated faceplate snapshot")
    }
}

impl Editor {
    pub(super) fn refresh(&mut self) {
        self.snapshot = None;
        self.selected = None;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        device: Device,
        telemetry: Option<&CustomTelemetry>,
        commands: &mut Vec<Command>,
    ) -> bool {
        let Ok(snapshot) = self
            .snapshot
            .get_or_insert_with(|| Snapshot::read(session, device))
        else {
            if let Some(Err(error)) = &self.snapshot {
                ui.colored_label(theme::WARNING, error);
            }
            return false;
        };
        let toggle = ui.button(if self.editing {
            "Done editing card"
        } else {
            "Edit card"
        });
        if project_focus(ui, toggle).clicked() {
            self.editing = !self.editing;
            self.selected = None;
        }
        if self.editing {
            let original = snapshot.controls.as_ref();
            let mut card = snapshot.card.clone();
            if original.is_none() {
                card["controls"] =
                    Value::Array(initial_layout(&card, &snapshot.program().parameters));
            }
            let arranged;
            let controls = if let Some(controls) = original {
                controls
            } else {
                arranged = faceplate::controls(&card, &snapshot.program().parameters)
                    .expect("initial faceplate geometry is valid")
                    .unwrap_or_default();
                &arranged
            };
            let change = design(ui, controls, session.stamp().revision, &mut self.selected);
            let values = card["controls"]
                .as_array_mut()
                .expect("loaded card controls");
            let changed = if let Some(change) = change {
                change.apply(values)
            } else {
                add(ui, controls, &snapshot.program().parameters, values)
            };
            if changed {
                let result =
                    faceplate::write(&snapshot.review.source, snapshot.program().kind, card);
                match result {
                    Ok(source) => commands.push(Command::SetCustomDeviceSource {
                        device: device.id,
                        source,
                    }),
                    Err(error) => {
                        ui.colored_label(theme::WARNING, error.to_string());
                    }
                }
            }
            true
        } else if let Some(controls) = &snapshot.controls {
            live(ui, controls, snapshot, telemetry, commands);
            true
        } else {
            false
        }
    }
}

fn initial_layout(card: &Value, parameters: &[Parameter]) -> Vec<Value> {
    let mut placed = Vec::new();
    let mut x = 0.0;
    let mut y = 0.0;
    let mut row: f32 = 0.0;
    let mut place = |mut value: Value| {
        let control: Control = serde_json::from_value(value.clone()).expect("generated control");
        let [width, height] = control.extent();
        if x + width > WIDTH {
            x = 0.0;
            y += ((row + GRID) / GRID).ceil() * GRID;
            row = 0.0;
        }
        if y + height <= HEIGHT {
            value["x"] = x.into();
            value["y"] = y.into();
            placed.push(value);
            x += ((width + GRID) / GRID).ceil() * GRID;
            row = row.max(height);
        }
    };
    let mut visited = std::collections::HashSet::new();
    if let Some(sections) = card["sections"].as_array() {
        for section in sections {
            if let Some(title) = section["title"].as_str() {
                place(json!({"type": "label", "text": title}));
            }
            for name in section["params"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if let Some(parameter) = parameters.iter().find(|p| p.name == name)
                    && visited.insert(name)
                {
                    place(json!({"type": Control::for_parameter(parameter), "param": name}));
                }
            }
        }
    }
    for parameter in parameters
        .iter()
        .filter(|p| !visited.contains(p.name.as_str()))
    {
        place(json!({"type": Control::for_parameter(parameter), "param": parameter.name}));
    }
    placed
}

enum Change {
    Move(usize, [f32; 2]),
    Remove(usize),
}

impl Change {
    fn apply(self, values: &mut Vec<Value>) -> bool {
        match self {
            Self::Move(i, [x, y]) => {
                values[i]["x"] = x.into();
                values[i]["y"] = y.into();
            }
            Self::Remove(i) => {
                values.remove(i);
            }
        }
        true
    }
}

fn board<R>(ui: &mut Ui, draws: impl FnOnce(&mut Ui, Rect) -> R) -> R {
    egui::ScrollArea::horizontal()
        .id_salt("faceplate")
        .show(ui, |ui| {
            let (canvas, _) = ui.allocate_exact_size(vec2(WIDTH, HEIGHT), Sense::hover());
            ui.painter()
                .rect_filled(canvas, 4.0, ui.visuals().extreme_bg_color);
            draws(ui, canvas)
        })
        .inner
}

fn control_rect(canvas: Rect, control: &Control, [x, y]: [f32; 2]) -> Rect {
    let [w, h] = control.extent();
    Rect::from_min_size(canvas.min + vec2(x, y), vec2(w, h))
}

fn control_order(controls: &[Control]) -> impl Iterator<Item = (usize, &Control)> {
    let numbered = controls.iter().enumerate();
    numbered
        .clone()
        .filter(|(_, c)| c.kind == ControlKind::Section)
        .chain(numbered.filter(|(_, c)| c.kind != ControlKind::Section))
}

fn design(
    ui: &mut Ui,
    controls: &[Control],
    revision: u64,
    selected: &mut Option<usize>,
) -> Option<Change> {
    let change = board(ui, |ui, canvas| {
        let painter = ui.painter();
        let stroke = Stroke::new(1.0, ui.visuals().faint_bg_color);
        for x in (0..WIDTH as usize).step_by(GRID as usize) {
            painter.vline(canvas.left() + x as f32, canvas.y_range(), stroke);
        }
        for y in (0..HEIGHT as usize).step_by(GRID as usize) {
            painter.hline(canvas.x_range(), canvas.top() + y as f32, stroke);
        }
        let mut change = None;
        for (i, control) in control_order(controls) {
            let original = [control.x, control.y];
            let rect = control_rect(canvas, control, original);
            let id = ui.make_persistent_id(("faceplate-control", revision, i));
            let response = project_focus(ui, ui.interact(rect, id, Sense::click_and_drag()));
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, control.caption())
            });
            if response.clicked() || response.drag_started() {
                *selected = Some(i);
                response.request_focus();
            }
            let pos = drag_displacement(&response).map_or(original, |delta| {
                control.snapped(control.x + delta.x, control.y + delta.y)
            });
            if response.drag_stopped() && pos != original {
                change = Some(Change::Move(i, pos));
            }
            let rect = control_rect(canvas, control, pos);
            painter.rect(
                rect,
                3.0,
                ui.visuals().widgets.inactive.bg_fill,
                if *selected == Some(i) {
                    ui.visuals().selection.stroke
                } else {
                    ui.visuals().widgets.inactive.bg_stroke
                },
                StrokeKind::Inside,
            );
            painter.with_clip_rect(rect).text(
                rect.left_top() + vec2(4.0, 4.0),
                Align2::LEFT_TOP,
                control.caption(),
                FontId::proportional(12.0),
                ui.visuals().text_color(),
            );
        }
        change
    });
    change.or_else(|| {
        let i = (*selected)?;
        let control = controls.get(i)?;
        ui.horizontal_wrapped(|ui| {
            ui.label(control.caption());
            for (label, x, y) in [
                ("Move left", -GRID, 0.0),
                ("Move right", GRID, 0.0),
                ("Move up", 0.0, -GRID),
                ("Move down", 0.0, GRID),
            ] {
                let pos = control.snapped(control.x + x, control.y + y);
                let response =
                    ui.add_enabled(pos != [control.x, control.y], egui::Button::new(label));
                if project_focus(ui, response).clicked() {
                    return Some(Change::Move(i, pos));
                }
            }
            let response = ui.button("Remove control");
            if project_focus(ui, response).clicked() {
                *selected = None;
                Some(Change::Remove(i))
            } else {
                None
            }
        })
        .inner
    })
}

fn drag_displacement(response: &egui::Response) -> Option<egui::Vec2> {
    let key = response.id.with("press-origin");
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = response.ctx.input(|input| input.pointer.press_origin())
    {
        response.ctx.data_mut(|data| data.insert_temp(key, origin));
    }
    if response.drag_stopped_by(egui::PointerButton::Primary) {
        let origin = response.ctx.data_mut(|data| {
            let origin = data.get_temp::<egui::Pos2>(key);
            data.remove::<egui::Pos2>(key);
            origin
        })?;
        let release = response.ctx.input(|input| {
            input.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton {
                    pos,
                    pressed: false,
                    button: egui::PointerButton::Primary,
                    ..
                } => Some(*pos),
                _ => None,
            })
        })?;
        Some(release - origin)
    } else if response.dragged_by(egui::PointerButton::Primary) {
        response.total_drag_delta()
    } else {
        None
    }
}

fn add(
    ui: &mut Ui,
    controls: &[Control],
    parameters: &[Parameter],
    values: &mut Vec<Value>,
) -> bool {
    let mut new = None;
    let menu = ui.menu_button("Add control", |ui| {
        for (kind, label) in TYPES {
            if kind.uses_parameter() {
                if parameters.is_empty() {
                    continue;
                }
                let submenu = ui.menu_button(label, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            for parameter in parameters {
                                let response = ui.button(&parameter.name);
                                if project_focus(ui, response).clicked() {
                                    new = Some(json!({"type": kind, "param": parameter.name}));
                                    ui.close();
                                }
                            }
                        });
                });
                project_focus(ui, submenu.response);
            } else {
                let response = ui.button(label);
                if project_focus(ui, response).clicked() {
                    new = Some(json!({"type": kind}));
                    ui.close();
                }
            }
        }
    });
    project_focus(ui, menu.response);
    let Some(mut value) = new else {
        return false;
    };
    let control: Control = serde_json::from_value(value.clone()).expect("generated control");
    let [w, h] = control.extent();
    let position = (0..=HEIGHT as usize).step_by(GRID as usize).find_map(|y| {
        (0..=WIDTH as usize).step_by(GRID as usize).find_map(|x| {
            let [x, y] = [x as f32, y as f32];
            (x + w <= WIDTH
                && y + h <= HEIGHT
                && !controls.iter().any(|c| {
                    let [cw, ch] = c.extent();
                    x < c.x + cw && c.x < x + w && y < c.y + ch && c.y < y + h
                }))
            .then_some((x, y))
        })
    });
    let Some((x, y)) = position else {
        ui.colored_label(
            theme::WARNING,
            "Make room on the card before adding this control.",
        );
        return false;
    };
    value["x"] = x.into();
    value["y"] = y.into();
    values.push(value);
    true
}

fn live(
    ui: &mut Ui,
    controls: &[Control],
    snapshot: &Snapshot,
    telemetry: Option<&CustomTelemetry>,
    commands: &mut Vec<Command>,
) {
    board(ui, |ui, canvas| {
        for (i, control) in control_order(controls) {
            let rect = control_rect(canvas, control, [control.x, control.y]);
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt(i).max_rect(rect));
            child.set_clip_rect(rect.intersect(ui.clip_rect()));
            child.spacing_mut().item_spacing.y = 0.0;
            child.spacing_mut().interact_size.y = 16.0;
            let label = control.caption();
            match control.kind {
                ControlKind::Label => {
                    child.add(egui::Label::new(label).truncate());
                }
                ControlKind::Section => {
                    child.painter().rect(
                        rect,
                        3.0,
                        child.visuals().faint_bg_color,
                        child.visuals().widgets.inactive.bg_stroke,
                        StrokeKind::Inside,
                    );
                    child.add(egui::Label::new(label).truncate());
                }
                ControlKind::Meter | ControlKind::Scope => {
                    tap(&mut child, rect, control, telemetry)
                }
                kind => {
                    let Some(parameter) = snapshot
                        .program()
                        .parameters
                        .iter()
                        .find(|p| Some(p.name.as_str()) == control.param.as_deref())
                    else {
                        continue;
                    };
                    let original = snapshot.review.normalized(parameter);
                    if let Some(normalized) =
                        parameter_widget(&mut child, kind, control, i, parameter, original)
                        && normalized as f32 != original as f32
                    {
                        commands.push(Command::SetCustomDeviceParameter {
                            device: snapshot.device.id,
                            parameter_id: parameter.id,
                            normalized: normalized as f32,
                        });
                    }
                }
            }
        }
    });
}

fn parameter_widget(
    ui: &mut Ui,
    kind: ControlKind,
    control: &Control,
    index: usize,
    parameter: &Parameter,
    original: f64,
) -> Option<f64> {
    let label = control.caption();
    if kind == ControlKind::Switch {
        let mut on = original >= 0.5;
        let response = ui.checkbox(&mut on, label);
        return project_focus(ui, response)
            .changed()
            .then_some(f64::from(on));
    }
    ui.add(egui::Label::new(label).truncate());
    if matches!(kind, ControlKind::Menu | ControlKind::Segments) && !parameter.choices.is_empty() {
        let initial = parameter.display(original) as usize;
        let mut value = initial;
        let selected = parameter.choices.get(value).map_or("", String::as_str);
        let options = |ui: &mut Ui| {
            for (i, text) in parameter.choices.iter().enumerate() {
                let response = ui.selectable_value(&mut value, i, text);
                project_focus(ui, response);
            }
        };
        if kind == ControlKind::Menu {
            egui::ComboBox::from_id_salt(index)
                .selected_text(selected)
                .width(ui.available_width())
                .show_ui(ui, options);
        } else {
            ui.horizontal(options);
        }
        return (value != initial).then(|| parameter.normalized(value as f64));
    }

    let key = ui.make_persistent_id(("faceplate-value", original.to_bits()));
    let mut value = ui
        .data(|data| data.get_temp(key))
        .unwrap_or_else(|| parameter.display(original));
    let response = match kind {
        ControlKind::Knob => {
            let (rect, mut response) = ui.allocate_exact_size(
                vec2(f32::from(control.size), f32::from(control.size)),
                Sense::click_and_drag(),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Reset {label}"))
            });
            if let Some(delta) = drag_displacement(&response) {
                let normalized = (original + f64::from(delta.x - delta.y) / 150.0).clamp(0.0, 1.0);
                value = parameter.display(normalized);
                response.mark_changed();
            }
            if response.double_clicked()
                || (response.clicked() && !response.clicked_by(egui::PointerButton::Primary))
            {
                value = parameter.default;
                response.mark_changed();
            }
            let style = ui.style().interact(&response);
            let angle = std::f32::consts::PI * (0.75 + 1.5 * parameter.normalized(value) as f32);
            let center = rect.center();
            let radius = rect.width() * 0.45;
            ui.painter()
                .circle(center, radius, style.bg_fill, style.bg_stroke);
            ui.painter().line_segment(
                [
                    center,
                    center + vec2(angle.cos(), angle.sin()) * radius * 0.8,
                ],
                style.fg_stroke,
            );
            if control.show_value {
                ui.add(egui::Label::new(format!("{value:.2} {}", parameter.unit)).truncate());
            }
            response
        }
        ControlKind::Slider => {
            ui.spacing_mut().slider_width = (ui.available_width() - 52.0).max(8.0);
            let mut slider = egui::Slider::new(&mut value, parameter.minimum..=parameter.maximum)
                .show_value(control.show_value)
                .suffix(&parameter.unit);
            if matches!(parameter.curve, Curve::Stepped | Curve::Toggle) {
                slider = slider.step_by(1.0);
            }
            ui.add(slider)
        }
        _ => ui.add(
            egui::DragValue::new(&mut value)
                .range(parameter.minimum..=parameter.maximum)
                .suffix(&parameter.unit),
        ),
    };
    let response = project_focus(ui, response);
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(key, value));
        None
    } else {
        ui.data_mut(|data| data.remove::<f64>(key));
        (response.changed() || response.drag_stopped()).then(|| parameter.normalized(value))
    }
}

fn tap(ui: &mut Ui, rect: Rect, control: &Control, telemetry: Option<&CustomTelemetry>) {
    let mut samples = [0.0_f32; 128];
    let count = telemetry.map_or(0, |source| source.read_tap(control.tap, &mut samples));
    let response = ui.interact(rect, ui.make_persistent_id("tap"), Sense::hover());
    response.on_hover_text(format!("{} · Tap {}", control.caption(), control.tap + 1));
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, ui.visuals().faint_bg_color);
    let color = ui.visuals().selection.stroke.color;
    if count == 0 {
        ui.add(egui::Label::new(format!("{} · No signal", control.caption())).truncate());
    } else if control.kind == ControlKind::Meter {
        let peak = samples[..count]
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
            .min(1.0);
        painter.rect_filled(
            Rect::from_min_size(rect.min, vec2(rect.width() * peak, rect.height())),
            3.0,
            color,
        );
    } else {
        for (i, pair) in samples[..count].windows(2).enumerate() {
            let point = |i: usize, sample: f32| {
                pos2(
                    rect.left() + rect.width() * i as f32 / (count - 1) as f32,
                    rect.center().y - rect.height() * 0.5 * sample.clamp(-1.0, 1.0),
                )
            };
            painter.line_segment(
                [point(i, pair[0]), point(i + 1, pair[1])],
                Stroke::new(1.0, color),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices_editor::{
        DeviceEditor,
        tests::{frame, frame_with_events, test_context, text_position},
    };
    use ndms_project::ProjectDocument;
    use ndms_session::DeviceKind;

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn custom_faceplate_drag_on_device_card_snaps_and_persists_with_undo() {
        let context = test_context();
        let mut editor = DeviceEditor::default();
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "tracks":[{"type":0,"devices":[{"builtinKind":28}]}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let stage = DeviceKind::Audio;
        let device = session.device_id(track, stage, 0).unwrap();
        let target = Device {
            id: device,
            stage,
            track,
        };
        let original = json!({
            "format":"nota.patch", "formatVersion":1, "kind":"audioEffect",
            "blocks":[{"id":"in","type":"audio.in"},{"id":"out","type":"audio.out"}],
            "wires":[{"from":"in.out","to":"out.in"}],
            "params":[{"id":"armed","unit":"toggle"}],
            "card":{"customKey":3,"controls":[
                {"type":"label","text":"Signal path","x":8,"y":8,"w":112,"h":24,"future":true},
                {"type":"switch","param":"armed","x":8,"y":80,"w":100}
            ]}
        });
        session
            .apply(
                session.stamp(),
                &[Command::SetCustomDeviceSource {
                    device,
                    source: original.to_string(),
                }],
            )
            .unwrap();
        let click = |editor: &mut DeviceEditor, session: &ProjectSession, label| {
            let (shapes, _) = frame(&context, editor, session, track, None);
            let at = text_position(&shapes, label);
            frame(&context, editor, session, track, Some(at)).1
        };
        assert!(click(&mut editor, &session, "Custom Audio Effect").is_empty());
        let param = click(&mut editor, &session, "armed");
        assert!(
            matches!(param.as_slice(), [Command::SetCustomDeviceParameter {device: id, normalized: 1.0, ..}] if *id == device)
        );
        session.apply(session.stamp(), &param).unwrap();
        assert!(click(&mut editor, &session, "Edit card").is_empty());

        let (shapes, _) = frame(&context, &mut editor, &session, track, None);
        let start = text_position(&shapes, "Signal path");
        let end = start + vec2(39.0, 19.0);
        for events in [
            vec![egui::Event::PointerMoved(start), button(start, true)],
            vec![egui::Event::PointerMoved(end)],
        ] {
            let (_, commands) = frame_with_events(&context, &mut editor, &session, track, events);
            assert!(commands.is_empty(), "dragging stays in the preview");
        }
        let (_, commands) = frame_with_events(
            &context,
            &mut editor,
            &session,
            track,
            vec![button(end, false), egui::Event::PointerMoved(start)],
        );
        assert!(
            matches!(commands.as_slice(), [Command::SetCustomDeviceSource {device: id, ..}] if *id == device)
        );
        session.apply(session.stamp(), &commands).unwrap();
        let mut moved = original.clone();
        moved["card"]["controls"][0]["x"] = 48.0.into();
        moved["card"]["controls"][0]["y"] = 24.0.into();
        let source = |session: &ProjectSession, target| {
            let review = Review::read(session, target).unwrap();
            assert_eq!(
                review.normalized(&review.validation.as_ref().unwrap().parameters[0]),
                1.0
            );
            serde_json::from_str::<Value>(&review.source).unwrap()
        };
        assert_eq!(source(&session, target), moved);
        session.undo(session.stamp()).unwrap();
        assert_eq!(source(&session, target), original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(source(&session, target), moved);

        let tmp = tempfile::tempdir().unwrap();
        let destination = tmp.path().canonicalize().unwrap().join("Card.nota");
        let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
        let reopened = ProjectSession::new(saved);
        let track = reopened.track_id(0).unwrap();
        let target = Device {
            track,
            stage,
            id: reopened.device_id(track, stage, 0).unwrap(),
        };
        assert_eq!(source(&reopened, target), moved);

        let mut invalid = moved;
        invalid["card"]["controls"][1]["param"] = "unknown".into();
        let stamp = session.stamp();
        assert!(
            session
                .apply(
                    stamp,
                    &[Command::SetCustomDeviceSource {
                        device,
                        source: invalid.to_string(),
                    }]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
    }
}
