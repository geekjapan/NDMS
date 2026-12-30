// SPDX-License-Identifier: AGPL-3.0-only
// MIDI controller target selection adapted from Nota DAW Team and contributors (2026).

use crate::settings::loc;
use eframe::egui::{
    Align2, Color32, CursorIcon, Pos2, Rect, Sense, Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use ndms_session::{
    AutomationPoint, AutomationTarget, Command, ExpressionDimension, NoteId, Stamp,
};
use serde_json::Value;

use super::{SelectedClip, array, numeric_edit};
use crate::theme::{color as themed, *};

mod bend;
pub(super) mod controller;
mod expression;
mod mpe;
pub(super) mod range_move;
pub(super) mod rows;
mod segment;
use controller::gesture::Scope;
use range_move::{AutomationLane, Interaction, RangeGesture};
use segment::CurveStyle;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum AutomationControl {
    #[default]
    Volume,
    Pan,
    MidiController(u16),
}

#[derive(Default)]
pub(super) struct Lanes {
    expression: usize,
    bend_ranges: std::collections::BTreeMap<Option<ndms_session::ClipId>, f64>,
    mpe: mpe::State,
    bend: Option<bend::BendStroke>,
    pub(super) roll_expression: bool,
    controller_resize: Option<controller::Resize>,
    cc_gesture: Option<controller::gesture::State>,
    cc_selection: Option<(Scope, usize)>,
    /// What the running gesture draws, for the other lanes with the same controller.
    cc_preview: Option<(Scope, Vec<Point>)>,
    pub(super) cc_focus: Option<eframe::egui::Id>,
    pub(super) cc_line_shape: controller::gesture::LineShape,
    automation_control: AutomationControl,
    range_gesture: Option<RangeGesture>,
    automation_range: Option<[f64; 2]>,
    shift: f64,
    graph_drag: Option<(Graph, Stamp, Point)>,
    collision: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Graph {
    Expression(NoteId, usize),
    /// A controller and the lane that shows it.
    Controller(u16, usize),
    Automation,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Point {
    time: f64,
    value: f64,
    curve: f64,
}

#[derive(Clone)]
pub(super) struct ExpressionPreview {
    pub(super) note: NoteId,
    field: &'static str,
    points: Vec<Point>,
}

pub(super) type ExpressionPreviews = std::collections::BTreeMap<NoteId, ExpressionPreview>;

const DIMENSIONS: [(ExpressionDimension, &str, &str); 3] = [
    (ExpressionDimension::Bend, "Bend", "bend"),
    (ExpressionDimension::Pressure, "Pressure", "pressure"),
    (ExpressionDimension::Slide, "Slide", "slide"),
];

fn peak_bend(data: &Value) -> f64 {
    array(&data["mpe"]["bend"])
        .chunks_exact(2)
        .filter_map(|p| p[1].as_f64())
        .map(f64::abs)
        .fold(0., f64::max)
}

fn expression_points(data: &Value, field: &str) -> Vec<Point> {
    array(&data["mpe"][field])
        .chunks_exact(2)
        .filter_map(|pair| point(pair[0].as_f64()?, pair[1].as_f64()?, 0.0))
        .collect()
}

enum PointEdit {
    Set { old: Option<Point>, new: Point },
    Delete(Point),
}

impl Lanes {
    pub(super) fn cancel_gestures(&mut self) {
        self.bend = None;
        self.mpe = mpe::State::default();
        self.graph_drag = None;
        self.controller_resize = None;
        self.cc_gesture = None;
        self.cc_selection = None;
        self.cc_preview = None;
        self.cc_focus = None;
        self.cancel_range_gesture();
    }

    pub(super) fn cancel_range_gesture(&mut self) {
        self.range_gesture = None;
    }

    pub(super) fn change_clip(&mut self) {
        *self = Self {
            roll_expression: self.roll_expression,
            expression: self.expression,
            bend_ranges: std::mem::take(&mut self.bend_ranges),
            ..Default::default()
        };
    }

    pub(super) fn change_scope(&mut self) {
        self.mpe = mpe::State::default();
        self.bend_ranges.remove(&None);
    }

    fn expression_controls(
        &mut self,
        ui: &mut Ui,
        clip: Option<ndms_session::ClipId>,
        peak: impl FnOnce() -> f64,
    ) -> [f64; 2] {
        let mut range = [0., 1.];
        for (index, (_, label, _)) in DIMENSIONS.iter().enumerate() {
            if ui
                .selectable_value(&mut self.expression, index, *label)
                .changed()
            {
                self.mpe = mpe::State::default();
                self.graph_drag = None;
                self.bend = None;
            }
        }
        if self.expression == 0 {
            let limit = self.bend_scale(ui, clip, peak());
            range = [-limit, limit];
        }
        range
    }

    pub(super) fn expression(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        note: Option<(NoteId, &Value)>,
        out: &mut Vec<Command>,
    ) {
        let range = ui
            .horizontal_wrapped(|ui| {
                let range = self.expression_controls(ui, Some(target.id), || {
                    note.map_or(0., |(_, data)| peak_bend(data))
                });
                if let Some((_, data)) = note {
                    ui.label(secondary(format!(
                        "{} expression",
                        super::note_name(super::number(&data["pitch"], 60.0) as u8)
                    )));
                }
                range
            })
            .inner;
        let height = (ui.available_height() / 2.0 - 15.0).clamp(42.0, 150.0);
        let (dimension, label, field) = DIMENSIONS[self.expression];
        if let Some((note, data)) = note {
            let mut points = expression_points(data, field);
            let span = super::number(&data["length"], 1.0).max(f64::EPSILON);
            let geometry = Plot {
                time: [0.0, span],
                range,
                height,
                tone: role("VizInk"), // PianoRollView.Expression.cs:48
                cursor: None,
            };
            if let Some(edit) = self.graph(
                ui,
                target,
                Graph::Expression(note, self.expression),
                label,
                geometry,
                &points,
                None,
                None,
            ) {
                let (old, new) = match edit {
                    PointEdit::Set { old, new } => (old, Some(new)),
                    PointEdit::Delete(old) => (Some(old), None),
                };
                if let Some(old) = old
                    && let Some(index) = points.iter().position(|p| *p == old)
                {
                    points.remove(index);
                }
                if let Some(new) = new {
                    if points.iter().any(|p| p.time == new.time) {
                        return;
                    }
                    points.push(new);
                    points.sort_by(|a, b| a.time.total_cmp(&b.time));
                }
                out.push(Command::SetNoteExpression {
                    note,
                    dimension,
                    points: points.into_iter().map(|p| [p.time, p.value]).collect(),
                });
            }
        } else {
            self.graph_drag = None;
            ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
                ui.label(secondary(loc(
                    "Select a note in the piano roll to edit per-note expression.",
                )));
            });
        }
    }

    pub(super) fn automation(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        out: &mut Vec<Command>,
    ) {
        let length = (target.clip.end - target.clip.start).max(0.125);
        let start = target.clip.start;
        let end = start + length;
        let mut range = self.automation_range.unwrap_or([start, end]);
        let control = self.automation_control;
        let track_lanes = array(&target.track_data["automation"]);
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.automation_control,
                AutomationControl::Volume,
                loc("Volume"),
            );
            ui.selectable_value(
                &mut self.automation_control,
                AutomationControl::Pan,
                loc("Pan"),
            );
            if target.track_data["type"] == 1 {
                let selected = match self.automation_control {
                    AutomationControl::MidiController(cc) => controller::label(cc),
                    _ => "MIDI controllers".into(),
                };
                eframe::egui::ComboBox::from_id_salt("automation-controller")
                    .selected_text(selected)
                    .height(210.0)
                    .show_ui(ui, |ui| {
                        let existing: std::collections::BTreeSet<_> = track_lanes
                            .iter()
                            .filter(|lane| {
                                lane["target"] == 7
                                    && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
                                    && lane["chain"].is_null()
                                    && lane["slot"].is_null()
                                    && !array(&lane["points"]).is_empty()
                            })
                            .filter_map(|lane| u16::try_from(lane["paramIndex"].as_u64()?).ok())
                            .filter(|&cc| controller::valid(cc))
                            .collect();
                        let mut choice = |ui: &mut Ui, cc| {
                            ui.selectable_value(
                                &mut self.automation_control,
                                AutomationControl::MidiController(cc),
                                controller::label(cc),
                            );
                        };
                        for &cc in &existing {
                            choice(ui, cc);
                        }
                        if !existing.is_empty() {
                            ui.separator();
                        }
                        for cc in controller::COMMON {
                            if !existing.contains(&cc) {
                                choice(ui, cc);
                            }
                        }
                        ui.separator();
                        ui.label(loc("Other CC"));
                        for cc in 0..128 {
                            if controller::valid(cc)
                                && !existing.contains(&cc)
                                && !controller::COMMON.contains(&cc)
                            {
                                choice(ui, cc);
                            }
                        }
                    });
            }
            if control != self.automation_control {
                self.graph_drag = None;
                self.cancel_range_gesture();
            }
            if let Some(value) = numeric_edit(ui, "From", range[0], 0.0..=range[1], 0.125) {
                range[0] = value;
                self.automation_range = Some(range);
            }
            if let Some(value) = numeric_edit(ui, "To", range[1], range[0]..=1e6, 0.125) {
                range[1] = value;
                self.automation_range = Some(range);
            }
            if let Some(value) = numeric_edit(ui, "Move by", self.shift, -range[0]..=1e6, 0.125) {
                self.shift = value;
            }
        });
        let track = target.track.id;
        let (target_id, key, value_range, current, levels) = match self.automation_control {
            AutomationControl::Volume => (
                AutomationTarget::Volume { track },
                (0, -1),
                [0.0, 2.0],
                target.track.volume,
                0,
            ),
            AutomationControl::Pan => (
                AutomationTarget::Pan { track },
                (1, -1),
                [-1.0, 1.0],
                target.track.pan,
                0,
            ),
            AutomationControl::MidiController(controller) => (
                AutomationTarget::MidiController { track, controller },
                (7, i64::from(controller)),
                [if controller == 128 { -1.0 } else { 0.0 }, 1.0],
                0.0,
                if controller::gesture::pedal(controller) {
                    2
                } else {
                    0
                },
            ),
        };
        let automation = AutomationLane {
            target: target_id,
            device_lane: None,
            range: value_range,
            current: current.clamp(value_range[0], value_range[1]),
            levels,
        };
        let mut points = track_lanes
            .iter()
            .find(|lane| {
                lane["target"].as_i64().unwrap_or(0) == key.0
                    && lane["deviceIndex"].as_i64().unwrap_or(-1) == -1
                    && lane["paramIndex"].as_i64().unwrap_or(-1) == key.1
                    && lane["chain"].is_null()
                    && lane["slot"].is_null()
            })
            .map_or_else(Vec::new, |lane| {
                array(&lane["points"])
                    .iter()
                    .filter_map(|value| {
                        point(
                            value["beat"].as_f64()?,
                            value["value"].as_f64()?,
                            super::number(&value["curve"], 0.0),
                        )
                    })
                    .collect()
            });
        points.sort_by(|a, b| a.time.total_cmp(&b.time));
        let selected = |point: &Point| (range[0]..=range[1]).contains(&point.time);
        let set = |beat: f64, point: Option<AutomationPoint>| Command::SetAutomationPoint {
            target: target_id,
            beat,
            point,
        };
        let moving = self.shift != 0.0 && points.iter().any(selected);
        if ui
            .add_enabled(
                moving,
                eframe::egui::Button::new(loc("Move automation range")),
            )
            .clicked()
        {
            self.collision = !shift_automation(&points, range, self.shift)
                .is_some_and(|shifted| append_changes(target_id, &points, &shifted, out));
            if !self.collision {
                self.automation_range = Some([range[0] + self.shift, range[1] + self.shift]);
                self.shift = 0.0;
            }
        }
        if self.collision {
            ui.colored_label(
                themed(DANGER),
                if jump_beats(&points).next().is_some() {
                    "Range moves are unavailable when points share a beat."
                } else {
                    "The destination collides with an existing breakpoint or starts before zero."
                },
            );
        }
        let time = [start.min(range[0]), end.max(range[1])];
        let geometry = Plot {
            time,
            range: value_range,
            height: ui.available_height().clamp(48.0, 250.0),
            tone: role("VizInk"), // ArrangementView.AutoEditor.cs:466
            cursor: None,
        };
        if let Some(edit) = self.graph(
            ui,
            target,
            Graph::Automation,
            "Track automation",
            geometry,
            &points,
            Some((automation, out)),
            None,
        ) {
            match edit {
                PointEdit::Delete(old) => out.push(set(old.time, None)),
                PointEdit::Set { old, new } => {
                    if let Some(old) = old.filter(|old| old.time != new.time) {
                        out.push(set(old.time, None));
                    }
                    out.push(set(
                        new.time,
                        Some(AutomationPoint {
                            value: new.value,
                            curve: new.curve,
                        }),
                    ));
                }
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Graph drawing and point gestures share the same plot coordinates"
    )]
    fn graph(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        id: Graph,
        label: &str,
        plot: Plot,
        points: &[Point],
        automation: Option<(AutomationLane, &mut Vec<Command>)>,
        controller_edit: Option<(controller::gesture::Controls<'_>, &mut Vec<Command>)>,
    ) -> Option<PointEdit> {
        let (area, response) = ui.allocate_exact_size(
            vec2(ui.available_width(), plot.height),
            Sense::click_and_drag(),
        );
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, label));
        let hint = if automation.is_some() {
            "Shift-drag to select a range, then drag inside to move its values. Hold Shift while moving for fine adjustment."
        } else if controller_edit.is_some() {
            "Drag to edit, double-click to add or remove a point, right-click for clear"
        } else {
            "Click to add, drag a breakpoint to move, right-click to delete"
        };
        let response = response.on_hover_text(format!("{label} · {hint}"));
        let controller = match id {
            Graph::Controller(controller, _) => Some(controller),
            _ => None,
        };
        let rect = area.shrink2(vec2(if controller.is_some() { 0.0 } else { 6.0 }, 4.0));
        if !rect.is_positive() {
            return None;
        }
        let painter = ui.painter().with_clip_rect(area);
        painter.rect_filled(area, 3.0, themed(WELL));
        let screen = |point: Point| {
            let x = (point.time - plot.time[0]) / (plot.time[1] - plot.time[0]);
            let y = (point.value - plot.range[0]) / (plot.range[1] - plot.range[0]);
            pos2(
                rect.left() + rect.width() * x.clamp(-1e4, 1e4) as f32,
                rect.bottom() - rect.height() * y.clamp(-1e4, 1e4) as f32,
            )
        };
        let location = |position: Pos2, curve: f64| {
            let x = f64::from((position.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let y = f64::from((rect.bottom() - position.y) / rect.height()).clamp(0.0, 1.0);
            let beat = plot.time[0] + x * (plot.time[1] - plot.time[0]);
            let time = ((beat * 1024.0).round() / 1024.0).clamp(plot.time[0], plot.time[1]);
            Point {
                time,
                value: plot.range[0] + y * (plot.range[1] - plot.range[0]),
                curve,
            }
        };
        let x_at = |time| {
            screen(Point {
                time,
                value: 0.0,
                curve: 0.0,
            })
            .x
        };
        let band = |from, to| {
            Rect::from_min_max(pos2(x_at(from), rect.top()), pos2(x_at(to), rect.bottom()))
        };
        if let Some(cursor) = plot
            .cursor
            .filter(|beat| (plot.time[0]..=plot.time[1]).contains(beat))
        {
            painter.vline(
                x_at(cursor),
                rect.y_range(),
                Stroke::new(1.0, themed(AMBER)),
            );
        }
        let selection = self.automation_range;
        let current = automation.as_ref().map(|(lane, _)| lane.current);
        let style = CurveStyle {
            lane: automation.as_ref().map(|(lane, _)| *lane),
            highlighted: None,
        };
        let interaction = if let Some((lane, out)) = automation {
            let hot = |pos: Pos2| {
                selection.is_some_and(|[from, to]| from < to && band(from, to).contains(pos))
            };
            if response.hover_pos().is_some_and(hot) && !ui.input(|i| i.modifiers.shift) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            let interaction = self.range_interaction(
                ui,
                &response,
                target.session.stamp(),
                lane,
                points,
                rect.height(),
                |pos| location(pos, 0.0).time,
                hot,
                out,
            );
            let visible = match interaction {
                Interaction::Selecting(range) => Some(range),
                _ => self.automation_range,
            };
            if let Some([from, to]) = visible {
                // ArrangementView.AutoRangeMove.cs:30-33
                let lit = matches!(interaction, Interaction::Preview { .. })
                    || response.hover_pos().is_some_and(hot) && !ui.input(|i| i.modifiers.shift);
                let wash = ink(0x4CC2B0).gamma_multiply_u8(if lit { 0x45 } else { 0x30 });
                painter.rect_filled(band(from, to), 0.0, wash);
            }
            interaction
        } else {
            Interaction::Inactive
        };
        if !controller.is_some_and(controller::gesture::pedal) {
            // PianoRollView.Expression.cs:49-53, PianoRollView.Controllers.cs:327
            let rest = match id {
                Graph::Controller(128, _) | Graph::Expression(_, 0 | 2) => role("BorderStrong"),
                Graph::Controller(_, _) => role("VizInk").gamma_multiply_u8(0x70),
                _ => themed(GRID),
            };
            painter.hline(rect.x_range(), rect.center().y, Stroke::new(1.0, rest));
        }
        let preview = match (id, controller_edit) {
            (Graph::Controller(controller, lane), Some((controls, out))) => {
                let scope = Scope {
                    clip: target.id,
                    controller,
                    lane,
                    stamp: target.session.stamp(),
                };
                let edited = self.controller_edit(
                    ui, &response, target, scope, &plot, rect, points, controls, out,
                );
                if let Some(points) = edited {
                    self.cc_preview = Some((scope, points));
                }
                self.cc_preview
                    .as_ref()
                    .filter(|(from, _)| Scope { lane, ..*from } == scope)
                    .map(|(_, points)| points.clone())
            }
            _ => None,
        };
        let draw = |painter: &eframe::egui::Painter, points: &[Point], color: Color32| {
            if controller.is_some_and(controller::gesture::pedal) {
                // Every stretch at its value (PianoRollView.Controllers.cs:357-380): half a pedal
                // is half as high, and a value below half has a fainter shade.
                let length = super::source_length(target);
                for (index, point) in points.iter().enumerate().filter(|(_, p)| p.value > 0.0) {
                    let end = points
                        .get(index + 1)
                        .map_or(length.max(point.time), |next| next.time);
                    let (from, to) = (screen(*point), x_at(end));
                    painter.rect_filled(
                        Rect::from_min_max(from, pos2(to.max(from.x + 1.0), rect.bottom())),
                        0.0,
                        color.gamma_multiply(if point.value >= 0.5 { 0.25 } else { 0.11 }),
                    );
                }
                for [from, to] in controller::gesture::pedal_spans(points, length) {
                    for x in [x_at(from) + 0.75, x_at(to) - 0.75] {
                        painter.vline(x, rect.y_range(), Stroke::new(1.5, color));
                    }
                }
                return;
            }

            draw_curve(painter, points, screen, plot.time, current, style, color);
        };
        if let Interaction::Preview {
            points: shifted,
            label,
        } = &interaction
        {
            draw(&painter, shifted, plot.tone);
            if let Some([from, to]) = selection {
                let band = band(from, to);
                draw(&painter.with_clip_rect(band), points, role("TextDisabled"));
                painter.text(
                    band.center_top() + vec2(0.0, 6.0),
                    Align2::CENTER_TOP,
                    label,
                    readable(10.0),
                    themed(INK),
                );
            }
        } else {
            draw(&painter, preview.as_deref().unwrap_or(points), plot.tone);
            if let Some(preview) = &preview
                && let Some(point) = preview.iter().find(|p| !points.contains(p))
            {
                painter.circle_filled(screen(*point), 4.0, role("Accent"));
            }
        }
        let caption = painter.text(
            area.right_top() - vec2(6.0, -2.0),
            Align2::RIGHT_TOP,
            label,
            readable(10.0),
            themed(MUTED),
        );
        if controller.is_some_and(|cc| controller::controller_automated(target, cc)) {
            let note = "Track automation overrides this lane";
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_description(note));
            let text = painter.layout_no_wrap(note.into(), readable(10.), color(INK));
            let mut at = area.left_top() + vec2(4., 3.);
            if at.x + text.size().x >= caption.left() {
                at.y = caption.bottom();
            }
            painter.galley(at, text, color(INK));
        }
        if controller.is_some() || !matches!(interaction, Interaction::Inactive) {
            return None;
        }
        let nearby = |pointer: Pos2| {
            points
                .iter()
                .copied()
                .find(|point| screen(*point).distance(pointer) <= 7.0)
        };
        let stamp = target.session.stamp();
        if self
            .graph_drag
            .is_some_and(|(active, revision, _)| revision != stamp || active != id)
        {
            self.graph_drag = None;
        }
        let focused = ui.input(|input| input.focused);
        let escape = (response.has_focus() || response.lost_focus() || self.graph_drag.is_some())
            && super::shortcut_pressed(
                ui,
                eframe::egui::Modifiers::NONE,
                eframe::egui::Key::Escape,
            );
        if !focused || escape || !ui.memory(|memory| memory.is_above_modal_layer(response.layer_id))
        {
            if self.graph_drag.is_some_and(|(active, _, _)| active == id) {
                self.graph_drag = None;
            }
            return None;
        }
        let primary = eframe::egui::PointerButton::Primary;
        if response.drag_started_by(primary)
            && let Some(point) = ui.input(|i| i.pointer.press_origin()).and_then(nearby)
        {
            response.request_focus();
            self.graph_drag = Some((id, stamp, point));
        }
        if let Some((_, _, old)) = self
            .graph_drag
            .filter(|(active, revision, _)| *active == id && *revision == stamp)
            && let Some(pointer) = ui.input(|i| i.pointer.latest_pos())
        {
            let new = location(pointer, old.curve);
            painter.line_segment([screen(old), screen(new)], Stroke::new(1.0, themed(INK)));
            painter.circle_filled(screen(new), 4.0, role("Accent"));
            if response.drag_stopped_by(primary) {
                self.graph_drag = None;
                if !points
                    .iter()
                    .any(|point| point.time != old.time && point.time == new.time)
                {
                    return Some(PointEdit::Set {
                        old: Some(old),
                        new,
                    });
                }
            }
        }
        let pointer = response.interact_pointer_pos()?;
        if response.secondary_clicked() {
            return nearby(pointer).map(PointEdit::Delete);
        }
        if response.clicked() && nearby(pointer).is_none() {
            return Some(PointEdit::Set {
                old: None,
                new: location(pointer, 0.0),
            });
        }
        None
    }
}

