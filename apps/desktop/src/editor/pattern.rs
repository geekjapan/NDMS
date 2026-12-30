// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Step-grid and resolution rules follow Nota's Pattern tab at ea4778c2.

use crate::settings::loc;
use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{
    self, Button, ComboBox, Key, Layout, PointerButton, Pos2, Rect, ScrollArea, Sense, Ui,
    WidgetInfo, WidgetType, pos2, vec2,
};
use ndms_project::MidiNoteGeometry;
use ndms_session::{ClipId, Command, NoteId, PatternRow, PatternRowEdit, Stamp};

mod rows;
use rows::Rows;

use super::{SelectedClip, array, note_name, number, numeric_edit, source_cursor, source_length};
use crate::theme::{digits, ink_on, mix, role, secondary, track_color};

const EPS: f64 = 1e-9;
const TOLERANCE: f64 = 1.0 / 64.0;
const DEFAULT_VELOCITY: f64 = 0.78;
const MIN_VELOCITY: f64 = 1.0 / 127.0;
const ROW_HEADER: f32 = 224.0;
const MIN_STEP_WIDTH: f32 = 21.0;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Resolution {
    label: &'static str,
    // Every supported step spans an integer number of twenty-fourths of a beat.
    ticks: usize,
}

const TICKS_PER_BEAT: usize = 24;
const RESOLUTIONS: [Resolution; 8] = [
    Resolution {
        label: "1/4",
        ticks: 24,
    },
    Resolution {
        label: "1/4T",
        ticks: 16,
    },
    Resolution {
        label: "1/8",
        ticks: 12,
    },
    Resolution {
        label: "1/8T",
        ticks: 8,
    },
    Resolution {
        label: "1/16",
        ticks: 6,
    },
    Resolution {
        label: "1/16T",
        ticks: 4,
    },
    Resolution {
        label: "1/32",
        ticks: 3,
    },
    Resolution {
        label: "1/32T",
        ticks: 2,
    },
];
const DEFAULT_RESOLUTION: Resolution = RESOLUTIONS[4];

impl Resolution {
    fn parse(id: &str) -> Option<Self> {
        RESOLUTIONS.into_iter().find(|r| r.label == id)
    }

    fn beats(self) -> f64 {
        self.ticks as f64 / TICKS_PER_BEAT as f64
    }

    fn step(self, beat: f64) -> (usize, bool) {
        let index = beat / self.beats();
        let near = index.round();
        let on_grid = (beat - near * self.beats()).abs() <= TOLERANCE + EPS;
        let step = if on_grid { near } else { (index + EPS).floor() };
        (step as usize, on_grid)
    }
}

#[derive(Default)]
pub(super) struct Pattern {
    // Automatically seeded octaves belong to the track, but do not dirty the project.
    seeds: BTreeMap<ndms_session::TrackId, std::ops::RangeInclusive<u8>>,
    rows: BTreeMap<u8, (Option<Resolution>, Resolution)>,
    pitch: Option<u8>,
    page_beat: Option<f64>,
    stroke: Option<Stroke>,
    wheel: Option<Wheel>,
    held_row: Option<RowTarget>,
    row_menu: Option<RowMenu>,
    pub(super) audition: Option<(usize, u8)>,
    solo_restore: Option<MutedStarts>,
    last_scale: Option<ndms_session::PatternScale>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RowTarget {
    clip: ClipId,
    stamp: Stamp,
    viewport: egui::ViewportId,
    pitch: u8,
}

struct RowMenu {
    target: RowTarget,
    popup: egui::Id,
    name: String,
    focus_name: bool,
}

struct Hit {
    id: NoteId,
    beat: f64,
    velocity: f64,
    muted: bool,
}

// A hit repainted at the same start while soloing gets a fresh NoteId.
type MutedStarts = BTreeSet<(u8, u64)>;

impl Hit {
    fn position(&self, pitch: u8) -> (u8, u64) {
        (
            pitch,
            if self.beat == 0. {
                0
            } else {
                self.beat.to_bits()
            },
        )
    }
}

fn soloed_pitch(hits: &BTreeMap<u8, Vec<Hit>>) -> Option<u8> {
    let mut playing = hits
        .iter()
        .filter(|(_, row)| row.iter().any(|hit| !hit.muted));
    let (&pitch, row) = playing.next()?;
    (hits.len() > 1 && playing.next().is_none() && row.iter().all(|hit| !hit.muted))
        .then_some(pitch)
}

#[derive(Default)]
struct Cell {
    notes: Vec<NoteId>,
    on_grid: bool,
    off_grid: Vec<f64>,
    loudest: f64,
    audible: bool,
}

#[derive(Clone, Copy)]
enum Gesture {
    Paint(bool),
    ShiftPending,
    Accent,
    Velocity,
    Brush,
}

struct Wheel {
    start: Stamp,
    expected: Stamp,
    until: f64,
    tip: (Pos2, f64),
}

struct Stroke {
    stamp: Stamp,
    row: (u8, Resolution, f64, f64, f32),
    viewport: egui::ViewportId,
    mode: Gesture,
    origin: Pos2,
    last: Pos2,
    values: BTreeMap<usize, f64>,
    preview: Vec<Command>,
    revision: u64,
}

impl Stroke {
    // A single frame may contain an entire sweep, including changes of direction.
    fn trace(&mut self, ui: &Ui, rects: &[Rect]) -> bool {
        ui.input(|input| {
            let mut changed = self.values.is_empty();
            let mut pressed = !input.pointer.button_pressed(PointerButton::Primary);
            if changed {
                self.advance(self.origin, rects);
            }
            for event in &input.events {
                match *event {
                    egui::Event::PointerButton {
                        button: PointerButton::Primary,
                        pressed: down,
                        pos,
                        ..
                    } => {
                        if !down {
                            if pos != self.last {
                                self.advance(pos, rects);
                            }
                            return true;
                        }
                        pressed = true;
                    }
                    egui::Event::PointerMoved(pos) if pressed && pos != self.last => {
                        self.advance(pos, rects);
                        changed = true;
                    }
                    _ => {}
                }
            }
            changed
        })
    }

