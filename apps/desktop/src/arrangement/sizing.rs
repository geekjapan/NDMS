// SPDX-License-Identifier: AGPL-3.0-only
// Resize gestures follow Nota ArrangementView.Sizing.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use super::*;

mod persistence;

const MIN_ROW: f32 = 30.0;
const MAX_ROW: f32 = 256.0;
/// A group that is not the selected track (ArrangementView.cs:99).
const GROUP_ROW: f32 = 26.0;
const ROW_PRESETS: [f32; 3] = [MIN_ROW, ROW, 128.0];
// Returns and Master stay low so the tracks get the room.
pub(super) const FOOTER_ROW: f32 = MIN_ROW;
const MIN_HEADER: f32 = 160.0;
const MAX_HEADER: f32 = 480.0;
const MIN_LANE: f32 = 240.0;
pub(super) const SEAM: f32 = 6.0;

#[derive(Clone, Copy)]
pub(super) struct Columns {
    side: TrackHeadersSide,
    pub(super) seam: f32,
}

impl Columns {
    pub(super) fn new(bounds: Rect, side: TrackHeadersSide, width: f32) -> Self {
        let seam = match side {
            TrackHeadersSide::Left => bounds.left() + width,
            TrackHeadersSide::Right => bounds.right() - width,
        };
        Self { side, seam }
    }

    pub(super) fn split(self, row: Rect) -> (Rect, Rect) {
        let mut left = row;
        let mut right = row;
        left.max.x = self.seam.min(row.right());
        right.min.x = self.seam.max(row.left());
        match self.side {
            TrackHeadersSide::Left => (left, right),
            TrackHeadersSide::Right => (right, left),
        }
    }

    fn width_direction(self) -> f32 {
        match self.side {
            TrackHeadersSide::Left => 1.0,
            TrackHeadersSide::Right => -1.0,
        }
    }
}

pub(super) struct Rows {
    edges: Vec<f32>,
    clip_heights: Vec<f32>,
}

impl Rows {
    pub(super) fn new(
        sizing: &Sizing,
        tracks: &[usize],
        song: &Song,
        extra_height: impl Fn(&Track) -> f32,
    ) -> Self {
        let mut edges = Vec::with_capacity(tracks.len() + 1);
        let mut clip_heights = Vec::with_capacity(tracks.len());
        edges.push(0.0);
        for &index in tracks {
            let track = &song.tracks[index];
            let height = if sizing.slim(track.id) {
                GROUP_ROW
            } else {
                sizing.height(track.id)
            };
            clip_heights.push(height);
            edges.push(edges.last().unwrap() + height + extra_height(track));
        }
        Self {
            edges,
            clip_heights,
        }
    }

    pub(super) fn clip_height(&self, row: usize) -> f32 {
        self.clip_heights[row]
    }

    pub(super) fn top(&self, row: usize) -> f32 {
        self.edges[row]
    }

    pub(super) fn height(&self, row: usize) -> f32 {
        self.edges[row + 1] - self.edges[row]
    }

    pub(super) fn bottom(&self) -> f32 {
        *self.edges.last().unwrap()
    }

    pub(super) fn index_at(&self, y: f32) -> usize {
        self.edges
            .partition_point(|&edge| edge <= y)
            .saturating_sub(1)
    }

    pub(super) fn show(
        &self,
        scroll: egui::ScrollArea,
        ui: &mut Ui,
        pending_height: f32,
        paint_rows: impl FnOnce(&mut Ui, std::ops::Range<usize>, f32),
    ) -> egui::scroll_area::ScrollAreaOutput<f32> {
        scroll.show_viewport(ui, |ui, viewport| {
            ui.set_height(self.bottom() + pending_height);
            let top = ui.max_rect().top();
            let count = self.edges.len() - 1;
            let first = self.index_at(viewport.top()).min(count);
            let end = (self.index_at(viewport.bottom()) + 2).min(count);
            let visible = Rect::from_x_y_ranges(
                ui.max_rect().x_range(),
                top + self.top(first)..=top + self.top(end),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(visible), |ui| {
                ui.skip_ahead_auto_ids(first);
                paint_rows(ui, first..end, top);
            });
            top
        })
    }
}

/// The pane of the Returns and Master, and where Master's row is in it.
#[derive(Clone, Copy)]
pub(super) struct Footer {
    pub(super) view: Rect,
    pub(super) master: Rect,
    offset: f32,
}

