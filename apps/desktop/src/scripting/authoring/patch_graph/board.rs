// SPDX-License-Identifier: AGPL-3.0-only
// Patch coordinates and gestures adapted from Nota DAW Team and contributors (2026).

use crate::settings::loc;
use eframe::egui::{
    self, Align2, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use serde_json::json;
use std::collections::HashMap;

use super::{Arc, CallableTool, Editor, Graph, WireKind, block_ports, theme};

const CARD: Vec2 = vec2(168., 44.);

#[derive(Default)]
pub(super) struct Board {
    view: Option<View>,
    overview: bool,
    pub(super) moving: Option<(String, Vec2)>,
    pub(super) reveal: bool,
    pub(super) last_area: Option<Rect>,
}

struct View {
    center: Pos2,
    zoom: f32,
}

impl Board {
    pub(super) fn center(&self) -> Pos2 {
        self.view.as_ref().map_or(Pos2::ZERO, |view| view.center)
    }

    pub(super) fn screen_to_board(&self, pos: Pos2) -> Option<Pos2> {
        let area = self.last_area?;
        if !area.contains(pos) {
            return None;
        }
        let view = self.view.as_ref()?;
        Some(view.center + (pos - area.center()) / view.zoom)
    }
}

impl Graph {
    fn position(&self, id: &str, index: usize) -> Pos2 {
        let coords = &self.0["layout"][id];
        if let (Some(x), Some(y)) = (coords[0].as_f64(), coords[1].as_f64())
            && x.abs() <= 1e6
            && y.abs() <= 1e6
        {
            return pos2(x as f32, y as f32);
        }
        slot(index)
    }

    pub(super) fn free_position(&self, kind: &str, tools: &[Arc<CallableTool>]) -> Pos2 {
        let size = Ports::new(kind, tools).size();
        let taken: Vec<_> = self
            .blocks()
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let at = self.position(b["id"].as_str().expect("checked ID"), i);
                let ports = Ports::new(b["type"].as_str().expect("checked type"), tools);
                Rect::from_min_size(at, ports.size()).expand(4.)
            })
            .collect();
        (0..)
            .map(slot)
            .find(|&at| {
                !taken
                    .iter()
                    .any(|r| r.intersects(Rect::from_min_size(at, size)))
            })
            .unwrap()
    }

    pub(super) fn place(&mut self, id: &str, at: Pos2) {
        let coords = &mut self.0["layout"][id];
        let x = at.x.round() as i32;
        let y = at.y.round() as i32;
        if coords.as_array().is_some_and(|a| a.len() >= 2) {
            coords[0] = json!(x);
            coords[1] = json!(y);
        } else {
            *coords = json!([x, y]);
        }
    }
}

fn slot(index: usize) -> Pos2 {
    pos2((index % 3) as f32 * 208., (index / 3) as f32 * 132.)
}

