// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota NotePlacementDrag.cs and PianoRollView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Move,
    Length,
    Velocity,
}

impl Action {
    fn from_modifiers(m: Modifiers) -> Self {
        if m.command || m.ctrl || m.mac_cmd {
            Self::Velocity
        } else if m.shift {
            Self::Length
        } else {
            Self::Move
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct NoteShape {
    clip: ClipId,
    start: f64,
    pitch: u8,
    length: f64,
    velocity: f64,
}

pub(super) struct Held {
    stamp: Stamp,
    pos: Pos2,
    action: Action,
    anchor: NoteShape,
    current: NoteShape,
    shaped: bool,
}

impl Editor {
    pub(super) fn shape_drawing(
        &mut self,
        response: &egui::Response,
        painter: &egui::Painter,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        out: &mut Vec<Command>,
    ) -> bool {
        let ctx = &response.ctx;
        let stamp = clips.active.target.session.stamp();
        let primary = egui::PointerButton::Primary;
        let (time, pressed, down, released, mods) = ctx.input(|i| {
            (
                i.time,
                i.pointer.button_pressed(primary),
                i.pointer.primary_down(),
                i.pointer.button_released(primary),
                i.modifiers,
            )
        });
        let action = Action::from_modifiers(mods);
        if pressed
            && let Some((before, at, then)) = self.empty_click.take()
            && stamp == before
            && response.is_pointer_button_down_on()
            && !self.single_click_adds_note
            && let Some(pos) = response.interact_pointer_pos()
            && ctx.options(|o| {
                time - then <= o.input_options.max_double_click_delay
                    && pos.distance(at) <= o.input_options.max_click_dist
            })
            && ClipSet::hit(&clips.visible(grid), pos).is_none()
            && let Some(Command::CreateNote {
                clip,
                start,
                pitch,
                length,
                velocity,
            }) = self.note_at_grid_position(clips, grid, pos)
        {
            let mut anchor = NoteShape {
                clip,
                start,
                pitch,
                length,
                velocity,
            };
            if mods.alt
                && let Some(place) = clips.placement(grid.beat(pos.x))
            {
                anchor.start = place.source_start;
                anchor.length = anchor.length.min(place.remaining);
            }
            self.held = Some(Held {
                stamp,
                pos,
                action,
                anchor,
                current: anchor,
                shaped: false,
            });
            self.note_press = None;
            response.request_focus();
        }
        let Some(mut held) = self.held.take() else {
            return false;
        };
        self.multi_clip.set_preview(stamp, Vec::new());
        let Some(pos) = response.interact_pointer_pos() else {
            return true;
        };
        if held.stamp != stamp || (!down && !released) {
            return true;
        }
        let Some(owner) = clips
            .clips
            .iter()
            .copied()
            .find(|c| !c.locked && c.target.id == held.anchor.clip)
        else {
            return true;
        };
        if action != held.action {
            held.anchor = held.current;
            held.pos = pos;
            held.action = action;
        }
        let delta = pos - held.pos;
        let a = held.anchor;
        let before = held.current;
        let n = &mut held.current;
        let bounds = if clips.expand {
            -owner.target.clip.start..f64::INFINITY
        } else {
            owner.source_bounds()
        };
        let after = |beat: f64| {
            let d = f64::from(delta.x) / grid.zoom;
            if d.abs() < 1e-9 {
                beat
            } else if mods.alt {
                beat + d
            } else {
                self.snap(owner.target, beat + d)
            }
        };
        match action {
            Action::Move => {
                n.start =
                    after(a.start).clamp(bounds.start, (bounds.end - a.length).max(bounds.start));
                n.pitch = grid
                    .pitches
                    .step(a.pitch, (delta.y / grid.row_height).round() as isize);
            }
            Action::Length => {
                n.length = (after(a.start + a.length) - a.start)
                    .max(MIN_LENGTH)
                    .min(bounds.end - a.start);
            }
            Action::Velocity => {
                let steps = (-f64::from(delta.y) / 2.).round_ties_even();
                n.velocity = if steps == 0. {
                    a.velocity
                } else {
                    ((a.velocity * 127.).round_ties_even() + steps).clamp(1., 127.) / 127.
                };
            }
        }
        held.shaped |= *n != before;
        let command = Command::CreateNote {
            clip: n.clip,
            pitch: n.pitch,
            start: n.start,
            length: n.length,
            velocity: n.velocity,
        };
        clip_set::paint_pitch(
            painter,
            clips,
            grid,
            owner,
            n.start,
            n.start + n.length,
            n.pitch,
        );
        if released {
            out.push(command);
            // A click takes the last length and velocity over, and a drag sets them.
            if held.shaped {
                self.draw_defaults = Some((n.length, n.velocity));
            }
            self.roll_sound = None;
        } else {
            if self.clip_panel.hear {
                self.roll_sound = Some((owner.target.track.number - 1, n.pitch, n.velocity as f32));
            }
            let mut edits = vec![command];
            clips.grow_for_notes(&mut edits);
            self.multi_clip.set_preview(stamp, edits);
            self.held = Some(held);
        }
        true
    }
}