    fn stage(&mut self, ui: &Ui, target: SelectedClip<'_>, mut edits: Vec<Command>) {
        if let Some(scene) = target.session_slot
            && !edits.is_empty()
        {
            edits = vec![Command::EditSessionClip {
                track: target.track.id,
                scene,
                clip: target.id,
                edits,
            }];
        }
        if edits != self.preview {
            self.revision = ui.ctx().cumulative_pass_nr();
            self.preview = edits;
        }
    }

    fn show_tip(&self, ui: &Ui, rects: &[Rect]) {
        if self.preview.is_empty() || matches!(self.mode, Gesture::Paint(false)) {
            return;
        }
        let index = rects
            .partition_point(|rect| rect.right() <= self.last.x)
            .min(rects.len() - 1);
        if let Some(&velocity) = self
            .values
            .get(&index)
            .or_else(|| self.values.values().next())
        {
            velocity_tip(ui, (self.last, velocity));
        }
    }

    fn advance(&mut self, point: Pos2, rects: &[Rect]) {
        let index = |x| {
            rects
                .partition_point(|rect| rect.right() <= x)
                .min(rects.len() - 1)
        };
        let start = index(self.origin.x);
        let first = index(self.last.x);
        let last = index(point.x);
        if matches!(self.mode, Gesture::ShiftPending) {
            if last != start && rects[start].y_range().contains(point.y) {
                self.mode = Gesture::Brush;
            } else if (point.y - self.origin.y).abs() > 3.0 {
                self.mode = Gesture::Velocity;
            }
        }
        match self.mode {
            Gesture::ShiftPending | Gesture::Velocity => {
                self.values.insert(start, velocity_at(rects[start], point));
            }
            Gesture::Brush => {
                for (step, &rect) in rects
                    .iter()
                    .enumerate()
                    .take(first.max(last) + 1)
                    .skip(first.min(last))
                {
                    self.values.insert(step, velocity_at(rect, point));
                }
            }
            Gesture::Paint(_) => {
                for (step, &rect) in rects
                    .iter()
                    .enumerate()
                    .take(first.max(last) + 1)
                    .skip(first.min(last))
                {
                    // PatternLane samples every two pixels and keeps the first sample in a step.
                    let delta = point - self.last;
                    let n = (delta.x.abs().max(delta.y.abs()) / 2.).ceil().max(1.);
                    let sample = if step == first {
                        0.
                    } else if delta.x > 0. {
                        ((rect.left() - self.last.x) * n / delta.x).ceil()
                    } else {
                        ((rect.right() - self.last.x) * n / delta.x).floor() + 1.
                    };
                    let at = self.last + delta * (sample / n).clamp(0., 1.);
                    self.values
                        .entry(step)
                        .or_insert_with(|| velocity_at(rect, at));
                }
            }
            Gesture::Accent => unreachable!("accents are committed on release"),
        }
        self.last = point;
    }
}

fn velocity_at(rect: Rect, point: Pos2) -> f64 {
    f64::from((rect.bottom() - point.y) / rect.height()).clamp(MIN_VELOCITY, 1.0)
}

impl Pattern {
    pub(super) fn change_clip(&mut self) {
        *self = Self {
            seeds: std::mem::take(&mut self.seeds),
            last_scale: self.last_scale,
            ..Self::default()
        };
    }

    fn set_all_steps(&mut self, layout: &Rows, res: Resolution, out: &mut Vec<Command>) {
        for (&pitch, choice) in &mut self.rows {
            if *choice != (Some(res), res) {
                layout.set_step(pitch, res, out);
                *choice = (Some(res), res);
            }
        }
    }

    pub(super) fn preview(&self, stamp: Stamp) -> Option<(u64, &[Command])> {
        let stroke = self.stroke.as_ref()?;
        (stroke.stamp == stamp && !stroke.preview.is_empty())
            .then_some((stroke.revision, stroke.preview.as_slice()))
    }

