// SPDX-License-Identifier: AGPL-3.0-only
// Note gestures from Nota PianoRollView.cs and NotePlacementDrag.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

impl RollGeometry<'_> {
    pub(super) fn velocity_zone(self, rect: Rect, anchor: Pos2, modifiers: Modifiers) -> bool {
        self.row_height >= 10.
            && rect.width() >= 12.
            && anchor.y - (rect.top() - 1.) < self.row_height / 3.
            && anchor.x > rect.left() + 6_f32.min(rect.width() / 3.)
            && !modifiers.command
            && !modifiers.ctrl
            && !modifiers.mac_cmd
    }
}

impl Editor {
    pub(super) fn capture_note_press(
        &mut self,
        response: &egui::Response,
        canvas: Rect,
        stamp: Stamp,
    ) {
        if (response.is_pointer_button_down_on()
            || response.clicked_by(egui::PointerButton::Primary))
            && let Some(modifiers) = response.ctx.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers,
                    } if canvas.contains(*pos) => Some(*modifiers),
                    _ => None,
                })
            })
        {
            self.note_press = Some((stamp, modifiers));
        }
    }

    pub(super) fn drag_velocity(
        &self,
        ui: &Ui,
        clips: &ClipSet<'_>,
        focus: NoteId,
        anchor: Pos2,
        pointer: Pos2,
    ) -> Vec<Command> {
        // All members use their original (possibly fractional) values until the one release edit.
        let members = self.selected_roll_notes(clips, Some(focus));
        let mut delta = (f64::from(anchor.y - pointer.y) / 2.).round_ties_even() / 127.;
        for &member in &members {
            let velocity = number(&member.data()["velocity"], 1.);
            delta = delta.clamp((1. / 127. - velocity).min(0.), (1. - velocity).max(0.));
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        let mut edits = Vec::new();
        for member in members {
            let before = number(&member.data()["velocity"], 1.);
            let velocity = if delta == 0. {
                before
            } else {
                (before + delta).clamp(1. / 127., 1.)
            };
            if member.id == focus {
                let painter = ui.painter();
                let label = Rect::from_center_size(anchor - vec2(0., 16.), vec2(85., 18.));
                painter.rect_filled(label, 3., WELL);
                painter.text(
                    label.center(),
                    Align2::CENTER_CENTER,
                    format!("Velocity {:.0}", (velocity * 127.).round_ties_even()),
                    numeric(11.),
                    INK,
                );
            }
            if before != velocity {
                edits.push(Command::SetNoteVelocity {
                    note: member.id,
                    velocity,
                });
            }
        }
        edits
    }
}
