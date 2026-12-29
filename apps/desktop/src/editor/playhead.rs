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
    Trim(Trim),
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
                match Trim::hit(clips, grid, p) {
                    Some(trim) => Scrub::Trim(trim),
                    None if target.session_slot.is_some() => return false,
                    None => Scrub::Ruler,
                }
            } else if target.session_slot.is_none()
                && !keys.shift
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
                response
                    .ctx
                    .set_cursor_icon(if matches!(mode, Scrub::Trim(_)) || on_line(4.) {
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
        response.ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        let free = match mode {
            Scrub::Trim(mut trim) => {
                if trim.clip == target.id {
                    let edit = trim.update(clips, self.edit_grid(target), pointer.x, modifiers.alt);
                    if released {
                        out.extend(edit);
                    } else {
                        self.scrub = Some((stamp, Scrub::Trim(trim)));
                    }
                }
                return true;
            }
            Scrub::Pending { .. } => {
                self.scrub = Some((stamp, mode));
                return true;
            }
            Scrub::Line { free } => free,
            Scrub::Ruler => modifiers.alt,
        };
        if !released {
            self.scrub = Some((stamp, mode));
        }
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

#[derive(Clone, Copy)]
enum Edge {
    Start,
    End,
}

#[derive(Clone, Copy)]
pub(super) struct Trim {
    clip: ClipId,
    edge: Edge,
    anchor_x: f32,
    beat: f64,
}

impl Trim {
    fn hit(clips: &ClipSet<'_>, grid: RollGeometry<'_>, point: Pos2) -> Option<Self> {
        let target = clips.active.target;
        let top = grid.canvas.top() - clips.strip_height() - TIME_HEADER;
        if point.y > top + 7. {
            return None;
        }
        let clip = target.clip;
        [(Edge::Start, clip.start), (Edge::End, clip.end)]
            .into_iter()
            .filter_map(|(edge, beat)| {
                if target.session_slot.is_some() && matches!(edge, Edge::Start) {
                    return None;
                }
                let x = grid.x(beat - clips.origin);
                let distance = (point.x - x).abs();
                (distance <= 7. && grid.canvas.x_range().expand(1.).contains(x)).then_some((
                    distance,
                    Self {
                        clip: target.id,
                        edge,
                        anchor_x: point.x,
                        beat,
                    },
                ))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, trim)| trim)
    }

    fn update(
        &mut self,
        clips: &ClipSet<'_>,
        grid: EditGrid<'_>,
        x: f32,
        alt: bool,
    ) -> Option<Command> {
        let clip = clips.active.target.clip;
        let original = match self.edge {
            Edge::Start => clip.start,
            Edge::End => clip.end,
        };
        let raw = original + f64::from(x - self.anchor_x) / grid.zoom;
        let snap = grid.settings.snap && !alt;
        let next = if snap { grid.snap(raw) } else { raw };
        let length = clip.end - clip.start;
        let minimum = if snap { grid.step(original) } else { 0. };
        let minimum = minimum.max(0.0001).min(length);
        let target = clips.active.target;
        if let Some(scene) = target.session_slot {
            // A Session clip has a loop length, no movable origin or arrangement seek.
            let bar = target.song.meter.at_beat(0.).marker.beats_per_bar().max(1.);
            let length = if x == self.anchor_x {
                length
            } else {
                (next - clip.start).clamp(0.25, 256. * bar)
            };
            self.beat = clip.start + length;
            return ((self.beat - original).abs() > 1e-8).then_some(
                Command::SetSessionSlotLength {
                    track: target.track.id,
                    scene,
                    length_beats: length,
                },
            );
        }
        self.beat = if x == self.anchor_x {
            original
        } else {
            match self.edge {
                Edge::Start => next.clamp(0., (clip.end - minimum).max(0.)),
                Edge::End => {
                    // ResizeMidiClip rejects right edges that conceal unlooped notes.
                    let floor = if midi_loop(clips.active.target.data).is_some() {
                        minimum
                    } else {
                        clips
                            .active
                            .notes
                            .iter()
                            .fold(minimum, |end, note| end.max(note.end))
                    };
                    next.max(clip.start + floor)
                }
            }
        };
        if (self.beat - original).abs() <= 1e-8 {
            return None;
        }
        Some(match self.edge {
            Edge::Start => Command::TrimMidiClipStart {
                clip: self.clip,
                start_beat: self.beat,
            },
            Edge::End => Command::ResizeMidiClip {
                clip: self.clip,
                length_beats: self.beat - clip.start,
            },
        })
    }
}

impl Editor {
    pub(super) fn paint_ruler_edges(
        &self,
        painter: &egui::Painter,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
    ) {
        let target = clips.active.target;
        let left = grid.canvas.left();
        let top = grid.canvas.top() - clips.strip_height() - TIME_HEADER;
        let ruler = Rect::from_min_size(pos2(left, top), vec2(grid.canvas.width(), TIME_HEADER));
        let painter = painter.with_clip_rect(ruler);
        let (mut start, mut end) = (target.clip.start, target.clip.end);
        let dragging = if let Some((_, Scrub::Trim(trim))) = self.scrub {
            match trim.edge {
                Edge::Start => start = trim.beat,
                Edge::End => end = trim.beat,
            }
            let ticks = ((end - start) * 4.).round_ties_even() as u64;
            let bar = (target.song.meter.at_beat(start).marker.beats_per_bar() * 4.)
                .round()
                .max(1.) as u64;
            painter.rect_filled(ruler, 0., themed(WELL));
            painter.text(
                pos2(left + 8., ruler.bottom()),
                Align2::LEFT_BOTTOM,
                format!("{}.{}.{}", ticks / bar, ticks % bar / 4, ticks % bar % 4),
                numeric(9.),
                themed(INK),
            );
            true
        } else {
            false
        };
        for beat in [start, end]
            .into_iter()
            .skip(usize::from(target.session_slot.is_some()))
        {
            let x = grid.x(beat - clips.origin);
            if dragging || ruler.x_range().expand(1.).contains(x) {
                let x = (x - 2.).clamp(left, (ruler.right() - 5.).max(left));
                painter.rect_filled(
                    Rect::from_min_size(pos2(x, top), vec2(5., 7.)),
                    0.,
                    themed(MUTED),
                );
            }
        }
    }
}