    pub(super) fn cancel(&mut self) {
        self.stroke = None;
        self.wheel = None;
        self.held_row = None;
        self.row_menu = None;
        self.audition = None;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        position: Option<f64>,
        anchor: f64,
        pads: Option<&[(u8, String)]>,
        out: &mut Vec<Command>,
    ) {
        self.audition = None;
        let length = source_length(target);
        let mut hits: BTreeMap<u8, Vec<Hit>> = BTreeMap::new();
        let ids = target.session.note_ids(target.id).unwrap_or_default();
        for (note, &id) in array(&target.data["notes"]).iter().zip(ids) {
            if let Some(pitch) = note["pitch"].as_u64().filter(|&pitch| pitch < 128)
                && let (Some(beat), _) = MidiNoteGeometry::start_and_length(note)
            {
                hits.entry(pitch as u8).or_default().push(Hit {
                    id,
                    beat,
                    velocity: number(&note["velocity"], DEFAULT_VELOCITY).clamp(0.0, 1.0),
                    muted: note["muted"].as_bool().unwrap_or(false),
                });
            }
        }
        let Ok(mut meta) = target.session.pattern_rows(target.track.id) else {
            self.cancel();
            ui.label(secondary(loc(
                "Pattern rows are unavailable for this track.",
            )));
            return;
        };
        let solo = soloed_pitch(&hits);
        let layout = Rows::new(target.track.id, &mut meta, pads, &hits, &mut self.seeds);
        if pads.is_some() && layout.all.is_empty() {
            self.cancel();
            ui.label(secondary(loc("Load a Drum Rack pad to add Pattern steps.")));
            return;
        }
        let last = target
            .session
            .pattern_last_picked()
            .and_then(Resolution::parse);
        self.rows
            .retain(|pitch, _| layout.all.iter().any(|row| row.pitch == *pitch));
        for row in &layout.all {
            let pitch = row.pitch;
            let saved = meta
                .resolutions
                .get(&pitch)
                .and_then(|id| Resolution::parse(id));
            if self
                .rows
                .get(&pitch)
                .is_none_or(|(previous, _)| *previous != saved)
            {
                let notes = hits.get(&pitch).map_or(&[][..], Vec::as_slice);
                self.rows
                    .insert(pitch, (saved, rows::choose(notes, length, saved, last)));
            }
        }
        let rows: Vec<_> = layout
            .all
            .iter()
            .filter(|row| layout.visible(row.pitch))
            .collect();

        let primary = PointerButton::Primary;
        let (press, down, released, shift, cancelled) = ui.input(|input| {
            (
                input
                    .pointer
                    .press_origin()
                    .filter(|_| input.pointer.button_pressed(primary)),
                input.pointer.button_down(primary),
                input.pointer.button_released(primary),
                input.modifiers.shift,
                !ui.is_enabled()
                    || !input.focused
                    || input.key_pressed(Key::Escape)
                    || input.events.iter().any(|event| {
                        matches!(
                            event,
                            egui::Event::PointerGone | egui::Event::WindowFocused(false)
                        )
                    }),
            )
        });
        let stamp = target.session.stamp();
        let now = ui.input(|i| i.time);
        if cancelled
            || press.is_some()
            || self
                .wheel
                .as_ref()
                .is_some_and(|w| w.expected != stamp || now >= w.until)
        {
            self.wheel = None;
        }
        let viewport = ui.ctx().viewport_id();
        if self.stroke.as_ref().is_some_and(|stroke| {
            stroke.stamp != stamp
                || (stroke.viewport == viewport && (cancelled || (!down && !released)))
        }) {
            self.stroke = None;
        }
        let stale_row = |row: RowTarget| {
            row.clip != target.id || row.stamp != stamp || (row.viewport == viewport && cancelled)
        };
        if self
            .held_row
            .is_some_and(|row| stale_row(row) || (row.viewport == viewport && (!down || released)))
        {
            self.held_row = None;
        }
        if self
            .row_menu
            .as_ref()
            .is_some_and(|menu| stale_row(menu.target))
        {
            self.close_row_menu(ui.ctx());
        }
        let cursor = position
            .filter(|beat| (target.clip.start..target.clip.end).contains(beat))
            .map(|beat| source_cursor(target, beat));
        let previous_page = self.page_beat;
        let mut scroll_to_pitch = None;
        let width = (ui.available_width() - ROW_HEADER - 18.0).max(MIN_STEP_WIDTH);
        let meter = target.song.bars.at_beat(target.clip.start).marker;
        let beats_per_bar = meter.beats_per_bar();
        let mut first = 0.0;
        let mut end = length;
        let mut beat_width = 0.0;
        let height_id = egui::Id::new("pattern-compact-rows");
        let mut compact = ui
            .data_mut(|d| d.get_persisted::<bool>(height_id))
            .unwrap_or(false);
        ui.horizontal_wrapped(|ui| {
            layout.header(ui, &hits, &mut self.last_scale, out);
            let can_clear = rows.iter().any(|row| hits.contains_key(&row.pitch));
            if ui
                .add_enabled(can_clear, Button::new(loc("Clear pattern")))
                .on_hover_text(loc(
                    "Clear notes on all visible rows, including off-grid notes",
                ))
                .clicked()
            {
                out.extend(
                    rows.iter()
                        .filter_map(|row| hits.get(&row.pitch))
                        .flatten()
                        .map(|hit| Command::DeleteNote { note: hit.id }),
                );
            }
            if ui.checkbox(&mut compact, loc("Compact")).changed() {
                ui.data_mut(|d| d.insert_persisted(height_id, compact));
            }
            let pitch = self
                .pitch
                .or_else(|| rows.first().map(|row| row.pitch))
                .unwrap_or(36);
            if pads.is_none()
                && let Some(value) = numeric_edit(ui, "Pitch", f64::from(pitch), 0.0..=127.0, 1.0)
            {
                let pitch = value.round() as u8;
                self.pitch = Some(pitch);
                if !self.rows.contains_key(&pitch) {
                    layout.edit(
                        PatternRowEdit::AddRow(PatternRow { pitch, name: None }),
                        out,
                    );
                }
                scroll_to_pitch = Some(pitch);
            }
            ui.label(secondary(loc("All rows")));
            let common = rows
                .first()
                .map(|row| self.rows[&row.pitch].1)
                .filter(|&res| rows.iter().all(|r| self.rows[&r.pitch].1 == res));
            if !layout.all.is_empty()
                && let Some(res) = resolution_picker(ui, "all-rows", "All rows", common)
            {
                self.set_all_steps(&layout, res, out);
            }
            let finest = rows
                .iter()
                .map(|r| self.rows[&r.pitch].1.ticks)
                .min()
                .unwrap_or(DEFAULT_RESOLUTION.ticks);
            let min_beat_width = MIN_STEP_WIDTH * TICKS_PER_BEAT as f32 / finest as f32;
            let fit_beats = f64::from(width) / f64::from(min_beat_width);
            let fit_bars = ((fit_beats + EPS) / beats_per_bar).floor();
            // Below one bar, use complete quarter beats and keep the steps wide enough to edit.
            let page_beats = if fit_bars >= 1.0 {
                fit_bars * beats_per_bar
            } else {
                fit_beats.floor().max(1.0)
            };
            let pages = ((length / page_beats - EPS).ceil() as usize).max(1);
            let mut page =
                ((self.page_beat.unwrap_or(anchor) / page_beats + EPS) as usize).min(pages - 1);
            if ui
                .add_enabled(page > 0, Button::new(loc("Previous")))
                .clicked()
            {
                page -= 1;
            }
            if ui
                .add_enabled(page + 1 < pages, Button::new(loc("Next")))
                .clicked()
            {
                page += 1;
            }
            if pages > 1 {
                let (unit, singular, plural) = if fit_bars >= 1.0 {
                    (beats_per_bar, "Bar", "Bars")
                } else {
                    (1.0, "Beat", "Beats")
                };
                let name = |page: usize| {
                    let start = (page as f64 * page_beats / unit + EPS).floor() as usize + 1;
                    let end = ((length.min((page as f64 + 1.0) * page_beats) / unit - EPS).ceil()
                        as usize)
                        .max(start);
                    if start == end {
                        format!("{singular} {start}")
                    } else {
                        format!("{plural} {start}–{end}")
                    }
                };
                ui.menu_button(name(page), |ui| {
                    ScrollArea::vertical().max_height(220.0).show_rows(
                        ui,
                        ui.spacing().interact_size.y,
                        pages,
                        |ui, visible| {
                            for index in visible {
                                if ui.selectable_label(index == page, name(index)).clicked() {
                                    page = index;
                                    ui.close();
                                }
                            }
                        },
                    );
                });
            }
            first = page as f64 * page_beats;
            end = (first + page_beats).min(length);
            let visible_beats = if pages == 1 { length } else { page_beats };
            beat_width = (width / visible_beats as f32).max(min_beat_width);
            self.page_beat = Some(first);
            let beat = format!("{:.3}", first + 1.0);
            ui.label(secondary(format!(
                "Page {} / {pages} · Beat {}",
                page + 1,
                beat.trim_end_matches('0').trim_end_matches('.')
            )));
        });

        if rows.is_empty() {
            self.cancel();
            ui.label(secondary(loc(
                "No visible rows. Add a row or turn off Scale.",
            )));
            return;
        }
        let (ruler, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.), Sense::hover());
        let mut grid_left = None;
        let height = if compact { 18.0 } else { 34.0 };
        let row_spacing = ui.spacing().item_spacing.y;
        let mut scroll = ScrollArea::both()
            .id_salt("pattern-rows")
            // Dragging paints steps, including when a taller row makes the grid scrollable.
            .scroll_source(egui::scroll_area::ScrollSource {
                drag: false,
                ..Default::default()
            })
            .max_height(ui.available_height().max(height))
            .auto_shrink([false, true]);
        if previous_page != self.page_beat {
            self.stroke = None;
            scroll = scroll.horizontal_scroll_offset(0.0);
        }
        if let Some(index) =
            scroll_to_pitch.and_then(|pitch| rows.iter().position(|r| r.pitch == pitch))
        {
            scroll = scroll.vertical_scroll_offset(index as f32 * (height + row_spacing));
        }
        let mut menu_shown = false;
        let mut all_steps = None;
        let tone = track_color(target.track.color);
        let grid = scroll.show_rows(ui, height, rows.len(), |ui, visible| {
            ui.spacing_mut().interact_size.y = height.min(ui.spacing().interact_size.y);
            ui.spacing_mut().button_padding = vec2(3.0, 1.0);
            for &row in &rows[visible] {
                let pitch = row.pitch;
                let muted = hits.get(&pitch).is_some_and(|row| row.iter().all(|hit| hit.muted));
                let new_muted = muted || solo.is_some_and(|p| p != pitch);
                ui.push_id(pitch, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let (remembered, resolution) = self.rows.get_mut(&pitch).unwrap();
                        ui.allocate_ui_with_layout(
                            vec2(ROW_HEADER, height),
                            Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                let name = row.name.clone().unwrap_or_else(|| note_name(pitch));
                                let button = ui
                                    .add_sized(
                                        vec2(74.0, height),
                                        Button::new(secondary(&name)).frame(false).truncate(),
                                    )
                                    .on_hover_text(format!("{name} · MIDI {pitch} · Hold to audition · Right-click to edit"));
                                let row_target = RowTarget {
                                    clip: target.id,
                                    stamp,
                                    viewport,
                                    pitch,
                                };
                                let edit = button.secondary_clicked()
                                    || button.double_clicked()
                                    || (button.clicked() && !button.clicked_by(primary))
                                    || (button.has_focus() && ui.input(|i| i.key_pressed(Key::F2)));
                                if !cancelled && edit {
                                    self.held_row = None;
                                    let popup = egui::Popup::default_response_id(&button);
                                    egui::Popup::open_id(ui.ctx(), popup);
                                    self.row_menu = Some(RowMenu {
                                        target: row_target,
                                        popup,
                                        name: name.clone(),
                                        focus_name: true,
                                    });
                                } else if !cancelled
                                    && self.row_menu.is_none()
                                    && down
                                    && !released
                                    && press.is_some()
                                    && button.is_pointer_button_down_on()
                                {
                                    button.request_focus();
                                    self.held_row = Some(row_target);
                                }
                                if self.held_row == Some(row_target) {
                                    self.audition = Some((target.track.number - 1, pitch));
                                }
                                if let Some(menu) = self
                                    .row_menu
                                    .as_mut()
                                    .filter(|menu| menu.target == row_target)
                                {
                                    egui::Popup::menu(&button)
                                        .open_memory(None)
                                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                                        .show(|ui| {
                                            all_steps = layout.menu(
                                                ui,
                                                menu,
                                                row,
                                                hits.get(&pitch).map_or(&[][..], Vec::as_slice),
                                                (length, *resolution),
                                                &mut self.solo_restore,
                                                out,
                                            );
                                        });
                                    menu_shown = egui::Popup::is_id_open(ui.ctx(), menu.popup);
                                }
                                row_buttons(ui, pitch, &hits, muted, solo, &mut self.solo_restore, out);
                                if let Some(res) = resolution_picker(
                                    ui,
                                    "row-resolution",
                                    &format!("{name} step size"),
                                    Some(*resolution),
                                ) && (*remembered, *resolution) != (Some(res), res) {
                                    layout.set_step(pitch, res, out);
                                    *remembered = Some(res);
                                    *resolution = res;
                                }
                            },
                        );
                        let step_beats = resolution.beats();
                        let first_step = (first / step_beats + EPS).floor() as usize;
                        let last_step = (end / step_beats - EPS).ceil() as usize;
                        let step_count = ((length / step_beats - EPS).ceil() as usize).max(1);
                        let end_step = last_step.min(step_count);
                        let mut cells: Vec<Cell> =
                            (first_step..end_step).map(|_| Cell::default()).collect();
                        for hit in hits.get(&pitch).into_iter().flatten() {
                            if !(-TOLERANCE..length).contains(&hit.beat) {
                                continue;
                            }
                            let (step, on_grid) = resolution.step(hit.beat);
                            let step = step.min(step_count - 1);
                            if let Some(cell) =
                                step.checked_sub(first_step).and_then(|i| cells.get_mut(i))
                            {
                                cell.notes.push(hit.id);
                                cell.on_grid |= on_grid;
                                if !on_grid {
                                    cell.off_grid.push(hit.beat);
                                }
                                cell.audible |= !hit.muted;
                                cell.loudest = cell.loudest.max(hit.velocity);
                            }
                        }
                        let row = (pitch, *resolution, first, end, beat_width);
                        let create = |start: f64, velocity| {
                            let clip = target.id;
                            let length = (length - start).min(step_beats);
                            if new_muted {
                                Command::CreateMutedNote { clip, pitch, start, length, velocity }
                            } else {
                                Command::CreateNote { clip, pitch, start, length, velocity }
                            }
                        };
                        let mut rects = Vec::with_capacity(cells.len());
                        ui.push_id((first.to_bits(), resolution.ticks, stamp.generation), |ui| {
                            for (index, cell) in cells.iter().enumerate() {
                                let step = first_step + index;
                                let start = step as f64 * step_beats;
                                let duration = (length - start).min(step_beats);
                                let visible = start.max(first)..(start + duration).min(end);
                                let width = (visible.end - visible.start) as f32 * beat_width;
                                let preview = self.stroke.as_ref().and_then(|stroke| {
                                    (stroke.row == row && stroke.viewport == viewport)
                                        .then_some(stroke)
                                        .and_then(|stroke| {
                                            stroke.values.get(&index).map(|v| (stroke.mode, *v))
                                        })
                                });
                                let response = cell.show(
                                    ui,
                                    pitch,
                                    index,
                                    start,
                                    vec2(width, height),
                                    &visible,
                                    cursor.is_some_and(|beat| visible.contains(&beat)),
                                    preview,
                                    tone,
                                );
                                grid_left.get_or_insert(response.rect.left());
                                rects.push(response.rect);
                                if !cancelled
                                    && self.stroke.is_none()
                                    && let Some(origin) =
                                        press.filter(|p| response.rect.contains(*p))
                                    && (response.is_pointer_button_down_on()
                                        || response.clicked_by(primary))
                                {
                                    response.request_focus();
                                    self.stroke = Some(Stroke {
                                        stamp,
                                        row,
                                        viewport,
                                        origin,
                                        last: origin,
                                        mode: if shift {
                                            Gesture::ShiftPending
                                        } else {
                                            Gesture::Paint(!cell.on_grid)
                                        },
                                        values: BTreeMap::new(),
                                        preview: Vec::new(),
                                        revision: 0,
                                    });
                                }
                                if !cancelled && self.stroke.is_none() {
                                    cell.controls(ui, &response, |v| create(start, v), &mut self.wheel, stamp, out);
                                }
                            }
                        });
                        if let Some(stroke) = self.stroke.as_mut().filter(|stroke| {
                            stroke.row == row && stroke.viewport == viewport && !rects.is_empty()
                        }) {
                            if stroke.trace(ui, &rects) {
                                ui.ctx().request_repaint();
                                let mut edits = Vec::new();
                                let mode = match stroke.mode {
                                    Gesture::ShiftPending if released => Gesture::Accent,
                                    other => other,
                                };
                                for (&index, &velocity) in &stroke.values {
                                    let start = (first_step + index) as f64 * step_beats;
                                    cells[index].write(mode, velocity, |v| create(start, v), &mut edits);
                                }
                                if released {
                                    out.extend(edits);
                                } else {
                                    stroke.stage(ui, target, edits);
                                }
                            }
                            if !released {
                                stroke.show_tip(ui, &rects);
                            }
                        }
                    });
                });
            }
        });
        if let Some(res) = all_steps {
            self.set_all_steps(&layout, res, out);
        }
        if let Some(left) = grid_left {
            pattern_ruler(ui, ruler, left, first..end, beat_width, meter, cursor);
            if let Some(beat) = cursor.filter(|beat| (first..end).contains(beat)) {
                let x = left + (beat - first) as f32 * beat_width;
                ui.painter().with_clip_rect(grid.inner_rect).vline(
                    x,
                    grid.inner_rect.y_range(),
                    egui::Stroke::new(1., role("Accent")),
                );
            }
        }
        if let Some(wheel) = &self.wheel {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(wheel.until - now));
            velocity_tip(ui, wheel.tip);
        }
        if self.held_row.is_some_and(|row| row.viewport == viewport) && self.audition.is_none() {
            self.held_row = None;
        }
        if !menu_shown
            && self
                .row_menu
                .as_ref()
                .is_some_and(|menu| menu.target.viewport == viewport)
        {
            self.close_row_menu(ui.ctx());
        }
        if released
            && self
                .stroke
                .as_ref()
                .is_some_and(|stroke| stroke.viewport == viewport)
        {
            self.stroke = None;
        }
    }

    fn close_row_menu(&mut self, ctx: &egui::Context) {
        if let Some(menu) = self.row_menu.take() {
            egui::Popup::close_id(ctx, menu.popup);
        }
    }
}

