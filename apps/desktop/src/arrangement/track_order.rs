// SPDX-License-Identifier: AGPL-3.0-only
// Header moves and group ancestry follow Nota ArrangementView.Groups.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use ndms_session::TrackSnapshot;

pub(crate) struct Outline {
    pub(crate) rows: Vec<usize>,
    positions: Vec<usize>,
    parents: Vec<Option<usize>>,
    depths: Vec<usize>,
    pub(super) regular_count: usize,
}

impl Outline {
    pub(crate) fn new(session: &ProjectSession, song: &Song) -> Self {
        let tracks = crate::song::array(&session.document().manifest()["tracks"]);
        let count = song.tracks.len();
        let mut parents = vec![None; count];
        let mut children = vec![Vec::new(); count + 1];
        let mut returns = Vec::new();
        for (index, track) in song.tracks.iter().enumerate() {
            if track.kind == "Return" {
                returns.push(index);
                continue;
            }
            parents[index] = tracks[track.number - 1]["groupId"]
                .as_u64()
                .and_then(|parent| usize::try_from(parent).ok())
                .filter(|&parent| {
                    parent != index && song.tracks.get(parent).is_some_and(|t| t.kind == "Group")
                });
            children[parents[index].unwrap_or(count)].push(index);
        }

        let mut rows = Vec::with_capacity(count);
        let mut positions = vec![usize::MAX; count];
        let mut depths = vec![0; count];
        let mut stack = Vec::new();
        let roots = children[count].iter().copied();
        // Keep rows accessible even if an imported project has cyclic ancestry.
        for root in roots.chain(0..count) {
            if song.tracks[root].kind == "Return" || positions[root] != usize::MAX {
                continue;
            }
            stack.push((root, 0));
            while let Some((index, depth)) = stack.pop() {
                if positions[index] != usize::MAX {
                    continue;
                }
                positions[index] = rows.len();
                depths[index] = depth;
                rows.push(index);
                stack.extend(
                    children[index]
                        .iter()
                        .rev()
                        .map(|&child| (child, depth + 1)),
                );
            }
        }
        let regular_count = rows.len();
        for index in returns {
            positions[index] = rows.len();
            rows.push(index);
        }
        Self {
            rows,
            positions,
            parents,
            depths,
            regular_count,
        }
    }

    pub(crate) fn apply_folds(&mut self, song: &Song, folded: &std::collections::HashSet<TrackId>) {
        if folded.is_empty() {
            return;
        }
        let mut collapsed_depth = None;
        let mut visible = 0;
        self.rows.retain(|&index| {
            let depth = self.depths[index];
            if collapsed_depth.is_some_and(|parent| depth > parent) {
                // Selection and scrolling follow the outermost visible ancestor.
                self.positions[index] = visible - 1;
                self.regular_count -= 1;
                return false;
            }
            let track = &song.tracks[index];
            collapsed_depth =
                (track.kind == "Group" && folded.contains(&track.id)).then_some(depth);
            self.positions[index] = visible;
            visible += 1;
            true
        });
    }

    pub(super) fn hidden(&self, track: &Track) -> bool {
        self.rows[self.position(track)] != track.number - 1
    }

    pub(crate) fn position(&self, track: &Track) -> usize {
        self.positions[track.number - 1]
    }

    pub(crate) fn depth(&self, track: &Track) -> usize {
        self.depths[track.number - 1]
    }

