// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Step-grid and resolution rules follow Nota's Pattern tab at ea4778c2.

use std::collections::BTreeMap;

use eframe::egui::{
    self, Button, ComboBox, Layout, ScrollArea, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use ndms_project::MidiNoteGeometry;
use ndms_session::{Command, NoteId};

use super::{SelectedClip, array, note_name, number, numeric_edit, source_length};
use crate::theme::{AMBER, MUTED, digits, secondary};

const EPS: f64 = 1e-9;
const TOLERANCE: f64 = 1.0 / 64.0;
const DEFAULT_VELOCITY: f64 = 0.8;
const MIN_VELOCITY: f64 = 1.0 / 127.0;
const ROW_HEIGHT: f32 = 26.0;
const ROW_HEADER: f32 = 146.0;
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
    rows: BTreeMap<u8, Resolution>,
    pitch: Option<u8>,
    page_beat: Option<usize>,
}

struct Hit {
    id: NoteId,
    beat: f64,
    velocity: f64,
}

#[derive(Default)]
struct Cell {
    notes: Vec<NoteId>,
    on_grid: bool,
    off_grid: bool,
    loudest: f64,
}

impl Pattern {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        anchor: f64,
        pads: Option<&[(u8, String)]>,
        out: &mut Vec<Command>,
    ) {
        let length = source_length(target);
        let mut hits: BTreeMap<u8, Vec<Hit>> = BTreeMap::new();
        let ids = target.session.note_ids(target.id).unwrap_or_default();
        for (note, &id) in array(&target.data["notes"]).iter().zip(ids) {
            if let Some(pitch) = note["pitch"].as_u64().filter(|&pitch| pitch < 128)
                && let (Some(beat), _) = MidiNoteGeometry::start_and_length(note)
                && (-TOLERANCE..length).contains(&beat)
            {
                hits.entry(pitch as u8).or_default().push(Hit {
                    id,
                    beat,
                    velocity: number(&note["velocity"], DEFAULT_VELOCITY).clamp(0.0, 1.0),
                });
            }
        }
        if self.rows.is_empty() && pads.is_none_or(<[_]>::is_empty) {
            let low = hits
                .first_key_value()
                .map_or(60, |(&pitch, _)| pitch / 12 * 12);
            let high = hits
                .last_key_value()
                .map_or(71, |(&pitch, _)| (pitch / 12 * 12 + 11).min(127));
            self.rows.extend(
                (low..=high).map(|pitch| (pitch, detect(hits.get(&pitch).map(Vec::as_slice)))),
            );
        }
        if let Some(pads) = pads {
            for (pitch, _) in pads {
                self.rows
                    .entry(*pitch)
                    .or_insert_with(|| detect(hits.get(pitch).map(Vec::as_slice)));
            }
        }
        for (&pitch, notes) in &hits {
            self.rows
                .entry(pitch)
                .or_insert_with(|| detect(Some(notes)));
        }

        let mut scroll_to_pitch = None;
        let width = (ui.available_width() - ROW_HEADER - 18.0).max(MIN_STEP_WIDTH);
        let mut page_beats = 1;
        let mut first = 0;
        let mut beat_width = 0.0;
        ui.horizontal_wrapped(|ui| {
            let pitch = self
                .pitch
                .unwrap_or_else(|| *self.rows.first_key_value().unwrap().0);
            if let Some(value) = numeric_edit(ui, "Pitch", f64::from(pitch), 0.0..=127.0, 1.0) {
                let pitch = value.round() as u8;
                self.pitch = Some(pitch);
                self.rows.entry(pitch).or_insert(DEFAULT_RESOLUTION);
                scroll_to_pitch = Some(pitch);
            }
            ui.label(secondary("All rows"));
            let common = self
                .rows
                .values()
                .next()
                .copied()
                .filter(|r| self.rows.values().all(|v| v == r));
            if let Some(res) = resolution_picker(ui, "all-rows", "All rows", common) {
                self.rows.values_mut().for_each(|row| *row = res);
            }
            let finest = self
                .rows
                .values()
                .map(|res| res.ticks)
                .min()
                .unwrap_or(DEFAULT_RESOLUTION.ticks);
            page_beats = ((width / MIN_STEP_WIDTH) as usize * finest / TICKS_PER_BEAT).clamp(1, 4);
            beat_width = (width / page_beats as f32)
                .max(MIN_STEP_WIDTH * TICKS_PER_BEAT as f32 / finest as f32);
            let pages = ((length / page_beats as f64 - EPS).ceil() as usize).max(1);
            let mut page = (self.page_beat.unwrap_or(anchor as usize) / page_beats).min(pages - 1);
            if ui.add_enabled(page > 0, Button::new("Previous")).clicked() {
                page -= 1;
            }
            if ui
                .add_enabled(page + 1 < pages, Button::new("Next"))
                .clicked()
            {
                page += 1;
            }
            first = page * page_beats;
            self.page_beat = Some(first);
            ui.label(secondary(format!(
                "Page {} / {pages} · Beat {}",
                page + 1,
                first + 1
            )));
        });

        let rows: Vec<_> = self.rows.keys().copied().collect();
        let row_spacing = ui.spacing().item_spacing.y;
        let mut scroll = ScrollArea::both()
            .id_salt("pattern-rows")
            .max_height(ui.available_height().max(ROW_HEIGHT))
            .auto_shrink([false, true]);
        if let Some(index) = scroll_to_pitch.and_then(|pitch| rows.binary_search(&pitch).ok()) {
            scroll = scroll.vertical_scroll_offset(index as f32 * (ROW_HEIGHT + row_spacing));
        }
        let stamp = target.session.stamp();
        scroll.show_rows(ui, ROW_HEIGHT, rows.len(), |ui, visible| {
            for &pitch in &rows[visible] {
                ui.push_id(pitch, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let resolution = self.rows.get_mut(&pitch).unwrap();
                        ui.allocate_ui_with_layout(
                            vec2(ROW_HEADER, ROW_HEIGHT),
                            Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                let pad =
                                    pads.and_then(|pads| pads.iter().find(|(p, _)| *p == pitch));
                                let name =
                                    pad.map_or_else(|| note_name(pitch), |(_, name)| name.clone());
                                ui.add_sized(
                                    vec2(74.0, ROW_HEIGHT),
                                    egui::Label::new(secondary(&name)).truncate(),
                                )
                                .on_hover_text(format!("{name} · MIDI {pitch}"));
                                if let Some(res) = resolution_picker(
                                    ui,
                                    "row-resolution",
                                    &format!("{name} step size"),
                                    Some(*resolution),
                                ) {
                                    *resolution = res;
                                }
                            },
                        );
                        let step_beats = resolution.beats();
                        let first_step = (first * TICKS_PER_BEAT).div_ceil(resolution.ticks);
                        let last_step =
                            ((first + page_beats) * TICKS_PER_BEAT).div_ceil(resolution.ticks);
                        let step_count = ((length / step_beats - EPS).ceil() as usize).max(1);
                        let end_step = last_step.min(step_count);
                        let mut cells: Vec<Cell> =
                            (first_step..end_step).map(|_| Cell::default()).collect();
                        for hit in hits.get(&pitch).into_iter().flatten() {
                            let (step, on_grid) = resolution.step(hit.beat);
                            let step = step.min(step_count - 1);
                            if let Some(cell) =
                                step.checked_sub(first_step).and_then(|i| cells.get_mut(i))
                            {
                                cell.notes.push(hit.id);
                                cell.on_grid |= on_grid;
                                cell.off_grid |= !on_grid;
                                cell.loudest = cell.loudest.max(hit.velocity);
                            }
                        }
                        if !cells.is_empty() {
                            ui.add_space(
                                (first_step as f64 * step_beats - first as f64).max(0.0) as f32
                                    * beat_width,
                            );
                        }
                        ui.push_id((first, resolution.ticks, stamp.generation), |ui| {
                            for (index, cell) in cells.iter().enumerate() {
                                let step = first_step + index;
                                let start = step as f64 * step_beats;
                                cell.show(
                                    ui,
                                    target,
                                    pitch,
                                    index,
                                    start,
                                    (length - start).min(step_beats),
                                    ((first + page_beats) as f64 - start).min(step_beats) as f32
                                        * beat_width,
                                    out,
                                );
                            }
                        });
                    });
                });
            }
        });
    }
}

