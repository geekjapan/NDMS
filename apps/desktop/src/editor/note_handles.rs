// SPDX-License-Identifier: AGPL-3.0-only
// Note gestures from Nota PianoRollView.cs and NotePlacementDrag.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy)]
enum Action {
    Start(f64),
    End(f64),
    Velocity,
}

#[derive(Clone, Copy)]
pub(super) struct Handle {
    note: NoteId,
    action: Action,
    // Alt at the press keeps this gesture even when the key is released.
    stretch: bool,
}

impl Handle {
    pub(super) fn hover(
        response: &egui::Response,
        grid: RollGeometry<'_>,
        hit: clip_set::VisibleNote<'_>,
        point: Pos2,
    ) {
        let modifiers = response.ctx.input(|input| input.modifiers);
        if !modifiers.shift
            && let Some(handle) = Self::hit(grid, hit.note, hit.offset, hit.rect, point, modifiers)
        {
            let (cursor, hint) = match handle.action {
                _ if handle.stretch => (
                    egui::CursorIcon::ResizeHorizontal,
                    "Drag to stretch the selected notes, Shift to leave the grid",
                ),
                Action::Velocity => (
                    egui::CursorIcon::ResizeVertical,
                    "Drag up or down to change velocity",
                ),
                Action::Start(_) => (
                    egui::CursorIcon::ResizeHorizontal,
                    "Drag to move the start and keep the end fixed",
                ),
                Action::End(_) => (
                    egui::CursorIcon::ResizeHorizontal,
                    "Drag to change note length",
                ),
            };
            response.ctx.set_cursor_icon(cursor);
            response.clone().on_hover_text_at_pointer(hint);
        }
    }

    pub(super) fn hit(
        grid: RollGeometry<'_>,
        member: clip_set::RollNote<'_>,
        offset: f64,
        visible: Rect,
        anchor: Pos2,
        modifiers: Modifiers,
    ) -> Option<Self> {
        let original = member.note;
        let start = original.start + offset;
        let end = original.end + offset;
        let rect = grid.note_rect(start, end, original.pitch as u8);
        let edge = (rect.width() / 3.).min(6.);
        // A clipped repetition has no editable handle at the cut.
        let action = if anchor.x >= rect.right() - edge && visible.right() >= rect.right() {
            Action::End(end)
        } else if anchor.x <= rect.left() + edge && visible.left() <= rect.left() {
            Action::Start(start)
        } else if grid.row_height >= 10.
            && rect.width() >= 12.
            && anchor.y - grid.y(original.pitch as u8) < grid.row_height / 3.
            && !(modifiers.command || modifiers.ctrl || modifiers.mac_cmd)
        {
            Action::Velocity
        } else {
            return None;
        };
        Some(Self {
            note: member.id,
            action,
            stretch: modifiers.alt && !matches!(action, Action::Velocity),
        })
    }

    pub(super) fn stretches(self) -> bool {
        self.stretch
    }

    pub(super) fn preview(
        self,
        editor: &Editor,
        ui: &Ui,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        anchor: Pos2,
        pointer: Pos2,
    ) -> Vec<Command> {
        let (time, left) = match self.action {
            Action::Velocity => return editor.drag_velocity(ui, clips, self.note, anchor, pointer),
            Action::Start(time) => (time, true),
            Action::End(time) => (time, false),
        };
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        let movement = f64::from(pointer.x - anchor.x) / grid.zoom;
        if self.stretch
            && let Some(note) = clips.note(self.note).map(|member| member.note)
        {
            let offset = time - if left { note.start } else { note.end };
            let grabbed = (self.note, offset, left);
            if let Some(edits) = editor.stretch_notes(ui, clips, grid, grabbed, movement) {
                return edits;
            }
        }
        let free = ui.input(|input| input.modifiers.alt);
        let delta = clip_set::snap_delta(editor, clips, time, movement, free);
        let selected = editor.selected_roll_notes(clips, Some(self.note));
        let min_length = editor.min_note_length(clips, free);
        let painter = ui.painter().with_clip_rect(grid.canvas);
        clips.resize_notes(&selected, left, delta, min_length, |member, start, next| {
            clip_set::paint_pitch(
                &painter,
                clips,
                grid,
                member.clip,
                start,
                start + next,
                member.note.pitch as u8,
            );
        })
    }
}