impl Footer {
    pub(super) fn scroll(&self, id: &str) -> egui::ScrollArea {
        egui::ScrollArea::vertical()
            .id_salt(id)
            .vertical_scroll_offset(self.offset)
            // The Master lane is registered before the pane, which would take its drags.
            .scroll_source(egui::scroll_area::ScrollSource {
                drag: false,
                ..egui::scroll_area::ScrollSource::ALL
            })
            .max_height(self.view.height())
            .auto_shrink([false, false])
    }
}

pub(super) struct Sizing {
    /// How far the footer is scrolled.
    pub(super) footer_offset: f32,
    header: f32,
    master: f32,
    heights: BTreeMap<TrackId, f32>,
    returns: BTreeSet<TrackId>,
    slim: BTreeSet<TrackId>,
    gesture: Option<Resize>,
    pub(super) changed: bool,
    managed: bool,
    /// The wheel turned over the rows, and egui still spreads that turn over the next frames.
    wheeled: bool,
}

impl Default for Sizing {
    fn default() -> Self {
        Self {
            footer_offset: 0.,
            header: HEADER,
            master: FOOTER_ROW,
            heights: BTreeMap::new(),
            returns: BTreeSet::new(),
            slim: BTreeSet::new(),
            gesture: None,
            changed: false,
            managed: false,
            wheeled: false,
        }
    }
}

enum Resize {
    Header {
        start: f32,
        x: f32,
        direction: f32,
    },
    Master {
        start: f32,
        y: f32,
        direction: f32,
    },
    Rows {
        start: f32,
        y: f32,
        targets: Vec<TrackId>,
        moving_edges: f32,
        /// The rows sit in the pinned footer, which stays in place while they grow.
        pinned: bool,
    },
}

impl Sizing {
    pub(super) fn header_width(&self, available: f32) -> f32 {
        self.header
            .min((available - MIN_LANE).max(MIN_HEADER))
            .min((available - 1.0).max(0.0))
    }

    /// The Returns and Master take what they need, up to half of the height they share with the
    /// tracks, and scroll past that (ArrangementView.cs:3331-3336).
    pub(super) fn footer(&self, body: Rect, returns: f32) -> Footer {
        let wanted = returns + self.master;
        let most = (body.height() * 0.5).floor().max(MIN_ROW);
        let height = wanted.min(most).min(body.height().max(0.));
        let view = Rect::from_min_max(pos2(body.left(), body.bottom() - height), body.max);
        let offset = self.footer_offset.clamp(0., wanted - height);
        let master = Rect::from_min_size(
            pos2(view.left(), view.top() - offset + returns),
            vec2(view.width(), self.master),
        );
        Footer {
            view,
            master,
            offset,
        }
    }

    pub(super) fn set_master_height(&mut self, height: f32) -> bool {
        let height = height.clamp(MIN_ROW, MAX_ROW);
        if self.master == height {
            return false;
        }
        self.master = height;
        self.changed = true;
        true
    }

    pub(super) fn follow(&mut self, song: &Song) {
        self.returns.clear();
        let returns = song.tracks.iter().filter(|track| track.kind == "Return");
        self.returns.extend(returns.map(|track| track.id));
    }

    fn default_height(&self, track: TrackId) -> f32 {
        if self.returns.contains(&track) {
            FOOTER_ROW
        } else {
            ROW
        }
    }

    /// A group is a slim titled bar until it is the selected track (ArrangementView.cs:126).
    /// Pressing on a clip selects its track, so the rows keep still until the drag is over.
    pub(super) fn slim_groups(&mut self, ui: &Ui, song: &Song, open: Option<TrackId>) {
        let (down, released) =
            ui.input(|input| (input.pointer.any_down(), input.pointer.any_released()));
        if released {
            ui.ctx().request_repaint();
        }
        if down || released {
            return;
        }
        let groups = song.tracks.iter().filter(|track| track.kind == "Group");
        self.slim.clear();
        self.slim
            .extend(groups.map(|track| track.id).filter(|&id| Some(id) != open));
    }

    pub(super) fn slim(&self, track: TrackId) -> bool {
        self.slim.contains(&track)
    }

    fn height(&self, track: TrackId) -> f32 {
        self.heights
            .get(&track)
            .copied()
            .unwrap_or_else(|| self.default_height(track))
    }

    fn set_header(&mut self, width: f32) -> bool {
        let width = width.round().clamp(MIN_HEADER, MAX_HEADER);
        if self.header == width {
            return false;
        }
        self.header = width;
        self.changed = true;
        true
    }