// PatternLane.cs:201,206
fn velocity_tip(ui: &Ui, (at, velocity): (Pos2, f64)) {
    let painter = ui
        .ctx()
        .layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.id()));
    let label = Rect::from_center_size(at - vec2(0., 18.), vec2(85., 18.));
    painter.rect_filled(label, 3., role("TooltipBg"));
    painter.text(
        label.center(),
        egui::Align2::CENTER_CENTER,
        format!("Velocity {:.0}", (velocity * 127.).round_ties_even()),
        crate::theme::numeric(11.),
        role("TooltipText"),
    );
}

// PatternView.Header.cs:149,156,286-311
fn pattern_ruler(
    ui: &Ui,
    row: Rect,
    left: f32,
    page: std::ops::Range<f64>,
    beat_width: f32,
    meter: ndms_transport::MeterMarker,
    cursor: Option<f64>,
) {
    let hint = Rect::from_min_max(row.min, pos2(left, row.bottom())).intersect(row);
    if hint.is_positive() {
        ui.painter().with_clip_rect(hint).text(
            hint.left_center() + vec2(4., 0.),
            egui::Align2::LEFT_CENTER,
            "Drag to paint · Shift-drag for velocity",
            crate::theme::numeric(10.),
            role("TextDisabled"),
        );
    }
    let painter = ui.painter().with_clip_rect(row);
    let x = |beat: f64| left + ((beat - page.start) as f32 * beat_width);
    let unit = 4. / f64::from(meter.denominator);
    let count = u64::from(meter.numerator);
    let from = (page.start / unit - EPS).ceil() as u64;
    let to = (page.end / unit - EPS).ceil() as u64;
    let mut next_label = f32::NEG_INFINITY;
    for tick in from..to {
        let beat = tick % count;
        let bar = tick / count + 1;
        let px = x(tick as f64 * unit);
        let height = if beat == 0 { 7. } else { 4. };
        painter.vline(
            px,
            (row.bottom() - height)..=row.bottom(),
            egui::Stroke::new(1., role("GraphBorder")),
        );
        let bar_x = x(bar as f64 * meter.beats_per_bar());
        if beat == 0 || (px >= next_label && bar_x - px > 30.) {
            let label = if beat == 0 {
                bar.to_string()
            } else {
                format!("{bar}.{}", beat + 1)
            };
            let bounds = painter.text(
                pos2(px + 3., row.center().y - 1.),
                egui::Align2::LEFT_CENTER,
                label,
                crate::theme::numeric(10.),
                if beat == 0 {
                    role("TextSecondary")
                } else {
                    role("TextDisabled")
                },
            );
            next_label = bounds.right() + 2.;
        }
    }
    if let Some(beat) = cursor.filter(|beat| page.contains(beat)) {
        let at = pos2(x(beat), row.bottom() - 1.);
        painter.add(egui::Shape::convex_polygon(
            vec![at - vec2(4.5, 6.), at + vec2(4.5, -6.), at],
            role("Accent"),
            egui::Stroke::NONE,
        ));
    }
    painter.hline(
        row.x_range(),
        row.bottom(),
        egui::Stroke::new(1., role("Seam")),
    );
}

