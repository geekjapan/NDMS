// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PianoRollView.DrawExpression at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::editor::{RollGeometry, clip_set::VisibleNote};
use eframe::egui::{Mesh, Painter, Shape};

impl Lanes {
    // Nota BendLaneRange uses the chosen range as a floor and allows for rounding
    // of recorded semitone values at the boundary.
    pub(super) fn bend_scale(
        &mut self,
        ui: &mut Ui,
        clip: Option<ndms_session::ClipId>,
        peak: f64,
    ) -> f64 {
        const RANGES: [f64; 7] = [0.5, 1., 2., 12., 24., 48., 96.];
        let minimum = self.bend_ranges.get(&clip).copied().unwrap_or(2.).max(peak);
        let shown = RANGES
            .into_iter()
            .find(|r| r + 0.001 >= minimum)
            .unwrap_or(96.);
        ui.menu_button(format!("±{shown} st"), |ui| {
            for range in RANGES {
                if ui
                    .add_enabled(
                        range + 0.001 >= peak,
                        eframe::egui::Button::selectable(shown == range, format!("±{range} st")),
                    )
                    .clicked()
                {
                    self.bend_ranges.insert(clip, range);
                    ui.close();
                }
            }
        });
        shown
    }
}

impl VisibleNote<'_> {
    pub(in crate::editor) fn paint_expression(
        self,
        painter: &Painter,
        grid: RollGeometry<'_>,
        selected: bool,
        preview: Option<&ExpressionPreview>,
    ) {
        let mpe = &self.note.data()["mpe"];
        if mpe.is_null() && preview.is_none() || !self.rect.is_positive() {
            return;
        }

        // A loop slice or the viewport may conceal the onset. Keep the curve anchored
        // to the original note and clip the drawing to this occurrence.
        let note = self.note.note;
        let start = note.start + self.offset;
        let full = grid.note_rect(start, note.end + self.offset, note.pitch as u8);
        let clip = if self.rect.x_range() == full.x_range() {
            grid.canvas
        } else {
            Rect::from_x_y_ranges(self.rect.x_range(), grid.canvas.y_range())
        };
        let painter = painter.with_clip_rect(clip);
        let curve = |key: &str, y: &dyn Fn(f32) -> f32| {
            let mut points = Vec::new();
            let mut add = |time: f64, value: f64| {
                let x = grid.x(start + time).clamp(full.left(), full.right());
                let y = y(value as f32);
                if points.is_empty() && x > full.left() {
                    points.push(pos2(full.left(), y));
                }
                points.push(pos2(x, y));
            };
            if let Some(draft) = preview.filter(|p| p.field == key) {
                for p in &draft.points {
                    add(p.time, p.value);
                }
            } else {
                for pair in array(&mpe[key]).chunks_exact(2) {
                    if let (Some(time), Some(value)) = (pair[0].as_f64(), pair[1].as_f64()) {
                        add(time, value);
                    }
                }
            }
            if let Some(last) = points.last()
                && last.x < full.right()
            {
                points.push(pos2(full.right(), last.y));
            }
            points
        };

        let pressure = curve("pressure", &|v| {
            full.bottom() - v.clamp(0., 1.) * (full.height() - 1.)
        });
        if pressure.len() > 1 {
            let mut shade = Mesh::default();
            shade.reserve_vertices(pressure.len() * 2);
            shade.reserve_triangles((pressure.len() - 1) * 2);
            let color = themed(WELL).gamma_multiply(0.4);
            for top in pressure {
                let i = shade.vertices.len() as u32;
                shade.colored_vertex(top, color);
                shade.colored_vertex(pos2(top.x, full.bottom()), color);
                if i > 0 {
                    shade.add_triangle(i - 2, i - 1, i);
                    shade.add_triangle(i, i - 1, i + 1);
                }
            }
            painter.add(shade);
        }

        let bend = curve("bend", &|v| {
            full.center().y - v.clamp(-96., 96.) * grid.row_height
        });
        if bend.len() > 1 {
            let line = |points, color| Shape::line(points, Stroke::new(1.25, color));
            if selected {
                painter.add(line(bend.clone(), themed(AMBER)));
                painter
                    .with_clip_rect(self.rect)
                    .add(line(bend, themed(BASE)));
            } else {
                painter.add(line(bend, themed(INK)));
            }
        }
    }
}