fn draw_curve(
    painter: &eframe::egui::Painter,
    points: &[Point],
    screen: impl Fn(Point) -> Pos2,
    time_range: [f64; 2],
    current: Option<f64>,
    style: CurveStyle,
    color: Color32,
) {
    if let Some(current) = current {
        // ArrangementView.cs:3692,3696
        let color = if points.is_empty() {
            role("TextTertiary")
        } else {
            color
        };
        let at = |time, value| {
            screen(Point {
                time,
                value,
                curve: 0.0,
            })
        };
        for [time, edge, value] in [
            [
                time_range[0],
                points.first().map_or(time_range[1], |p| p.time),
                points.first().map_or(current, |p| p.value),
            ],
            [
                points.last().map_or(time_range[1], |p| p.time),
                time_range[1],
                points.last().map_or(current, |p| p.value),
            ],
        ] {
            if time < edge {
                painter.line_segment([at(time, value), at(edge, value)], Stroke::new(1.5, color));
            }
        }
    }
    for (index, pair) in points.windows(2).enumerate() {
        let a = screen(pair[0]);
        let b = screen(pair[1]);
        if b.x < painter.clip_rect().left() || a.x > painter.clip_rect().right() {
            continue;
        }
        if pair[0].time == pair[1].time {
            painter.line_segment([a, b], Stroke::new(1.5, color));
            continue;
        }
        let stroke = if style.highlighted == Some(index) {
            Stroke::new(2.5, role("Accent"))
        } else {
            Stroke::new(1.5, color)
        };
        if let Some(lane) = style.lane {
            if lane.holds_between_points() {
                painter.add(eframe::egui::Shape::line(
                    vec![a, pos2(b.x, a.y), b],
                    stroke,
                ));
                continue;
            }
            if lane.levels >= 2 {
                let path = lane.stairs(pair[0], pair[1]).map(&screen).collect();
                painter.add(eframe::egui::Shape::line(path, stroke));
                continue;
            }
        }
        let steps = if pair[0].curve.abs() < 1e-9 {
            1
        } else {
            ((b.x - a.x).abs() / 8.0).ceil().clamp(2.0, 64.0) as u32
        };
        let path = (0..=steps)
            .map(|index| {
                let t = f64::from(index) / f64::from(steps);
                screen(Point {
                    time: pair[0].time + (pair[1].time - pair[0].time) * t,
                    value: interpolate(pair[0], pair[1], t),
                    curve: 0.0,
                })
            })
            .collect();
        painter.add(eframe::egui::Shape::line(path, stroke));
    }
    let marker_clip = painter.clip_rect().expand(3.0);
    for pos in points
        .iter()
        .copied()
        .map(screen)
        .filter(|pos| marker_clip.contains(*pos))
    {
        painter.circle_filled(pos, 3.0, color);
    }
}

