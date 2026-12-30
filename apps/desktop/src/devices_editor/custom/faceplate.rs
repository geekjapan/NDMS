// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use eframe::egui::{self, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use ndms_custom::{Curve, Parameter, ProgramDescription};
use ndms_engine::custom::CustomTelemetry;
use ndms_session::device_patch::faceplate::{self, Control, ControlKind, GRID, HEIGHT, WIDTH};
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

use crate::custom_devices::{Device, Review};
use crate::settings::loc;
use crate::{theme, workspace_ui::project_focus};

mod inspector;
mod layout;
mod palette;
pub(super) mod parameter;

#[derive(Default)]
pub(super) struct Editor {
    snapshot: Option<Result<Snapshot, String>>,
    draft: Option<CardDraft>,
    read_at: f64,
    editing: bool,
    selected: Option<usize>,
    query: String,
}

struct CardDraft {
    baseline: String,
    card: Value,
    controls: Vec<Control>,
    dirty: bool,
    version: u64,
}

struct Snapshot {
    review: Arc<Review>,
    device: Device,
    card: Value,
    controls: Vec<Control>,
    placed: bool,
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
        let mut card = faceplate::read(&review.source).map_err(|err| err.to_string())?;
        let placed = card.get("controls").is_some();
        if !placed {
            card["controls"] = Value::Array(layout::arrange(&card, &program.parameters));
        }
        let controls = faceplate::controls(&card, &program.parameters)
            .map_err(|err| err.to_string())?
            .unwrap_or_default();
        Ok(Self {
            review,
            device,
            card,
            controls,
            placed,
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

    pub(super) fn is_placed(&self) -> bool {
        matches!(&self.snapshot, Some(Ok(snapshot)) if snapshot.placed)
    }

    /// The saved program is gone from the project. Looks for it again twice a second, as
    /// `CustomDeviceCard.Poll` in Nota DAW does.
    pub(super) fn source_missing(
        &mut self,
        ui: &Ui,
        session: &ProjectSession,
        device: Device,
    ) -> bool {
        const INTERVAL: f64 = 0.5;
        fn missing(snapshot: &Result<Snapshot, String>) -> bool {
            matches!(snapshot, Err(error) if error == crate::custom_devices::MISSING_SOURCE)
        }
        let now = ui.input(|input| input.time);
        if now - self.read_at >= INTERVAL {
            self.snapshot.take_if(|snapshot| missing(snapshot));
        }
        let missing = missing(self.snapshot.get_or_insert_with(|| {
            self.read_at = now;
            Snapshot::read(session, device)
        }));
        if missing {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(INTERVAL));
        }
        missing
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        device: Device,
        telemetry: Option<&CustomTelemetry>,
        commands: &mut Vec<Command>,
    ) -> (bool, Option<String>) {
        let Ok(snapshot) = self
            .snapshot
            .get_or_insert_with(|| Snapshot::read(session, device))
        else {
            if let Some(Err(error)) = &self.snapshot {
                // CustomDeviceCard.cs:174
                ui.colored_label(theme::role("TextSecondary"), error);
            }
            return (false, None);
        };
        if self
            .draft
            .as_ref()
            .is_some_and(|draft| draft.baseline != snapshot.review.source)
        {
            self.draft = None;
        }
        let mut apply_clicked = false;
        let mut review_clicked = false;
        let mut discard_clicked = false;
        let was_editing = self.editing;
        let dirty = self.draft.as_ref().is_some_and(|draft| draft.dirty);
        ui.horizontal_wrapped(|ui| {
            let toggle = ui.button(if self.editing {
                "Done editing card"
            } else {
                "Edit card"
            });
            if project_focus(ui, toggle).clicked() {
                self.editing = !self.editing;
                if self.editing {
                    self.draft = Some(CardDraft {
                        baseline: snapshot.review.source.clone(),
                        card: snapshot.card.clone(),
                        controls: snapshot.controls.clone(),
                        dirty: false,
                        version: 0,
                    });
                } else {
                    self.draft = None;
                }
            }
            if self.editing {
                let can_apply = dirty || ui.ctx().memory(|m| m.focused().is_some());
                let apply = ui
                    .add_enabled(can_apply, egui::Button::new(loc("Apply card")))
                    .on_hover_text(loc("Save the edited card layout to the project."));
                if project_focus(ui, apply).clicked() {
                    apply_clicked = true;
                }
                if telemetry.is_some() {
                    let review = ui
                        .add_enabled(can_apply, egui::Button::new(loc("Review and apply card…")))
                        .on_hover_text(loc(
                            "Review and approve the edited card layout without stopping playback.",
                        ));
                    if project_focus(ui, review).clicked() {
                        review_clicked = true;
                    }
                }
                let discard = ui.add_enabled(dirty, egui::Button::new(loc("Discard card changes")));
                if project_focus(ui, discard).clicked() {
                    discard_clicked = true;
                }
            }
        });
        if discard_clicked {
            self.draft = Some(CardDraft {
                baseline: snapshot.review.source.clone(),
                card: snapshot.card.clone(),
                controls: snapshot.controls.clone(),
                dirty: false,
                version: self.draft.as_ref().map_or(0, |d| d.version + 1),
            });
            self.selected = None;
        }
        if self.editing || was_editing {
            let draft = self.draft.get_or_insert_with(|| CardDraft {
                baseline: snapshot.review.source.clone(),
                card: snapshot.card.clone(),
                controls: snapshot.controls.clone(),
                dirty: false,
                version: 0,
            });
            let parameters = &snapshot.program().parameters;
            self.selected.take_if(|i| *i >= draft.controls.len());
            let inspected = self.selected;
            let draft_key = session.stamp().revision.wrapping_add(draft.version << 32);
            let (change, board) =
                design(ui, snapshot, &draft.controls, draft_key, &mut self.selected);
            let values = draft.card["controls"]
                .as_array()
                .expect("loaded card controls");
            let add = palette::show(ui, &mut self.query, &draft.controls, parameters, &board);
            let arrange = self.selected.is_none()
                && !parameters.is_empty()
                && ui
                    .button(loc("Arrange parameters"))
                    .on_hover_text(loc(
                        "Replace the layout with parameter columns. Apply card to save.",
                    ))
                    .clicked();
            let inspection = inspected.and_then(|i| {
                ui.push_id((device.id, draft_key, i), |ui| {
                    inspector::show(ui, i, &draft.controls[i], &values[i], parameters)
                })
                .inner
            });
            if !self.editing {
                self.selected = None;
            }
            let change = change
                .or(inspection)
                .or_else(|| add.map(Change::Add))
                .or_else(|| {
                    arrange.then(|| Change::Arrange(layout::arrange(&Value::Null, parameters)))
                });
            if let Some(change) = change {
                let mut next_card = draft.card.clone();
                let values = next_card["controls"]
                    .as_array_mut()
                    .expect("loaded card controls");
                let adding = matches!(change, Change::Add(_));
                if adding {
                    self.selected = Some(values.len());
                    board.request_focus();
                }
                let first_layout = !snapshot.placed && matches!(change, Change::Arrange(_));
                if change.apply(&draft.controls, values) || first_layout {
                    match faceplate::controls(&next_card, parameters) {
                        Ok(Some(next_controls)) => {
                            draft.card = next_card;
                            draft.controls = next_controls;
                            draft.dirty = true;
                            draft.version = draft.version.wrapping_add(1);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            ui.colored_label(theme::WARNING, error.to_string());
                        }
                    }
                }
            }
            let mut review_source = None;
            if (apply_clicked || review_clicked) && draft.dirty {
                match faceplate::write(
                    &snapshot.review.source,
                    snapshot.program().kind,
                    draft.card.clone(),
                ) {
                    Ok(source) => {
                        if review_clicked {
                            review_source = Some(source);
                        } else {
                            commands.push(Command::SetCustomDeviceSource {
                                device: device.id,
                                source,
                            });
                        }
                        draft.dirty = false;
                        if self.selected.is_some() {
                            board.request_focus();
                        }
                    }
                    Err(error) => {
                        ui.colored_label(theme::role("Danger"), error.to_string());
                    }
                }
            }
            if !self.editing {
                self.draft = None;
            }
            (true, review_source)
        } else if snapshot.placed {
            live(ui, session, snapshot, telemetry, commands);
            (true, None)
        } else if !snapshot.program().parameters.is_empty() {
            auto_card(ui, session, snapshot, commands);
            (true, None)
        } else {
            (false, None)
        }
    }
}

enum Change {
    Add(Value),
    Arrange(Vec<Value>),
    Update(usize, Control),
    Property(usize, &'static str, Value),
    Remove(usize),
}

impl Change {
    fn apply(self, controls: &[Control], values: &mut Vec<Value>) -> bool {
        match self {
            Self::Add(value) => values.push(value),
            Self::Arrange(layout) => {
                if values == &layout {
                    return false;
                }
                *values = layout;
            }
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
                .rect_filled(canvas, 4.0, theme::role("SurfaceCard")); // CardDesigner.cs:102
            draws(ui, canvas)
        })
        .inner
}

fn control_rect(canvas: Rect, control: &Control) -> Rect {
    let [w, h] = control.extent();
    Rect::from_min_size(canvas.min + vec2(control.x, control.y), vec2(w, h))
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
    snapshot: &Snapshot,
    controls: &[Control],
    revision: u64,
    selected: &mut Option<usize>,
) -> (Option<Change>, egui::Response) {
    let (change, board) = board(ui, |ui, canvas| {
        let painter = ui.painter().clone();
        let stroke = Stroke::new(1.0, theme::role("GridSubBeat")); // CardDesigner.cs:508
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
            let rect = control_rect(canvas, control);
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
                    &painter,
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
            let rect = control_rect(canvas, control);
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
            let rect = control_rect(canvas, control);
            if *selected == Some(i) {
                selection = Some(rect);
            }
            draw_control(ui, rect, i, control, snapshot, Display::Preview);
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
        let change = match preview {
            Some((i, next)) => commit.then_some(Change::Update(i, next)),
            None => keyboard(ui, &board, selected, controls),
        };
        (change, board)
    });
    let change = change.or_else(|| {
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
                    board.request_focus();
                    return Some(Change::Update(i, next));
                }
            }
            let response = ui.button(loc("Remove control"));
            if project_focus(ui, response).clicked() {
                *selected = None;
                Some(Change::Remove(i))
            } else {
                None
            }
        })
        .inner
    });
    (change, board)
}

