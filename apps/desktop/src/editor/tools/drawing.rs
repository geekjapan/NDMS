// SPDX-License-Identifier: AGPL-3.0-only
// The Draw drag follows Nota PianoRollView.Tools.cs (BeginDraw), PianoRollView.cs (AnchorPlace,
// DragUpdate) and NotePlacementDrag.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::editor::placing::Action;

/// A drawn note in beats of the view.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Drawn {
    pub(super) start: f64,
    /// The beat under the pointer when the note was put where it is. It picks the clip.
    pub(super) near: f64,
    pitch: u8,
    pub(super) length: f64,
    pub(super) velocity: f64,
}

/// A press puts the note in at once, and the held drag shapes it. Another modifier goes on from
/// the note as it is.
pub(super) struct Drawing {
    action: Action,
    pos: Pos2,
    from: Drawn,
    pub(super) now: Drawn,
    shaped: bool,
    /// The chord over the pitch in semitones.
    chord: Vec<i16>,
}

impl Drawing {
    pub(super) fn pitches(&self) -> impl Iterator<Item = u8> + '_ {
        let root = i16::from(self.now.pitch);
        self.chord
            .iter()
            .map(move |offset| (root + offset).clamp(0, 127) as u8)
    }

    /// The length and velocity that the next notes take after a drag, but not after a click.
    pub(super) fn shaped(&self) -> Option<(f64, f64)> {
        self.shaped.then_some((self.now.length, self.now.velocity))
    }
}

fn action(modifiers: Modifiers) -> Action {
    if modifiers.command || modifiers.ctrl || modifiers.mac_cmd {
        Action::Velocity
    } else if modifiers.shift {
        Action::Move
    } else {
        Action::Length
    }
}

impl Editor {
    pub(super) fn begin_draw(
        &self,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        pos: Pos2,
        modifiers: Modifiers,
    ) -> Drawing {
        let options = &self.tools.options;
        let near = grid.beat(pos.x);
        let first = if clips.expand { -clips.origin } else { 0. };
        let start = if modifiers.alt {
            near
        } else {
            self.snap_roll(clips, near)
        }
        .max(first);
        let shortest = self.min_note_length(clips, modifiers.alt);
        let mut length = match options.draw_step {
            Some(DrawLength::Beats(beats)) => beats,
            Some(DrawLength::Bar) => clips.bar_beats,
            None => self.new_note_length(clips.active.target, modifiers.alt),
        };
        if let Some(place) = clips.placement(start) {
            length = length.min(place.remaining).max(shortest);
        }
        let keep = |pitch| {
            if options.keep_scale {
                keep_pitch(pitch, self.scale)
            } else {
                pitch
            }
        };
        let pitch = keep(grid.pitch(pos.y));
        let mut chord = Vec::new();
        for &offset in CHORDS[options.chord].1 {
            let Some(tone) = pitch.checked_add(offset).filter(|&tone| tone < 128) else {
                continue;
            };
            let offset = i16::from(keep(tone)) - i16::from(pitch);
            if !chord.contains(&offset) {
                chord.push(offset);
            }
        }
        let note = Drawn {
            start,
            near,
            pitch,
            length,
            velocity: f64::from(options.draw_velocity) / 127.0,
        };
        Drawing {
            action: action(modifiers),
            pos,
            from: note,
            now: note,
            shaped: false,
            chord,
        }
    }

    pub(super) fn drag_drawn(
        &self,
        drawing: &mut Drawing,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        pointer: Pos2,
        modifiers: Modifiers,
    ) {
        let action = action(modifiers);
        if action != drawing.action {
            drawing.action = action;
            drawing.from = drawing.now;
            drawing.pos = pointer;
        }
        let from = drawing.from;
        let movement = f64::from(pointer.x - drawing.pos.x) / grid.zoom;
        // Without movement an edge off the grid stays there.
        let after = |beat: f64| {
            if movement.abs() < 1e-9 {
                beat
            } else if modifiers.alt {
                beat + movement
            } else {
                self.snap_roll(clips, beat + movement)
            }
        };
        let mut now = from;
        match action {
            Action::Length => {
                let shortest = self.min_note_length(clips, modifiers.alt);
                let end = from.start + from.length;
                if movement.abs() >= 1e-9 {
                    now.length = (from.length + after(end) - end).max(shortest);
                }
            }
            Action::Move => {
                let first = if clips.expand { -clips.origin } else { 0. };
                now.start = after(from.start).max(first);
                if !clips.expand && !clips.multi() {
                    let shortest = self.min_note_length(clips, modifiers.alt);
                    now.start = now.start.min((clips.length - shortest).max(from.start));
                }
                now.near = from.near + movement;
                let row = |y: f32| grid.row_at(y).floor() as isize;
                now.pitch = grid
                    .pitches
                    .step(from.pitch, row(pointer.y) - row(drawing.pos.y));
            }
            Action::Velocity => {
                let steps = (f64::from(drawing.pos.y - pointer.y) / 2.).round_ties_even();
                if steps != 0. {
                    now.velocity =
                        ((from.velocity * 127.).round_ties_even() + steps).clamp(1., 127.) / 127.;
                }
            }
        }
        drawing.shaped |= now != drawing.now;
        drawing.now = now;
    }
}