impl Editor {
    pub(super) fn board(
        &mut self,
        ui: &mut Ui,
        graph: &mut Graph,
        tools: &[Arc<CallableTool>],
    ) -> bool {
        let mut bounds = Rect::NOTHING;
        let wired_paths: std::collections::HashSet<_> = graph
            .wires()
            .iter()
            .filter_map(|wire| wire["to"].as_str()?.strip_suffix(".path"))
            .collect();
        let cards: Vec<_> = graph
            .blocks()
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let id = b["id"].as_str().expect("checked block ID");
                let kind = b["type"].as_str().expect("checked block type");
                let at = graph.position(id, i);
                let mut ports = Ports::new(kind, tools);
                if kind == "value.get" && wired_paths.contains(id) {
                    ports.inputs.push(("path", WireKind::Value));
                }
                bounds = bounds.union(Rect::from_min_size(at, ports.size()));
                (id, kind, at, ports)
            })
            .collect();
        if cards.is_empty() {
            self.board.view = None;
            let height = if self.window_open {
                ui.available_height().max(232.)
            } else {
                232.
            };
            let size = vec2(ui.available_width().max(1.), height);
            let (area, _) = ui.allocate_exact_size(size, Sense::click_and_drag());
            ui.painter_at(area).rect_filled(area, 4., theme::WELL);
            self.board.last_area = Some(area);
            self.board.view = Some(View {
                center: Pos2::ZERO,
                zoom: 1.,
            });
            return false;
        }
        let height = if self.window_open {
            ui.available_height().max(232.)
        } else {
            232.
        };
        let size = vec2(ui.available_width().max(1.), height);
        let fit = || View {
            center: bounds.center(),
            zoom: (size / bounds.expand(20.).size()).min_elem().clamp(0.3, 1.),
        };
        let view = self.board.view.get_or_insert_with(fit);
        if self.board.reveal {
            if let Some((_, _, at, _)) = cards
                .iter()
                .find(|(id, ..)| Some(*id) == self.selected.as_deref())
            {
                view.center = *at + CARD / 2.;
            }
            self.board.reveal = false;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(loc("Zoom out")).clicked() {
                view.zoom = (view.zoom / 1.15).max(0.3);
            }
            if ui.button(loc("Zoom in")).clicked() {
                view.zoom = (view.zoom * 1.15).min(2.);
            }
            if ui.button(loc("Fit all")).clicked() {
                *view = fit();
            }
            ui.toggle_value(&mut self.board.overview, loc("Overview"));
            ui.label(format!("{:.0}%", view.zoom * 100.));
        });
        let (area, background) = ui.allocate_exact_size(size, Sense::click_and_drag());
        self.board.last_area = Some(area);
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 4., theme::role("SurfaceDeep"));
        view.center -= background.drag_delta() / view.zoom;
        if background.contains_pointer()
            && let Some(mouse) = ui.input(|i| i.pointer.hover_pos())
        {
            let old = view.zoom;
            view.zoom = (old * ui.input(|i| i.zoom_delta())).clamp(0.3, 2.);
            view.center += (mouse - area.center()) * (1. / old - 1. / view.zoom);
        }
        let zoom = view.zoom;
        let screen = |at: Pos2| area.center() + (at - view.center) * zoom;
        let layer = painter.add(Shape::Noop);
        let mut wires = Vec::new();
        let mut moved = None;
        let mut sockets = HashMap::new();
        let mut target = None;
        let mut boxes = Vec::new();
        for (id, kind, at, ports) in cards {
            let mut rect = Rect::from_min_size(screen(at), CARD * zoom);
            let response = ui.interact(
                rect.intersect(area),
                ui.id().with(("patch-card", id)),
                Sense::click_and_drag(),
            );
            let label = format!("{id}\n{kind}");
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &label)
            });
            if response.clicked() || response.drag_started() {
                if self.selected.as_deref() != Some(id) {
                    self.field = None;
                }
                self.selected = Some(id.into());
                self.selected_wire = None;
            }
            if let Some(delta) = response.total_drag_delta() {
                self.board.moving = Some((id.into(), delta / zoom));
            }
            if let Some((dragged, delta)) = &self.board.moving
                && id == dragged
            {
                rect = rect.translate(*delta * zoom);
                if response.drag_stopped() {
                    moved = Some((id.to_owned(), at + *delta));
                    self.board.moving = None;
                }
            }
            let body = Rect::from_min_size(rect.min, ports.size() * zoom);
            let selected = self.selected.as_deref() == Some(id);
            let error = self.block_errors.get(id).or_else(|| {
                self.preview
                    .as_ref()
                    .and_then(|check| check.as_ref().err())
                    .filter(|reason| {
                        reason.starts_with(&format!("script rejected: patch block {id:?}:"))
                    })
            });
            let failed = error.is_some() || self.failed.as_deref() == Some(id);
            let event = kind.starts_with("event.");
            let plain = ["logic.", "value.", "list."]
                .iter()
                .any(|family| kind.starts_with(family));
            // PatchBox.cs:169, PatchEditor.cs:372-374, PatchMap.cs:63
            let color = if failed {
                theme::role("Danger")
            } else if selected || event {
                theme::role("Accent")
            } else if plain {
                theme::role("TextTertiary")
            } else {
                theme::role("Steel")
            };
            if self.board.overview {
                let color = if failed || selected {
                    color
                } else {
                    theme::role("KnobCap")
                };
                boxes.push((Rect::from_min_size(at, ports.size()), color));
            }
            if area.intersects(body) {
                painter.rect(
                    body,
                    4.,
                    theme::role("SurfaceRaised"),
                    Stroke::new(if selected || failed { 2. } else { 1. }, color),
                    StrokeKind::Inside,
                );
                painter.rect_filled(
                    rect.shrink(2.),
                    3.,
                    // PatchBox.cs:66-71
                    if event {
                        theme::role("Accent").gamma_multiply_u8(41)
                    } else if plain {
                        theme::role("DeviceHeader")
                    } else {
                        theme::role("Steel").gamma_multiply_u8(61)
                    },
                );
                painter.with_clip_rect(rect.shrink(2.)).text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    &label,
                    FontId::proportional((13. * zoom).max(7.)),
                    theme::role("TextPrimary"),
                );
                response
                    .on_hover_text(error.cloned().unwrap_or_else(|| format!("{id} · {kind}")))
                    .on_hover_cursor(egui::CursorIcon::Grab);
            }
            for (output, rows) in [
                (false, ports.inputs.as_slice()),
                (true, ports.outputs.as_slice()),
            ] {
                for (row, &(name, wire)) in rows.iter().enumerate() {
                    let pos = pos2(
                        if output { body.right() } else { body.left() },
                        rect.bottom() + (row as f32 + 0.5) * ROW * zoom,
                    );
                    sockets.insert((id, name, wire, output), pos);
                    if !area.contains(pos) {
                        continue;
                    }
                    let color = theme::role("TextSecondary");
                    let radius = (3.5 * zoom).max(2.);
                    // PatchBox.cs:340-341
                    let fill = theme::role("Panel");
                    let outline = Stroke::new(1.2, color);
                    if wire == WireKind::Event {
                        painter.rect(
                            Rect::from_center_size(pos, Vec2::splat(radius * 2.)),
                            0.,
                            fill,
                            outline,
                            StrokeKind::Inside,
                        );
                    } else {
                        painter.add(Shape::convex_polygon(
                            vec![
                                pos + vec2(-radius, 0.),
                                pos + vec2(0., -radius),
                                pos + vec2(radius, 0.),
                                pos + vec2(0., radius),
                            ],
                            fill,
                            outline,
                        ));
                    }
                    let (dir, align, side) = if output {
                        (-1., Align2::RIGHT_CENTER, "output")
                    } else {
                        (1., Align2::LEFT_CENTER, "input")
                    };
                    let hit = Rect::from_center_size(
                        pos + vec2(dir * body.width() * 0.2, 0.),
                        vec2(body.width() * 0.4 + 12., ROW * zoom),
                    );
                    let response = ui.interact(
                        hit.intersect(area),
                        ui.id().with((id, side, row)),
                        Sense::click_and_drag(),
                    );
                    let tip = format!("{id}.{name} {side}");
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            response.enabled(),
                            &tip,
                        )
                    });
                    if zoom >= 0.55 {
                        painter.with_clip_rect(hit).text(
                            pos + vec2(dir * (radius + 4.), 0.),
                            align,
                            name,
                            FontId::proportional(11. * zoom),
                            if response.hovered() {
                                theme::role("TextPrimary")
                            } else {
                                color
                            },
                        );
                    }
                    if !output
                        && wire == WireKind::Value
                        && self.output.is_none()
                        && response.clicked()
                    {
                        self.selected = Some(id.into());
                        self.field = None;
                        if !graph
                            .connections()
                            .any(|(_, to, k)| to == (id, name) && k == Some(wire))
                        {
                            self.field = Some(Self::field_text(
                                graph.block(id).expect("visible block"),
                                name,
                                tools,
                            ));
                        }
                    } else if output && (response.clicked() || response.drag_started()) {
                        self.output = Some((id.into(), ports.outputs[row].0));
                        self.selected = Some(id.into());
                        self.field = None;
                        self.error = None;
                    } else if !output
                        && self.output.is_some()
                        && (response.clicked()
                            || response.contains_pointer()
                                && ui.input(|i| i.pointer.primary_released()))
                    {
                        target = Some((id, name, wire));
                    }
                    response
                        .on_hover_text(tip)
                        .on_hover_cursor(egui::CursorIcon::Crosshair);
                }
            }
        }
        let mut wire_hits = Vec::new();
        for (from, to, kind) in graph.connections() {
            let Some(kind) = kind else { continue };
            if let (Some(&a), Some(&b)) = (
                sockets.get(&(from.0, from.1, kind, true)),
                sockets.get(&(to.0, to.1, kind, false)),
            ) {
                let id = (
                    from.0.to_owned(),
                    from.1.to_owned(),
                    to.0.to_owned(),
                    to.1.to_owned(),
                );
                let selected = self.selected_wire.as_ref() == Some(&id);
                let points = wire_points(a, b, zoom);
                wire_hits.push((id, points));
                wires.extend(wire_styled(points, kind, selected));
            }
        }
        // Nota.App/Scripting/PatchBoard.cs 268-281: clicking within 5 px of a wire selects it.
        if background.clicked()
            && let Some(click) = background.interact_pointer_pos()
        {
            if let Some((hit, _)) = wire_hits
                .into_iter()
                .filter_map(|(id, points)| {
                    let distance = polyline_distance(&points, click);
                    (distance < 5.0).then_some((id, distance))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
            {
                self.selected = None;
                self.field = None;
                self.selected_wire = Some(hit);
            } else {
                self.selected_wire = None;
            }
        }
        if let Some((origin, port)) = &self.output {
            if let Some((id, input, kind)) = target {
                let id = id.to_owned();
                let input = input.to_owned();
                self.selected = Some(id.clone());
                self.field = None;
                match graph.connect((origin, port), (&id, &input), kind, tools) {
                    Ok(()) => {
                        self.output = None;
                        return true;
                    }
                    Err(reason) => self.error = Some(reason),
                }
            } else if let Some(mouse) = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|p| area.contains(*p))
            {
                for kind in [WireKind::Event, WireKind::Value] {
                    if let Some(&start) = sockets.get(&(origin.as_str(), *port, kind, true)) {
                        let ink = theme::role("AccentBright");
                        wires.extend(wire(start, mouse, kind, ink, zoom));
                    }
                }
            }
        }
        painter.set(layer, Shape::Vec(wires));
        if self.board.overview {
            view.overview(ui, size, bounds, &boxes);
        }
        if let Some((id, at)) = moved {
            graph.place(&id, at);
            return true;
        }
        false
    }
}