    #[cfg(test)]
    pub(super) fn set_all_heights(&mut self, song: &Song, height: f32) {
        self.follow(song);
        let tracks: Vec<_> = song.tracks.iter().map(|track| track.id).collect();
        self.set_heights(&tracks, height);
        self.set_master_height(height);
    }

    pub(super) fn set_heights(&mut self, tracks: &[TrackId], height: f32) -> bool {
        let mut changed = false;
        for &track in tracks {
            if self.height(track) != height {
                if height == self.default_height(track) {
                    self.heights.remove(&track);
                } else {
                    self.heights.insert(track, height);
                }
                changed = true;
            }
        }
        self.changed |= changed;
        changed
    }

    pub(super) fn column_handle(&mut self, ui: &Ui, bounds: Rect, columns: Columns) {
        let x = columns.seam;
        let direction = columns.width_direction();
        let grip = Rect::from_min_max(
            pos2(x - SEAM / 2.0, bounds.top()),
            pos2(x + SEAM / 2.0, bounds.bottom()),
        );
        let response = resize_handle(
            ui,
            grip,
            "arrangement-header-width",
            "Arrangement header width",
            ResizeHandle::Column,
        );
        let changed = if reset(&response) {
            self.set_header(HEADER)
        } else if let Some(step) =
            resize_key(ui, &response, egui::Key::ArrowLeft, egui::Key::ArrowRight)
        {
            self.set_header(self.header + direction * step)
        } else {
            if response.drag_started_by(egui::PointerButton::Primary)
                && let Some(pos) = ui.input(|input| input.pointer.press_origin())
            {
                self.gesture = Some(Resize::Header {
                    start: self.header,
                    x: pos.x,
                    direction,
                });
            }
            false
        };
        if changed {
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn master_handles(&mut self, ui: &Ui, header: Rect, lane: Rect) {
        if header.height() <= SEAM {
            return;
        }
        let mut grip = header.shrink2(vec2(SEAM / 2.0, 0.0));
        grip.max.y = grip.min.y + SEAM;
        let bottom =
            Rect::from_x_y_ranges(lane.x_range(), lane.bottom() - SEAM / 2.0..=lane.bottom());
        for (grip, id, label, handle, direction) in [
            (
                grip,
                "arrangement-master-height",
                "Arrangement row height for Master",
                ResizeHandle::Master,
                -1.,
            ),
            (
                bottom,
                "arrangement-master-lane-height",
                "Master lane height",
                ResizeHandle::Lane,
                1.,
            ),
        ] {
            if !grip.is_positive() {
                continue;
            }
            let response = resize_handle(ui, grip, id, label, handle);
            let step = resize_key(ui, &response, egui::Key::ArrowUp, egui::Key::ArrowDown);
            if reset(&response) || step.is_some() {
                if self.set_master_height(
                    step.map_or(FOOTER_ROW, |step| self.master + direction * step),
                ) {
                    ui.ctx().request_repaint();
                }
            } else if response.drag_started_by(egui::PointerButton::Primary)
                && let Some(pos) = ui.input(|input| input.pointer.press_origin())
            {
                self.gesture = Some(Resize::Master {
                    start: header.height(),
                    y: pos.y,
                    direction,
                });
            }
        }
    }

    pub(super) fn scroll_resize(&self, ui: &Ui, pane: bool) {
        if matches!(self.gesture, Some(Resize::Rows { pinned, .. }) if pinned == pane)
            && ui.input(|input| {
                input.pointer.primary_down()
                    && input.pointer.delta().y > 0.0
                    && input
                        .pointer
                        .latest_pos()
                        .is_some_and(|point| point.y > ui.clip_rect().bottom() - 16.0)
            })
        {
            ui.scroll_with_delta(vec2(0.0, -6.0));
        }
    }

    pub(super) fn advance(&mut self, ui: &Ui, row_top: f32) {
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        let (pos, down, released, cancelled) = ui.input(|input| {
            (
                input.pointer.latest_pos(),
                input.pointer.primary_down(),
                input.pointer.button_released(egui::PointerButton::Primary),
                !input.focused || input.key_pressed(egui::Key::Escape),
            )
        });
        if cancelled || (!down && !released) {
            return;
        }
        if let Some(pos) = pos {
            let changed = match &gesture {
                Resize::Header {
                    start,
                    x,
                    direction,
                } => self.set_header(start + direction * (pos.x - x)),
                Resize::Master {
                    start,
                    y,
                    direction,
                } => self.set_master_height(snap_height(start + direction * (pos.y - y))),
                Resize::Rows {
                    start,
                    y,
                    targets,
                    moving_edges,
                    pinned,
                } => {
                    let origin = if *pinned { 0. } else { row_top };
                    let height = start + (pos.y - origin - y) / moving_edges;
                    self.set_heights(targets, snap_height(height))
                }
            };
            if changed {
                ui.ctx().request_repaint();
            }
        }
        if down {
            self.gesture = Some(gesture);
        }
    }
}

/// The modifiers that turn the wheel into row heights.
fn sizes_rows(modifiers: egui::Modifiers) -> bool {
    modifiers.command && modifiers.alt && !modifiers.shift
}

impl Sizing {
    /// Whether the wheel belongs to the rows, so that the timeline must not zoom with it.
    pub(super) fn takes_wheel(&mut self, input: &egui::InputState) -> bool {
        self.wheeled |= row_notches(input) != 0.0;
        self.wheeled &= input.zoom_delta() != 1.0;
        self.wheeled || sizes_rows(input.modifiers)
    }
}

/// Vertical wheel notches turned with those modifiers in this frame.
fn row_notches(input: &egui::InputState) -> f32 {
    input
        .events
        .iter()
        .map(|event| match event {
            egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
            } if sizes_rows(*modifiers) && delta.y.abs() > delta.x.abs() => match unit {
                egui::MouseWheelUnit::Line => delta.y,
                egui::MouseWheelUnit::Point => delta.y / 50.0,
                egui::MouseWheelUnit::Page => delta.y * input.viewport_rect().height() / 50.0,
            },
            _ => 0.0,
        })
        .sum()
}

impl Arrangement {
    /// The wheel sizes the row under its header, and every track elsewhere, around the pointer.
    /// OnTrackZoomWheel and ZoomTrackHeights in Nota ArrangementView.Sizing.cs 231-267.
    pub(super) fn wheel_rows(
        &mut self,
        ui: &Ui,
        session: &ProjectSession,
        song: &Song,
        (outline, rows): (&Outline, &Rows),
        header: Rect,
        scroll: &mut egui::scroll_area::ScrollAreaOutput<f32>,
    ) {
        // Returns stand in their own pane below, as in Nota, where `_tracks` leaves them out.
        let shown = &outline.rows[..outline.regular_count];
        let (notches, pointer) = ui.input(|input| (row_notches(input), input.pointer.hover_pos()));
        let Some(pointer) = pointer.filter(|_| {
            notches.is_finite()
                && notches != 0.0
                && !shown.is_empty()
                && self.sizing.gesture.is_none()
        }) else {
            return;
        };
        let view = scroll.inner_rect;
        let top = scroll.inner;
        let row = rows.index_at(pointer.y - top);
        let over_header = header.x_range().contains(pointer.x)
            && view.y_range().contains(pointer.y)
            && row < shown.len()
            && pointer.y < top + rows.top(row) + rows.clip_height(row);
        let targets = if over_header {
            vec![song.tracks[shown[row]].id]
        } else {
            regular_tracks(song)
        };
        let factor = 1.25_f32.powf(notches);
        let mut changed = false;
        for track in targets {
            let height = (self.sizing.height(track) * factor).clamp(MIN_ROW, MAX_ROW);
            changed |= self.sizing.set_heights(&[track], height);
        }
        if !changed {
            return;
        }
        // Above or below the rows the nearest visible edge stays in place.
        let local = (view.y_range().clamp(pointer.y) - top).clamp(0.0, rows.bottom() - 0.01);
        let anchor = rows.index_at(local).min(shown.len() - 1);
        let fraction = (local - rows.top(anchor)) / rows.height(anchor).max(1.0);
        let sized = Rows::new(&self.sizing, shown, song, |track| {
            self.takes.height(session, track)
        });
        let moved = sized.top(anchor) + fraction * sized.height(anchor);
        scroll.state.offset.y = (moved - (top + local - view.top())).max(0.0);
        scroll.state.store(ui.ctx(), scroll.id);
        ui.ctx().request_repaint();
    }