fn beat_groups(points: &[Point]) -> impl Iterator<Item = &[Point]> {
    points.chunk_by(|a, b| a.time == b.time)
}

fn jump_beats(points: &[Point]) -> impl Iterator<Item = f64> {
    beat_groups(points)
        .filter(|group| group.len() > 1)
        .map(|group| group[0].time)
}

fn beat_group(points: &[Point], time: f64) -> std::ops::Range<usize> {
    points.partition_point(|p| p.time < time)..points.partition_point(|p| p.time <= time)
}

fn point_command(
    target: AutomationTarget,
    beat: f64,
    occurrence: Option<usize>,
    point: Option<Point>,
) -> Command {
    let replacement = point.map(|p| {
        (
            p.time,
            AutomationPoint {
                value: p.value,
                curve: p.curve,
            },
        )
    });
    if let Some(occurrence) = occurrence {
        Command::EditAutomationPointAt {
            target,
            beat,
            occurrence,
            point: replacement,
        }
    } else {
        Command::SetAutomationPoint {
            target,
            beat,
            point: replacement.map(|(_, value)| value),
        }
    }
}

fn change_point(
    target: AutomationTarget,
    points: &[Point],
    index: usize,
    point: Option<Point>,
) -> Command {
    let beat = points[index].time;
    let group = beat_group(points, beat);
    let indexed = group.len() > 1 || point.is_some_and(|next| next.time != beat);
    point_command(target, beat, indexed.then_some(index - group.start), point)
}

