// SPDX-License-Identifier: AGPL-3.0-only
// The I/O, Sends and Mixer sections follow Nota SessionView.Mixer.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{Align2, UiBuilder, pos2, vec2};

use super::*;
use crate::arrangement::state_button;
use crate::mixer::compact::{self, Level, Readout};
use crate::song::Song;

/// The running mix that the sections show.
#[derive(Clone, Copy)]
pub(crate) struct SessionMix<'a> {
    pub(crate) song: &'a Song,
    pub(crate) levels: Readout<'a>,
    pub(crate) beat: f64,
    pub(crate) playing: bool,
}

#[derive(Clone, Copy)]
enum Section {
    Io,
    Sends,
    Mixer,
}

const SECTIONS: [Section; 3] = [Section::Io, Section::Sends, Section::Mixer];
/// Side by side, a section is as wide as a track column (SessionView.cs:37, SessionView.Mixer.cs:99).
const ACROSS_WIDTH: f32 = 124.;
/// Above each section under the grid (SessionView.Mixer.cs:31).
const SECTION_TOP: f32 = 6.;
pub(super) const SEND_ROWS: u8 = 4;

/// One control of a section.
#[derive(Clone, Copy)]
enum Row {
    Input,
    Monitor,
    Output,
    Send(usize),
    Pan,
    Volume,
    Meter,
    Keys,
}

impl Row {
    fn height(self) -> f32 {
        match self {
            Self::Input | Self::Monitor | Self::Output | Self::Keys => 22.,
            Self::Send(_) | Self::Pan | Self::Volume => 18.,
            Self::Meter => 6.,
        }
    }
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Io => "I/O",
            Self::Sends => "Sends",
            Self::Mixer => "Mixer",
        }
    }

    fn toggle(self) -> &'static str {
        match self {
            Self::Io => "Show I/O",
            Self::Sends => "Show sends",
            Self::Mixer => "Show mixer section",
        }
    }

    fn rows(self, returns: usize) -> Vec<Row> {
        match self {
            Self::Io => vec![Row::Input, Row::Monitor, Row::Output],
            Self::Sends => (0..returns).map(Row::Send).collect(),
            Self::Mixer => vec![Row::Pan, Row::Volume, Row::Meter, Row::Keys],
        }
    }

    /// The height of the rows without the space above them (SessionView.Axis.cs:65-73).
    fn height(self, returns: usize) -> f32 {
        let rows = self.rows(returns);
        rows.iter().map(|row| row.height() + ROW_GAP).sum::<f32>() - ROW_GAP
    }

    /// The rows from `top` downwards.
    fn stack(self, returns: usize, mut top: f32) -> impl Iterator<Item = (Row, f32)> {
        self.rows(returns).into_iter().map(move |row| {
            let at = top;
            top += row.height() + ROW_GAP;
            (row, at)
        })
    }
}

/// Which sections are on. The view keeps this while the window is open (SessionView.cs:82).
#[derive(Clone, Copy)]
pub(in crate::studio) struct Sections {
    on: [bool; 3],
}

impl Default for Sections {
    fn default() -> Self {
        Self {
            on: [false, true, true],
        }
    }
}

impl Sections {
    pub(super) fn toggles(&mut self, ui: &mut Ui, language: Language) {
        for (index, section) in SECTIONS.into_iter().enumerate() {
            let on = self.on[index];
            let name = language.text(section.toggle());
            let toggle = ui.selectable_label(on, language.text(section.title()));
            toggle.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    toggle.enabled(),
                    on,
                    name,
                )
            });
            if toggle.on_hover_text(name).clicked() {
                self.on[index] = !on;
            }
        }
    }

    pub(super) fn routing(self) -> bool {
        self.on[0]
    }

    /// The sections that are on. Without a return there are no sends to show.
    fn shown(self, returns: usize) -> Vec<Section> {
        SECTIONS
            .into_iter()
            .zip(self.on)
            .filter(|&(section, on)| on && (returns > 0 || !matches!(section, Section::Sends)))
            .map(|(section, _)| section)
            .collect()
    }
}

/// The sections of this frame, with the levels they show.
pub(super) struct Drawn<'a> {
    mix: SessionMix<'a>,
    sections: Vec<Section>,
    returns: usize,
    /// Volume and pan of every track, in the project's order.
    readings: Vec<[f64; 2]>,
}

