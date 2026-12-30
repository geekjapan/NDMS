// SPDX-License-Identifier: AGPL-3.0-only
// Multi-clip editing follows ClipSet and PianoRollView at Nota ea4778c2,
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use std::ops::Range;

use super::*;

const EPS: f64 = 1e-9;

#[derive(Clone, Copy)]
pub(super) struct OpenClip<'a> {
    pub(super) target: SelectedClip<'a>,
    pub(super) notes: &'a [Note],
    pub(super) ids: &'a [NoteId],
    pub(super) locked: bool,
    pub(super) hidden: bool,
    region: Option<ClipLoop>,
    /// Shown alone, on its own beats. Several clips show what each repeat plays.
    alone: bool,
    pub(super) source: Option<u64>,
}

impl<'a> OpenClip<'a> {
    fn new(target: SelectedClip<'a>, locked: bool) -> Option<Self> {
        let ClipContent::Midi(notes) = &target.clip.content else {
            return None;
        };
        Some(Self {
            target,
            notes,
            ids: target.session.note_ids(target.id).unwrap_or_default(),
            locked,
            hidden: false,
            region: midi_loop(target.data),
            alone: false,
            source: target.data["clipSourceId"].as_u64().filter(|&id| id != 0),
        })
    }

    pub(super) fn note(self, index: usize) -> Option<RollNote<'a>> {
        Some(RollNote {
            clip: self,
            index,
            id: *self.ids.get(index)?,
            note: self.notes.get(index)?,
        })
    }

    pub(super) fn source_bounds(self) -> Range<f64> {
        match self.region {
            Some(region) if !self.alone => region.begin..region.end,
            _ => 0.0..source_length(self.target),
        }
    }

    fn arrangement_windows(self) -> impl Iterator<Item = (f64, Range<f64>)> {
        let clip = self.target.clip;
        let width = clip.end - clip.start;
        // The first phased window and one repeat cover all the source beats that can play.
        crate::arrangement::occurrences(self.region, width, 0.0, width)
            .take(2)
            .map(move |part| (clip.start + part.offset - part.begin, part.begin..part.end))
    }

    pub(super) fn arrangement_onset(self, note: &Note) -> Option<f64> {
        self.arrangement_windows().find_map(|(offset, source)| {
            source.contains(&note.start).then_some(note.start + offset)
        })
    }

    fn accepts_transfer(self) -> bool {
        let link = &self.target.data["clipSourceId"];
        !self.locked
            && self.target.data["loop"].is_null()
            && (link.is_null() || link.as_u64() == Some(0))
    }
}

#[derive(Clone, Copy)]
pub(super) struct RollNote<'a> {
    pub(super) clip: OpenClip<'a>,
    pub(super) index: usize,
    pub(super) id: NoteId,
    pub(super) note: &'a Note,
}

impl<'a> RollNote<'a> {
    pub(super) fn data(self) -> &'a Value {
        &self.clip.target.data["notes"][self.index]
    }
}

#[derive(Clone, Copy)]
pub(super) struct VisibleNote<'a> {
    pub(super) note: RollNote<'a>,
    pub(super) offset: f64,
    pub(super) rect: Rect,
}

#[derive(Clone, Copy)]
pub(super) struct Placement<'a> {
    pub(super) clip: OpenClip<'a>,
    pub(super) source_start: f64,
    pub(super) remaining: f64,
}

pub(super) struct ClipSet<'a> {
    pub(super) clips: Vec<OpenClip<'a>>,
    pub(super) active: OpenClip<'a>,
    pub(super) references: Vec<OpenClip<'a>>,
    track_mode: bool,
    pub(super) origin: f64,
    pub(super) bar_beats: f64,
    pub(super) expand: bool,
    pub(super) length: f64,
}

impl<'a> ClipSet<'a> {
    pub(super) fn new(primary: SelectedClip<'a>, editor: &Editor) -> Option<Self> {
        // Nota's roll counts the transport numerator even when the pointer grid
        // follows a meter track. Multi-clip origin and Quantize use this same bar.
        let bar_beats = f64::from(project_bar(primary.session));
        if primary.session_slot.is_some() {
            let active = OpenClip::new(primary, false)?;
            return Some(Self {
                clips: vec![active],
                active,
                references: Vec::new(),
                track_mode: false,
                expand: false,
                origin: primary.clip.start,
                bar_beats,
                length: primary.clip.end - primary.clip.start,
            });
        }
        let state = &editor.multi_clip;
        let track_mode = editor.clip_panel.track_mode;
        let mut clips = vec![OpenClip::new(primary, state.locked.contains(&primary.id))?];
        let mut seen = BTreeSet::from([primary.id]);
        let resolve = |(id, selection)| {
            SelectedClip::resolve(primary.session, primary.song, selection)
                .filter(|target| target.id == id)
        };
        if track_mode {
            clips.extend(
                primary
                    .track
                    .clips
                    .iter()
                    .enumerate()
                    .filter_map(|(index, clip)| {
                        if !matches!(clip.content, ClipContent::Midi(_)) {
                            return None;
                        }
                        let target = SelectedClip::resolve(
                            primary.session,
                            primary.song,
                            Selection {
                                track: primary.track.id,
                                clip: Some(index),
                            },
                        )?;
                        seen.insert(target.id)
                            .then(|| OpenClip::new(target, state.locked.contains(&target.id)))?
                    }),
            );
        } else {
            for target in editor.tool_clips.iter().copied().filter_map(resolve) {
                if seen.insert(target.id)
                    && let Some(clip) = OpenClip::new(target, state.locked.contains(&target.id))
                {
                    clips.push(clip);
                }
            }
        }
        let references = editor
            .reference_clips
            .iter()
            .copied()
            .chain(editor.tool_clips.iter().copied().filter(|_| track_mode))
            .filter_map(resolve)
            .filter(|target| seen.insert(target.id))
            .filter_map(|target| {
                let mut clip = OpenClip::new(target, true)?;
                clip.hidden = state.hidden_tracks.contains(&target.track.id);
                Some(clip)
            })
            .collect();
        clips.sort_by(|a, b| {
            a.target
                .clip
                .start
                .total_cmp(&b.target.clip.start)
                .then(a.target.track.number.cmp(&b.target.track.number))
                .then(a.target.id.cmp(&b.target.id))
        });
        let mut active = state
            .active
            .and_then(|id| clips.iter().find(|clip| clip.target.id == id))
            .copied()
            .unwrap_or_else(|| OpenClip::new(primary, false).expect("the primary MIDI clip"));
        active.locked = false;
        if let Some(clip) = clips
            .iter_mut()
            .find(|clip| clip.target.id == active.target.id)
        {
            clip.locked = false;
        }
        for clip in &mut clips {
            if clip.target.id != active.target.id
                && state.hidden_tracks.contains(&clip.target.track.id)
            {
                clip.hidden = true;
                clip.locked = true;
            }
        }
        let (origin, length) = if track_mode || clips.len() > 1 {
            let earliest = clips[0].target.clip.start;
            let origin = if track_mode {
                0.0
            } else {
                (earliest / bar_beats + EPS).floor() * bar_beats
            };
            let end = clips
                .iter()
                .map(|clip| clip.target.clip.end)
                .fold(earliest, f64::max);
            (origin, (end - origin).max(MIN_LENGTH))
        } else {
            active.alone = true;
            clips[0].alone = true;
            (primary.clip.start, source_length(primary))
        };
        Some(Self {
            expand: editor.clip_panel.expand_notes && Self::can_expand(&clips),
            clips,
            active,
            references,
            track_mode,
            origin,
            bar_beats,
            length,
        })
    }

    // A left trim would detach a linked source or alter loop phase.
    pub(super) fn can_expand(clips: &[OpenClip<'_>]) -> bool {
        clips
            .iter()
            .all(|c| c.locked || c.target.session_slot.is_none() && c.accepts_transfer())
    }

    pub(super) fn multi(&self) -> bool {
        self.track_mode || self.clips.len() > 1
    }

    pub(super) fn view_bounds(&self) -> Range<f64> {
        self.references.iter().fold(0.0..self.length, |view, clip| {
            view.start.min(clip.target.clip.start - self.origin)
                ..view.end.max(clip.target.clip.end - self.origin)
        })
    }

    pub(super) fn pitch_notes(&self) -> impl Iterator<Item = &Note> {
        self.clips
            .iter()
            .chain(&self.references)
            .filter(|clip| !clip.hidden)
            .flat_map(|clip| clip.notes)
    }

    pub(super) fn note(&self, id: NoteId) -> Option<RollNote<'a>> {
        self.clips
            .iter()
            .filter(|clip| !clip.locked)
            .find_map(|clip| clip.note(clip.ids.binary_search(&id).ok()?))
    }