fn append_changes(
    target: AutomationTarget,
    before: &[Point],
    after: &[Point],
    out: &mut Vec<Command>,
) -> bool {
    if !after.windows(2).all(|pair| pair[0].time <= pair[1].time) {
        return false;
    }
    // Delete from the end of a run so that earlier occurrences keep their indices.
    for group in beat_groups(before) {
        let beat = group[0].time;
        let retained = beat_group(after, beat).len();
        for i in (retained..group.len()).rev() {
            out.push(point_command(
                target,
                beat,
                (group.len() > 1).then_some(i),
                None,
            ));
        }
    }
    for group in beat_groups(after) {
        let beat = group[0].time;
        let previous = &before[beat_group(before, beat)];
        for (i, &point) in group.iter().enumerate() {
            if previous.get(i) != Some(&point) {
                out.push(point_command(
                    target,
                    beat,
                    (group.len() > 1).then_some(i),
                    Some(point),
                ));
            }
        }
    }
    true
}

fn interpolate(left: Point, right: Point, t: f64) -> f64 {
    let k = -8.0 * left.curve;
    let fraction = if k.abs() < 1e-6 {
        t
    } else {
        (k * t).exp_m1() / k.exp_m1()
    };
    left.value + (right.value - left.value) * fraction
}

fn lane_value(points: &[Point], time: f64) -> f64 {
    let next = points.partition_point(|point| point.time <= time);
    let left = points[next.saturating_sub(1)];
    if next == 0 || next == points.len() {
        return left.value;
    }
    let right = points[next];
    interpolate(left, right, (time - left.time) / (right.time - left.time))
}

