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
/// Side by side, a section is this wide and has two lines (SessionView.Axis.cs:69-71).
const ACROSS_WIDTH: f32 = 128.;
const LINE_GAP: f32 = 2.;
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

    /// The rows from top to bottom under a column.
    fn rows(self, returns: usize) -> Vec<Row> {
        match self {
            Self::Io => vec![Row::Input, Row::Monitor, Row::Output],
            Self::Sends => (0..returns).map(Row::Send).collect(),
            Self::Mixer => vec![Row::Pan, Row::Volume, Row::Meter, Row::Keys],
        }
    }

    fn height(self, returns: usize) -> f32 {
        self.rows(returns)
            .into_iter()
            .map(|row| row.height() + LINE_GAP)
            .sum::<f32>()
            - LINE_GAP
            + SECTION_TOP
    }

    /// The same controls on two lines beside a lane. Its input monitoring stands before them.
    fn lines(self, area: Rect, returns: usize) -> Vec<(Row, Rect)> {
        let line = compact::BAR_HEIGHT;
        let top = area.center().y - line - LINE_GAP / 2.;
        let at = |x: f32, row: usize, width: f32, height: f32| {
            let y = top + row as f32 * (line + LINE_GAP) + (line - height) / 2.;
            Rect::from_min_size(pos2(area.left() + x, y), vec2(width, height))
        };
        let full = area.width();
        let half = (full - 4.) / 2.;
        match self {
            Self::Io => vec![
                (Row::Input, at(0., 0, full, line)),
                (Row::Output, at(0., 1, full, line)),
            ],
            Self::Sends => (0..returns)
                .map(|send| {
                    let x = (send % 2) as f32 * (half + 4.);
                    (Row::Send(send), at(x, send / 2, half, line))
                })
                .collect(),
            Self::Mixer => {
                let bar = full - compact::PAN_WIDTH - 4.;
                let keys = 48.;
                vec![
                    (Row::Volume, at(0., 0, bar, line)),
                    (Row::Pan, at(bar + 4., 0, compact::PAN_WIDTH, line)),
                    (Row::Keys, at(0., 1, keys, line)),
                    (Row::Meter, at(keys + 4., 1, full - keys - 4., 6.)),
                ]
            }
        }
    }
}

/// Which sections are on. The view keeps this while the window is open (SessionView.cs:82).
#[derive(Clone, Copy)]
pub(in crate::studio) struct Sections {
    on: [bool; 3],
    /// Whether each had room when the grid was last drawn.
    fit: [bool; 3],
}

impl Default for Sections {
    fn default() -> Self {
        Self {
            on: [false, true, true],
            fit: [true; 3],
        }
    }
}

impl Sections {
    pub(super) fn toggles(&mut self, ui: &mut Ui, language: Language) {
        for (index, section) in SECTIONS.into_iter().enumerate() {
            let on = self.on[index];
            let name = language.text(section.toggle());
            let mut toggle = ui.selectable_label(on, language.text(section.title()));
            toggle.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    toggle.enabled(),
                    on,
                    name,
                )
            });
            toggle = toggle.on_hover_text(name);
            if on && !self.fit[index] {
                toggle = toggle.on_hover_text(
                    language.text("There is no room for this section. Make the view larger."),
                );
            }
            if toggle.clicked() {
                self.on[index] = !on;
                self.fit[index] = true;
            }
        }
    }

    pub(super) fn routing(self) -> bool {
        self.on[0] && self.fit[0]
    }

    /// The sections to draw in `room`. The mixer has the first claim to it, then the sends.
    fn choose(&mut self, returns: usize, room: f32, size: impl Fn(Section) -> f32) -> Vec<Section> {
        let mut room = room;
        let mut drawn = [false; 3];
        for index in [2, 1, 0] {
            let section = SECTIONS[index];
            if !self.on[index] || matches!(section, Section::Sends) && returns == 0 {
                continue;
            }
            let size = size(section);
            self.fit[index] = size <= room;
            if self.fit[index] {
                drawn[index] = true;
                room -= size;
            }
        }
        (0..3)
            .filter(|&index| drawn[index])
            .map(|index| SECTIONS[index])
            .collect()
    }
}

