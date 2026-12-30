// SPDX-License-Identifier: AGPL-3.0-only
// Piano keys and note audition follow Nota PianoRollView.cs at ea4778c2,
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy)]
enum Source {
    Key,
    Glide,
    Note,
    Handle,
}

#[derive(Clone, Copy)]
pub(super) struct Audition {
    stamp: Stamp,
    source: Source,
    track: usize,
    pitch: u8,
    velocity: f32,
    anchor: f32,
}

impl Editor {
    pub(crate) fn take_roll_audition(&mut self) -> Option<(usize, u8, f32)> {
        self.roll_sound.take()
    }

    pub(super) fn play_roll(
        &mut self,
        response: &egui::Response,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        keys: Rect,
        tool: tools::Tool,
    ) {
        let ctx = &response.ctx;
        let target = clips.active.target;
        let stamp = target.session.stamp();
        let press = ctx.input(|input| {
            input.events.iter().find_map(|e| match e {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers,
                } if grid.contains_row(pos.y) => Some((*pos, *modifiers)),
                _ => None,
            })
        });
        if let Some((at, modifiers)) = press
            && (response.is_pointer_button_down_on()
                || response.clicked_by(egui::PointerButton::Primary))
        {
            let pitch = grid.pitch(at.y);
            let mut sound = Audition {
                stamp,
                source: Source::Key,
                track: target.track.number - 1,
                pitch,
                velocity: 0.8,
                anchor: at.y,
            };
            self.audition = None;
            if keys.contains(at) && at.x < grid.canvas.left() {
                response.request_focus();
                if modifiers.command || modifiers.ctrl || modifiers.mac_cmd {
                    if !modifiers.shift {
                        self.clear_notes();
                    }
                    for &clip in clips.clips.iter().filter(|c| !c.locked) {
                        self.selected_notes.extend(
                            clip.ids
                                .iter()
                                .zip(clip.notes)
                                .filter_map(|(&id, n)| (n.pitch as u8 == pitch).then_some(id)),
                        );
                    }
                    self.update_note_index(target);
                    return;
                }
                if modifiers.shift {
                    sound.source = Source::Glide;
                }
                self.audition = Some(sound);
            } else if grid.canvas.contains(at)
                && matches!(tool, tools::Tool::Select | tools::Tool::Draw)
            {
                sound.source = Source::Note;
                if let Some(hit) = ClipSet::hit(&clips.visible(grid), at) {
                    let n = hit.note;
                    let handle =
                        note_handles::Handle::hit(grid, n, hit.offset, hit.rect, at, modifiers);
                    if handle.is_some() {
                        sound.source = Source::Handle;
                    }
                    sound.track = n.clip.target.track.number - 1;
                    sound.pitch = n.note.pitch as u8;
                    let velocity = number(&n.data()["velocity"], 1.);
                    sound.velocity = velocity as f32;
                    // The next drawn note takes a resized length, but not a stretched one.
                    self.touched = (!handle.is_some_and(|h| h.stretches())).then_some(n.id);
                    self.draw_defaults = Some((n.note.end - n.note.start, velocity));
                } else if tool == tools::Tool::Draw
                    || (self.single_click_adds_note && !modifiers.shift)
                {
                    let Some(placement) = clips.placement(grid.beat(at.x)) else {
                        return;
                    };
                    sound.track = placement.clip.target.track.number - 1;
                    sound.velocity = if tool == tools::Tool::Draw {
                        f32::from(self.tools.options.draw_velocity) / 127.
                    } else {
                        self.draw_defaults.map_or(0.8, |(_, v)| v as f32)
                    };
                } else {
                    return;
                }
                if self.clip_panel.hear {
                    self.audition = Some(sound);
                }
            }
        }
        let Some(sound) = self.audition else { return };
        let (down, pos) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.interact_pos()));
        if sound.stamp != stamp
            || (!down && press.is_none())
            || self.key_zoom.as_ref().is_some_and(|k| k.dragging)
        {
            self.audition = None;
            return;
        }
        let pitch = match (sound.source, pos) {
            (Source::Glide, Some(pos)) => grid.pitch(pos.y),
            (Source::Note, Some(pos)) if response.dragged_by(egui::PointerButton::Primary) => {
                grid.pitches.step(
                    sound.pitch,
                    ((pos.y - sound.anchor) / grid.row_height).round() as isize,
                )
            }
            _ => sound.pitch,
        };
        self.roll_sound = Some((sound.track, pitch, sound.velocity.clamp(0.05, 1.)));
        if !down {
            self.audition = None;
            ctx.request_repaint();
        }
    }

    pub(super) fn remember_touch(&mut self, clips: &ClipSet<'_>, commands: &[Command]) {
        if let Some(n) = self.touched.and_then(|id| clips.note(id)) {
            self.draw_defaults =
                Some((n.note.end - n.note.start, number(&n.data()["velocity"], 1.)));
        }
        for command in commands {
            match *command {
                Command::SetNoteVelocity { note, .. } | Command::SetNoteLength { note, .. }
                    if self.touched.is_none() =>
                {
                    self.touched = Some(note)
                }
                Command::CreateNote {
                    clip,
                    pitch,
                    velocity,
                    ..
                } => {
                    self.touched = None;
                    if self.clip_panel.hear
                        && let Some(dest) = clips.clips.iter().find(|c| c.target.id == clip)
                    {
                        self.roll_sound = Some((
                            dest.target.track.number - 1,
                            pitch,
                            velocity.clamp(0.05, 1.) as f32,
                        ));
                    }
                }
                _ => {}
            }
        }
    }
}