fn resolution_picker(
    ui: &mut Ui,
    id: &str,
    label: &str,
    current: Option<Resolution>,
) -> Option<Resolution> {
    let response = ComboBox::from_id_salt(id)
        .selected_text(current.map_or("Mixed", |res| res.label))
        .width(58.0)
        .show_ui(ui, |ui| {
            let mut requested = None;
            for res in RESOLUTIONS {
                if ui
                    .selectable_label(Some(res) == current, res.label)
                    .clicked()
                {
                    requested = Some(res);
                }
            }
            requested
        });
    let button = response.response.on_hover_text(label);
    button.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::ComboBox,
            button.enabled(),
            format!("{label} · {}", current.map_or("Mixed", |res| res.label)),
        )
    });
    response.inner.flatten()
}

fn row_buttons(
    ui: &mut Ui,
    pitch: u8,
    hits: &BTreeMap<u8, Vec<Hit>>,
    muted: bool,
    soloed: Option<u8>,
    solo_restore: &mut Option<MutedStarts>,
    out: &mut Vec<Command>,
) {
    let row = hits.get(&pitch).map_or(&[][..], Vec::as_slice);
    let solo = soloed == Some(pitch);
    let set_mute = |hit: &Hit, mute| {
        (hit.muted != mute).then_some(Command::SetNoteMute {
            note: hit.id,
            muted: mute,
        })
    };
    let label = |text| Button::new(text).min_size(vec2(24.0, 0.0));
    // PatternRowHeader.cs:152-157
    let key = |text: &str, on: bool, tone| {
        let (fill, ink) = if on {
            (tone, ink_on(tone))
        } else {
            (role("Well"), role("TextSecondary"))
        };
        label(egui::RichText::new(text).color(ink))
            .selected(on)
            .fill(fill)
    };
    if ui
        .add_enabled(!row.is_empty(), key("M", muted, role("Mute")))
        .on_hover_text(format!("Mute {}", note_name(pitch)))
        .clicked()
    {
        *solo_restore = None;
        out.extend(row.iter().filter_map(|hit| set_mute(hit, !muted)));
    }
    if ui
        .add_enabled(!row.is_empty(), key("S", solo, role("Solo")))
        .on_hover_text(format!("Solo {}", note_name(pitch)))
        .clicked()
    {
        if solo {
            let previous = solo_restore.take().unwrap_or_default();
            for (&p, notes) in hits {
                out.extend(
                    notes
                        .iter()
                        .filter_map(|hit| set_mute(hit, previous.contains(&hit.position(p)))),
                );
            }
        } else {
            if soloed.is_none() || solo_restore.is_none() {
                *solo_restore = Some(
                    hits.iter()
                        .flat_map(|(&p, notes)| {
                            notes
                                .iter()
                                .filter(|hit| hit.muted)
                                .map(move |hit| hit.position(p))
                        })
                        .collect(),
                );
            }
            for (&p, notes) in hits {
                out.extend(notes.iter().filter_map(|hit| set_mute(hit, p != pitch)));
            }
        }
    }
    if ui
        .add_enabled(!row.is_empty(), label("×".into()))
        .on_hover_text(format!("Clear {}", note_name(pitch)))
        .clicked()
    {
        out.extend(row.iter().map(|hit| Command::DeleteNote { note: hit.id }));
    }
}