/// The sections of this frame, with the levels they show.
pub(super) struct Drawn<'a> {
    mix: SessionMix<'a>,
    sections: Vec<Section>,
    /// Volume and pan of every track, in the project's order.
    readings: Vec<[f64; 2]>,
    /// The height under the grid, or the width beside the lanes.
    pub(super) size: f32,
}

impl<'a> GridControls<'a> {
    pub(super) fn sections_below(
        &mut self,
        grid: &SessionGrid,
        ui: &Ui,
        room: f32,
    ) -> Option<Drawn<'a>> {
        let returns = grid.returns.len();
        self.sections(grid, ui, room, |section| section.height(returns))
    }

    pub(super) fn sections_beside(
        &mut self,
        grid: &SessionGrid,
        ui: &Ui,
        room: f32,
    ) -> Option<Drawn<'a>> {
        let gap = ui.spacing().item_spacing.x;
        self.sections(grid, ui, room, |_| ACROSS_WIDTH + gap)
    }

    fn sections(
        &mut self,
        grid: &SessionGrid,
        ui: &Ui,
        room: f32,
        size: impl Fn(Section) -> f32,
    ) -> Option<Drawn<'a>> {
        let mix = self.mix?;
        let sections = self.sections.choose(grid.returns.len(), room, &size);
        if sections.is_empty() {
            return None;
        }
        Some(Drawn {
            mix,
            size: sections.iter().map(|&section| size(section)).sum(),
            sections,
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
            for row in section.rows(grid.returns.len()) {
                rows.push((row, top));
                top += row.height() + LINE_GAP;
            }
            top -= LINE_GAP;
        }
        let at = |area: Rect, (row, top): (Row, f32)| {
            Rect::from_min_size(
                area.min + vec2(4., top),
                vec2(area.width() - 8., row.height()),
            )
        };
        let language = self.track_menu.language;
        ui.horizontal(|ui| {
            let (rail, _) =
                ui.allocate_exact_size(vec2(SCENE_WIDTH, drawn.size), egui::Sense::hover());
            for &(row, top) in &rows {
                let name = match row {
                    Row::Input => language.text("Input"),
                    Row::Monitor => language.text("Input monitoring"),
                    Row::Output => language.text("Output"),
                    Row::Pan => language.text("Pan"),
                    Row::Volume => language.text("Volume"),
                    Row::Send(send) => {
                        let (bus, name) = &grid.returns[send];
                        self.rail_label(ui, at(rail, (row, top)), &send_name(*bus, name));
                        continue;
                    }
                    Row::Meter | Row::Keys => continue,
                };
                self.rail_label(ui, at(rail, (row, top)), name);
            }
            for column in tracks.iter().copied().map(Some).chain([None]) {
                let (area, _) =
                    ui.allocate_exact_size(vec2(width, drawn.size), egui::Sense::hover());
                if !ui.is_rect_visible(area) {
                    continue;
                }
                let mut cell = column_ui(ui, area, column);
                for &(row, top) in &rows {
                    self.section_row(grid, &mut cell, at(area, (row, top)), row, column, drawn);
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
        let gap = ui.spacing().item_spacing.x;
        for (index, section) in drawn.sections.iter().enumerate() {
            let area = Rect::from_min_size(
                whole.min + vec2(index as f32 * (ACROSS_WIDTH + gap), 0.),
                vec2(ACROSS_WIDTH, whole.height()),
            );
            let column = match lane {
                Lane::Heading => {
                    self.rail_label(ui, area, self.track_menu.language.text(section.title()));
                    continue;
                }
                Lane::Track(track) => Some(track),
                Lane::Master => None,
            };
            let mut cell = column_ui(ui, whole, column);
            for (row, rect) in section.lines(area, grid.returns.len()) {
                self.section_row(grid, &mut cell, rect, row, column, drawn);
            }
        }
    }

    fn rail_label(&self, ui: &Ui, rect: Rect, text: &str) {
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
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
