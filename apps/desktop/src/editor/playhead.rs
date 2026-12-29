// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PianoRollView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use egui::{CursorIcon, PointerButton, Response};

#[derive(Clone, Copy)]
pub(super) enum Scrub {
    Pending {
        anchor: Pos2,
        free: bool,
        draw: bool,
    },
    Line {
        free: bool,
    },
    Ruler,
}

impl Editor {
    pub(crate) fn take_seek(&mut self) -> Option<f64> {
        self.seek.take()
    }

    pub(super) fn scrub_playhead(
        &mut self,
        response: &Response,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        cursor: Option<f64>,
        tool: tools::Tool,
        out: &mut Vec<Command>,
    ) -> bool {
        let button = PointerButton::Primary;
        let target = clips.active.target;
        let ruler = Rect::from_min_size(
            grid.canvas.min - vec2(0., TIME_HEADER + clips.strip_height()),
            vec2(grid.canvas.width(), TIME_HEADER),
        );
        let (pointer, press, released, down, modifiers) = response.ctx.input(|input| {
            (
                input.pointer.latest_pos(),
                input.events.iter().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        pressed: true,
                        button: PointerButton::Primary,
                        modifiers,
                    } => Some((*pos, *modifiers)),
                    _ => None,
                }),
                input.pointer.button_released(button),
                input.pointer.primary_down(),
                input.modifiers,
            )
        });
        let Some(pointer) = pointer else {
            self.scrub = None;
            return false;
        };
        if self.scrub.is_none() {
            let (p, keys) = press.unwrap_or((pointer, modifiers));
            let on_line = |width| cursor.is_some_and(|beat| (grid.x(beat) - p.x).abs() <= width);
            let mode = if ruler.contains(p) {
                Scrub::Ruler
            } else if !keys.shift
                && grid.canvas.contains(p)
                && on_line(3.)
                && matches!(tool, tools::Tool::Select | tools::Tool::Draw)
                && ClipSet::hit(&clips.visible(grid), p).is_none()
            {
                Scrub::Pending {
                    anchor: p,
                    free: keys.alt,
                    draw: tool == tools::Tool::Draw,
                }
            } else {
                return false;
            };
            if response.hovered() {
                response.ctx.set_cursor_icon(if on_line(4.) {
                    CursorIcon::ResizeHorizontal
                } else {
                    CursorIcon::PointingHand
                });
            }
            if press.is_none()
                || !(response.is_pointer_button_down_on() || response.clicked_by(button))
            {
                return false;
            }
            response.request_focus();
            self.scrub = Some((target.session.stamp(), mode));
        }
        let (stamp, mut mode) = self.scrub.take().unwrap();
        if stamp != target.session.stamp() || !down && !released {
            return true;
        }
        if let Scrub::Pending { anchor, free, draw } = mode {
            if (anchor.x - pointer.x).abs() >= 3. {
                mode = Scrub::Line { free };
            } else if released {
                self.clear_notes();
                if response.clicked_by(button) {
                    self.anchor = grid.beat(anchor.x);
                    if draw {
                        out.extend(self.note_at_grid_position(clips, grid, anchor));
                    } else {
                        out.extend(self.select_grid_note(response, clips, grid, anchor));
                    }
                }
                return true;
            }
        }
        if !released {
            self.scrub = Some((stamp, mode));
        }
        response.ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        let free = match mode {
            Scrub::Pending { .. } => return true,
            Scrub::Line { free } => free,
            Scrub::Ruler => modifiers.alt,
        };
        let raw = clips.origin + grid.beat(pointer.x);
        let beat = if free {
            raw
        } else {
            self.edit_grid(target).snap(raw)
        };
        let end = clips.origin + clips.length;
        let bounds = if self.follow_end > 0.0 {
            0.0..=end.max(target.song.end_beat).max(self.follow_end)
        } else if clips.references.is_empty() {
            clips.origin..=end
        } else {
            0.0..=end.max(target.song.end_beat)
        };
        let beat = beat.clamp(*bounds.start(), *bounds.end());
        if cursor.is_none_or(|current| (beat - clips.origin - current).abs() > 1e-9) {
            self.seek = Some(beat);
            response.ctx.request_repaint();
        }
        true
    }
}