    fn ancestors(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.parents[index], |&parent| self.parents[parent])
            .take(self.parents.len())
    }

    /// The groups around a visible row, outermost first and its own included, and how many of
    /// them end with it.
    pub(super) fn trays(&self, song: &Song, track: &Track) -> (Vec<usize>, usize) {
        let chain = |index: usize| {
            let own = (song.tracks[index].kind == "Group").then_some(index);
            let mut groups: Vec<_> = own.into_iter().chain(self.ancestors(index)).collect();
            groups.reverse();
            groups
        };
        let groups = chain(track.number - 1);
        let next = self.position(track) + 1;
        let shared = if next < self.regular_count {
            let next = chain(self.rows[next]);
            groups.iter().zip(&next).take_while(|(a, b)| a == b).count()
        } else {
            0
        };
        let closing = groups.len() - shared;
        (groups, closing)
    }

    /// The tracks in a group, those of its nested groups included but not the groups themselves.
    pub(super) fn tracks_inside(&self, song: &Song, group: &Track) -> usize {
        song.tracks
            .iter()
            .enumerate()
            .filter(|(index, track)| {
                track.kind != "Group"
                    && self
                        .ancestors(*index)
                        .any(|owner| owner == group.number - 1)
            })
            .count()
    }

    // Group membership is separate from the track's explicit Main output.
    fn move_to(
        &self,
        song: &Song,
        source: usize,
        parent: Option<usize>,
        before: usize,
    ) -> Vec<Command> {
        let track = song.tracks[source].id;
        let mut commands = Vec::new();
        if self.parents[source] != parent {
            commands.push(Command::SetTrackGroup {
                track,
                group: parent.map(|index| song.tracks[index].id),
            });
        }
        let regular_before = |end| {
            song.tracks[..end]
                .iter()
                .filter(|t| t.kind != "Return")
                .count()
        };
        let destination = regular_before(before) - usize::from(source < before);
        if destination != regular_before(source) {
            commands.push(Command::MoveTrack {
                track,
                index: destination,
            });
        }
        commands
    }

    fn drop(
        &self,
        song: &Song,
        source: usize,
        rows: &Rows,
        y: f32,
    ) -> Option<(Vec<Command>, usize)> {
        let row = rows.index_at(y);
        let (parent, before, gap) = if y < rows.height(0) / 2.0 {
            (None, self.rows[0], 0)
        } else if row >= self.regular_count {
            (None, song.tracks.len(), self.regular_count)
        } else {
            let target = self.rows[row];
            if target == source || self.ancestors(target).any(|ancestor| ancestor == source) {
                return None;
            }
            if song.tracks[target].kind == "Group" {
                let first_child = self
                    .parents
                    .iter()
                    .position(|&parent| parent == Some(target));
                (Some(target), first_child.unwrap_or(target + 1), row + 1)
            } else {
                // As in Nota, the track takes the target's own index.
                let after = usize::from(source < target);
                (self.parents[target], target + after, row + after)
            }
        };
        let commands = self.move_to(song, source, parent, before);
        (!commands.is_empty()).then_some((commands, gap))
    }
}

#[derive(Clone, Copy)]
struct HeaderDrag {
    track: TrackId,
    stamp: Stamp,
    press_y: f32,
}

#[derive(Default)]
pub(super) struct Headers {
    selected: Vec<TrackId>,
    anchor: Option<TrackId>,
    drag: Option<HeaderDrag>,
    focus: Option<egui::Id>,
    fallback: Option<egui::Id>,
    pub(crate) clipboard: Option<TrackSnapshot>,
}

#[derive(Clone, Copy)]
pub(crate) enum TrackEdit {
    Copy,
    Cut,
    Paste,
    Duplicate,
    Delete,
}

impl TrackEdit {
    pub(crate) fn of(key: Shortcut) -> Option<Self> {
        Some(match key {
            Shortcut::EditCopy => Self::Copy,
            Shortcut::EditCut => Self::Cut,
            Shortcut::EditPaste => Self::Paste,
            Shortcut::EditDuplicate => Self::Duplicate,
            Shortcut::EditDelete => Self::Delete,
            _ => return None,
        })
    }
}

impl Headers {
    pub(super) fn reset_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
    }

    pub(super) fn selected(&self, track: TrackId) -> bool {
        self.selected.contains(&track)
    }

    pub(super) fn register_focus(&mut self, response: &egui::Response) {
        if response.has_focus() {
            self.focus = Some(response.id);
        }
    }

    pub(super) fn register_fallback(&mut self, response: &egui::Response) {
        self.fallback = Some(response.id);
        if response.clicked() {
            response.request_focus();
        }
        self.register_focus(response);
    }
}