fn detect(notes: Option<&[Hit]>) -> Resolution {
    notes
        .filter(|notes| !notes.is_empty())
        .and_then(|notes| {
            RESOLUTIONS
                .into_iter()
                .find(|resolution| notes.iter().all(|note| resolution.step(note.beat).1))
        })
        .unwrap_or(DEFAULT_RESOLUTION)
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

impl Cell {
    #[expect(
        clippy::too_many_arguments,
        reason = "Step widgets use the same display and edit coordinates"
    )]
    fn show(
        &self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        pitch: u8,
        index: usize,
        start: f64,
        length: f64,
        width: f32,
        out: &mut Vec<Command>,
    ) {
        let mut label = digits(format!("{:02}", index + 1), 10.0);
        if self.off_grid {
            label = label.color(AMBER);
        }
        let description = format!(
            "{} · Source beat {:.3}{}",
            note_name(pitch),
            start + 1.0,
            if self.off_grid {
                " · Off-grid notes"
            } else {
                ""
            }
        );
        let response = ui
            .add_sized(
                vec2(width, ROW_HEIGHT),
                Button::new(label).selected(self.on_grid).truncate(),
            )
            .on_hover_text(&description);
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Button,
                response.enabled(),
                self.on_grid,
                &description,
            )
        });
        let create = |velocity| Command::CreateNote {
            clip: target.id,
            pitch,
            start,
            length,
            velocity,
        };
        let set_velocity = |velocity| {
            self.notes
                .iter()
                .copied()
                .map(move |note| Command::SetNoteVelocity { note, velocity })
        };
        if !self.notes.is_empty() {
            let rect = response.rect.shrink(3.0);
            let bottom = pos2(rect.left(), rect.bottom());
            ui.painter().line_segment(
                [
                    bottom,
                    bottom - vec2(0.0, rect.height() * self.loudest as f32),
                ],
                egui::Stroke::new(2.0, MUTED),
            );
            response.context_menu(|ui| {
                if let Some(velocity) =
                    numeric_edit(ui, "Velocity", self.loudest, MIN_VELOCITY..=1.0, 0.01)
                {
                    out.extend(set_velocity(velocity));
                    ui.close();
                }
            });
        }
        if response.clicked() {
            response.request_focus();
            if ui.input(|input| input.modifiers.shift) {
                if self.notes.is_empty() {
                    out.push(create(1.0));
                } else {
                    let velocity = if self.loudest >= 0.95 {
                        DEFAULT_VELOCITY
                    } else {
                        1.0
                    };
                    out.extend(set_velocity(velocity));
                }
            } else if self.on_grid {
                out.extend(self.notes.iter().map(|&note| Command::DeleteNote { note }));
            } else {
                let velocity = response
                    .interact_pointer_pos()
                    .map_or(DEFAULT_VELOCITY, |point| {
                        f64::from((response.rect.bottom() - point.y) / response.rect.height())
                            .clamp(MIN_VELOCITY, 1.0)
                    });
                out.push(create(velocity));
            }
        }
    }
}