    pub(crate) fn track_height_presets(
        &mut self,
        ui: &mut Ui,
        track: Option<TrackId>,
        language: crate::settings::Language,
    ) {
        self.track_height_row(ui, track.as_slice(), &[], language);
    }

    /// Alt sizes every track. Returns keep their own heights, so their menu ignores it.
    pub(super) fn track_height_menu(
        &mut self,
        ui: &mut Ui,
        song: &Song,
        targets: &[TrackId],
        language: crate::settings::Language,
    ) {
        let regular = regular_tracks(song);
        let all = if targets.iter().all(|id| regular.contains(id)) {
            regular.as_slice()
        } else {
            &[]
        };
        if self.track_height_row(ui, targets, all, language) {
            ui.close();
        }
    }

    fn track_height_row(
        &mut self,
        ui: &mut Ui,
        targets: &[TrackId],
        all: &[TrackId],
        language: crate::settings::Language,
    ) -> bool {
        let (label, names) = match language {
            crate::settings::Language::English => {
                ("Track height", ["Compact", "Standard", "Large"])
            }
            crate::settings::Language::Japanese => ("トラックの高さ", ["コンパクト", "標準", "大"]),
        };
        ui.label(label);
        let mut clicked = false;
        ui.horizontal_wrapped(|ui| {
            for (height, name) in ROW_PRESETS.into_iter().zip(names) {
                let selected = if targets.is_empty() {
                    (self.sizing.master - height).abs() < 0.5
                } else {
                    targets
                        .iter()
                        .all(|&id| (self.sizing.height(id) - height).abs() < 0.5)
                };
                let response = ui.selectable_label(selected, name);
                response.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::SelectableLabel,
                        ui.is_enabled(),
                        selected,
                        name,
                    )
                });
                if crate::workspace_ui::project_focus(ui, response).clicked() {
                    clicked = true;
                    let changed = if targets.is_empty() {
                        self.sizing.set_master_height(height)
                    } else if !all.is_empty() && ui.input(|input| input.modifiers.alt) {
                        self.sizing.set_heights(all, height)
                    } else {
                        self.sizing.set_heights(targets, height)
                    };
                    if changed {
                        ui.ctx().request_repaint();
                    }
                }
            }
        });
        clicked
    }

    pub(super) fn columns(&self, bounds: Rect) -> Columns {
        Columns::new(
            bounds,
            self.track_headers,
            self.sizing.header_width(bounds.width()),
        )
    }

    pub(crate) fn timeline_rect(&self, bounds: Rect) -> Rect {
        self.columns(bounds).split(bounds).1
    }

    pub(crate) fn timeline_width(&self, width: f32) -> f32 {
        (width - self.sizing.header_width(width)).max(1.0)
    }

    pub(super) fn row_resize_handles(
        &mut self,
        ui: &Ui,
        (header, lane): (Rect, Rect),
        track: &Track,
        song: &Song,
        outline: &Outline,
        (row_top, pinned): (f32, bool),
    ) {
        if self.sizing.slim(track.id) {
            return;
        }
        let mut grip = header;
        grip.min.y = header.bottom() - SEAM;
        match self.track_headers {
            TrackHeadersSide::Left => grip.max.x -= SEAM / 2.0,
            TrackHeadersSide::Right => grip.min.x += SEAM / 2.0,
        }
        let header_response = resize_handle(
            ui,
            grip,
            ("arrangement-row-height", track.id),
            &format!("Arrangement row height for {}", track.title),
            ResizeHandle::Track,
        );
        let lane_response = resize_handle(
            ui,
            Rect::from_center_size(lane.center_bottom(), vec2(lane.width(), SEAM)),
            ("arrangement-lane-height", track.id),
            &format!("{} lane height", track.title),
            ResizeHandle::Lane,
        );
        let step = [&header_response, &lane_response]
            .into_iter()
            .find_map(|response| {
                resize_key(ui, response, egui::Key::ArrowUp, egui::Key::ArrowDown)
            });
        let reset = reset(&lane_response) || reset(&header_response);
        let start_drag =
            (header_response | lane_response).drag_started_by(egui::PointerButton::Primary);
        if !reset && step.is_none() && !start_drag {
            return;
        }
        let selected = if track.kind == "Return" {
            outline.rows[outline.regular_count..]
                .iter()
                .map(|&index| song.tracks[index].id)
                .filter(|&id| self.headers.selected(id))
                .collect()
        } else {
            self.header_selection(song, outline)
        };
        let all = start_drag && track.kind != "Return" && ui.input(|input| input.modifiers.alt);
        // The rows down to this one that change with it. Slim groups keep their height.
        let moving = |tracks: &mut dyn Iterator<Item = TrackId>| {
            tracks.filter(|&id| !self.sizing.slim(id)).count()
        };
        let moving_edges = if all {
            let rows = &outline.rows[..=outline.position(track)];
            moving(&mut rows.iter().map(|&index| song.tracks[index].id))
        } else {
            selected
                .iter()
                .position(|&id| id == track.id)
                .map_or(1, |index| moving(&mut selected[..=index].iter().copied()))
        };
        let targets = if all {
            regular_tracks(song)
        } else if selected.contains(&track.id) {
            selected
        } else {
            vec![track.id]
        };
        let start = self.sizing.height(track.id);
        if reset || step.is_some() {
            let default = self.sizing.default_height(track.id);
            let height = step.map_or(default, |step| (start + step).clamp(MIN_ROW, MAX_ROW));
            if self.sizing.set_heights(&targets, height) {
                ui.ctx().request_repaint();
            }
        } else if let Some(pos) = ui.input(|input| input.pointer.press_origin()) {
            self.sizing.gesture = Some(Resize::Rows {
                start,
                y: pos.y - if pinned { 0. } else { row_top },
                targets,
                moving_edges: moving_edges as f32,
                pinned,
            });
        }
    }
}