impl ClipSet<'_> {
    // Handles and Shift+arrows have the same bounds and expression retiming.
    pub(super) fn resize_notes(
        &self,
        selected: &[clip_set::RollNote<'_>],
        left: bool,
        mut delta: f64,
        min_length: f64,
        mut preview: impl FnMut(clip_set::RollNote<'_>, f64, f64),
    ) -> Vec<Command> {
        if left {
            // Keep every release beat fixed. The first member reaching a boundary stops the group.
            for member in selected {
                let note = member.note;
                let first = if self.expand {
                    -member.clip.target.clip.start
                } else if self.multi() {
                    member.clip.source_bounds().start
                } else {
                    0.
                };
                delta = delta.clamp(
                    (first - note.start).min(0.),
                    (note.end - note.start - min_length).max(0.),
                );
            }
        }
        let mut edits = Vec::new();
        if delta.abs() < 1e-9 {
            return edits;
        }
        let mut retimed = std::collections::BTreeMap::<_, Vec<_>>::new();
        for &member in selected {
            let note = member.note;
            let length = note.end - note.start;
            let (start, next) = if left {
                let start = note.start + delta;
                (start, note.end - start)
            } else {
                let change = delta.max((min_length - length).min(0.));
                let next = if self.expand {
                    if change.abs() < 1e-9 {
                        continue;
                    }
                    length + change
                } else if let Some(next) = clip_set::resized_length(member, change) {
                    next
                } else {
                    continue;
                };
                (note.start, next)
            };
            // Shortening a note can strand expression points beyond its end. The
            // session transform scales their times and preserves linked notes' extra fields.
            let data = member.data();
            if next < length && data["mpe"].is_object() {
                let update = ndms_session::SessionNote {
                    pitch: note.pitch as u8,
                    start,
                    length: next,
                    velocity: number(&data["velocity"], 1.),
                    articulation: data["articulation"].as_u64().unwrap_or(0) as u32,
                };
                retimed
                    .entry(member.clip.target.id)
                    .or_default()
                    .push((member.id, Some(update)));
            } else {
                if left {
                    edits.push(Command::MoveNote {
                        note: member.id,
                        start,
                    });
                }
                edits.push(Command::SetNoteLength {
                    note: member.id,
                    length: next,
                });
            }
            preview(member, start, next);
        }
        edits.extend(
            retimed
                .into_iter()
                .map(|(clip, changes)| Command::TransformMidiNotes {
                    clip,
                    changes,
                    additions: Vec::new(),
                }),
        );
        edits
    }
}
impl Editor {
    pub(super) fn min_note_length(&self, clips: &ClipSet<'_>, free: bool) -> f64 {
        self.shortest_note(clips.active.target, free)
    }

    /// A new note is as long as the last one touched, and a grid step at least (NewNoteLen).
    pub(super) fn new_note_length(&self, target: SelectedClip<'_>, free: bool) -> f64 {
        let shortest = self.shortest_note(target, free);
        self.draw_defaults
            .map_or(shortest, |(length, _)| length.max(shortest))
    }

    pub(super) fn shortest_note(&self, target: SelectedClip<'_>, free: bool) -> f64 {
        let step = self.edit_grid(target).step();
        if self.grid_settings.snap && !free {
            step
        } else {
            step.min(0.125)
        }
        .max(MIN_LENGTH)
    }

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

    fn drag_velocity(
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
                // PatternLane.cs:201,206
                painter.rect_filled(label, 3., role("TooltipBg"));
                painter.text(
                    label.center(),
                    Align2::CENTER_CENTER,
                    format!("Velocity {:.0}", (velocity * 127.).round_ties_even()),
                    numeric(11.),
                    role("TooltipText"),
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
