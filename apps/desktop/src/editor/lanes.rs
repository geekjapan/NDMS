// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    Align2, Color32, Pos2, Rect, Sense, Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use ndms_session::{
    AutomationPoint, AutomationTarget, Command, ExpressionDimension, NoteId, Stamp,
};
use serde_json::Value;

use super::{SelectedClip, array, numeric_edit, source_length};
use crate::theme::*;

#[derive(Default)]
pub(super) struct Lanes {
    expression: usize,
    controller: Option<u16>,
    pan: bool,
    automation_range: Option<[f64; 2]>,
    shift: f64,
    graph_drag: Option<(Graph, Stamp, Point)>,
    collision: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Graph {
    Expression,
    Controller,
    Automation,
}

#[derive(Clone, Copy)]
struct Point {
    time: f64,
    value: f64,
    curve: f64,
}

enum PointEdit {
    Set { old: Option<Point>, new: Point },
    Delete(Point),
}

impl Lanes {
    pub(super) fn expression(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        note: Option<(NoteId, &Value)>,
        out: &mut Vec<Command>,
    ) {
        const DIMENSIONS: [(ExpressionDimension, &str, &str, [f64; 2]); 3] = [
            (ExpressionDimension::Bend, "Bend", "bend", [-96.0, 96.0]),
            (
                ExpressionDimension::Pressure,
                "Pressure",
                "pressure",
                [0.0, 1.0],
            ),
            (ExpressionDimension::Slide, "Slide", "slide", [0.0, 1.0]),
        ];
        ui.horizontal_wrapped(|ui| {
            for (index, (_, label, _, _)) in DIMENSIONS.iter().enumerate() {
                ui.selectable_value(&mut self.expression, index, *label);
            }
            if let Some((_, data)) = note {
                ui.label(secondary(format!(
                    "{} expression",
                    super::note_name(super::number(&data["pitch"], 60.0) as u8)
                )));
            }
        });
        let height = (ui.available_height() / 2.0 - 15.0).clamp(42.0, 150.0);
        let (dimension, label, field, range) = DIMENSIONS[self.expression];
        if let Some((note, data)) = note {
            let mut points: Vec<_> = array(&data["mpe"][field])
                .chunks_exact(2)
                .filter_map(|pair| point(pair[0].as_f64()?, pair[1].as_f64()?, 0.0))
                .collect();
            let span = super::number(&data["length"], 1.0).max(0.001);
            let geometry = Plot {
                time: [0.0, span],
                range,
                height,
                tone: SOLO,
            };
            if let Some(edit) = self.graph(
                ui,
                target,
                Graph::Expression,
                label,
                geometry,
                &points,
                None,
            ) {
                let old = match edit {
                    PointEdit::Set { old, .. } => old,
                    PointEdit::Delete(old) => Some(old),
                };
                if let Some(old) = old {
                    points.retain(|point| point.time != old.time);
                }
                if let PointEdit::Set { new, .. } = edit {
                    points.retain(|point| point.time != new.time);
                    points.push(new);
                }
                points.sort_by(|a, b| a.time.total_cmp(&b.time));
                out.push(Command::SetNoteExpression {
                    note,
                    dimension,
                    points: points.into_iter().map(|p| [p.time, p.value]).collect(),
                });
            }
        } else {
            ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
                ui.label(secondary(
                    "Select a note in the piano roll to edit per-note expression.",
                ));
            });
        }