pub(super) fn release_position(ctx: &egui::Context) -> Option<egui::Pos2> {
    ctx.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                pressed: false,
                button: egui::PointerButton::Primary,
                ..
            } => Some(*pos),
            _ => None,
        })
    })
}

pub(super) fn drag_displacement(response: &egui::Response) -> Option<egui::Vec2> {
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
        let release = release_position(&response.ctx)?;
        Some(release - origin)
    } else if response.dragged_by(egui::PointerButton::Primary) {
        response.total_drag_delta()
    } else {
        None
    }
}

/// Show the device's parameters directly on the card when no free-placed controls are defined
/// (Nota CustomDeviceCard.cs:60-61, 87-103): side-by-side headed columns when `card.sections` is
/// present, or a wrapped row otherwise.
fn auto_card(
    ui: &mut Ui,
    session: &ProjectSession,
    snapshot: &Snapshot,
    commands: &mut Vec<Command>,
) {
    let parameters = &snapshot.program().parameters;
    let show_param = |ui: &mut Ui, parameter: &Parameter, commands: &mut Vec<Command>| {
        let current = snapshot
            .device
            .live_parameter(ui.ctx(), session, parameter.slot)
            .unwrap_or_else(|| snapshot.review.normalized(parameter));
        let mut display = parameter.display(current);
        let response = ui.add(parameter::slider(&mut display, parameter).text(&parameter.name));
        let normalized = parameter.normalized(display) as f32;
        if let Some(command) = super::parameter_control(
            ui,
            session,
            snapshot.device,
            parameter,
            &response,
            normalized,
        ) && (response.drag_stopped() || normalized != current as f32)
        {
            commands.push(command);
        }
    };
    let sections = snapshot.card["sections"]
        .as_array()
        .filter(|sections| !sections.is_empty());
    if let Some(sections) = sections {
        let mut placed = std::collections::HashSet::new();
        egui::ScrollArea::horizontal()
            .id_salt(("auto-card-sections", snapshot.device.id))
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    for (index, section) in sections.iter().enumerate() {
                        let title = section["title"].as_str().unwrap_or_default();
                        let members: Vec<&Parameter> = section["params"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .filter_map(|name| parameters.iter().find(|p| p.name == name))
                            .filter(|p| placed.insert(p.id))
                            .collect();
                        if members.is_empty() && title.is_empty() {
                            continue;
                        }
                        ui.push_id(("section", index), |ui| {
                            ui.vertical(|ui| {
                                if !title.is_empty() {
                                    ui.label(theme::strong(title, 12.0));
                                }
                                for parameter in members {
                                    show_param(ui, parameter, commands);
                                }
                            });
                        });
                    }
                    let rest: Vec<&Parameter> = parameters
                        .iter()
                        .filter(|p| !placed.contains(&p.id))
                        .collect();
                    if !rest.is_empty() {
                        ui.vertical(|ui| {
                            for parameter in rest {
                                show_param(ui, parameter, commands);
                            }
                        });
                    }
                });
            });
    } else {
        ui.vertical(|ui| {
            for parameter in parameters {
                show_param(ui, parameter, commands);
            }
        });
    }
}