    fn unlocked_notes(&self) -> impl Iterator<Item = RollNote<'a>> {
        self.clips
            .iter()
            .filter(|clip| !clip.locked)
            .flat_map(|clip| (0..clip.notes.len()).filter_map(move |index| clip.note(index)))
    }

    pub(super) fn unique_notes(
        notes: impl IntoIterator<Item = RollNote<'a>>,
    ) -> impl Iterator<Item = RollNote<'a>> {
        let mut sources = BTreeSet::new();
        notes.into_iter().filter(move |note| {
            note.clip
                .source
                .is_none_or(|source| sources.insert((source, note.index)))
        })
    }

    // One clip may be looped on the arrangement. Render its visible occurrences,
    // all sharing the authored note identity used by selection and edits.
    pub(super) fn visible(&self, grid: RollGeometry<'_>) -> Vec<VisibleNote<'a>> {
        let mut visible = Vec::new();
        for clip in self
            .clips
            .iter()
            .copied()
            .filter(|clip| !clip.hidden && clip.target.id != self.active.target.id)
            .chain(std::iter::once(self.active))
        {
            for (offset, bounds) in self.slices(clip, grid) {
                visible.extend(clip.notes.iter().enumerate().filter_map(|(index, note)| {
                    if self.multi() && note.end <= note.start {
                        return None;
                    }
                    let rect = note_rect(
                        grid,
                        note.start,
                        note.end,
                        note.pitch as u8,
                        offset,
                        &bounds,
                    )?;
                    Some(VisibleNote {
                        note: clip.note(index)?,
                        offset,
                        rect,
                    })
                }));
            }
        }
        visible
    }

    pub(super) fn slices(
        &self,
        clip: OpenClip<'_>,
        grid: RollGeometry<'_>,
    ) -> impl Iterator<Item = (f64, Range<f64>)> {
        self.slices_with_axis(clip, grid, self.multi())
    }

    pub(super) fn slices_with_axis(
        &self,
        clip: OpenClip<'_>,
        grid: RollGeometry<'_>,
        arrangement_axis: bool,
    ) -> impl Iterator<Item = (f64, Range<f64>)> {
        (!arrangement_axis)
            .then_some((0.0, f64::NEG_INFINITY..f64::INFINITY))
            .into_iter()
            .chain(
                self.arrangement_slices(clip, grid)
                    .filter(move |_| arrangement_axis),
            )
    }

    fn arrangement_slices(
        &self,
        clip: OpenClip<'_>,
        grid: RollGeometry<'_>,
    ) -> impl Iterator<Item = (f64, Range<f64>)> {
        let left = clip.target.clip.start - self.origin;
        let width = clip.target.clip.end - clip.target.clip.start;
        let first = grid.first - left;
        let last = grid.beat(grid.canvas.right()) - left;
        crate::arrangement::occurrences(clip.region, width, first, last)
            .map(move |part| (left + part.offset - part.begin, part.begin..part.end))
    }

    pub(super) fn paint_references(&self, painter: &egui::Painter, grid: RollGeometry<'_>) {
        for &clip in self.references.iter().filter(|clip| !clip.hidden) {
            let tone = mix(themed(WELL), track_color(clip.target.track.color), 0.25);
            for (offset, bounds) in self.arrangement_slices(clip, grid) {
                for note in clip.notes {
                    if note.end > note.start
                        && let Some(rect) = note_rect(
                            grid,
                            note.start,
                            note.end,
                            note.pitch as u8,
                            offset,
                            &bounds,
                        )
                    {
                        painter.rect_filled(rect, 2.0, tone);
                    }
                }
            }
        }
    }

    // PianoRollView.cs:404,407
    pub(super) fn paint_gaps(&self, painter: &egui::Painter, grid: RollGeometry<'_>, area: Rect) {
        let gap = |left: f64, right: f64| {
            let a = grid.x(left);
            let b = grid.x(right);
            let span = Rect::from_x_y_ranges(a..=b, area.y_range()).intersect(area);
            if span.is_positive() {
                painter.rect_filled(span, 0., role("SurfaceAbyss").gamma_multiply_u8(0xC8));
            }
            for x in [a, b] {
                if area.x_range().contains(x) {
                    painter.vline(x, area.y_range(), Stroke::new(1., role("TextStrong")));
                }
            }
        };
        let mut end = f64::NEG_INFINITY;
        for clip in &self.clips {
            let start = if self.multi() {
                clip.target.clip.start - self.origin
            } else {
                0.
            };
            if start > end + EPS {
                gap(end, start);
            }
            end = end.max(if self.multi() {
                clip.target.clip.end - self.origin
            } else {
                self.length
            });
        }
        gap(end, f64::INFINITY);
    }

    pub(super) fn hit(visible: &[VisibleNote<'a>], pointer: Pos2) -> Option<VisibleNote<'a>> {
        visible
            .iter()
            .rev()
            .find(|note| note.rect.contains(pointer) && !note.note.clip.locked)
            .copied()
    }

    pub(super) fn local_in_clip(&self, clip: OpenClip<'_>, editor_beat: f64) -> Option<f64> {
        if clip.locked {
            return None;
        }
        if !self.multi() {
            return (0.0..self.length)
                .contains(&editor_beat)
                .then_some(editor_beat);
        }
        let beat = self.origin + editor_beat;
        (clip.target.clip.start..clip.target.clip.end)
            .contains(&beat)
            .then(|| source_cursor(clip.target, beat))
    }

    pub(super) fn source_representative(&self, clip: OpenClip<'a>) -> OpenClip<'a> {
        if let Some(source) = clip.source {
            std::iter::once(self.active)
                .chain(self.clips.iter().copied())
                .find(|candidate| !candidate.locked && candidate.source == Some(source))
                .unwrap_or(clip)
        } else {
            clip
        }
    }

    pub(super) fn placement(&self, editor_beat: f64) -> Option<Placement<'a>> {
        let active = self.active;
        if self.expand {
            let beat = self.origin + editor_beat;
            return (beat >= 0.).then_some(Placement {
                clip: active,
                source_start: beat - active.target.clip.start,
                remaining: f64::INFINITY,
            });
        }
        if !self.multi() {
            return self
                .local_in_clip(active, editor_beat)
                .map(|source_start| Placement {
                    clip: active,
                    source_start,
                    remaining: self.length - source_start,
                });
        }
        let beat = self.origin + editor_beat;
        let clip = std::iter::once(active)
            .chain(self.clips.iter().copied().rev().filter(|clip| {
                clip.target.id != active.target.id && clip.target.track.id == active.target.track.id
            }))
            .find(|clip| {
                !clip.locked && (clip.target.clip.start..clip.target.clip.end).contains(&beat)
            })?;
        let from = source_cursor(clip.target, beat);
        let remaining = (clip.target.clip.end - beat).min(clip.source_bounds().end - from);
        (remaining >= MIN_LENGTH && from >= 0.0).then_some(Placement {
            clip,
            source_start: from,
            remaining,
        })
    }

    pub(super) fn placement_near(&self, raw: f64, snapped: f64) -> Option<Placement<'a>> {
        let owner = self.placement(raw)?;
        Some(
            self.placement(snapped)
                .filter(|place| place.clip.target.id == owner.clip.target.id)
                .unwrap_or(owner),
        )
    }

    /// The source beat at the left edge of the active clip. The lanes show the first pass of a
    /// loop, under the notes of that pass.
    pub(super) fn first_source_beat(&self) -> f64 {
        self.active
            .region
            .filter(|_| self.multi())
            .map_or(0.0, |region| {
                region.begin + region.offset.rem_euclid(region.end - region.begin)
            })
    }

    fn same_track_neighbours(
        &self,
        from: OpenClip<'a>,
    ) -> impl DoubleEndedIterator<Item = OpenClip<'a>> + '_ {
        self.clips.iter().copied().filter(move |clip| {
            clip.accepts_transfer()
                && clip.target.track.id == from.target.track.id
                && clip.target.id != from.target.id
        })
    }

    fn reach(&self, from: OpenClip<'a>) -> Range<f64> {
        let mut reach = from.target.clip.start..from.target.clip.end;
        if !from.accepts_transfer() {
            return reach;
        }
        let mut component = None::<Range<f64>>;
        let mut includes_source = false;
        for clip in &self.clips {
            if !clip.accepts_transfer() || clip.target.track.id != from.target.track.id {
                continue;
            }
            let interval = clip.target.clip.start..clip.target.clip.end;
            match &mut component {
                Some(group) if interval.start <= group.end + EPS => {
                    group.end = group.end.max(interval.end);
                }
                Some(_) if includes_source => break,
                _ => component = Some(interval),
            }
            includes_source |= clip.target.id == from.target.id;
            if includes_source && let Some(group) = &component {
                reach = group.clone();
            }
        }
        reach
    }

    pub(super) fn move_target(
        &self,
        member: RollNote<'a>,
        delta: f64,
    ) -> Option<(OpenClip<'a>, f64)> {
        self.landing(member, delta, member.note.end - member.note.start)
    }

    /// Where a copy starts, and the end of the clip it lands in (ClipSet.ShiftTarget).
    fn copy_target(&self, member: RollNote<'a>, delta: f64) -> Option<(OpenClip<'a>, f64, f64)> {
        let (clip, start) = self.landing(member, delta, 0.)?;
        let end = if self.expand {
            f64::INFINITY
        } else {
            clip.source_bounds().end
        };
        Some((clip, start, end))
    }

    /// The clip that takes a shifted note, with room for `length` after its start.
    fn landing(
        &self,
        member: RollNote<'a>,
        delta: f64,
        length: f64,
    ) -> Option<(OpenClip<'a>, f64)> {
        let from = member.clip;
        let start = member.note.start + delta;
        if self.expand {
            return Some((from, start.max(-from.target.clip.start)));
        }
        let source = from.source_bounds();
        if (source.start - EPS..source.end - EPS).contains(&start) {
            return (start + length <= source.end + EPS).then_some((from, start.max(source.start)));
        }
        if !from.accepts_transfer() {
            return None;
        }
        let arrangement = from.target.clip.start + start;
        if !self.reach(from).contains(&arrangement) {
            return None;
        }
        let active = self.active.target.id;
        let clip = self
            .same_track_neighbours(from)
            .filter(|clip| {
                (clip.target.clip.start..clip.target.clip.end).contains(&arrangement)
                    && arrangement + length <= clip.target.clip.end + EPS
            })
            .max_by(|a, b| {
                (a.target.id == active)
                    .cmp(&(b.target.id == active))
                    .then(a.target.clip.start.total_cmp(&b.target.clip.start))
            })?;
        Some((clip, arrangement - clip.target.clip.start))
    }

    fn move_range(&self, member: RollNote<'a>) -> Range<f64> {
        let clip = member.clip;
        if self.expand {
            return (-clip.target.clip.start - member.note.start).min(0.)..f64::INFINITY;
        }
        let mut source = clip.source_bounds();
        if clip.accepts_transfer() {
            let reach = self.reach(clip);
            source.start = reach.start - clip.target.clip.start;
            source.end = reach.end - clip.target.clip.start;
        }
        (source.start - member.note.start).min(0.0)..(source.end - member.note.end).max(0.0)
    }

    fn valid_move(&self, notes: &[RollNote<'a>], delta: f64) -> bool {
        notes
            .iter()
            .all(|&note| self.move_target(note, delta).is_some())
    }

    fn bounded_move_delta(&self, notes: &[RollNote<'a>], delta: f64) -> f64 {
        let delta = notes.iter().fold(delta, |delta, &note| {
            let range = self.move_range(note);
            delta.clamp(range.start, range.end)
        });
        if delta.abs() <= EPS || self.valid_move(notes, delta) {
            return delta;
        }
        let within_owner = notes.iter().fold(delta, |delta, member| {
            let bounds = member.clip.source_bounds();
            delta.clamp(
                (bounds.start - member.note.start).min(0.0),
                (bounds.end - member.note.end).max(0.0),
            )
        });
        if self.valid_move(notes, within_owner) {
            within_owner
        } else {
            0.0
        }
    }

    fn keyboard_delta(&self, notes: &[RollNote<'a>], requested: f64) -> f64 {
        let ordinary = self.bounded_move_delta(notes, requested);
        if ordinary.abs() > EPS || requested.abs() <= EPS {
            return ordinary;
        }
        // An arrow can land past the interval where the note would straddle the seam.
        let forward = requested > 0.0;
        let direction = requested.signum();
        let mut candidates = Vec::new();
        for &member in notes {
            let from = member.clip;
            if !from.accepts_transfer() {
                continue;
            }
            let source = from.target.clip;
            let reach = self.reach(from);
            let length = member.note.end - member.note.start;
            let original = source.start + member.note.start;
            for other in self.same_track_neighbours(from) {
                let destination = other.target.clip;
                let edge = if forward {
                    destination.start.max(source.end)
                } else {
                    (destination.end - length).min((source.start - EPS).next_down())
                };
                let delta = edge - original;
                if (destination.start..destination.end).contains(&edge)
                    && reach.contains(&edge)
                    && edge + length <= destination.end + EPS
                    && delta * direction >= requested * direction - EPS
                {
                    candidates.push(delta);
                }
            }
        }
        candidates.sort_unstable_by(|a, b| a.abs().total_cmp(&b.abs()));
        candidates.dedup();
        candidates
            .into_iter()
            .find(|&delta| self.valid_move(notes, delta))
            .unwrap_or(0.0)
    }
}

pub(super) fn note_rect(
    grid: RollGeometry<'_>,
    start: f64,
    end: f64,
    pitch: u8,
    offset: f64,
    bounds: &Range<f64>,
) -> Option<Rect> {
    if !grid.visible_pitch(pitch)
        || end <= bounds.start
        || start >= bounds.end
        || end + offset < grid.first
        || start + offset > grid.beat(grid.canvas.right())
    {
        return None;
    }
    let rect = grid.note_rect(
        start.max(bounds.start) + offset,
        end.min(bounds.end) + offset,
        pitch,
    );
    let bounds = Rect::from_x_y_ranges(
        grid.x(bounds.start + offset)..=grid.x(bounds.end + offset),
        grid.canvas.y_range(),
    );
    Some(rect.intersect(bounds).intersect(grid.canvas))
}

#[derive(Default)]
pub(super) struct MultiClip {
    pub(super) active: Option<ClipId>,
    pub(super) locked: BTreeSet<ClipId>,
    pub(super) scope: Vec<ClipId>,
    pub(super) track: Option<ndms_session::TrackId>,
    pub(super) hidden_tracks: BTreeSet<ndms_session::TrackId>,
    pub(super) shared_axis: bool,
    pub(super) reveal: Option<f64>,
    last_pick: Option<(Stamp, TrackId, f32, ClipId)>,
    drag: Option<Drag>,
    copy: Option<PendingCopies>,
    preview: Option<(Stamp, Vec<Command>)>,
    revision: u64,
}

struct Drag {
    stamp: Stamp,
    anchor: Pos2,
    kind: DragKind,
}

enum DragKind {
    Handle(note_handles::Handle),
    Marquee { extend: bool },
    Move { note: NoteId, time: f64, copy: bool },
}

impl MultiClip {
    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(super) fn copying(&self) -> bool {
        self.copy.is_some()
    }

    pub(super) fn cancel_drag(&mut self) -> bool {
        self.preview = None;
        self.drag.take().is_some()
    }

    pub(super) fn cancel_stale(&mut self, stamp: Stamp) {
        if self.drag.as_ref().is_some_and(|drag| drag.stamp != stamp) {
            self.cancel_drag();
        }
    }

    pub(super) fn preview(&self, stamp: Stamp) -> Option<(u64, &[Command])> {
        let (active, commands) = self.preview.as_ref()?;
        (*active == stamp).then_some((self.revision, commands))
    }

    pub(super) fn set_preview(&mut self, stamp: Stamp, commands: Vec<Command>) {
        if commands.is_empty() {
            self.preview = None;
        } else if self
            .preview
            .as_ref()
            .is_none_or(|(before, edits)| *before != stamp || *edits != commands)
        {
            self.revision = self.revision.wrapping_add(1);
            self.preview = Some((stamp, commands));
        }
    }
}

const STRIP_HEIGHT: f32 = 20.0;
const STRIP_ROWS: usize = 3;

impl ClipSet<'_> {
    fn strip_tracks(&self) -> impl Iterator<Item = usize> {
        let tracks: BTreeSet<_> = self
            .clips
            .iter()
            .chain(&self.references)
            .map(|clip| clip.target.track.number)
            .collect();
        let active = self.active.target.track.number;
        std::iter::once(active).chain(tracks.into_iter().filter(move |&track| track != active))
    }

    pub(super) fn strip_height(&self) -> f32 {
        if self.multi() || !self.references.is_empty() {
            self.strip_tracks().take(STRIP_ROWS).count() as f32 * STRIP_HEIGHT
        } else {
            0.0
        }
    }
}

impl Editor {
    pub(super) fn sync_clip_set(&mut self, clips: &ClipSet<'_>) {
        let scope: Vec<_> = clips.clips.iter().map(|clip| clip.target.id).collect();
        if self.multi_clip.scope != scope || self.multi_clip.shared_axis != clips.multi() {
            self.multi_clip.cancel_drag();
            self.drag = None;
            self.note_press = None;
            self.tools.reset_target();
            self.note_copy = None;
            self.multi_clip.copy = None;
            self.multi_clip.locked.retain(|id| scope.contains(id));
            if clips.multi() != self.multi_clip.shared_axis {
                self.zoom = 0.0;
                self.first = 0.0;
                self.anchor = clips.active.target.clip.start - clips.origin;
            }
            self.multi_clip.last_pick = None;
            self.lanes.change_scope();
            self.multi_clip.scope = scope;
            self.multi_clip.shared_axis = clips.multi();
        }
        if clips.multi() {
            self.multi_clip.active = Some(clips.active.target.id);
            self.multi_clip.locked.remove(&clips.active.target.id);
            self.selected_notes
                .retain(|&note| clips.note(note).is_some());
        } else {
            self.multi_clip.active = None;
            self.multi_clip.locked.clear();
            self.selected_notes
                .retain(|id| clips.active.ids.binary_search(id).is_ok());
        }
        if let Some(copy) = self.multi_clip.copy.take() {
            if let Some(selected) = copy.confirm(clips) {
                self.clear_notes();
                self.selected_notes = selected;
            } else {
                self.duplicate_feedback = Some(DUPLICATE_UNCONFIRMED);
            }
        }
    }

    fn activate_roll_clip(
        &mut self,
        clip: OpenClip<'_>,
        reveal: Option<RollGeometry<'_>>,
        origin: f64,
    ) {
        let id = clip.target.id;
        if self.multi_clip.active != Some(id) || self.multi_clip.locked.contains(&id) {
            self.cancel_gestures();
            self.tools.reset_target();
            self.multi_clip.active = Some(id);
            self.multi_clip.locked.remove(&id);
            self.note = None;
            self.anchor = clip.target.clip.start - origin;
        }
        if let Some(grid) = reveal {
            let left = clip.target.clip.start - origin;
            let right = clip.target.clip.end - origin;
            if right <= grid.first || left >= grid.beat(grid.canvas.right()) {
                self.first = left;
            }
        }
    }

    fn lock_roll_clip(&mut self, clip: OpenClip<'_>) {
        let id = clip.target.id;
        if self.multi_clip.active != Some(id) {
            self.cancel_gestures();
            if !self.multi_clip.locked.remove(&id) {
                self.multi_clip.locked.insert(id);
                self.selected_notes
                    .retain(|note| clip.ids.binary_search(note).is_err());
            }
        }
    }

    fn toggle_roll_track(&mut self, clips: &ClipSet<'_>, track: ndms_session::TrackId) {
        self.cancel_gestures();
        self.tools.reset_target();
        if !self.multi_clip.hidden_tracks.remove(&track) {
            self.multi_clip.hidden_tracks.insert(track);
            for clip in &clips.clips {
                if clip.target.track.id == track && clip.target.id != clips.active.target.id {
                    self.selected_notes
                        .retain(|id| clip.ids.binary_search(id).is_err());
                }
            }
        }
    }

    pub(super) fn clip_picker(&mut self, ui: &mut Ui, clips: &ClipSet<'_>) {
        let target = clips.active.target;
        let title = format!("{} / {}", target.track.title, target.clip.title);
        let swatch = ui.id().with("clip-color");
        let arrow = ui.id().with("clip-arrow");
        let picker = ui
            .scope(|ui| {
                ui.set_max_width(if ui.available_width() < 640. {
                    114.
                } else {
                    178.
                });
                egui::Button::new((
                    egui::Atom::custom(swatch, [4., 18.]),
                    secondary(&title),
                    egui::Atom::custom(arrow, [8., 5.]),
                ))
                .frame(false)
                .truncate()
                .atom_ui(ui)
            })
            .inner;
        if let Some(rect) = picker.rect(swatch) {
            ui.painter()
                .rect_filled(rect, 1., track_color(target.track.color));
        }
        if let Some(rect) = picker.rect(arrow) {
            ui.painter().add(egui::Shape::convex_polygon(
                vec![rect.left_top(), rect.center_bottom(), rect.right_top()],
                themed(MUTED),
                Stroke::NONE,
            ));
        }
        let button = picker.response.on_hover_text(&title);
        button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, loc("Open clips")));
        ui.ctx().accesskit_node_builder(button.id, |node| {
            node.set_value(title);
            node.set_has_popup(egui::accesskit::HasPopup::Menu);
        });
        egui::Popup::menu(&button).show(|ui| {
            if clips.strip_height() > 0.0 {
                self.reference_menu(ui, clips, clips.strip_tracks());
                ui.separator();
            }
            self.open_clip_menu(ui, clips);
        });
    }

    fn reference_menu(
        &mut self,
        ui: &mut Ui,
        clips: &ClipSet<'_>,
        tracks: impl Iterator<Item = usize>,
    ) {
        for number in tracks {
            let track = &clips.active.target.song.tracks[number - 1];
            let visible = !self.multi_clip.hidden_tracks.contains(&track.id);
            if ui
                .selectable_label(visible, format!("{} references", track.title))
                .clicked()
            {
                self.toggle_roll_track(clips, track.id);
                ui.close();
            }
        }
    }

    fn open_clip_menu(&mut self, ui: &mut Ui, clips: &ClipSet<'_>) {
        for &clip in &clips.clips {
            let target = clip.target;
            ui.horizontal(|ui| {
                let active = target.id == clips.active.target.id;
                if ui
                    .selectable_label(
                        active,
                        format!(
                            "{} / {} · bar {}",
                            target.track.title,
                            target.clip.title,
                            target
                                .song
                                .bars
                                .bar_at_beat(target.clip.start)
                                .saturating_add(1)
                        ),
                    )
                    .clicked()
                {
                    self.activate_roll_clip(clip, None, clips.origin);
                    self.multi_clip.reveal = Some(target.clip.start - clips.origin);
                    ui.close();
                }
                if ui
                    .add_enabled(
                        !active,
                        egui::Button::selectable(
                            self.multi_clip.locked.contains(&target.id),
                            loc("Lock"),
                        ),
                    )
                    .clicked()
                {
                    self.lock_roll_clip(clip);
                }
            });
        }
    }

    fn pick_strip_clip<'a>(
        &mut self,
        clips: &ClipSet<'a>,
        track: TrackId,
        grid: RollGeometry<'_>,
        x: f32,
    ) -> Option<OpenClip<'a>> {
        let stamp = clips.active.target.session.stamp();
        let beat = grid.beat(x) + clips.origin;
        let mut hits = clips.clips.iter().rev().copied().filter(|clip| {
            let target = clip.target;
            target.track.id == track && (target.clip.start..target.clip.end).contains(&beat)
        });
        let first = hits.next()?;
        let mut picked = first;
        if let Some((owner, row, last_x, previous)) = self.multi_clip.last_pick
            && owner == stamp
            && row == track
            && (x - last_x).abs() <= 4.0
            && (first.target.id == previous || hits.any(|clip| clip.target.id == previous))
        {
            picked = hits.next().unwrap_or(first);
        }
        self.multi_clip.last_pick = Some((stamp, track, x, picked.target.id));
        Some(picked)
    }

    pub(super) fn clip_strip(&mut self, ui: &mut Ui, clips: &ClipSet<'_>, grid: RollGeometry<'_>) {
        let first_y = grid.canvas.top() - clips.strip_height();
        let bounds = Rect::from_min_max(
            pos2(grid.canvas.left(), first_y),
            pos2(grid.canvas.right(), grid.canvas.top()),
        );
        // The strip sits inside the already-allocated roll area, so keep the parent cursor below
        // the roll for the lane divider and controller lanes.
        let strip_area = Rect::from_min_max(
            pos2(grid.canvas.left() - PIANO_GUTTER, first_y),
            pos2(grid.canvas.right(), grid.canvas.top()),
        );
        let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(strip_area));
        ui.painter().rect_filled(bounds, 0.0, themed(PANEL));
        let tracks = clips.strip_tracks().collect::<Vec<_>>();
        for (row, &track) in tracks.iter().take(STRIP_ROWS).enumerate() {
            let y = first_y + row as f32 * STRIP_HEIGHT;
            let track = &clips.active.target.song.tracks[track - 1];
            if row == 0 || row == STRIP_ROWS - 1 && tracks.len() > STRIP_ROWS {
                let (label, tip) = if row == 0 {
                    ("▾".to_owned(), "Go to a clip")
                } else {
                    (
                        format!("+{}", tracks.len() - STRIP_ROWS),
                        "More reference tracks",
                    )
                };
                let button = ui
                    .put(
                        Rect::from_min_size(pos2(bounds.left() - 23., y), vec2(22., STRIP_HEIGHT)),
                        egui::Button::new(
                            egui::RichText::new(label)
                                .size(10.)
                                .color(role("TextSecondary")),
                        )
                        .frame(false),
                    )
                    .on_hover_text(tip);
                button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tip));
                egui::Popup::menu(&button).show(|ui| {
                    if row == 0 {
                        self.open_clip_menu(ui, clips);
                    } else {
                        self.reference_menu(ui, clips, tracks[STRIP_ROWS..].iter().copied());
                    }
                });
            }
            let visible = !self.multi_clip.hidden_tracks.contains(&track.id);
            let action = if visible { "Hide" } else { "Show" };
            let label = format!("{action} reference notes for {}", track.title);
            let eye = ui
                .put(
                    Rect::from_min_size(
                        pos2(bounds.left() - PIANO_GUTTER, y),
                        vec2(20.0, STRIP_HEIGHT),
                    ),
                    egui::Button::selectable(
                        visible,
                        if visible {
                            egui::RichText::new("◉").color(role("TextSecondary"))
                        } else {
                            egui::RichText::new("○").color(role("TextMuted"))
                        },
                    )
                    .fill(egui::Color32::TRANSPARENT),
                )
                .on_hover_text(&label);
            eye.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, true, visible, &label)
            });
            if eye.clicked() {
                self.toggle_roll_track(clips, track.id);
                ui.ctx().request_repaint();
            }
            for clip in clips
                .references
                .iter()
                .filter(|clip| clip.target.track.id == track.id)
            {
                let left = grid
                    .x(clip.target.clip.start - clips.origin)
                    .max(bounds.left());
                let right = grid
                    .x(clip.target.clip.end - clips.origin)
                    .min(bounds.right());
                if right > left {
                    let bar = Rect::from_min_max(
                        pos2(left, y + 1.0),
                        pos2(right, y + STRIP_HEIGHT - 1.0),
                    );
                    let tone = mix(
                        themed(CONTROL),
                        track_color(track.color),
                        if visible { 0.45 } else { 0.15 },
                    );
                    ui.painter().rect_filled(bar, 1.0, tone);
                    ui.painter().with_clip_rect(bar).text(
                        bar.left_center() + vec2(3.0, 0.0),
                        Align2::LEFT_CENTER,
                        &clip.target.clip.title,
                        numeric(10.0),
                        themed(MUTED),
                    );
                }
            }
            for clip in clips
                .clips
                .iter()
                .copied()
                .filter(|clip| clip.target.track.id == track.id)
            {
                let target = clip.target;
                let left = grid.x(target.clip.start - clips.origin).max(bounds.left());
                let right = grid.x(target.clip.end - clips.origin).min(bounds.right());
                if right <= left {
                    continue;
                }
                let active = target.id == clips.active.target.id;
                let locked = self.multi_clip.locked.contains(&target.id);
                let tone = track_color(target.track.color);
                let rect =
                    Rect::from_min_max(pos2(left, y + 1.0), pos2(right, y + STRIP_HEIGHT - 1.0));
                let lock_width = if !active && rect.width() >= 44.0 {
                    19.0
                } else {
                    0.0
                };
                let title = Rect::from_min_max(rect.min, rect.max - vec2(lock_width, 0.0));
                ui.push_id(target.id, |ui| {
                    let response = ui
                        .put(
                            title,
                            egui::Button::new(egui::RichText::new(&target.clip.title).color(
                                // PianoRollView.ClipStrip.cs:245-276
                                if active {
                                    ink_on(tone)
                                } else {
                                    role(if clip.locked {
                                        "TextTertiary"
                                    } else {
                                        "TextSecondary"
                                    })
                                },
                            ))
                            .truncate()
                            .selected(active)
                            .fill(if active { tone } else { themed(CONTROL) })
                            .stroke(Stroke::new(
                                1.0,
                                role(if active {
                                    "TextPrimary"
                                } else {
                                    "BorderDefault"
                                }),
                            )),
                        )
                        .on_hover_text(format!(
                            "Edit {} / {}",
                            target.track.title, target.clip.title
                        ));
                    if !active {
                        ui.painter().rect_filled(
                            Rect::from_min_size(rect.min, vec2(3., rect.height())),
                            1.,
                            tone,
                        );
                    }
                    if response.clicked() {
                        let picked = response
                            .interact_pointer_pos()
                            .and_then(|pos| self.pick_strip_clip(clips, track.id, grid, pos.x))
                            .unwrap_or(clip);
                        self.activate_roll_clip(picked, Some(grid), clips.origin);
                    }
                    if lock_width != 0.0 {
                        let response = ui
                            .put(
                                Rect::from_min_max(pos2(title.right(), rect.top()), rect.max),
                                egui::Button::new(if locked {
                                    egui::RichText::new("▣").color(role("TextSecondary"))
                                } else {
                                    egui::RichText::new("□").color(role("TextTertiary"))
                                })
                                .frame(false),
                            )
                            .on_hover_text(if locked {
                                "Unlock clip"
                            } else {
                                "Lock as a read-only reference"
                            });
                        response.widget_info(|| {
                            WidgetInfo::labeled(
                                WidgetType::Button,
                                true,
                                if locked { "Unlock clip" } else { "Lock clip" },
                            )
                        });
                        if response.clicked() {
                            self.lock_roll_clip(clip);
                        }
                    }
                });
            }
            let mut edges = Vec::new();
            for clip in clips
                .clips
                .iter()
                .chain(&clips.references)
                .filter(|clip| clip.target.track.id == track.id)
            {
                edges.push((clip.target.clip.start, 1_i32));
                edges.push((clip.target.clip.end, -1_i32));
            }
            edges.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut count = 0;
            for pair in edges.windows(2) {
                count += pair[0].1;
                if count < 2 {
                    continue;
                }
                let left = grid.x(pair[0].0 - clips.origin).max(bounds.left());
                let right = grid.x(pair[1].0 - clips.origin).min(bounds.right());
                if right - left >= 14. {
                    let center = pos2((left + 9.).min(right - 7.), y + STRIP_HEIGHT / 2.);
                    ui.painter().rect_filled(
                        Rect::from_center_size(center, vec2(13., 14.)),
                        2.,
                        themed(WELL),
                    );
                    ui.painter().text(
                        center,
                        Align2::CENTER_CENTER,
                        count.to_string(),
                        numeric(9.),
                        themed(INK),
                    );
                }
            }
        }
    }

    pub(super) fn pick_roll_note(&mut self, clips: &ClipSet<'_>, note: RollNote<'_>, toggle: bool) {
        if toggle && self.selected_notes.remove(&note.id) {
            if self.note == Some(note.id) {
                self.note = None;
            }
        } else {
            if !toggle && !self.selected_notes.contains(&note.id) {
                self.clear_notes();
            }
            self.selected_notes.insert(note.id);
            if note.clip.target.id == clips.active.target.id {
                self.focus_note(note.clip.target, note.index);
            }
        }
        self.update_note_index(clips.active.target);
    }

    pub(super) fn selected_roll_notes<'a>(
        &self,
        clips: &ClipSet<'a>,
        focus: Option<NoteId>,
    ) -> Vec<RollNote<'a>> {
        let notes = focus
            .into_iter()
            .filter(|id| self.selected_notes.contains(id))
            .chain(
                self.selected_notes
                    .iter()
                    .copied()
                    .filter(|&id| Some(id) != focus),
            );
        ClipSet::unique_notes(notes.filter_map(|id| clips.note(id))).collect()
    }

    pub(super) fn create_multi_note(
        &self,
        clips: &ClipSet<'_>,
        beat: f64,
        pitch: u8,
    ) -> Option<Command> {
        let edit = self.edit_grid(clips.active.target);
        let snapped = if self.grid_settings.snap {
            edit.snap(clips.origin + beat) - clips.origin
        } else {
            beat
        };
        let Placement {
            clip,
            source_start: start,
            remaining,
        } = clips.placement_near(beat, snapped)?;
        let length = self.new_note_length(clips.active.target, false);
        let velocity = self.draw_defaults.map_or(0.8, |(_, velocity)| velocity);
        Some(Command::CreateNote {
            clip: clip.target.id,
            pitch,
            start,
            length: length.clamp(MIN_LENGTH, remaining),
            velocity,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The gesture uses the roll's interaction and paint geometry"
    )]
    pub(super) fn multi_note_input(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        painter: &egui::Painter,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        visible: &[VisibleNote<'_>],
        (cancelled, controls_available, escape): (bool, bool, bool),
        mut duplicate: bool,
        out: &mut Vec<Command>,
    ) {
        let stamp = clips.active.target.session.stamp();
        let button = egui::PointerButton::Primary;
        let clicked = !cancelled && response.clicked_by(button);
        let started = !cancelled && response.drag_started_by(button);
        let stopped = !cancelled && response.drag_stopped_by(button);
        let pointer = response.interact_pointer_pos();
        if !cancelled {
            self.capture_note_press(response, grid.canvas, stamp);
        }
        if started
            && let (Some((stamp, modifiers)), Some(anchor)) = (
                self.note_press.take(),
                ui.input(|input| input.pointer.press_origin())
                    .filter(|p| grid.canvas.contains(*p)),
            )
        {
            let extend = modifiers.shift;
            let kind = if let Some(hit) = ClipSet::hit(visible, anchor) {
                let note = hit.note;
                self.pick_roll_note(clips, note, extend);
                if extend {
                    None
                } else if let Some(handle) =
                    note_handles::Handle::hit(grid, note, hit.offset, hit.rect, anchor, modifiers)
                {
                    Some(DragKind::Handle(handle))
                } else {
                    Some(DragKind::Move {
                        note: note.id,
                        time: note.note.start + hit.offset,
                        copy: modifiers.command || modifiers.ctrl || modifiers.mac_cmd,
                    })
                }
            } else {
                Some(DragKind::Marquee { extend })
            };
            self.multi_clip.drag = kind.map(|kind| Drag {
                stamp,
                anchor,
                kind,
            });
            response.request_focus();
        }
        if let Some(drag) = self.multi_clip.drag.as_ref()
            && let Some(pointer) = pointer
        {
            let mut edits = Vec::new();
            match drag.kind {
                DragKind::Handle(handle) => {
                    edits = handle.preview(self, ui, clips, grid, drag.anchor, pointer);
                }
                DragKind::Marquee { extend } => {
                    let rect = Rect::from_two_pos(drag.anchor, pointer).intersect(grid.canvas);
                    paint_marquee(painter, rect);
                    if stopped {
                        if !extend {
                            self.clear_notes();
                        }
                        self.selected_notes.extend(
                            visible
                                .iter()
                                .filter(|note| !note.note.clip.locked && rect.intersects(note.rect))
                                .map(|note| note.note.id),
                        );
                        self.update_note_index(clips.active.target);
                    }
                }
                DragKind::Move { note, time, copy } => {
                    let movement = pointer - drag.anchor;
                    let beat_delta = f64::from(movement.x) / grid.zoom;
                    let free = ui.input(|input| input.modifiers.alt);
                    let notes = self.selected_roll_notes(clips, Some(note));
                    let delta = clips.bounded_move_delta(
                        &notes,
                        snap_delta(self, clips, time, beat_delta, free),
                    );
                    let shift = (movement.y / grid.row_height).round() as isize;
                    let mut copies = std::collections::BTreeMap::new();
                    let mut valid = true;
                    self.move_roll_notes(
                        clips,
                        &notes,
                        grid.pitches,
                        delta,
                        shift,
                        |member, clip, start, pitch| {
                            paint_pitch(
                                painter,
                                clips,
                                grid,
                                clip,
                                start,
                                start + member.note.end - member.note.start,
                                pitch,
                            );
                            if copy {
                                let Ok(mut snapshot) = clip.target.session.copy_note(member.id)
                                else {
                                    valid = false;
                                    return;
                                };
                                snapshot.start = start;
                                snapshot.pitch = pitch;
                                let dest = clips.source_representative(clip);
                                copies
                                    .entry(dest.target.id)
                                    .or_insert_with(|| (dest, Vec::new()))
                                    .1
                                    .push(snapshot);
                            }
                        },
                        &mut edits,
                    );
                    if copy {
                        edits.clear();
                        if valid && !copies.is_empty() {
                            self.insert_copies(clips, copies, true, stopped, &mut edits);
                        } else if !valid {
                            self.duplicate_feedback = Some(
                                "Cannot copy this selection. Check MIDI note data and linked clips.",
                            );
                        }
                    }
                }
            }
            if stopped {
                out.extend(edits);
            } else {
                clips.grow_for_notes(&mut edits);
                self.multi_clip.set_preview(stamp, edits);
            }
        }
        if stopped {
            self.multi_clip.cancel_drag();
        }
        if clicked
            && let (Some(pointer), Some((_, modifiers))) = (
                pointer.filter(|pos| grid.canvas.contains(*pos)),
                self.note_press.take(),
            )
        {
            let shift = modifiers.shift;
            self.anchor = grid.beat(pointer.x);
            if let Some(hit) = ClipSet::hit(visible, pointer) {
                self.pick_roll_note(clips, hit.note, shift);
                self.delete_double_click(response, hit.note.id, shift, out);
                if !shift && self.selected_notes.len() == 1 {
                    self.activate_roll_clip(hit.note.clip, None, clips.origin);
                }
            } else if !shift {
                self.clear_notes();
                out.extend(self.select_grid_note(response, clips, grid, pointer));
            }
            response.request_focus();
            ui.ctx().request_repaint();
        }
        if ui.input(|input| input.pointer.button_released(button)) {
            self.note_press = None;
        }
        let focused = response.has_focus() && controls_available;
        let gesture = self.multi_clip.dragging() || self.note_press.is_some() || stopped;
        duplicate |= self.take_waiting_duplicate(clips.active.target);
        if focused && !gesture && !escape {
            duplicate |= shortcut_pressed(ui, Modifiers::COMMAND, Key::D);
        }
        if duplicate && controls_available && !escape {
            self.duplicate_feedback = if gesture || !out.is_empty() {
                Some("Finish the current note edit before duplicating.")
            } else if self.settle_before_duplicate(clips.active.target, out) {
                None
            } else {
                self.duplicate_roll_notes(clips, out).err()
            };
            response.request_focus();
        } else if focused && !gesture && !escape {
            self.multi_keys(ui, clips, grid, out);
        }
    }

    pub(super) fn resize_with_keys(
        &self,
        clips: &ClipSet<'_>,
        members: &[RollNote<'_>],
        direction: f64,
        out: &mut Vec<Command>,
    ) {
        let step = self.edit_grid(clips.active.target).step();
        let minimum = if self.grid_settings.snap {
            step
        } else {
            step.min(0.125)
        }
        .max(MIN_LENGTH);
        out.extend(clips.resize_notes(members, false, minimum * direction, minimum, |_, _, _| {}));
    }

    pub(super) fn multi_keys(
        &mut self,
        ui: &Ui,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        out: &mut Vec<Command>,
    ) {
        if shortcut_pressed(ui, Modifiers::COMMAND, Key::A) {
            self.selected_notes.clear();
            self.selected_notes
                .extend(
                    clips
                        .clips
                        .iter()
                        .filter(|clip| !clip.locked)
                        .flat_map(|clip| {
                            let mut windows = clip.arrangement_windows();
                            let first = windows.next().map(|(_, range)| range);
                            let second = windows.next().map(|(_, range)| range);
                            clip.notes
                                .iter()
                                .zip(clip.ids)
                                .filter_map(move |(note, &id)| {
                                    let overlap = |range: &Range<f64>| {
                                        note.start < range.end && note.end > range.start
                                    };
                                    (note.end > note.start
                                        && (first.as_ref().is_some_and(overlap)
                                            || second.as_ref().is_some_and(overlap)))
                                    .then_some(id)
                                })
                        }),
                );
            self.note = self.note.filter(|id| self.selected_notes.contains(id));
            self.update_note_index(clips.active.target);
        }
        let members = self.selected_roll_notes(clips, self.note);
        if members.is_empty() {
            if consume(ui, Key::Insert) {
                let pitch = grid
                    .pitches
                    .pitch(grid.pitches.near(self.high.saturating_sub(4)));
                out.extend(self.create_multi_note(clips, self.anchor, pitch));
            }
            return;
        }
        if shortcut_pressed(ui, Modifiers::NONE, Key::Backspace) {
            out.extend(
                members
                    .iter()
                    .map(|note| Command::DeleteNote { note: note.id }),
            );
            self.clear_notes();
            return;
        }
        for (key, direction) in [(Key::ArrowLeft, -1.0), (Key::ArrowRight, 1.0)] {
            if roll_arrow(ui, Modifiers::SHIFT, key) {
                self.resize_with_keys(clips, &members, direction, out);
            } else if roll_arrow(ui, Modifiers::NONE, key) {
                let delta = self.edit_grid(clips.active.target).step() * direction;
                let delta = clips.keyboard_delta(&members, delta);
                self.move_roll_notes(
                    clips,
                    &members,
                    grid.pitches,
                    delta,
                    0,
                    |_, _, _, _| {},
                    out,
                );
            }
        }
        for (key, down) in [(Key::ArrowDown, 1), (Key::ArrowUp, -1)] {
            let fine = roll_arrow(ui, Modifiers::ALT | Modifiers::SHIFT, key);
            if fine || roll_arrow(ui, Modifiers::ALT, key) {
                let change = -(down as f64) * if fine { 1.0 } else { 10.0 };
                for &member in &members {
                    let before = number(&member.data()["velocity"], 1.0);
                    let velocity =
                        ((before * 127.0).round_ties_even() + change).clamp(1.0, 127.0) / 127.0;
                    if velocity != before {
                        out.push(Command::SetNoteVelocity {
                            note: member.id,
                            velocity,
                        });
                    }
                }
            } else {
                let octave = roll_arrow(ui, Modifiers::SHIFT, key);
                if octave || roll_arrow(ui, Modifiers::NONE, key) {
                    let chromatic = octave
                        .then(|| PitchRows::new(false, super::scale::Scale::default(), &[], None));
                    let map = chromatic.as_ref().unwrap_or(grid.pitches);
                    let mut edge = if down > 0 { 127 } else { 0 };
                    self.move_roll_notes(
                        clips,
                        &members,
                        map,
                        0.0,
                        if octave { down * 12 } else { down },
                        |_, _, _, pitch| {
                            edge = if down > 0 {
                                edge.min(pitch)
                            } else {
                                edge.max(pitch)
                            }
                        },
                        out,
                    );
                    self.set_pitch_scroll(grid, grid.reveal_pitch(edge));
                }
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The shared group computation feeds keyboard edits and drag previews"
    )]
    fn move_roll_notes<'a>(
        &self,
        clips: &ClipSet<'a>,
        notes: &[RollNote<'a>],
        pitches: &PitchRows,
        delta: f64,
        down: isize,
        mut visit: impl FnMut(RollNote<'a>, OpenClip<'a>, f64, u8),
        out: &mut Vec<Command>,
    ) {
        let shift = notes.iter().fold(down, |down, member| {
            let row = pitches.near(member.note.pitch as u8) as isize;
            down.clamp(-row, pitches.len() as isize - 1 - row)
        });
        for &member in notes {
            let note = member.note;
            let pitch = pitches.step(note.pitch as u8, shift);
            let (clip, start) = if delta.abs() > EPS {
                clips
                    .move_target(member, delta)
                    .unwrap_or((member.clip, note.start))
            } else {
                (member.clip, note.start)
            };
            if (note.start - start).abs() > EPS || clip.target.id != member.clip.target.id {
                shift_note(out, member, clip, start);
            }
            if pitch != note.pitch as u8 {
                out.push(Command::SetNotePitch {
                    note: member.id,
                    pitch,
                });
            }
            visit(member, clip, start, pitch);
        }
    }

    pub(super) fn duplicate_roll_notes(
        &mut self,
        clips: &ClipSet<'_>,
        out: &mut Vec<Command>,
    ) -> Result<(), &'static str> {
        let members = self.selected_roll_notes(clips, self.note);
        if members.is_empty() {
            return Err("Select a note to duplicate.");
        }
        let first = members
            .iter()
            .map(|member| member.clip.target.clip.start + member.note.start)
            .fold(f64::INFINITY, f64::min);
        let last = members
            .iter()
            .map(|member| member.clip.target.clip.start + member.note.end)
            .fold(f64::NEG_INFINITY, f64::max);
        let shift = (last - first).max(self.edit_grid(clips.active.target).step());
        struct Batch<'a> {
            clip: OpenClip<'a>,
            copies: Vec<overwrite::Copied>,
            spans: [Vec<(f64, f64)>; 128],
        }
        let mut batches = std::collections::BTreeMap::<ClipId, Batch<'_>>::new();
        let mut commands = Vec::new();
        for member in members {
            let Some((clip, start, end)) = clips.copy_target(member, shift) else {
                continue;
            };
            let pitch = member.data()["pitch"]
                .as_f64()
                .filter(|pitch| (0.0..=127.0).contains(pitch))
                .ok_or(DUPLICATE_STALE)?;
            let (command, copy, end) = self.copy_note(
                member.clip.target,
                (member.id, member.data()),
                (clip.target.id, start, end),
            )?;
            commands.push(command);
            let batch = batches.entry(clip.target.id).or_insert_with(|| Batch {
                clip,
                copies: Vec::new(),
                spans: std::array::from_fn(|_| Vec::new()),
            });
            batch.copies.push(copy);
            batch.spans[pitch as usize].push((start, end));
        }
        if commands.is_empty() {
            return Err(DUPLICATE_OUTSIDE);
        }
        let mut pending = Vec::new();
        for (id, mut batch) in batches {
            let (target, ids, spans) = (batch.clip.target, batch.clip.ids, &mut batch.spans);
            for pitch in &mut *spans {
                pitch.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                if pitch.windows(2).any(|pair| pair[0].1 > pair[1].0 + EPS) {
                    return Err(DUPLICATE_OVERLAP);
                }
            }
            let original_ids = overwrite::duplicate(target, ids, spans, &mut commands)?;
            pending.push((id, original_ids, batch.copies));
        }
        self.multi_clip.copy = Some(PendingCopies {
            before: clips.active.target.session.stamp(),
            clips: pending,
        });
        out.extend(commands);
        Ok(())
    }
}

pub(super) fn snap_delta(
    editor: &Editor,
    clips: &ClipSet<'_>,
    time: f64,
    delta: f64,
    free: bool,
) -> f64 {
    if delta.abs() > EPS && !free && editor.grid_settings.snap {
        let time = clips.origin + time;
        editor.edit_grid(clips.active.target).snap(time + delta) - time
    } else {
        delta
    }
}

pub(super) fn resized_length(member: RollNote<'_>, delta: f64) -> Option<f64> {
    let note = member.note;
    let before = note.end - note.start;
    let max = member.clip.source_bounds().end - note.start;
    let after = if delta > 0.0 {
        (before + delta).min(max.max(before))
    } else {
        (before + delta).max(MIN_LENGTH.min(before))
    };
    (after > 0.0 && (after - before).abs() > EPS).then_some(after)
}

fn shift_note(out: &mut Vec<Command>, member: RollNote<'_>, clip: OpenClip<'_>, start: f64) {
    out.push(if clip.target.id == member.clip.target.id {
        Command::MoveNote {
            note: member.id,
            start,
        }
    } else {
        Command::TransferMidiNote {
            note: member.id,
            clip: clip.target.id,
            start,
            copy: false,
        }
    });
}

pub(super) fn paint_pitch(
    painter: &egui::Painter,
    clips: &ClipSet<'_>,
    grid: RollGeometry<'_>,
    clip: OpenClip<'_>,
    start: f64,
    end: f64,
    pitch: u8,
) {
    if clips.expand {
        let offset = clip.target.clip.start - clips.origin;
        if grid.visible_pitch(pitch) {
            paint_note_preview(painter, grid.note_rect(start + offset, end + offset, pitch));
        }
        return;
    }
    for (offset, range) in clips.slices(clip, grid) {
        if let Some(rect) = note_rect(grid, start, end, pitch, offset, &range) {
            paint_note_preview(painter, rect);
        }
    }
}

struct PendingCopies {
    before: Stamp,
    clips: Vec<(ClipId, Vec<NoteId>, Vec<overwrite::Copied>)>,
}

impl PendingCopies {
    fn confirm(self, clips: &ClipSet<'_>) -> Option<BTreeSet<NoteId>> {
        let after = clips.active.target.session.stamp();
        if after.generation != self.before.generation
            || self.before.revision.checked_add(1) != Some(after.revision)
        {
            return None;
        }
        let mut selected = BTreeSet::new();
        for (id, old, copies) in self.clips {
            let clip = clips
                .clips
                .iter()
                .find(|clip| clip.target.id == id && !clip.locked)?;
            let (original, appended) = clip.ids.split_at_checked(old.len())?;
            if original != old
                || appended.len() != copies.len()
                || !overwrite::Copied::found(
                    &copies,
                    array(&clip.target.data["notes"]).get(old.len()..),
                )
            {
                return None;
            }
            selected.extend(appended);
        }
        Some(selected)
    }
}

impl Editor {
    pub(super) fn paint_multi_notes(
        &self,
        painter: &egui::Painter,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        visible: &[VisibleNote<'_>],
        previews: &lanes::ExpressionPreviews,
    ) {
        for clip in &clips.clips {
            let target = clip.target;
            let tone = track_color(target.track.color).gamma_multiply(0.8);
            let left = grid.x(target.clip.start - clips.origin);
            let right = grid.x(target.clip.end - clips.origin);
            let stroke = Stroke::new(
                1.0,
                if target.id == clips.active.target.id {
                    tone
                } else {
                    themed(SUBTLE)
                },
            );
            painter.vline(left, grid.canvas.y_range(), stroke);
            painter.vline(right, grid.canvas.y_range(), stroke);
        }
        let generate = &self.tools.generate;
        for &shown in visible {
            let note = shown.note;
            let clip = note.clip;
            let source = clips.source_representative(clip);
            if source
                .ids
                .get(note.index)
                .is_some_and(|&id| generate.hides(source.target.id, id))
            {
                continue;
            }
            let map = &clip.target.track_data["articulationMap"];
            let art_id = note.data()["articulation"].as_u64().unwrap_or(0);
            let articulation = if art_id == 0 {
                map["defaultArticulationId"].as_u64().unwrap_or(0)
            } else {
                art_id
            };
            let entry = array(&map["articulations"]).iter().find(|entry| {
                entry["id"].as_u64() == Some(articulation) && articulation::enabled(entry)
            });
            let tone = track_color(clip.target.track.color).gamma_multiply(0.8);
            let selected = !clip.locked && self.selected_notes.contains(&note.id);
            // PianoRollView.cs:2779-2780
            let own = if clip.target.id != clips.active.target.id {
                None
            } else if tools::is_muted(note.data()) {
                Some(themed(MUTED))
            } else if self.clip_panel.articulation_colours {
                entry.map(articulation::swatch)
            } else {
                None
            };
            let tone = if selected {
                themed(AMBER)
            } else {
                own.unwrap_or(tone)
            };
            painter.rect_filled(
                shown.rect,
                2.0,
                if clip.locked {
                    mix(themed(WELL), tone, 0.45)
                } else {
                    tone
                },
            );
            self.scale
                .hatch(painter, shown.rect, note.note.pitch as i32);
            self.placement.paint_overlap(painter, grid, shown, own);
            shown.paint_expression(
                painter,
                grid,
                selected,
                previews
                    .get(&note.id)
                    .or_else(|| previews.get(source.ids.get(note.index)?)),
            );
            if !clip.locked && art_id != 0 && entry.is_none() {
                painter.circle_filled(
                    shown.rect.left_center() + vec2(5.0, 0.0),
                    2.5,
                    role("Warning"),
                );
            }
            if selected && self.note == Some(note.id) && self.selected_notes.len() > 1 {
                painter.rect_stroke(
                    shown.rect,
                    2.0,
                    Stroke::new(1.0, themed(INK)),
                    StrokeKind::Inside,
                );
            }
        }
        for clip in &clips.clips {
            generate.paint_clip(painter, grid, clips, *clip);
        }
    }
}

impl Editor {
    pub(crate) fn has_note_selection(&self) -> bool {
        !self.selected_notes.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn select_note_for_test(&mut self, note: ndms_session::NoteId) {
        self.selected_notes = [note].into();
    }

    #[cfg(test)]
    pub(crate) fn use_scale_for_test(&mut self) {
        self.scale.enabled = true;
    }

    pub(crate) fn has_out_of_scale_notes(
        &self,
        session: &ProjectSession,
        song: &Song,
        clip: RollClip,
    ) -> bool {
        self.scale.enabled
            && clip
                .open(session, song, |target| {
                    ClipSet::new(target, self).is_some_and(|clips| {
                        clips
                            .unlocked_notes()
                            .any(|member| !self.scale.contains(member.note.pitch as i32))
                    })
                })
                .unwrap_or(false)
    }

    pub(crate) fn roll_command(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        clip: impl Into<RollClip>,
        id: crate::settings::Shortcut,
    ) -> Result<Vec<Command>, &'static str> {
        if self.dragging_notes() || self.tools.active() || self.tools.generate.active() {
            return Err("Finish the current note edit first.");
        }
        let clip = clip.into();
        clip.open(session, song, |target| self.roll_edits(target, id))
            .ok_or("Select a MIDI clip")?
            .map(|edits| clip.commands(session, edits))
    }

    fn roll_edits(
        &mut self,
        target: SelectedClip<'_>,
        id: crate::settings::Shortcut,
    ) -> Result<Vec<Command>, &'static str> {
        use crate::settings::Shortcut::*;
        let session = target.session;
        let clips = ClipSet::new(target, self).ok_or("Select a MIDI clip")?;
        let mut edits = Vec::new();
        match id {
            RollFitNotes => self.fit_notes = Some((session.stamp(), target.id)),
            RollFold => edits.push(Command::SetPianoFold {
                track: target.track.id,
                on: target.track_data["pianoFold"] != true,
            }),
            RollQuantize => {
                edits = self.quantized_moves(&clips, true);
            }
            RollRemoveOutOfScale => {
                edits.extend(
                    ClipSet::unique_notes(clips.unlocked_notes())
                        .filter(|member| !self.scale.contains(member.note.pitch as i32))
                        .map(|member| Command::DeleteNote { note: member.id }),
                );
                if edits.is_empty() {
                    return Err("No editable notes outside the active scale.");
                }
                self.clear_notes();
            }
            RollOctaveUp | RollOctaveDown => {
                let delta = if id == RollOctaveUp { 12 } else { -12 };
                for member in ClipSet::unique_notes(clips.unlocked_notes()) {
                    let pitch = (member.note.pitch as i16 + delta).clamp(0, 127) as u8;
                    if member.note.pitch as u8 != pitch {
                        edits.push(Command::SetNotePitch {
                            note: member.id,
                            pitch,
                        });
                    }
                }
                if edits.is_empty() {
                    return Err("No unlocked notes can be transposed.");
                }
            }
            _ => return Err("Select a piano roll command."),
        }
        Ok(edits)
    }
}
