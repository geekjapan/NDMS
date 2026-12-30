// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PianoRollView.VelocityLane at ea4778c2,
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::loc;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Lane {
    pub(super) drag: Option<Drag>,
    menu: Option<(Stamp, NoteId)>,
}

pub(super) struct Drag {
    stamp: Stamp,
    start: Pos2,
    last: Pos2,
    gesture: Gesture,
}

enum Gesture {
    Grab {
        id: NoteId,
        relative: bool,
    },
    Paint {
        line: bool,
        values: BTreeMap<NoteId, f64>,
    },
}

impl Editor {
    pub(super) fn velocity_lane(
        &mut self,
        ui: &mut Ui,
        height: f32,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        tool: tools::Tool,
        out: &mut Vec<Command>,
    ) {
        let (lane, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
        let canvas = Rect::from_min_max(pos2(grid.canvas.left(), lane.top()), lane.max);
        let painter = ui.painter().with_clip_rect(canvas);
        painter.rect_filled(canvas, 0.0, themed(WELL));
        clips.paint_gaps(&painter, grid, canvas);
        ui.painter().text(
            lane.left_center(),
            Align2::LEFT_CENTER,
            "Velocity",
            numeric(10.0),
            themed(MUTED),
        );
        let mut stems = Vec::new();
        let stamp = clips.active.target.session.stamp();
        let height = canvas.height() - 7.;
        let bottom = canvas.bottom() - 3.;
        let mut stacks = BTreeMap::<i32, usize>::new();
        for &clip in clips
            .references
            .iter()
            .chain(&clips.clips)
            .filter(|c| !c.hidden)
        {
            let active = clip.target.id == clips.active.target.id;
            let colour = mix(
                themed(WELL),
                track_color(clip.target.track.color),
                if active { 0.8 } else { 0.25 },
            );
            for (offset, bounds) in clips.slices_with_axis(clip, grid, clips.multi() || !active) {
                for (index, n) in clip.notes.iter().enumerate() {
                    let mut x = grid.x(n.start + offset);
                    if !bounds.contains(&n.start) || !canvas.x_range().contains(x) {
                        continue;
                    }
                    let Some(note) = clip.note(index) else {
                        continue;
                    };
                    let colour = if !clip.locked && self.selected_notes.contains(&note.id) {
                        themed(AMBER)
                    } else {
                        colour
                    };
                    if !clip.locked {
                        let stack = stacks.entry(x.round() as i32).or_default();
                        x += *stack as f32 * 6.;
                        *stack += 1;
                    }
                    let velocity = number(&note.data()["velocity"], 1.).clamp(0., 1.);
                    let cap = pos2(x, bottom - height * velocity as f32);
                    if !clip.locked {
                        stems.push((note, cap));
                    }
                    painter.line_segment([cap, pos2(x, bottom)], Stroke::new(1., colour));
                    painter.circle_filled(cap, 2.5, colour);
                }
            }
        }

        let hit = |p: Pos2| {
            stems
                .iter()
                .filter(|(_, cap)| (p.x - cap.x).abs() <= 5.)
                .min_by(|(_, a), (_, b)| a.distance_sq(p).total_cmp(&b.distance_sq(p)))
                .copied()
        };
        let button = egui::PointerButton::Primary;
        let press = ui.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::PointerButton {
                    pressed: true,
                    button: egui::PointerButton::Primary,
                    pos,
                    modifiers,
                } if canvas.contains(*pos) => Some((*pos, modifiers.shift)),
                _ => None,
            })
        });
        let reset = |editor: &Editor, id: NoteId, out: &mut Vec<Command>| {
            for n in editor.selected_roll_notes(clips, Some(id)) {
                if number(&n.data()["velocity"], 1.) != 0.8 {
                    out.push(Command::SetNoteVelocity {
                        note: n.id,
                        velocity: 0.8,
                    });
                }
            }
        };
        if response.secondary_clicked() {
            self.velocity.menu = response.interact_pointer_pos().and_then(hit).map(|(n, _)| {
                self.pick_roll_note(clips, n, false);
                (stamp, n.id)
            });
        }
        if let Some((before, id)) = self.velocity.menu
            && before == stamp
            && clips.note(id).is_some()
            && self.selected_notes.contains(&id)
        {
            response.context_menu(|ui| {
                if ui.button(loc("Reset velocity")).clicked() {
                    reset(self, id, out);
                    ui.close();
                }
            });
        }
        if let Some((p, shift)) = press
            && (response.is_pointer_button_down_on() || response.clicked_by(button))
        {
            let gesture = match tool {
                tools::Tool::Draw | tools::Tool::Paint | tools::Tool::Line => Gesture::Paint {
                    line: tool == tools::Tool::Line,
                    values: BTreeMap::new(),
                },
                tools::Tool::Select | tools::Tool::Erase => {
                    let Some((note, cap)) = hit(p) else { return };
                    self.pick_roll_note(clips, note, shift);
                    self.touched = Some(note.id);
                    if !self.selected_notes.contains(&note.id) {
                        return;
                    }
                    if tool == tools::Tool::Erase {
                        reset(self, note.id, out);
                        return;
                    }
                    Gesture::Grab {
                        id: note.id,
                        relative: self.selected_notes.len() > 1 || (cap.y - p.y).abs() <= 6.,
                    }
                }
                _ => return,
            };
            self.velocity.drag = Some(Drag {
                stamp,
                start: p,
                last: p,
                gesture,
            });
            response.request_focus();
        }
        let Some(mut drag) = self.velocity.drag.take() else {
            return;
        };
        self.multi_clip.set_preview(stamp, vec![]);
        if stamp != drag.stamp
            || ui.input(|i| !i.focused || i.key_pressed(Key::Escape))
            || !response.enabled()
        {
            return;
        }
        let Some(p) = response.interact_pointer_pos() else {
            return;
        };
        let at = |y: f32| f64::from((bottom - y) / height).clamp(1. / 127., 1.);
        let mut edits = Vec::new();
        match &mut drag.gesture {
            Gesture::Grab { id, relative } => {
                if !self.selected_notes.contains(id) || clips.note(*id).is_none() {
                    return;
                }
                if crate::workspace_ui::pointer_double_click(&response) {
                    reset(self, *id, out);
                    return;
                }
                for n in self.selected_roll_notes(clips, Some(*id)) {
                    let before = number(&n.data()["velocity"], 1.);
                    let v = if *relative {
                        (before + f64::from((drag.start.y - p.y) / height)).clamp(1. / 127., 1.)
                    } else {
                        at(p.y)
                    };
                    if (before - v).abs() > 1e-8 {
                        edits.push(Command::SetNoteVelocity {
                            note: n.id,
                            velocity: v,
                        });
                    }
                }
            }
            Gesture::Paint { line, values } => {
                if *line {
                    values.clear();
                    drag.last = drag.start;
                }
                for (n, cap) in &stems {
                    if cap.x < drag.last.x.min(p.x) - 3. || cap.x > drag.last.x.max(p.x) + 3. {
                        continue;
                    }
                    let dx = p.x - drag.last.x;
                    let t = if dx.abs() < 0.001 {
                        1.
                    } else {
                        ((cap.x - drag.last.x) / dx).clamp(0., 1.)
                    };
                    values.insert(n.id, at(drag.last.y + t * (p.y - drag.last.y)));
                }
                drag.last = p;
                for n in ClipSet::unique_notes(values.keys().filter_map(|id| clips.note(*id))) {
                    let velocity = values[&n.id];
                    if number(&n.data()["velocity"], 1.) != velocity {
                        edits.push(Command::SetNoteVelocity {
                            note: n.id,
                            velocity,
                        });
                    }
                }
            }
        }
        if ui.input(|i| i.pointer.button_released(button)) {
            out.extend(edits);
        } else if ui.input(|i| i.pointer.primary_down()) {
            for edit in &edits {
                if let Command::SetNoteVelocity { note, velocity } = edit {
                    for (_, cap) in stems.iter().filter(|(n, _)| n.id == *note) {
                        let tip = pos2(cap.x, bottom - height * *velocity as f32);
                        painter.line_segment(
                            [tip, pos2(cap.x, bottom)],
                            Stroke::new(2., themed(AMBER)),
                        );
                        painter.circle_filled(tip, 3., themed(AMBER));
                    }
                }
            }
            self.multi_clip.set_preview(stamp, edits);
            self.velocity.drag = Some(drag);
        }
    }
}