fn live(
    ui: &mut Ui,
    session: &ProjectSession,
    snapshot: &Snapshot,
    telemetry: Option<&CustomTelemetry>,
    commands: &mut Vec<Command>,
) {
    board(ui, |ui, canvas| {
        for (i, control) in control_order(&snapshot.controls) {
            let rect = control_rect(canvas, control);
            if let Some(command) = draw_control(
                ui,
                rect,
                i,
                control,
                snapshot,
                Display::Live(session, telemetry),
            ) {
                commands.push(command);
            }
        }
    });
}

enum Display<'a> {
    Preview,
    Live(&'a ProjectSession, Option<&'a CustomTelemetry>),
}

fn draw_control(
    ui: &mut Ui,
    rect: Rect,
    index: usize,
    control: &Control,
    snapshot: &Snapshot,
    display: Display<'_>,
) -> Option<Command> {
    let preview = matches!(display, Display::Preview);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt((preview, index))
            .max_rect(rect),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child.spacing_mut().item_spacing.y = 0.0;
    child.spacing_mut().interact_size.y = 16.0;
    child.spacing_mut().button_padding.y = 1.0;
    if preview {
        child.disable();
        child.set_opacity(ui.opacity());
        child
            .ctx()
            .accesskit_node_builder(child.unique_id(), |node| node.set_hidden());
    }
    match control.kind {
        ControlKind::Label => {
            // CardControls.cs:40
            let text = egui::RichText::new(control.caption()).color(theme::role("TextSecondary"));
            child.add(egui::Label::new(text).wrap());
        }
        ControlKind::Section => {
            // NotaDepth.cs:31, NotaThemeService.cs:292, CardControls.cs:74
            child.painter().rect(
                rect,
                3.0,
                theme::role("DeviceSection"),
                Stroke::new(1.0, theme::role("DeviceSectionEdge")),
                StrokeKind::Inside,
            );
            let text = egui::RichText::new(control.caption()).color(theme::role("TextTertiary"));
            child.add(egui::Label::new(text).truncate());
        }
        ControlKind::Meter | ControlKind::Scope => tap(&mut child, rect, control, display),
        kind => {
            let parameter = snapshot
                .program()
                .parameters
                .iter()
                .find(|p| Some(p.name.as_str()) == control.param.as_deref())?;
            let original = match display {
                Display::Preview => parameter.normalized(parameter.default),
                Display::Live(session, _) => snapshot
                    .device
                    .live_parameter(child.ctx(), session, parameter.slot)
                    .unwrap_or_else(|| snapshot.review.normalized(parameter)),
            };
            let (response, normalized) =
                parameter::show(&mut child, kind, control, parameter, original);
            if let Display::Live(session, _) = display {
                return super::parameter_control(
                    &child,
                    session,
                    snapshot.device,
                    parameter,
                    &response,
                    normalized as f32,
                )
                .filter(|_| response.drag_stopped() || normalized as f32 != original as f32);
            }
        }
    }
    None
}