impl Drawn<'_> {
    fn heights(&self) -> impl Iterator<Item = f32> {
        let sections = self.sections.iter();
        sections.map(|section| section.height(self.returns))
    }

    /// The height of the strip under the grid.
    pub(super) fn height(&self) -> f32 {
        let sections = self.heights().map(|height| SECTION_TOP + height + ROW_GAP);
        sections.sum::<f32>() - ROW_GAP
    }

    /// The width of the strip beside the lanes.
    pub(super) fn width(&self) -> f32 {
        self.sections.len() as f32 * (ACROSS_WIDTH + ROW_GAP) - ROW_GAP
    }

    /// A lane is as tall as a slot, or as the tallest section (SessionView.Axis.cs:81).
    pub(super) fn lane(&self) -> f32 {
        self.heights().fold(CELL_HEIGHT, f32::max)
    }
}

impl<'a> GridControls<'a> {
    pub(super) fn drawn(&self, grid: &SessionGrid, ui: &Ui) -> Option<Drawn<'a>> {
        let mix = self.mix?;
        let returns = grid.returns.len();
        let sections = self.sections.shown(returns);
        (!sections.is_empty()).then(|| Drawn {
            mix,
            sections,
            returns,
            readings: compact::track_readings(ui, self.session, mix.song, mix.beat),
        })
    }

    /// The sections under the scene rows. The rail names each row.
    pub(super) fn show_below(
        &mut self,
        grid: &SessionGrid,
        ui: &mut Ui,
        tracks: &[&TrackColumn],
        width: f32,
        drawn: &Drawn<'_>,
    ) {
        let mut rows = Vec::new();
        let mut top = 0.;
        for section in &drawn.sections {
            top += SECTION_TOP;
            rows.extend(section.stack(drawn.returns, top));
            top += section.height(drawn.returns) + ROW_GAP;
        }
        // A view lower than the strip cuts it at its edge, as the pinned grid does.
        let height = drawn.height().min(ui.available_height()).max(0.);
        ui.horizontal(|ui| {
            let (rail, _) = ui.allocate_exact_size(vec2(SCENE_WIDTH, height), egui::Sense::hover());
            for &(row, top) in &rows {
                if let Some(name) = self.row_name(grid, row) {
                    self.rail_label(ui, row_rect(rail, row, top), rail, &name);
                }
            }
            for column in tracks.iter().copied().map(Some).chain([None]) {
                let (area, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
                if !ui.is_rect_visible(area) {
                    continue;
                }
                let mut cell = column_ui(ui, area, column);
                for &(row, top) in &rows {
                    let rect = row_rect(area, row, top);
                    self.section_row(grid, &mut cell, rect, row, column, drawn);
                }
            }
        });
    }

    /// The sections of one lane, side by side. No column means the heading.
    pub(super) fn show_beside(
        &mut self,
        grid: &SessionGrid,
        ui: &mut Ui,
        lane: Lane<'_>,
        drawn: &Drawn<'_>,
    ) {
        let whole = ui.max_rect();
        for (index, section) in drawn.sections.iter().enumerate() {
            let area = Rect::from_min_size(
                whole.min + vec2(index as f32 * (ACROSS_WIDTH + ROW_GAP), 0.),
                vec2(ACROSS_WIDTH, whole.height()),
            );
            let column = match lane {
                Lane::Heading => {
                    let title = self.track_menu.language.text(section.title());
                    self.rail_label(ui, area, whole, title);
                    continue;
                }
                Lane::Track(track) => Some(track),
                Lane::Master => None,
            };
            let mut cell = column_ui(ui, whole, column);
            let top = (whole.height() - section.height(drawn.returns)) / 2.;
            for (at, (row, top)) in section.stack(drawn.returns, top).enumerate() {
                let rect = row_rect(area, row, top);
                // No rail names the rows here, so a row without a tooltip of its own shows its name
                // (SessionView.Mixer.cs:134, 160, 280-284).
                let named = match (row, column) {
                    (Row::Input, Some(track)) => !track.kind.editable(),
                    (Row::Send(_), Some(track)) => track.kind != TrackKind::Return,
                    (Row::Output, _) | (Row::Send(_) | Row::Pan, None) => false,
                    _ => true,
                };
                self.section_row(grid, &mut cell, rect, row, column, drawn);
                // Above the control, which would keep the pointer from an area below it.
                if let Some(name) = self.row_name(grid, row).filter(|_| named) {
                    let id = cell.id().with((index, at));
                    let row = cell.interact(rect, id, egui::Sense::hover());
                    row.on_hover_text(name);
                }
            }
        }
    }

    fn row_name(&self, grid: &SessionGrid, row: Row) -> Option<String> {
        let name = match row {
            Row::Input => "Input",
            Row::Monitor => "Input monitoring",
            Row::Output => "Output",
            Row::Pan => "Pan",
            Row::Volume => "Volume",
            Row::Send(send) => {
                let (bus, name) = &grid.returns[send];
                return Some(send_name(*bus, name));
            }
            Row::Meter | Row::Keys => return None,
        };
        Some(self.track_menu.language.text(name).to_owned())
    }

    fn rail_label(&self, ui: &Ui, rect: Rect, shown: Rect, text: &str) {
        let clip = rect.intersect(shown).intersect(ui.clip_rect());
        let painter = ui.painter().with_clip_rect(clip);
        painter.text(
            rect.left_center() + vec2(3., 0.),
            Align2::LEFT_CENTER,
            text,
            theme::readable(10.),
            theme::color(MUTED),
        );
    }

    /// One control of a track, or of the master, which has only a volume and a meter.
    fn section_row(
        &mut self,
        grid: &SessionGrid,
        ui: &mut Ui,
        rect: Rect,
        row: Row,
        column: Option<&TrackColumn>,
        drawn: &Drawn<'_>,
    ) {
        let mix = &drawn.mix;
        let name = column.map_or("Master", |track| track.name.as_str());
        let index = column.map(|track| track.number - 1);
        let [volume, pan] = index
            .and_then(|index| drawn.readings.get(index).copied())
            .unwrap_or([1., 0.]);
        let mut level = |ui: &mut Ui, level, name: String, reading| {
            compact::show(
                ui,
                rect,
                self.session,
                level,
                &name,
                reading,
                &mut self.input.commands,
            );
        };
        match (row, column) {
            (Row::Volume, Some(track)) => level(
                ui,
                Level::Volume(track.id),
                format!("Session volume {name}"),
                volume,
            ),
            (Row::Volume, None) => {
                let saved = &self.session.document().manifest()["transport"]["masterVolume"];
                let volume = mix.levels.master_volume.or(saved.as_f64()).unwrap_or(1.);
                level(
                    ui,
                    Level::MasterVolume,
                    "Session volume Master".into(),
                    volume,
                );
            }
            (Row::Pan, Some(track)) => {
                level(ui, Level::Pan(track.id), format!("Session pan {name}"), pan);
            }
            (Row::Send(send), Some(track)) if track.kind != TrackKind::Return => {
                let (bus, target) = &grid.returns[send];
                let sends = &project_tracks(self.session)[track.number - 1]["sends"];
                let label = format!("Session send {} to {target} from {name}", letter(*bus));
                level(
                    ui,
                    Level::Send(track.id, *bus),
                    label,
                    sends[usize::from(*bus)].as_f64().unwrap_or(0.),
                );
            }
            (Row::Meter, _) => {
                let reading = match index {
                    Some(index) => mix.levels.tracks.get(index).copied().flatten(),
                    None => mix.levels.master,
                };
                compact::meter(
                    ui,
                    rect,
                    self.session,
                    column.map(|track| track.id),
                    &format!("Session {name}"),
                    reading,
                    mix.playing,
                );
            }
            (Row::Keys, Some(track)) => {
                if let Some(track) = mix.song.track(track.id) {
                    self.mix_keys(ui, rect, track);
                }
            }
            (Row::Input, Some(track)) => self.input_picker(ui, rect, track, mix),
            (Row::Monitor, Some(track)) => {
                let mut ui = place(ui, rect, "monitor");
                self.monitor_track(&mut ui, track, rect.height());
            }
            (Row::Output, column) => {
                let text = self.output_name(column);
                let hint = ui.interact(rect, ui.id().with("output"), egui::Sense::hover());
                hint.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Label,
                        true,
                        format!("Output of {name} · {text}"),
                    )
                });
                ui.painter().rect_filled(rect, 3., theme::role("Well"));
                paint_lines(
                    ui,
                    rect.shrink2(vec2(6., 1.)),
                    [(
                        &*text,
                        theme::readable(10.),
                        theme::role("TextPrimary"),
                        (rect.height() - 15.).max(0.) / 2.,
                    )],
                );
                hint.on_hover_text(text);
            }
            _ => {}
        }
    }

    /// Mute and solo. Arm, Cue and a group's Link stand in the column's header.
    fn mix_keys(&mut self, ui: &mut Ui, rect: Rect, track: &crate::song::Track) {
        let height = rect.height().min(20.);
        let id = track.id;
        let mute = Command::SetMute {
            track: id,
            value: !track.mute,
        };
        let solo = Command::SetSolo {
            track: id,
            value: !track.solo,
        };
        for (at, (label, name, on, tone, command)) in [
            ("M", "Mute", track.mute, theme::role("Mute"), mute),
            ("S", "Solo", track.solo, theme::role("Solo"), solo),
        ]
        .into_iter()
        .enumerate()
        {
            let key = Rect::from_min_size(
                pos2(rect.left() + at as f32 * 24., rect.center().y - height / 2.),
                vec2(22., height),
            );
            let response = ui
                .push_id((id, name), |ui| {
                    ui.spacing_mut().interact_size.y = height;
                    ui.spacing_mut().button_padding = vec2(2., 0.);
                    ui.place(key, state_button(label, on, tone))
                })
                .inner
                .on_hover_text(self.track_menu.language.text(name));
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::Checkbox,
                    response.enabled(),
                    on,
                    format!("Session {} {}", name.to_lowercase(), track.title),
                )
            });
            if crate::workspace_ui::project_focus(ui, response).clicked() {
                self.input.commands.push(command);
            }
        }
    }

    fn input_picker(&mut self, ui: &mut Ui, rect: Rect, track: &TrackColumn, mix: &SessionMix<'_>) {
        if !track.kind.editable() {
            return;
        }
        let tracks = project_tracks(self.session);
        let index = track.number - 1;
        let mut ui = place(ui, rect, "input");
        ui.add_enabled_ui(!self.runtime.session_recording, |ui| {
            if track.kind == TrackKind::Audio {
                crate::browser::record_input_picker(
                    ui,
                    self.session,
                    (track.id, index),
                    tracks,
                    &format!("Session input {}", track.name),
                    self.track_menu.language,
                    &mut self.input.commands,
                );
            } else if let Some(shown) = mix.song.track(track.id) {
                crate::mixer::midi_source_picker(
                    ui,
                    shown,
                    &tracks[index],
                    self.session,
                    mix.song,
                    &mut self.input.commands,
                );
            }
        });
    }

    /// Where the track plays: its own choice, else its group, else the master.
    fn output_name(&self, column: Option<&TrackColumn>) -> String {
        let language = self.track_menu.language;
        let Some(track) = column else {
            return "Out 1/2".into();
        };
        let tracks = project_tracks(self.session);
        let master = || language.text("Master").to_owned();
        let of = |row: usize| tracks.get(row).map(|track| track_name(track, row));
        match tracks[track.number - 1]["mainOutput"].as_i64() {
            Some(-1) => language.text("Disconnected").to_owned(),
            Some(-2) => master(),
            Some(row) => usize::try_from(row)
                .ok()
                .and_then(of)
                .unwrap_or_else(master),
            None => track
                .ancestors
                .first()
                .and_then(|&group| self.session.track_index(group))
                .and_then(of)
                .unwrap_or_else(master),
        }
    }
}

/// A lane of the grid whose scenes run across.
#[derive(Clone, Copy)]
pub(super) enum Lane<'a> {
    Heading,
    Track(&'a TrackColumn),
    Master,
}

/// One row of a section, four points in from both sides of its column.
fn row_rect(area: Rect, row: Row, top: f32) -> Rect {
    Rect::from_min_size(
        area.min + vec2(4., top),
        vec2(area.width() - 8., row.height()),
    )
}

fn letter(bus: u8) -> char {
    char::from(b'A' + bus)
}

fn send_name(bus: u8, name: &str) -> String {
    format!("{} · {name}", letter(bus))
}

fn column_ui(ui: &mut Ui, area: Rect, column: Option<&TrackColumn>) -> Ui {
    let mut cell = ui.new_child(
        UiBuilder::new()
            .id_salt(("session-mix", column.map(|track| track.id)))
            .max_rect(area),
    );
    cell.set_clip_rect(area.intersect(ui.clip_rect()));
    cell
}

fn place(ui: &mut Ui, rect: Rect, name: &'static str) -> Ui {
    ui.new_child(
        UiBuilder::new()
            .id_salt(name)
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    )
}