fn segment_curve(points: &[Point], source_mid: f64, width: f64) -> f64 {
    let next = points.partition_point(|point| point.time <= source_mid);
    if next == 0 || next == points.len() {
        return 0.0;
    }
    let left = points[next - 1];
    (left.curve * width / (points[next].time - left.time)).clamp(-1.0, 1.0)
}

fn shift_automation(points: &[Point], source: [f64; 2], offset: f64) -> Option<Vec<Point>> {
    let [from, to] = source;
    let [start, end] = [from + offset, to + offset];
    if points.is_empty()
        || jump_beats(points).next().is_some()
        || offset == 0.0
        || from >= to
        || start < 0.0
        || end > 1e6
        || [from, to, start, end].iter().any(|beat| !beat.is_finite())
    {
        return None;
    }
    let source_has = |time| (from..=to).contains(&time);
    let destination_has = |time| (start..=end).contains(&time);
    if points
        .iter()
        .any(|p| destination_has(p.time) && !source_has(p.time))
    {
        return None;
    }
    let mut result: Vec<_> = points
        .iter()
        .copied()
        .filter(|p| !source_has(p.time) && !destination_has(p.time))
        .collect();
    let edge = |time| Point {
        time,
        value: lane_value(points, time),
        curve: 0.0,
    };
    for time in [from, to, start, end] {
        let overlaps_interior = (from < time && time < to) || (start < time && time < end);
        if !overlaps_interior {
            result.push(edge(time));
        }
    }
    // An automation lane has one value at each beat. Keep the boundary value and
    // place any moved discontinuity just inside the destination interval.
    let separation = ((end - start) / 8.0).min(1e-8);
    let dest_from = if from < start && start < to {
        start
    } else {
        start + separation
    };
    let dest_to = if from < end && end < to {
        end
    } else {
        end - separation
    };
    for time in [from, to] {
        let mut point = edge(time);
        point.time = (time + offset).clamp(dest_from, dest_to);
        result.push(point);
    }
    for mut point in points
        .iter()
        .copied()
        .filter(|p| from < p.time && p.time < to)
    {
        point.time = (point.time + offset).clamp(dest_from, dest_to);
        result.push(point);
    }
    result.sort_by(|a, b| a.time.total_cmp(&b.time));
    result.dedup_by(|a, b| a.time == b.time);
    for i in 0..result.len().saturating_sub(1) {
        let left = result[i].time;
        let right = result[i + 1].time;
        let mid = left + (right - left) / 2.0;
        result[i].curve = if !source_has(mid) && !destination_has(mid) {
            segment_curve(points, mid, right - left)
        } else if (dest_from..=dest_to).contains(&mid) {
            segment_curve(points, mid - offset, right - left)
        } else {
            0.0
        };
    }
    Some(result)
}

