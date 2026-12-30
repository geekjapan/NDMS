// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.LaneControl and GroupMovePolicy at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct ClipPress {
    pub id: ClipId,
    pub stamp: Stamp,
    pub modifiers: egui::Modifiers,
}

#[derive(Clone, Copy)]
pub(super) enum Placement {
    Move,
    Copy { linked: bool },
    Trim(TrimEdge),
    Stretch(TrimEdge),
    Loop,
    Slip,
}

impl Placement {
    pub fn edge(self) -> Option<TrimEdge> {
        match self {
            Self::Trim(edge) | Self::Stretch(edge) => Some(edge),
            Self::Loop => Some(TrimEdge::End),
            Self::Move | Self::Copy { .. } | Self::Slip => None,
        }
    }

    pub fn from_press(modifiers: egui::Modifiers) -> Self {
        if modifiers.command || modifiers.ctrl {
            Self::Copy {
                linked: modifiers.shift,
            }
        } else {
            Self::Move
        }
    }
}

// The session appends the placed clips in request order after carving any
// stationary clips. Resolve them from the back, including coincident starts. A paste may
// have moved all of them later by the same amount.
pub(super) struct PendingCopy {
    pub before: Stamp,
    pub destinations: Vec<(TrackId, f64)>,
}

impl PendingCopy {
    pub fn reselect(self, arrangement: &mut Arrangement, session: &ProjectSession, song: &Song) {
        let stamp = session.stamp();
        if self.before.generation != stamp.generation || self.before.revision + 1 != stamp.revision
        {
            return;
        }
        let mut placed = Vec::with_capacity(self.destinations.len());
        let mut offsets = std::collections::HashMap::<TrackId, usize>::new();
        let mut shift = None;
        for (track, start) in self.destinations.into_iter().rev() {
            let offset = offsets.entry(track).or_default();
            *offset += 1;
            let Some(row) = song.track(track) else { return };
            let Some(index) = row.clips.len().checked_sub(*offset) else {
                return;
            };
            let moved = row.clips[index].start - start;
            if (moved - *shift.get_or_insert(moved)).abs() > 1e-6 {
                return;
            }
            let Some(id) = clip_id(session, row, index) else {
                return;
            };
            placed.push((id, track, index));
        }
        let isolated =
            arrangement.picked_alone && arrangement.additional.iter().all(|(_, alone)| *alone);
        arrangement.select_placed(
            placed
                .into_iter()
                .rev()
                .map(|(id, track, index)| (track, index, id)),
            isolated,
        );
    }
}

pub(super) struct CopyTarget {
    pub id: ClipId,
    pub track: TrackId,
    pub start: f64,
    pub end: f64,
    pub row: Option<usize>,
}

pub(super) fn targets(
    song: &Song,
    outline: &Outline,
    scope: &[ClipTarget<'_>],
    delta: f64,
    rows: isize,
) -> Option<Vec<CopyTarget>> {
    let delta = scope.iter().fold(delta, |d, item| d.max(-item.clip.start));
    if scope.is_empty()
        || rows == 0 && delta.abs() <= 1e-9
        || overlaps_hidden_clip(outline, scope, delta)
    {
        return None;
    }
    scope
        .iter()
        .map(|item| {
            // Hidden partners can follow in time, but have no visible row to shift.
            let (row, track) = if outline.hidden(item.track) {
                (rows == 0).then_some((None, item.track))?
            } else {
                let row = outline.position(item.track).checked_add_signed(rows)?;
                let track = &song.tracks[*outline.rows.get(row)?];
                if track.kind != item.track.kind {
                    return None;
                }
                (Some(row), track)
            };
            let start = (item.clip.start + delta).max(0.);
            let end = start + (item.clip.end - item.clip.start);
            if scope.iter().any(|src| {
                src.track.id == track.id
                    && start < src.clip.end - 1e-9
                    && end > src.clip.start + 1e-9
            }) {
                return None;
            }
            Some(CopyTarget {
                id: item.id,
                track: track.id,
                row,
                start,
                end,
            })
        })
        .collect()
}