impl Cell {
    #[expect(
        clippy::too_many_arguments,
        reason = "Step painting uses row and cell geometry"
    )]
    fn show(
        &self,
        ui: &mut Ui,
        pitch: u8,
        index: usize,
        start: f64,
        size: egui::Vec2,
        visible: &std::ops::Range<f64>,
        active: bool,
        preview: Option<(Gesture, f64)>,
        tone: egui::Color32,
    ) -> egui::Response {
        let has_off_grid = !self.off_grid.is_empty();
        let description = format!(
            "{} · Source beat {:.3}{}",
            note_name(pitch),
            start + 1.0,
            if has_off_grid {
                " · Off-grid notes"
            } else {
                ""
            }
        );
        let mut on_grid = self.on_grid;
        let mut fill = on_grid.then_some(self.loudest);
        // PatternLane.cs:56,173
        let mut color = if self.audible || self.notes.is_empty() {
            tone
        } else {
            role("TextDisabled")
        };
        match preview {
            Some((Gesture::Paint(true), velocity)) if !on_grid => {
                on_grid = true;
                fill = Some(velocity);
                color = tone;
            }
            Some((Gesture::Paint(false), _)) => {
                on_grid = false;
                fill = None;
            }
            Some((Gesture::Brush, velocity)) if on_grid => fill = Some(velocity),
            Some((Gesture::Velocity, velocity)) => {
                on_grid |= self.notes.is_empty();
                fill = on_grid.then_some(velocity);
            }
            _ => {}
        }
        // PatternLane.cs:48-53,162-170
        let ground = role(if ((start + EPS) as usize).is_multiple_of(2) {
            "SurfaceInset"
        } else {
            "SurfaceDeep"
        });
        let ground = if active {
            mix(ground, role("TextPrimary"), 0.07)
        } else {
            ground
        };
        let visuals = ui.visuals_mut();
        visuals.selection.bg_fill = if color == tone {
            mix(ground, tone, if active { 0.40 } else { 0.22 })
        } else {
            mix(role("SurfaceInset"), color, 0.25)
        };
        visuals.widgets.inactive.weak_bg_fill = ground;
        let padding = ui.spacing().button_padding.x;
        // The final, partial step can be just wide enough for its two digits.
        ui.spacing_mut().button_padding.x = 0.0;
        let response = ui
            .add_sized(
                size,
                Button::new(digits(format!("{:02}", index + 1), 10.0))
                    .sense(Sense::click_and_drag())
                    .selected(on_grid)
                    .truncate(),
            )
            .on_hover_text(&description);
        ui.spacing_mut().button_padding.x = padding;
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Button,
                response.enabled(),
                on_grid,
                &description,
            )
        });
        let rect = response.rect.shrink2(vec2((size.x * 0.25).min(3.0), 3.0));
        if let Some(velocity) = fill {
            let top = rect.bottom() - rect.height() * velocity.max(0.08) as f32;
            let fill = Rect::from_min_max(pos2(rect.left(), top), rect.right_bottom());
            ui.painter()
                .rect_filled(fill, 1.0, color.gamma_multiply(0.28));
        }
        if has_off_grid && !matches!(preview, Some((Gesture::Paint(false), _))) {
            for &beat in self.off_grid.iter().filter(|beat| visible.contains(beat)) {
                let fraction = (beat - visible.start) / (visible.end - visible.start);
                let x = egui::lerp(rect.x_range(), fraction as f32);
                ui.painter()
                    .circle_filled(pos2(x, rect.bottom()), 2.0, tone);
            }
        }
        if active {
            ui.painter().rect_stroke(
                response.rect.shrink(1.0),
                2.0,
                egui::Stroke::new(1.5, role("Accent")),
                egui::StrokeKind::Inside,
            );
        }
        response
    }

    fn controls(
        &self,
        ui: &mut Ui,
        response: &egui::Response,
        create: impl Fn(f64) -> Command,
        wheel: &mut Option<Wheel>,
        stamp: Stamp,
        out: &mut Vec<Command>,
    ) {
        if !self.notes.is_empty() {
            response.context_menu(|ui| {
                if let Some(velocity) =
                    numeric_edit(ui, "Velocity", self.loudest, MIN_VELOCITY..=1.0, 0.01)
                {
                    self.write(Gesture::Velocity, velocity, &create, out);
                    ui.close();
                }
            });
        }
        if response.hovered() && self.on_grid {
            let mut velocity = self.loudest;
            let mut nudged = false;
            ui.input_mut(|input| {
                for event in &input.events {
                    if let egui::Event::MouseWheel {
                        delta, modifiers, ..
                    } = event
                        && (modifiers.command || modifiers.ctrl)
                        && delta.y != 0.
                    {
                        velocity = (velocity + f64::from(delta.y.signum()) * 4. / 127.)
                            .clamp(MIN_VELOCITY, 1.);
                        nudged = true;
                    }
                }
                if nudged {
                    input.smooth_scroll_delta = egui::Vec2::ZERO;
                    input.raw_scroll_delta = egui::Vec2::ZERO;
                }
            });
            if nudged {
                let start = wheel.as_ref().map_or(stamp, |wheel| wheel.start);
                out.push(Command::WheelNoteVelocity {
                    start,
                    values: self.notes.iter().map(|&note| (note, velocity)).collect(),
                });
                *wheel = Some(Wheel {
                    start,
                    expected: Stamp {
                        revision: stamp.revision + 1,
                        ..stamp
                    },
                    until: ui.input(|i| i.time) + 0.4,
                    tip: (
                        response.hover_pos().unwrap_or(response.rect.center()),
                        velocity,
                    ),
                });
            }
        }
        if response.clicked() {
            response.request_focus();
            let velocity = response
                .interact_pointer_pos()
                .map_or(DEFAULT_VELOCITY, |point| velocity_at(response.rect, point));
            let mode = if ui.input(|input| input.modifiers.shift) {
                Gesture::Accent
            } else {
                Gesture::Paint(!self.on_grid)
            };
            self.write(mode, velocity, create, out);
        }
    }

    fn write(
        &self,
        mode: Gesture,
        velocity: f64,
        create: impl Fn(f64) -> Command,
        out: &mut Vec<Command>,
    ) {
        let velocity = velocity.clamp(MIN_VELOCITY, 1.0);
        let set_velocity = |out: &mut Vec<_>, velocity| {
            out.extend(
                self.notes
                    .iter()
                    .copied()
                    .map(|note| Command::SetNoteVelocity { note, velocity }),
            );
        };
        match mode {
            Gesture::Paint(true) if !self.on_grid => out.push(create(velocity)),
            Gesture::Paint(false) => {
                out.extend(self.notes.iter().map(|&note| Command::DeleteNote { note }))
            }
            Gesture::Accent if self.on_grid => {
                set_velocity(
                    out,
                    if self.loudest >= 0.95 {
                        DEFAULT_VELOCITY
                    } else {
                        1.0
                    },
                );
            }
            Gesture::Accent | Gesture::Velocity if self.notes.is_empty() => {
                out.push(create(velocity))
            }
            Gesture::Accent | Gesture::Velocity => set_velocity(out, velocity),
            Gesture::Brush if self.on_grid => set_velocity(out, velocity),
            _ => {}
        }
    }
}
