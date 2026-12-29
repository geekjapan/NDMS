// SPDX-License-Identifier: AGPL-3.0-only
// Region brackets follow AudioClipEditorView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::editor) struct Window {
    pub start: f64,
    pub end: f64,
    pub total: f64,
    pub reversed: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Edge {
    Start,
    End,
}

impl Window {
    pub(in crate::editor) fn mirror(self, at: f64) -> f64 {
        if self.reversed { self.total - at } else { at }
    }

    pub(in crate::editor) fn played_start(self) -> f64 {
        if self.reversed {
            self.total - self.end
        } else {
            self.start
        }
    }

    fn x(self, axis: view::Axis, at: f64) -> f32 {
        axis.x(self.mirror(at))
    }

    fn hit(self, axis: view::Axis, top: f32, pointer: Pos2) -> Option<Edge> {
        if pointer.y < top + TIME_HEADER {
            return None;
        }
        let start = (pointer.x - self.x(axis, self.start)).abs();
        let end = (pointer.x - self.x(axis, self.end)).abs();
        (start.min(end) <= GRAB).then_some(if start <= end { Edge::Start } else { Edge::End })
    }

    pub(in crate::editor) fn paint(self, painter: &egui::Painter, area: Rect, axis: view::Axis) {
        let a = self.x(axis, self.start);
        let b = self.x(axis, self.end);
        for (x, edge, direction) in [(a.min(b), area.left(), 1.), (a.max(b), area.right(), -1.)] {
            let inactive = Rect::from_x_y_ranges(edge.min(x)..=edge.max(x), area.y_range());
            painter.rect_filled(inactive, 0., egui::Color32::from_black_alpha(120));
            let stroke = Stroke::new(1.5, INK);
            painter.vline(x, area.y_range(), stroke);
            let tip = x + direction * 7.;
            for y in [area.top() + 1., area.bottom() - 1.] {
                painter.hline(x.min(tip)..=x.max(tip), y, stroke);
            }
        }
    }

    fn dragged(mut self, edge: Edge, at: f64, min_length: f64) -> Self {
        let gap = min_length.min(self.end - self.start);
        match edge {
            Edge::Start => self.start = at.clamp(0., (self.end - gap).max(0.)),
            Edge::End => self.end = at.clamp((self.start + gap).min(self.total), self.total),
        }
        self
    }
}

impl AudioTools {
    pub(in crate::editor) fn trim(
        &mut self,
        response: &Response,
        target: SelectedClip<'_>,
        window: &mut Window,
        axis: view::Axis,
        grid: Option<EditGrid<'_>>,
        enabled: bool,
    ) -> bool {
        let stamp = target.session.stamp();
        let (pressed, down, alt, cancel) = response.ctx.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.modifiers.alt,
                !i.focused || i.key_pressed(Key::Escape),
            )
        });
        if !enabled
            || cancel
            || !response.enabled()
            || !matches!(self.primary, Tool::Select | Tool::Draw)
            || self.trim.is_some_and(|(owner, _)| owner != stamp)
        {
            self.trim = None;
            return false;
        }
        let hot = response
            .hover_pos()
            .and_then(|pos| window.hit(axis, response.rect.top(), pos));
        if pressed {
            self.trim = hot
                .filter(|_| response.is_pointer_button_down_on() || response.clicked())
                .map(|edge| (stamp, edge));
        }
        if self.trim.is_some() || hot.is_some() {
            response
                .ctx
                .set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let Some((_, edge)) = self.trim else {
            return false;
        };
        let release = primary_release(response);
        if !down || release.is_some() {
            self.trim = None;
        }
        if (response.dragged_by(PointerButton::Primary)
            || response.drag_stopped_by(PointerButton::Primary))
            && let Some((pos, free)) = release
                .map(|(pos, mods)| (pos, mods.alt))
                .or_else(|| response.interact_pointer_pos().map(|pos| (pos, alt)))
        {
            let at = window.mirror(axis.at(pos.x));
            if let Some(grid) = grid {
                let origin = target.clip.start;
                let (beat, minimum) = if grid.settings.snap && !free {
                    (grid.snap(origin + at) - origin, grid.step(origin).max(1e-4))
                } else {
                    (at, 1e-4)
                };
                if let Some([first, last]) =
                    ndms_session::ClipWarp::edit_bounds(target.data, window.total)
                {
                    *window = window.dragged(edge, beat.clamp(first, last), minimum);
                }
            } else {
                let length = match edge {
                    Edge::Start => window.end - at,
                    Edge::End => at - window.start,
                };
                let length = length.round().max(256.0_f64.min(window.end - window.start));
                match edge {
                    Edge::Start => window.start = window.end - length.min(window.end.floor()),
                    Edge::End => {
                        window.end =
                            window.start + length.min((window.total - window.start).floor())
                    }
                }
            }
        }
        true
    }
}