fn tap(ui: &mut Ui, rect: Rect, control: &Control, display: Display<'_>) {
    let mut samples = [0.0_f32; 128];
    let count = match display {
        Display::Live(_, telemetry) => {
            telemetry.map_or(0, |source| source.read_tap(control.tap, &mut samples))
        }
        Display::Preview if control.kind == ControlKind::Meter => {
            samples[0] = 0.5;
            1
        }
        Display::Preview => {
            for (index, value) in samples.iter_mut().enumerate() {
                *value = (index as f32 * std::f32::consts::TAU / 64.0).sin() * 0.75;
            }
            samples.len()
        }
    };
    let response = ui.interact(rect, ui.make_persistent_id("tap"), Sense::hover());
    response.on_hover_text(format!("{} · Tap {}", control.caption(), control.tap));
    let painter = ui.painter();
    // CardControls.cs:217, 254, MeterBar.cs:86, 134
    let (ground, ink) = if control.kind == ControlKind::Meter {
        ("Well", "MeterSafe")
    } else {
        ("Groove", "VizInk")
    };
    painter.rect_filled(rect, 3.0, theme::role(ground));
    let color = theme::role(ink);
    if count == 0 {
        ui.add(egui::Label::new(format!("{} · No signal", control.caption())).truncate());
    } else if control.kind == ControlKind::Meter {
        let peak = samples[..count]
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
            .min(1.0);
        let fill = if rect.height() > rect.width() {
            Rect::from_min_max(
                pos2(rect.left(), rect.bottom() - rect.height() * peak),
                rect.max,
            )
        } else {
            Rect::from_min_size(rect.min, vec2(rect.width() * peak, rect.height()))
        };
        painter.rect_filled(fill, 3.0, color);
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