#[derive(Clone, Copy)]
struct Plot {
    time: [f64; 2],
    range: [f64; 2],
    height: f32,
    tone: Color32,
    cursor: Option<f64>,
}

fn point(time: f64, value: f64, curve: f64) -> Option<Point> {
    (time.is_finite() && value.is_finite() && curve.is_finite()).then_some(Point {
        time,
        value,
        curve,
    })
}

#[cfg(test)]
mod range_move_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;
    use serde_json::json;

    #[test]
    fn relocation_keeps_lane_values_outside_both_ranges_and_undo_restores_original() {
        let original = [
            Point {
                time: 0.0,
                value: 0.3,
                curve: 0.75,
            },
            Point {
                time: 1.5,
                value: 0.8,
                curve: -0.6,
            },
            Point {
                time: 2.5,
                value: 0.4,
                curve: 0.35,
            },
            Point {
                time: 6.0,
                value: 0.7,
                curve: -0.3,
            },
            Point {
                time: 9.0,
                value: 0.1,
                curve: 0.0,
            },
        ];
        let moved = shift_automation(&original, [1.0, 3.0], 2.5).unwrap();
        assert!(shift_automation(&original, [1.0, 3.0], 3.0).is_none());
        for tick in 0..=1000 {
            let time = f64::from(tick) / 100.0;
            if !(1.0..=3.0).contains(&time) && !(3.5..=5.5).contains(&time) {
                assert!(
                    (lane_value(&original, time) - lane_value(&moved, time)).abs() < 1e-9,
                    "beat {time}"
                );
            }
        }
        for time in [3.6, 3.8, 4.0, 4.2, 5.0, 5.2] {
            assert!((lane_value(&original, time - 2.5) - lane_value(&moved, time)).abs() < 1e-7);
        }
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        let points = original
            .iter()
            .map(|p| json!({"beat":p.time,"value":p.value,"curve":p.curve}))
            .collect::<Vec<_>>();
        manifest["tracks"] = json!([{"type":0,"automation":[{"target":0,"points":points}]}]);
        let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        let target = AutomationTarget::Volume { track };
        let mut edits = Vec::new();
        for point in original {
            if !moved.iter().any(|p| p.time == point.time) {
                edits.push(Command::SetAutomationPoint {
                    target,
                    beat: point.time,
                    point: None,
                });
            }
        }
        for point in &moved {
            if !original.contains(point) {
                edits.push(Command::SetAutomationPoint {
                    target,
                    beat: point.time,
                    point: Some(AutomationPoint {
                        value: point.value,
                        curve: point.curve,
                    }),
                });
            }
        }
        let before = session.document().manifest()["tracks"][0]["automation"].clone();
        session.apply(session.stamp(), &edits).unwrap();
        assert!(
            array(&session.document().manifest()["tracks"][0]["automation"][0]["points"])
                .iter()
                .any(|p| p["beat"] == 4.0 && p["value"] == 0.8)
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"],
            before
        );
    }
}