impl Arrangement {
    pub(crate) fn toggle_group(&mut self, group: TrackId) {
        if !self.folded_groups.remove(&group) {
            self.folded_groups.insert(group);
        }
        self.sizing.changed = true;
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn controller_track_order(
        &self,
        session: &ProjectSession,
        song: &Song,
    ) -> Vec<TrackId> {
        let outline = Outline::new(session, song);
        outline.rows[..outline.regular_count]
            .iter()
            .map(|&index| song.tracks[index].id)
            .collect()
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn hardware_surface_track_order(
        session: &ProjectSession,
        song: &Song,
    ) -> Vec<TrackId> {
        Outline::new(session, song)
            .rows
            .into_iter()
            .map(|index| song.tracks[index].id)
            .collect()
    }

    pub(crate) fn headers_focused(&self, ctx: &egui::Context) -> bool {
        self.headers
            .focus
            .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
    }

    pub(crate) fn focus_track_headers(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.headers.fallback {
            ctx.memory_mut(|memory| memory.request_focus(id));
            self.headers.focus = Some(id);
        }
    }

    pub(crate) fn track_clipboard(&self) -> Option<&TrackSnapshot> {
        self.headers.clipboard.as_ref()
    }

    pub(crate) fn copy_track_snapshot(&mut self, snapshot: TrackSnapshot) {
        self.headers.clipboard = Some(snapshot);
    }

    pub(crate) fn select_pasted_tracks(&mut self, tracks: Vec<TrackId>) {
        if let Some(&first) = tracks.first() {
            self.select_added_track(first);
            self.headers.anchor = Some(first);
            self.headers.selected = tracks;
        }
    }

    pub(crate) fn select_all_headers(&mut self, session: &ProjectSession, song: &Song) {
        let mut outline = Outline::new(session, song);
        outline.apply_folds(song, &self.folded_groups);
        let ids: Vec<_> = outline.rows[..outline.regular_count]
            .iter()
            .map(|&index| song.tracks[index].id)
            .collect();
        let Some(&first) = ids.first() else {
            return;
        };
        let primary = self
            .selection
            .map(|selection| selection.track)
            .filter(|id| ids.contains(id))
            .unwrap_or(first);
        self.select(primary);
        self.headers.anchor = Some(primary);
        self.headers.selected = ids;
    }

    pub(super) fn header_selection(&self, song: &Song, outline: &Outline) -> Vec<TrackId> {
        let primary = self.selection.filter(|selection| selection.clip.is_none());
        outline.rows[..outline.regular_count]
            .iter()
            .filter_map(|&index| {
                let id = song.tracks[index].id;
                (self.headers.selected(id)
                    || primary.is_some_and(|selection| selection.track == id))
                .then_some(id)
            })
            .collect()
    }

    pub(crate) fn track_edit_targets(
        &self,
        session: &ProjectSession,
        song: &Song,
        edit: TrackEdit,
    ) -> Vec<TrackId> {
        let outline = Outline::new(session, song);
        let mut ids = self.header_selection(song, &outline);
        if ids.is_empty()
            && matches!(edit, TrackEdit::Delete)
            && let Some(track) = self
                .selection
                .filter(|selection| selection.clip.is_none())
                .and_then(|selection| song.track(selection.track))
                .filter(|track| track.kind == "Return")
        {
            ids.push(track.id);
        }
        ids
    }

    pub(super) fn track_edit_menu(
        &self,
        ui: &mut Ui,
        language: crate::settings::Language,
        regular: bool,
        targets: &[TrackId],
        result: &mut ArrangementInput,
    ) {
        use crate::theme::menu::Glyph;
        for (edit, icon, label, key, enabled) in [
            (
                TrackEdit::Copy,
                Glyph::Copy,
                "Copy tracks",
                Shortcut::EditCopy,
                regular,
            ),
            (
                TrackEdit::Cut,
                Glyph::Cut,
                "Cut tracks",
                Shortcut::EditCut,
                regular,
            ),
            (
                TrackEdit::Paste,
                Glyph::Paste,
                "Paste tracks",
                Shortcut::EditPaste,
                self.track_clipboard().is_some(),
            ),
            (
                TrackEdit::Duplicate,
                Glyph::Duplicate,
                "Duplicate tracks",
                Shortcut::EditDuplicate,
                regular,
            ),
            (
                TrackEdit::Delete,
                Glyph::Trash,
                "Delete tracks",
                Shortcut::EditDelete,
                true,
            ),
        ] {
            let mut ink = None;
            if matches!(edit, TrackEdit::Delete) {
                ui.separator();
                ink = Some(themed(DANGER));
            }
            let shortcut = crate::settings::shown_key(ui.ctx(), key);
            if TrackMenu::command(ui, (icon, ink), language.text(label), &shortcut, enabled)
                .clicked()
            {
                let ids = if regular || !matches!(edit, TrackEdit::Paste) {
                    targets.to_vec()
                } else {
                    Vec::new()
                };
                result.track_edit = Some((edit, ids));
                ui.close();
            }
        }
    }

    pub(super) fn track_color_menu(
        &self,
        ui: &mut Ui,
        language: crate::settings::Language,
        session: &ProjectSession,
        targets: &[TrackId],
        commands: &mut Vec<Command>,
    ) {
        let rows = crate::song::array(&session.document().manifest()["tracks"]);
        let mut stored = targets.iter().filter_map(|&id| {
            session
                .track_index(id)
                .map(|index| rows[index]["colorIndex"].as_i64().unwrap_or(-1))
        });
        let current = stored
            .next()
            .filter(|first| stored.all(|color| color == *first));
        if let Some(color_index) = crate::theme::track_palette::pick(ui, language, current) {
            commands.extend(
                targets
                    .iter()
                    .map(|&track| Command::SetTrackColor { track, color_index }),
            );
            ui.close();
        }
    }

    pub(super) fn header_clicked(
        &mut self,
        ui: &Ui,
        song: &Song,
        outline: &Outline,
        track: &Track,
    ) {
        let modifiers = ui.input(|input| input.modifiers);
        let same_section = |other: &Track| (other.kind == "Return") == (track.kind == "Return");
        let previous = self
            .selection
            .and_then(|selection| song.track(selection.track))
            .filter(|track| same_section(track));
        let anchor = self
            .headers
            .anchor
            .filter(|id| song.track(*id).is_some_and(same_section))
            .or(previous.map(|track| track.id));
        let mut selected = std::mem::take(&mut self.headers.selected);
        let mut primary = Some(track.id);
        if previous.is_none() {
            selected.clear();
        }
        if modifiers.shift
            && let Some(anchor) = anchor.and_then(|id| song.track(id))
        {
            let first = outline.position(anchor);
            let last = outline.position(track);
            selected = outline.rows[first.min(last)..=first.max(last)]
                .iter()
                .map(|&index| song.tracks[index].id)
                .collect();
        } else if modifiers.command || modifiers.ctrl {
            if selected.is_empty()
                && let Some(previous) = previous
            {
                selected.push(previous.id);
            }
            if let Some(position) = selected.iter().position(|&id| id == track.id) {
                selected.remove(position);
                primary = outline
                    .rows
                    .iter()
                    .map(|&index| song.tracks[index].id)
                    .find(|id| selected.contains(id));
            } else {
                selected.push(track.id);
            }
        } else {
            selected.clear();
        }
        if let Some(primary) = primary {
            self.select(primary);
        } else {
            self.select_track_or_master(None);
            self.master_selected = false;
        }
        self.headers.selected = selected;
        self.headers.anchor = if modifiers.shift {
            anchor.or(Some(track.id))
        } else {
            Some(track.id)
        };
    }

    pub(super) fn start_header_drag(
        &mut self,
        response: &egui::Response,
        ui: &Ui,
        title: Rect,
        track: TrackId,
        stamp: Stamp,
    ) {
        if response.drag_started_by(egui::PointerButton::Primary)
            && let Some(press) = ui.input(|input| {
                input
                    .pointer
                    .press_origin()
                    .filter(|_| !input.modifiers.any())
            })
            && title.contains(press)
        {
            self.headers.drag = Some(HeaderDrag {
                track,
                stamp,
                press_y: press.y,
            });
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The drop follows the track viewport geometry"
    )]
    pub(super) fn finish_header_drag(
        &mut self,
        ui: &Ui,
        song: &Song,
        outline: &Outline,
        session: &ProjectSession,
        header_rows: Rect,
        above_rows: f32,
        first_row_top: f32,
        rows: &Rows,
        commands: &mut Vec<Command>,
    ) {
        let Some(drag) = self.headers.drag else {
            return;
        };
        let (pointer, down, released, cancelled) = ui.input(|input| {
            (
                input.pointer.hover_pos(),
                input.pointer.primary_down(),
                input.pointer.button_released(egui::PointerButton::Primary),
                !input.focused || input.key_pressed(egui::Key::Escape),
            )
        });
        if cancelled || pointer.is_none() || (!down && !released) || drag.stamp != session.stamp() {
            self.headers.drag = None;
            return;
        }
        if header_rows.height() <= 2.0 {
            self.headers.drag = None;
            return;
        }
        let point = pointer.unwrap();
        let target = Rect::from_min_max(pos2(header_rows.left(), above_rows), header_rows.max);
        let drop = (target.contains(point) && (point.y - drag.press_y).abs() >= 5.0)
            .then(|| {
                let source = session.track_index(drag.track)?;
                outline.drop(song, source, rows, point.y - first_row_top)
            })
            .flatten();
        if released {
            self.headers.drag = None;
            if let Some((edits, _)) = drop {
                commands.extend(edits);
            }
        } else if let Some((_, gap)) = drop {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let y = (first_row_top + rows.top(gap))
                .clamp(header_rows.top() + 1.0, header_rows.bottom() - 1.0);
            // ArrangementView.cs:209
            ui.painter().hline(
                header_rows.x_range(),
                y,
                Stroke::new(2.0, role("AccentBright")),
            );
        }
    }

    pub(crate) fn group_selection(
        &self,
        session: &ProjectSession,
        song: &Song,
        ungroup: bool,
    ) -> Vec<Command> {
        let Some(selection) = self.selection else {
            return Vec::new();
        };
        let Some(track) = song
            .track(selection.track)
            .filter(|track| track.kind != "Return")
        else {
            return Vec::new();
        };
        let outline = Outline::new(session, song);
        if ungroup {
            return outline.ungroup_track(song, track);
        }
        let targets = if selection.clip.is_some() {
            vec![track.id]
        } else {
            self.header_selection(song, &outline)
        };
        outline.group_tracks(session, song, &targets)
    }
}

impl Outline {
    pub(super) fn ungroup_track(&self, song: &Song, track: &Track) -> Vec<Command> {
        let index = track.number - 1;
        let parent = self.parents[index];
        if track.kind == "Group" {
            return self
                .parents
                .iter()
                .enumerate()
                .filter(|&(_, &owner)| owner == Some(index))
                .map(|(child, _)| Command::SetTrackGroup {
                    track: song.tracks[child].id,
                    group: parent.map(|parent| song.tracks[parent].id),
                })
                .chain([Command::DeleteTrack { track: track.id }])
                .collect();
        }
        parent.map_or_else(Vec::new, |group| {
            let parent = self.parents[group];
            let mut before = group + 1;
            for sibling in group + 1..song.tracks.len() {
                if sibling == index || song.tracks[sibling].kind == "Return" {
                    continue;
                }
                if self.parents[sibling] == parent {
                    break;
                }
                if self.ancestors(sibling).any(|ancestor| ancestor == group) {
                    before = sibling + 1;
                }
            }
            self.move_to(song, index, parent, before)
        })
    }

    pub(super) fn group_tracks(
        &self,
        session: &ProjectSession,
        song: &Song,
        targets: &[TrackId],
    ) -> Vec<Command> {
        let is_selected = |index: usize| targets.contains(&song.tracks[index].id);
        let tracks = self.rows[..self.regular_count]
            .iter()
            .copied()
            .filter(|&i| is_selected(i) && !self.ancestors(i).any(is_selected))
            .map(|i| song.tracks[i].id)
            .collect::<Vec<_>>();
        if tracks.is_empty() {
            return Vec::new();
        }
        vec![Command::GroupReservedTracks {
            reservation: session.reserve_track(),
            tracks,
        }]
    }
}
