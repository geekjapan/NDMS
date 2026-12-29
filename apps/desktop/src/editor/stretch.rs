// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from StretchPolicy.cs and PianoRollView.BeginStretch at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

const EPS: f64 = 1e-9;

/// A selected note at the press, in roll beats. Its clip allows `floor..ceiling`.
#[derive(Clone, Copy)]
struct Member {
    start: f64,
    length: f64,
    floor: f64,
    ceiling: f64,
}

/// One scale for every selected note about a note-on that stays put.
struct Stretch {
    anchor: f64,
    edge: f64,
    direction: f64,
    min: f64,
    max: f64,
}

impl Stretch {
    /// Returns `None` when the notes span no time.
    fn begin(notes: &[Member], grabbed: f64, left: bool, min_length: f64) -> Option<Self> {
        let mut start = f64::INFINITY;
        let mut end = f64::NEG_INFINITY;
        let mut last = f64::NEG_INFINITY;
        for note in notes {
            start = start.min(note.start);
            end = end.max(note.start + note.length);
            last = last.max(note.start);
        }
        if end <= start {
            return None;
        }
        let distinct = last - start > EPS;
        let from_first = distinct && grabbed - start <= EPS;
        let from_last = distinct && last - grabbed <= EPS;
        // A shared start has no note-on span, so its longest note supplies the length.
        let (anchor, edge) = if from_first {
            (last, start)
        } else {
            (start, if distinct { last } else { end })
        };
        let (mut min, mut max) = (EPS, f64::INFINITY);
        for note in notes {
            min = min.max((min_length / note.length.max(EPS)).min(1.));
            let mut limit = |offset: f64, bound: f64, grows: bool| {
                if offset != 0. {
                    let scale = (bound - anchor) / offset;
                    if grows {
                        max = max.min(scale.max(1.));
                    } else {
                        min = min.max(scale.min(1.));
                    }
                }
            };
            let first = note.start - anchor;
            let release = first + note.length;
            limit(first, note.floor, first < 0.);
            limit(release, note.ceiling, release > 0.);
        }
        Some(Self {
            anchor,
            edge,
            // The left edge of an inner note, or of a chord, moves against the pointer.
            direction: if left && !from_first && !from_last {
                -1.
            } else {
                1.
            },
            min,
            max,
        })
    }

    /// A snapped edge beyond the limits takes the nearest grid line inside them. When none
    /// fits, it stays where it started.
    fn scale(&self, movement: f64, grid: Option<EditGrid<'_>>, origin: f64) -> f64 {
        let span = self.edge - self.anchor;
        let mut edge = self.edge + movement * self.direction;
        if let Some(grid) = grid
            && movement.abs() > EPS
        {
            let bounds = [self.min, self.max].map(|scale| self.anchor + span * scale);
            let low = bounds[0].min(bounds[1]);
            let high = bounds[0].max(bounds[1]);
            // Rounding must not reject a line that lies on a limit.
            let inside = low - EPS..=high + EPS;
            edge = grid.snap(origin + edge) - origin;
            if !inside.contains(&edge) {
                let limit = edge.clamp(low, high);
                edge = grid
                    .around(origin + limit)
                    .map(|line| line - origin)
                    .into_iter()
                    .filter(|line| inside.contains(line))
                    .min_by(|a, b| (a - limit).abs().total_cmp(&(b - limit).abs()))
                    .unwrap_or(self.edge);
            }
        }
        ((edge - self.anchor) / span).clamp(self.min, self.max)
    }
}

impl ClipSet<'_> {
    // Where the roll shows a note, relative to its beat in the clip.
    fn roll_offset(&self, member: clip_set::RollNote<'_>) -> f64 {
        if !self.multi() {
            return 0.;
        }
        let clip = member.clip;
        clip.arrangement_onset(member.note)
            .map_or(clip.target.clip.start, |onset| onset - member.note.start)
            - self.origin
    }
}

impl Editor {
    /// Alt on a note edge: `offset` places the grabbed note in the roll and `movement` is the
    /// pointer's distance from the press. Returns `None` when the notes span no time.
    pub(super) fn stretch_notes(
        &self,
        ui: &Ui,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        (note, offset, left): (NoteId, f64, bool),
        movement: f64,
    ) -> Option<Vec<Command>> {
        let grabbed = clips.note(note)?;
        let selected = self.selected_roll_notes(clips, Some(note));
        let members: Vec<_> = selected
            .iter()
            .map(|&member| {
                let offset = if member.clip.target.id == grabbed.clip.target.id {
                    offset
                } else {
                    clips.roll_offset(member)
                };
                let bounds = member.clip.source_bounds();
                let (floor, ceiling) = if clips.expand {
                    (-clips.origin, f64::INFINITY)
                } else if clips.multi() {
                    (offset + bounds.start, offset + bounds.end)
                } else {
                    (0., bounds.end)
                };
                let start = member.note.start + offset;
                let member = Member {
                    start,
                    length: member.note.end - member.note.start,
                    floor,
                    ceiling,
                };
                (offset, member)
            })
            .collect();
        let notes: Vec<_> = members.iter().map(|&(_, member)| member).collect();
        let start = grabbed.note.start + offset;
        let min_length = self.min_note_length(clips, start, false);
        let stretch = Stretch::begin(&notes, start, left, min_length)?;
        let snap = self.grid_settings.snap && !ui.input(|input| input.modifiers.shift);
        let edit_grid = snap.then(|| self.edit_grid(clips.active.target));
        let scale = stretch.scale(movement, edit_grid, clips.origin);
        if (scale - 1.).abs() <= EPS {
            return Some(Vec::new());
        }
        let painter = ui.painter().with_clip_rect(grid.canvas);
        // The session transform also scales the times of the note expression.
        let mut changes = std::collections::BTreeMap::<_, Vec<_>>::new();
        for (&member, (offset, original)) in selected.iter().zip(members) {
            let start = stretch.anchor + (original.start - stretch.anchor) * scale;
            let start = start.max(original.floor.min(original.start)) - offset;
            let length = original.length * scale;
            let pitch = member.note.pitch as u8;
            clip_set::paint_pitch(
                &painter,
                clips,
                grid,
                member.clip,
                start,
                start + length,
                pitch,
            );
            let data = member.data();
            changes.entry(member.clip.target.id).or_default().push((
                member.id,
                Some(ndms_session::SessionNote {
                    pitch,
                    start,
                    length,
                    velocity: number(&data["velocity"], 1.),
                    articulation: data["articulation"].as_u64().unwrap_or(0) as u32,
                }),
            ));
        }
        Some(
            changes
                .into_iter()
                .map(|(clip, changes)| Command::TransformMidiNotes {
                    clip,
                    changes,
                    additions: Vec::new(),
                })
                .collect(),
        )
    }
}