        let mut controller = self.controller.unwrap_or(74);
        ui.horizontal_wrapped(|ui| {
            if let Some(value) = numeric_edit(ui, "CC", f64::from(controller), 64.0..=129.0, 1.0) {
                controller = value.round() as u16;
                self.controller = Some(controller);
                self.graph_drag = None;
            }
            ui.label(secondary(match controller {
                64 => "Sustain",
                74 => "Timbre",
                128 => "Pitch bend",
                129 => "Channel pressure",
                _ => "Channel 1",
            }));
        });
        let points = array(&target.data["controllers"])
            .iter()
            .find(|lane| {
                lane["ctl"].as_u64() == Some(u64::from(controller))
                    && lane["channel"].as_u64().unwrap_or(1) <= 1
            })
            .map_or_else(Vec::new, |lane| {
                array(&lane["beats"])
                    .iter()
                    .zip(array(&lane["values"]))
                    .enumerate()
                    .filter_map(|(i, (beat, value))| {
                        point(
                            beat.as_f64()?,
                            value.as_f64()?,
                            super::number(&lane["curves"][i], 0.0),
                        )
                    })
                    .collect()
            });
        let geometry = Plot {
            time: [0.0, source_length(target)],
            range: [if controller == 128 { -1.0 } else { 0.0 }, 1.0],
            height,
            tone: GREEN,
        };
        if let Some(edit) = self.graph(
            ui,
            target,
            Graph::Controller,
            "Controller",
            geometry,
            &points,
            None,
        ) {
            match edit {
                PointEdit::Delete(old) => out.push(Command::SetControllerPoint {
                    clip: target.id,
                    controller,
                    beat: old.time,
                    value: None,
                }),
                PointEdit::Set { old, new } => {
                    if let Some(old) = old.filter(|old| old.time != new.time) {
                        out.push(Command::SetControllerPoint {
                            clip: target.id,
                            controller,
                            beat: old.time,
                            value: None,
                        });
                    }
                    out.push(Command::SetControllerPoint {
                        clip: target.id,
                        controller,
                        beat: new.time,
                        value: Some(new.value),
                    });
                }
            }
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
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_value(&mut self.pan, false, "Volume")
                .changed()
                || ui.selectable_value(&mut self.pan, true, "Pan").changed()
            {
                self.graph_drag = None;
            }
            if let Some(value) = numeric_edit(ui, "From", range[0], 0.0..=range[1], 0.125) {
                range[0] = value;
            }
            if let Some(value) = numeric_edit(ui, "To", range[1], range[0]..=1e6, 0.125) {
                range[1] = value;
            }
            if let Some(value) = numeric_edit(ui, "Move by", self.shift, -range[0]..=1e6, 0.125) {
                self.shift = value;
            }
        });
        self.automation_range = Some(range);
        let track = target.track.id;
        let target_id = if self.pan {
            AutomationTarget::Pan { track }
        } else {
            AutomationTarget::Volume { track }
        };
        let mut points = array(&target.track_data["automation"])
            .iter()
            .find(|lane| lane["target"].as_i64().unwrap_or(0) == i64::from(self.pan))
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
            .add_enabled(moving, eframe::egui::Button::new("Move automation range"))
            .clicked()
        {
            let outside = points.iter().filter(|p| !selected(p)).collect::<Vec<_>>();
            self.collision = points.iter().filter(|p| selected(p)).any(|p| {
                let destination = p.time + self.shift;
                !(0.0..=1e6).contains(&destination)
                    || outside
                        .iter()
                        .any(|old| (old.time - destination).abs() < 1e-9)
            });
            if !self.collision {
                for point in points.iter().filter(|p| selected(p)) {
                    out.push(set(point.time, None));
                }
                for point in points.iter().filter(|p| selected(p)) {
                    out.push(set(
                        point.time + self.shift,
                        Some(AutomationPoint {
                            value: point.value,
                            curve: point.curve,
                        }),
                    ));
                }
                self.automation_range = Some([range[0] + self.shift, range[1] + self.shift]);
                self.shift = 0.0;
            }
        }
        if self.collision {
            ui.colored_label(
                DANGER,
                "The destination collides with an existing breakpoint or starts before zero.",
            );
        }
        let time = [start.min(range[0]), end.max(range[1])];
        let value_range = if self.pan { [-1.0, 1.0] } else { [0.0, 1.5] };
        let geometry = Plot {
            time,
            range: value_range,
            height: ui.available_height().clamp(48.0, 250.0),
            tone: AMBER,
        };
        if let Some(edit) = self.graph(
            ui,
            target,
            Graph::Automation,
            "Track automation",
            geometry,
            &points,
            Some(range),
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
        selection: Option<[f64; 2]>,
    ) -> Option<PointEdit> {
        let (area, response) = ui.allocate_exact_size(
            vec2(ui.available_width(), plot.height),
            Sense::click_and_drag(),
        );
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, label));
        let response = response.on_hover_text(format!(
            "{label} · Click to add, drag a breakpoint to move, right-click to delete"
        ));
        let rect = area.shrink2(vec2(6.0, 4.0));
        let painter = ui.painter().with_clip_rect(area);
        painter.rect_filled(area, 3.0, WELL);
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
            Point {
                time: ((beat * 1024.0).round() / 1024.0).clamp(plot.time[0], plot.time[1]),
                value: plot.range[0] + y * (plot.range[1] - plot.range[0]),
                curve,
            }
        };
        if let Some([from, to]) = selection {
            let x = |time| {
                screen(Point {
                    time,
                    value: 0.0,
                    curve: 0.0,
                })
                .x
            };
            painter.rect_filled(
                Rect::from_min_max(pos2(x(from), rect.top()), pos2(x(to), rect.bottom())),
                0.0,
                AMBER_WELL,
            );
        }
        painter.hline(rect.x_range(), rect.center().y, Stroke::new(1.0, GRID));
        for pair in points.windows(2) {
            painter.line_segment(
                [screen(pair[0]), screen(pair[1])],
                Stroke::new(1.5, plot.tone),
            );
        }
        for point in points {
            painter.circle_filled(screen(*point), 3.0, plot.tone);
        }
        painter.text(
            area.right_top() - vec2(6.0, -2.0),
            Align2::RIGHT_TOP,
            label,
            readable(10.0),
            MUTED,
        );
        let nearby = |pointer: Pos2| {
            points
                .iter()
                .copied()
                .find(|point| screen(*point).distance(pointer) <= 7.0)
        };
        let stamp = target.session.stamp();
        let primary = eframe::egui::PointerButton::Primary;
        if response.drag_started_by(primary)
            && let Some(point) = ui.input(|i| i.pointer.press_origin()).and_then(nearby)
        {
            self.graph_drag = Some((id, stamp, point));
        }
        if let Some((_, _, old)) = self
            .graph_drag
            .filter(|(active, revision, _)| *active == id && *revision == stamp)
            && let Some(pointer) = ui.input(|i| i.pointer.latest_pos())
        {
            let new = location(pointer, old.curve);
            painter.line_segment([screen(old), screen(new)], Stroke::new(1.0, INK));
            painter.circle_filled(screen(new), 4.0, INK);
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

#[derive(Clone, Copy)]
struct Plot {
    time: [f64; 2],
    range: [f64; 2],
    height: f32,
    tone: Color32,
}

fn point(time: f64, value: f64, curve: f64) -> Option<Point> {
    (time.is_finite() && value.is_finite() && curve.is_finite()).then_some(Point {
        time,
        value,
        curve,
    })
}
