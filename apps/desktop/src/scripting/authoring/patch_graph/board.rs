// SPDX-License-Identifier: AGPL-3.0-only
// Patch coordinates and gestures adapted from Nota DAW Team and contributors (2026).

use eframe::egui::{
    self, Align2, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use serde_json::json;
use std::collections::HashMap;

use super::{Editor, Graph, WireKind, theme};

const CARD: Vec2 = vec2(168., 44.);

#[derive(Default)]
pub(super) struct Board {
    view: Option<View>,
    pub(super) moving: Option<(String, Vec2)>,
    pub(super) reveal: bool,
}

struct View {
    center: Pos2,
    zoom: f32,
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

    pub(super) fn free_position(&self) -> Pos2 {
        let taken: Vec<_> = self
            .blocks()
            .iter()
            .enumerate()
            .map(|(i, b)| {
                Rect::from_min_size(self.position(b["id"].as_str().unwrap(), i), CARD).expand(4.)
            })
            .collect();
        (0..)
            .map(slot)
            .find(|&at| {
                !taken
                    .iter()
                    .any(|r| r.intersects(Rect::from_min_size(at, CARD)))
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
    pos2((index % 3) as f32 * 208., (index / 3) as f32 * 96.)
}

impl Editor {
    pub(super) fn board(&mut self, ui: &mut Ui, graph: &mut Graph) -> bool {
        let mut bounds = Rect::NOTHING;
        let cards: Vec<_> = graph
            .blocks()
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let id = b["id"].as_str().expect("checked block ID");
                let kind = b["type"].as_str().expect("checked block type");
                let at = graph.position(id, i);
                bounds = bounds.union(Rect::from_min_size(at, CARD));
                (id, kind, at)
            })
            .collect();
        if cards.is_empty() {
            self.board.view = None;
            return false;
        }
        let size = vec2(ui.available_width().max(1.), 232.);
        let fit = || View {
            center: bounds.center(),
            zoom: (size / bounds.expand(20.).size()).min_elem().clamp(0.3, 1.),
        };
        let view = self.board.view.get_or_insert_with(fit);
        if self.board.reveal {
            if let Some((_, _, at)) = cards
                .iter()
                .find(|(id, ..)| Some(*id) == self.selected.as_deref())
            {
                view.center = *at + CARD / 2.;
            }
            self.board.reveal = false;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Zoom out").clicked() {
                view.zoom = (view.zoom / 1.15).max(0.3);
            }
            if ui.button("Zoom in").clicked() {
                view.zoom = (view.zoom * 1.15).min(2.);
            }
            if ui.button("Fit all").clicked() {
                *view = fit();
            }
            ui.label(format!("{:.0}%", view.zoom * 100.));
        });
        let (area, background) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 4., theme::WELL);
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
        let mut rects = HashMap::new();
        for (id, kind, at) in cards {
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
            rects.insert(id, rect);
            if !area.intersects(rect) {
                continue;
            }
            let selected = self.selected.as_deref() == Some(id);
            let color = if selected {
                theme::AMBER
            } else if kind.starts_with("event.") {
                theme::GREEN
            } else {
                theme::SOLO
            };
            painter.rect(
                rect,
                4.,
                if selected {
                    theme::SELECTED
                } else {
                    theme::PANEL
                },
                Stroke::new(if selected { 2. } else { 1. }, color),
                StrokeKind::Inside,
            );
            painter.with_clip_rect(rect.shrink(2.)).text(
                rect.center(),
                Align2::CENTER_CENTER,
                &label,
                FontId::proportional((13. * zoom).max(7.)),
                theme::INK,
            );
            response
                .on_hover_text(format!("{id} · {kind}"))
                .on_hover_cursor(egui::CursorIcon::Grab);
        }
        for (from, to, kind) in graph.connections() {
            let (Some(a), Some(b)) = (rects.get(from.0), rects.get(to.0)) else {
                continue;
            };
            let event = kind == Some(WireKind::Event);
            let offset = vec2(0., if event { -6. } else { 6. }) * zoom;
            let start = a.right_center() + offset;
            let end = b.left_center() + offset;
            let arm = vec2(10. * zoom, 0.);
            let points = [start, start + arm, end - arm, end];
            let color = if event { theme::GREEN } else { theme::SOLO };
            let stroke = Stroke::new(1.5, color);
            let mut shapes = if event && start.distance(end) < 4096. {
                Shape::dashed_line(&points, stroke, 4., 3.)
            } else {
                vec![Shape::line(points.to_vec(), stroke)]
            };
            shapes.push(Shape::circle_filled(start, 3., color));
            shapes.push(Shape::circle_filled(end, 3., color));
            wires.extend(shapes);
        }
        painter.set(layer, Shape::Vec(wires));
        if let Some((id, at)) = moved {
            graph.place(&id, at);
            return true;
        }
        false
    }
}