fn regular_tracks(song: &Song) -> Vec<TrackId> {
    song.tracks
        .iter()
        .filter(|track| track.kind != "Return")
        .map(|track| track.id)
        .collect()
}

fn snap_height(height: f32) -> f32 {
    ROW_PRESETS
        .into_iter()
        .find(|preset| (height - preset).abs() <= 4.0)
        .unwrap_or_else(|| height.round().clamp(MIN_ROW, MAX_ROW))
}

enum ResizeHandle {
    Column,
    Track,
    Master,
    Lane,
}

fn resize_handle(
    ui: &Ui,
    grip: Rect,
    id: impl std::hash::Hash,
    label: &str,
    handle: ResizeHandle,
) -> egui::Response {
    let horizontal = matches!(handle, ResizeHandle::Column);
    let sense = if egui::Popup::is_any_open(ui.ctx()) {
        Sense::hover()
    } else {
        Sense::click_and_drag()
    };
    let response = ui.interact(grip, ui.id().with(id), sense);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    let tooltip = match handle {
        ResizeHandle::Column => {
            "Drag or use Left/Right arrows to resize. Double-click or press Enter to reset."
        }
        ResizeHandle::Track => {
            "Drag or use Up/Down arrows to resize. Alt-drag resizes all tracks. Double-click or press Enter to reset."
        }
        ResizeHandle::Master => {
            "Drag the top edge or use Up/Down arrows to resize. Double-click or press Enter to reset."
        }
        ResizeHandle::Lane => {
            "Drag the bottom edge or use Up/Down arrows to resize. Double-click or press Enter to reset."
        }
    };
    let response = response
        .on_hover_cursor(if horizontal {
            egui::CursorIcon::ResizeHorizontal
        } else {
            egui::CursorIcon::ResizeVertical
        })
        .on_hover_text(tooltip);
    if response.clicked_by(egui::PointerButton::Primary) {
        response.request_focus();
    }
    if response.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: horizontal,
                    vertical_arrows: !horizontal,
                    ..Default::default()
                },
            );
        });
    }
    let response = crate::workspace_ui::project_focus(ui, response);
    if response.hovered() || response.dragged() || response.has_focus() {
        let color = if response.has_focus() {
            themed(AMBER)
        } else {
            themed(MUTED)
        };
        let stroke = Stroke::new(2.0, color);
        if horizontal {
            ui.painter().vline(grip.center().x, grip.y_range(), stroke);
        } else {
            let y = match handle {
                ResizeHandle::Master => grip.top() + 1.0,
                ResizeHandle::Lane => grip.center().y,
                _ => grip.bottom() - 1.0,
            };
            ui.painter().hline(grip.x_range(), y, stroke);
        }
    }
    response
}

fn reset(response: &egui::Response) -> bool {
    response.double_clicked()
        || (response.clicked() && !response.clicked_by(egui::PointerButton::Primary))
}

fn resize_key(ui: &Ui, response: &egui::Response, less: egui::Key, more: egui::Key) -> Option<f32> {
    if !response.has_focus() {
        return None;
    }
    let step = ui.input_mut(|input| {
        let modifiers = egui::Modifiers::NONE;
        if input.consume_key(modifiers, less) {
            Some(-8.0)
        } else if input.consume_key(modifiers, more) {
            Some(8.0)
        } else {
            None
        }
    });
    if step.is_some() {
        ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    step
}
