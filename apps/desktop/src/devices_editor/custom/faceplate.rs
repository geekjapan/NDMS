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

mod inspector;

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
        let was_editing = self.editing;
        if project_focus(ui, toggle).clicked() {
            self.editing = !self.editing;
        }
        if self.editing || was_editing {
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
            self.selected.take_if(|i| *i >= controls.len());
            let inspected = self.selected;
            let change = design(ui, controls, session.stamp().revision, &mut self.selected);
            let values = card["controls"]
                .as_array_mut()
                .expect("loaded card controls");
            let inspection = inspected.and_then(|i| {
                ui.push_id((device.id, session.stamp().revision, i), |ui| {
                    inspector::show(
                        ui,
                        i,
                        &controls[i],
                        &values[i],
                        &snapshot.program().parameters,
                    )
                })
                .inner
            });
            if !self.editing {
                self.selected = None;
            }
            let changed = if let Some(change) = change.or(inspection) {
                change.apply(controls, values)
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
    Update(usize, Control),
    Property(usize, &'static str, Value),
    Remove(usize),
}

impl Change {
    fn apply(self, controls: &[Control], values: &mut Vec<Value>) -> bool {
        match self {
            Self::Property(i, key, value) => {
                if values[i][key] == value {
                    return false;
                }
                if value.is_null() {
                    values[i]
                        .as_object_mut()
                        .expect("validated control")
                        .remove(key);
                } else {
                    values[i][key] = value;
                }
            }
            Self::Update(i, next) => {
                let old = &controls[i];
                let value = &mut values[i];
                let mut changed = false;
                if [old.x, old.y] != [next.x, next.y] {
                    value["x"] = next.x.into();
                    value["y"] = next.y.into();
                    changed = true;
                }
                if old.kind == ControlKind::Knob {
                    if old.show_value != next.show_value {
                        value["showValue"] = next.show_value.into();
                        changed = true;
                    }
                    if old.size != next.size {
                        value["size"] = next.size.into();
                        changed = true;
                    }
                } else {
                    let [w, h] = next.extent();
                    let [ow, oh] = old.extent();
                    if ow != w {
                        value["w"] = w.into();
                        changed = true;
                    }
                    if oh != h {
                        value["h"] = h.into();
                        changed = true;
                    }
                }
                return changed;
            }
            Self::Remove(i) => {
                values.remove(i);
            }
        }
        true
    }
}

const KNOB_SIZES: [u8; 4] = [24, 34, 36, 44];

fn resized(control: &Control, delta: egui::Vec2) -> Control {
    let mut next = control.clone();
    if control.kind == ControlKind::Knob {
        let want = f32::from(control.size) + delta.x.max(delta.y);
        next.size = KNOB_SIZES
            .into_iter()
            .min_by(|a, b| {
                (f32::from(*a) - want)
                    .abs()
                    .total_cmp(&(f32::from(*b) - want).abs())
            })
            .unwrap();
        next.place(control.x, control.y);
    } else {
        let [w, h] = control.extent();
        let snap = |n: f32| (n / GRID).round_ties_even() * GRID;
        next.size_to(
            snap(w + delta.x).max(GRID * 2.0).min(WIDTH - control.x),
            snap(h + delta.y).min(HEIGHT - control.y),
        );
    }
    next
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

fn aligned(
    controls: &[Control],
    index: usize,
    delta: egui::Vec2,
    painter: &egui::Painter,
    canvas: Rect,
    accent: Stroke,
) -> Control {
    let mut next = controls[index].clone();
    [next.x, next.y] = next.snapped(next.x + delta.x, next.y + delta.y);
    let [w, h] = next.extent();
    let align = |pos: &mut f32, size: f32, other: f32, length: f32, limit: f32| {
        for fraction in [0.0, 0.5, 1.0] {
            let edge = other + length * fraction;
            let start = edge - size * fraction;
            if (start - *pos).abs() <= 4.0 && (0.0..=limit - size).contains(&start) {
                *pos = start;
                return Some(edge);
            }
        }
        None
    };
    for (i, other) in controls.iter().enumerate() {
        if i == index {
            continue;
        }
        let [ow, oh] = other.extent();
        if let Some(x) = align(&mut next.x, w, other.x, ow, WIDTH) {
            painter.vline(canvas.left() + x, canvas.y_range(), accent);
        }
        if let Some(y) = align(&mut next.y, h, other.y, oh, HEIGHT) {
            painter.hline(canvas.x_range(), canvas.top() + y, accent);
        }
    }
    next
}

fn keyboard(
    ui: &Ui,
    board: &egui::Response,
    selected: &mut Option<usize>,
    controls: &[Control],
) -> Option<Change> {
    use egui::{Key, Modifiers};
    let i = (*selected)?;
    if !board.has_focus() || egui::Popup::is_any_open(ui.ctx()) {
        return None;
    }
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            board.id,
            egui::EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            },
        )
    });
    ui.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::Delete)
            || input.consume_key(Modifiers::NONE, Key::Backspace)
        {
            *selected = None;
            return Some(Change::Remove(i));
        }
        let mut step = |key| {
            let pixels = input.count_and_consume_key(Modifiers::SHIFT, key);
            let cells = input.count_and_consume_key(Modifiers::NONE, key);
            pixels as f32 + cells as f32 * GRID
        };
        let dx = step(Key::ArrowRight) - step(Key::ArrowLeft);
        let dy = step(Key::ArrowDown) - step(Key::ArrowUp);
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        let mut next = controls[i].clone();
        next.place(next.x + dx, next.y + dy);
        Some(Change::Update(i, next))
    })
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
        let board = ui.interact(
            canvas,
            ui.make_persistent_id("faceplate-board"),
            Sense::click(),
        );
        if board.clicked() {
            *selected = None;
        }
        let mut preview = None;
        let mut commit = false;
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
                board.request_focus();
            }
            if let Some(delta) = drag_displacement(&response) {
                let next = aligned(
                    controls,
                    i,
                    delta,
                    painter,
                    canvas,
                    ui.visuals().selection.stroke,
                );
                preview = Some((i, next));
                commit = response.drag_stopped();
            }
        }
        let grip = |rect: Rect| rect.right_bottom() + vec2(3.0, 3.0);
        if let Some(i) = *selected {
            let control = &controls[i];
            let rect = control_rect(canvas, control, [control.x, control.y]);
            let response = ui
                .interact(
                    Rect::from_center_size(grip(rect), vec2(16.0, 16.0)),
                    ui.make_persistent_id(("faceplate-grip", revision, i)),
                    Sense::drag(),
                )
                .on_hover_and_drag_cursor(egui::CursorIcon::ResizeNwSe);
            if let Some(delta) = drag_displacement(&response) {
                board.request_focus();
                preview = Some((i, resized(control, delta)));
                commit = response.drag_stopped();
            }
        }
        let mut selection = None;
        for (i, control) in control_order(controls) {
            let control = preview
                .as_ref()
                .filter(|(j, _)| *j == i)
                .map_or(control, |(_, c)| c);
            let rect = control_rect(canvas, control, [control.x, control.y]);
            if *selected == Some(i) {
                selection = Some(rect);
            }
            painter.rect(
                rect,
                3.0,
                ui.visuals().widgets.inactive.bg_fill,
                ui.visuals().widgets.inactive.bg_stroke,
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
        if let Some(rect) = selection {
            let accent = ui.visuals().selection.stroke;
            painter.rect_stroke(rect.expand(3.0), 3.0, accent, StrokeKind::Inside);
            painter.rect_filled(
                Rect::from_center_size(grip(rect), vec2(8.0, 8.0)),
                1.0,
                accent.color,
            );
        }
        match preview {
            Some((i, next)) => commit.then_some(Change::Update(i, next)),
            None => keyboard(ui, &board, selected, controls),
        }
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
                let mut next = control.clone();
                next.place(control.x + x, control.y + y);
                let pos = [next.x, next.y];
                let response =
                    ui.add_enabled(pos != [control.x, control.y], egui::Button::new(label));
                if project_focus(ui, response).clicked() {
                    return Some(Change::Update(i, next));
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
mod tests;