impl View {
    fn overview(&mut self, ui: &mut Ui, size: Vec2, bounds: Rect, boxes: &[(Rect, egui::Color32)]) {
        let viewport = Rect::from_center_size(self.center, size / self.zoom);
        let world = bounds.union(viewport).expand(40.);
        let (area, response) = ui.allocate_exact_size(vec2(168., 104.), Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                response.enabled(),
                loc("Patch overview"),
            )
        });
        let scale = (area.shrink(4.).size() / world.size()).min_elem();
        let project = |r: Rect| {
            Rect::from_center_size(
                area.center() + (r.center() - world.center()) * scale,
                r.size() * scale,
            )
        };
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 4., theme::role("Panel"));
        for &(rect, color) in boxes {
            painter.rect_filled(project(rect), 1.5, color);
        }
        painter.rect_stroke(
            project(viewport),
            0.,
            Stroke::new(1., theme::role("TextTertiary")),
            StrokeKind::Inside,
        );
        if (response.clicked() || response.dragged())
            && let Some(mouse) = response.interact_pointer_pos()
        {
            self.center = world.center() + (mouse - area.center()) / scale;
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
}

const ROW: f32 = 17.;

struct Ports<'a> {
    inputs: Vec<(&'a str, WireKind)>,
    outputs: Vec<(&'static str, WireKind)>,
}

impl<'a> Ports<'a> {
    fn new(kind: &str, tools: &'a [Arc<CallableTool>]) -> Self {
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        if let Some((ports, fields)) = block_ports(kind, tools) {
            if ports.event_input {
                inputs.push(("run", WireKind::Event));
            }
            inputs.extend(fields.into_iter().map(|p| (p, WireKind::Value)));
            outputs.extend(ports.event_outputs.iter().map(|&p| (p, WireKind::Event)));
            outputs.extend(ports.value_outputs.iter().map(|&p| (p, WireKind::Value)));
        }
        Self { inputs, outputs }
    }

    fn size(&self) -> Vec2 {
        CARD + vec2(
            0.,
            ROW * self.inputs.len().max(self.outputs.len()) as f32 + 4.,
        )
    }
}

fn wire_points(start: Pos2, end: Pos2, zoom: f32) -> [Pos2; 4] {
    let arm = vec2(10. * zoom, 0.);
    [start, start + arm, end - arm, end]
}

fn wire(start: Pos2, end: Pos2, kind: WireKind, ink: egui::Color32, zoom: f32) -> Vec<Shape> {
    wire_shape(wire_points(start, end, zoom), kind, 1.5, ink)
}

fn wire_styled(points: [Pos2; 4], kind: WireKind, selected: bool) -> Vec<Shape> {
    let width = if selected { 2.5 } else { 1.5 };
    let color = theme::role(if selected { "Accent" } else { "TextTertiary" });
    wire_shape(points, kind, width, color)
}

fn wire_shape(points: [Pos2; 4], kind: WireKind, width: f32, color: egui::Color32) -> Vec<Shape> {
    if kind == WireKind::Event {
        let dash = (points[0].distance(points[3]) / 200.).max(4.);
        Shape::dashed_line(&points, Stroke::new(width, color), dash, dash * 0.75)
    } else {
        vec![Shape::line(points.to_vec(), Stroke::new(width, color))]
    }
}

fn polyline_distance(points: &[Pos2], p: Pos2) -> f32 {
    points
        .windows(2)
        .map(|seg| segment_distance(seg[0], seg[1], p))
        .fold(f32::INFINITY, f32::min)
}

fn segment_distance(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq <= f32::EPSILON {
        return a.distance(p);
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    (a + ab * t).distance(p)
}
