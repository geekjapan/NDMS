// SPDX-License-Identifier: AGPL-3.0-only
// Grid settings and resolution follow Nota SnapGrid.cs and PhraseLines.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use crate::settings::{
    Preferences, Shortcut,
    Shortcut::{GridAdaptive, GridNarrower, GridSnap, GridTriplets, GridWider},
    Translation,
};
use eframe::egui::{self, Ui};
use ndms_transport::{MeterMap, MeterMarker, MeterRegion};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

use crate::{Action, theme::role};

pub(crate) const GRID_KEYS: [Shortcut; 5] = [
    GridNarrower,
    GridWider,
    GridTriplets,
    GridSnap,
    GridAdaptive,
];

const FIXED: [Step; 8] = [
    Step(0),
    Step(1),
    Step(2),
    Step(3),
    Step(4),
    Step(5),
    Step(6),
    Step(7),
];
const FIRST_BAR: i8 = 5;
const MIN_ADAPTIVE: i8 = -9;
const MAX_LINES: usize = 4096;
const BAR_EPSILON: f64 = 1e-6;

pub(crate) fn shortcuts(ctx: &egui::Context, prefs: &Preferences, actions: &mut Vec<Action>) {
    let host = ctx.viewport_id();
    ctx.input_mut(|input| {
        if !input.focused
            || input.viewport().minimized == Some(true)
            || input.events.contains(&egui::Event::WindowFocused(false))
        {
            return;
        }
        for id in GRID_KEYS {
            if prefs.consume_grid(input, id, host != egui::ViewportId::ROOT) {
                actions.push(Action::Grid(id, host));
            }
        }
    });
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
enum Density {
    Narrow,
    #[default]
    Medium,
    Wide,
}

impl Density {
    const ALL: [Self; 3] = [Self::Narrow, Self::Medium, Self::Wide];

    const fn spacing(self) -> f64 {
        match self {
            Self::Narrow => 8.0,
            Self::Medium => 16.0,
            Self::Wide => 32.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
enum Feel {
    #[default]
    Straight,
    Triplet,
    Dotted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Step(i8);

impl Step {
    fn beats(self, bar: f64, feel: Feel) -> f64 {
        if self.0 >= FIRST_BAR {
            return bar * f64::from(1 << (self.0 - FIRST_BAR));
        }
        0.125
            * f64::from(self.0).exp2()
            * match feel {
                Feel::Straight => 1.0,
                Feel::Triplet => 2.0 / 3.0,
                Feel::Dotted => 1.5,
            }
    }

    fn label(self, feel: Feel) -> String {
        match self.0 {
            5 => "1 bar".into(),
            6 => "2 bars".into(),
            7 => "4 bars".into(),
            index => format!(
                "1/{}{}",
                1 << (5 - index),
                match feel {
                    Feel::Straight => "",
                    Feel::Triplet => "T",
                    Feel::Dotted => ".",
                }
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct GridSettings {
    auto: bool,
    density: Density,
    fixed: Step,
    feel: Feel,
    pub(crate) snap: bool,
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            auto: true,
            density: Density::Medium,
            fixed: Step(3),
            feel: Feel::Straight,
            snap: true,
        }
    }
}

impl GridSettings {
    pub(crate) fn clip_default() -> Self {
        Self {
            fixed: Step(1),
            ..Self::default()
        }
    }

    fn fixed_step(self) -> Step {
        Step(self.fixed.0.clamp(0, FIXED[FIXED.len() - 1].0))
    }

    fn resolve(self, pixels_per_beat: f64, bar: f64) -> (Step, Step) {
        let finest = |from, min_pixels| {
            (from..=FIXED[FIXED.len() - 1].0)
                .map(Step)
                .find(|step| {
                    let beats = step.beats(bar, self.feel);
                    (step.0 >= FIRST_BAR || beats < bar - BAR_EPSILON)
                        && beats * pixels_per_beat >= min_pixels
                })
                .unwrap_or(FIXED[FIXED.len() - 1])
        };
        if self.auto {
            let step = finest(MIN_ADAPTIVE, self.density.spacing());
            (step, step)
        } else {
            let snap = self.fixed_step();
            let draw = if snap.beats(bar, self.feel) * pixels_per_beat >= Density::Medium.spacing()
            {
                snap
            } else {
                finest(snap.0, Density::Medium.spacing())
            };
            (snap, draw)
        }
    }

    fn label(self, snap: Step, tr: &Translation) -> String {
        let division = snap.label(self.feel);
        if self.auto {
            format!("{} · {division}", tr.text("Auto"))
        } else {
            division
        }
    }

    pub(crate) fn resolution_label(self, scale: GridScale, tr: &Translation) -> String {
        self.label(self.resolve(scale.zoom, scale.bar).0, tr)
    }

    pub(crate) fn control(&mut self, ui: &mut Ui, scale: GridScale, dotted: bool) {
        let (snap, draw) = self.resolve(scale.zoom, scale.bar);
        let tr = Translation::shared(ui.ctx());
        let mut text = egui::RichText::new(self.label(snap, &tr));
        if !self.snap || snap != draw {
            // SnapChip.cs:111-113
            text = text.color(role(if self.snap {
                "TextSecondary"
            } else {
                "TextDisabled"
            }));
        }
        ui.menu_button(text, |ui| self.menu(ui, dotted))
            .response
            .on_hover_text(tr.text(if !self.snap {
                "Snap is off"
            } else if snap != draw {
                "Snap resolution is finer than the visible grid"
            } else {
                "Grid resolution and snap"
            }));
    }

    pub(crate) fn menu(&mut self, ui: &mut Ui, dotted: bool) {
        let height = (ui.ctx().content_rect().height() - 24.).max(32.);
        egui::ScrollArea::vertical()
            .max_height(height)
            .min_scrolled_height(height)
            .show(ui, |ui| self.options(ui, dotted));
    }

    fn options(&mut self, ui: &mut Ui, dotted: bool) {
        ui.spacing_mut().item_spacing.y = 2.;
        ui.spacing_mut().interact_size.y = 24.;
        self.menu_steps(ui, dotted);
        let tr = Translation::shared(ui.ctx());
        if ui
            .selectable_label(self.feel == Feel::Triplet, tr.text("Triplets"))
            .clicked()
        {
            self.apply(GridTriplets);
            ui.close();
        }
        if ui
            .checkbox(&mut self.snap, tr.text("Snap to grid"))
            .changed()
        {
            ui.close();
        }
    }

    pub(crate) fn checked(self, id: Shortcut) -> Option<bool> {
        match id {
            GridSnap => Some(self.snap),
            GridTriplets => Some(self.feel == Feel::Triplet),
            GridAdaptive => Some(self.auto),
            _ => None,
        }
    }

    pub(crate) fn menu_steps(&mut self, ui: &mut Ui, dotted: bool) {
        let tr = Translation::shared(ui.ctx());
        for (density, label) in Density::ALL.into_iter().zip(["Narrow", "Medium", "Wide"]) {
            if ui
                .selectable_label(
                    self.auto && self.density == density,
                    format!("{} · {label}", tr.text("Auto")),
                )
                .clicked()
            {
                self.auto = true;
                self.snap = true;
                self.density = density;
                ui.close();
            }
        }
        ui.separator();
        for step in FIXED {
            if ui
                .selectable_label(
                    !self.auto && self.fixed_step() == step,
                    step.label(self.feel),
                )
                .clicked()
            {
                self.auto = false;
                self.fixed = step;
                self.snap = true;
                ui.close();
            }
        }
        ui.separator();
        if dotted
            && ui
                .selectable_label(self.feel == Feel::Dotted, tr.text("Dotted"))
                .clicked()
        {
            self.toggle_feel(Feel::Dotted);
            ui.close();
        }
    }

    fn toggle_feel(&mut self, feel: Feel) {
        self.feel = if self.feel == feel {
            Feel::Straight
        } else {
            feel
        };
    }

    pub(crate) fn apply(&mut self, id: Shortcut) {
        match id {
            GridNarrower => self.adjust(-1),
            GridWider => self.adjust(1),
            GridTriplets => self.toggle_feel(Feel::Triplet),
            GridSnap => self.snap = !self.snap,
            GridAdaptive => self.auto = !self.auto,
            _ => unreachable!(),
        }
    }

    fn adjust(&mut self, by: i8) {
        if self.auto {
            self.density = Density::ALL[(self.density as i8 + by).clamp(0, 2) as usize];
        } else {
            self.fixed = Step((self.fixed_step().0 + by).clamp(0, FIXED[FIXED.len() - 1].0));
        }
    }
}

pub(crate) fn meter_accent_editor(ui: &mut Ui, marker: MeterMarker) -> Option<MeterMarker> {
    let mut count = if marker.grid_count > 0 {
        marker.grid_count
    } else {
        marker.numerator.clamp(1, 32) as u8
    };
    let mut accents = marker.grid_accents;
    ui.horizontal(|ui| {
        ui.strong(loc("Grid accents"));
        if ui
            .add_enabled(accents != 0, egui::Button::new(loc("Clear")))
            .clicked()
        {
            accents = 0;
        }
    });
    let mut resized = false;
    ui.horizontal(|ui| {
        let label = ui.label(loc("Grid subdivisions"));
        let value = ui
            .add(egui::DragValue::new(&mut count).range(1..=32))
            .labelled_by(label.id);
        resized = value.changed();
    });
    accents &= u32::MAX >> (32 - count);
    ui.horizontal_wrapped(|ui| {
        for slot in 0..count {
            let bit = 1 << slot;
            if ui
                .selectable_label(accents & bit != 0, (slot + 1).to_string())
                .on_hover_text(format!("Grid accent at subdivision {}", slot + 1))
                .clicked()
            {
                accents ^= bit;
            }
        }
    });
    (resized || accents != marker.grid_accents).then_some(MeterMarker {
        grid_count: count,
        grid_accents: accents,
        ..marker
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) enum PhraseBars {
    #[default]
    Off,
    Four,
    Eight,
    Sixteen,
    ThirtyTwo,
}

impl PhraseBars {
    pub(crate) const OPTIONS: [(Self, &'static str); 5] = [
        (Self::Off, "Off"),
        (Self::Four, "4 bars"),
        (Self::Eight, "8 bars"),
        (Self::Sixteen, "16 bars"),
        (Self::ThirtyTwo, "32 bars"),
    ];

    fn bars(self) -> u32 {
        match self {
            Self::Off => 0,
            Self::Four => 4,
            Self::Eight => 8,
            Self::Sixteen => 16,
            Self::ThirtyTwo => 32,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        Self::OPTIONS
            .iter()
            .find(|(bars, _)| *bars == self)
            .unwrap()
            .1
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum GridTarget {
    #[default]
    Arrangement,
    Clip,
}

impl GridTarget {
    pub(crate) fn activate(self, ctx: &egui::Context) {
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("last-edit-grid"), self));
    }

    pub(crate) fn last(ctx: &egui::Context) -> Self {
        ctx.data_mut(|data| data.get_temp(egui::Id::new("last-edit-grid")))
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub(crate) struct GridLines {
    pub(crate) bars: Vec<(u32, f64)>,
    pub(crate) subdivisions: Vec<f64>,
    pub(crate) accents: Vec<f64>,
    pub(crate) phrases: Vec<f64>,
}

#[derive(Clone, Copy)]
pub(crate) struct GridScale {
    pub(crate) zoom: f64,
    pub(crate) bar: f64,
}

#[derive(Clone, Copy)]
pub(crate) struct EditGrid<'a> {
    pub(crate) meter: &'a MeterMap,
    pub(crate) settings: GridSettings,
    pub(crate) zoom: f64,
    /// Beats in the bar that picks the step. Every meter region then uses that step.
    pub(crate) bar: f64,
}

/// Nota's clip editors count bars by the project numerator, whatever the meter track says.
pub(crate) fn project_bar(session: &ndms_session::ProjectSession) -> u32 {
    MeterMarker::base(session.document().manifest())
        .numerator
        .clamp(1, 32)
}

/// Bars of the project numerator from beat zero, with no markers and no accents. A Session slot has
/// these, since Nota gives it no meter track (MainWindow.axaml.cs 451), and so has an audio clip.
pub(crate) fn project_bars(session: &ndms_session::ProjectSession) -> &'static MeterMap {
    static BARS: LazyLock<Vec<MeterMap>> = LazyLock::new(|| {
        (1..=32)
            .map(|numerator| MeterMap::new(&[MeterMarker::new(0, numerator, 4)]))
            .collect::<Result<_, _>>()
            .expect("project numerator is in 1..=32")
    });
    &BARS[project_bar(session) as usize - 1]
}

struct GridSpan {
    start: f64,
    end: f64,
    interval: f64,
    last_index: f64,
}

impl EditGrid<'_> {
    pub(crate) fn scale(self) -> GridScale {
        GridScale {
            zoom: self.zoom,
            bar: self.bar,
        }
    }

    pub(crate) fn step(self) -> f64 {
        self.settings
            .resolve(self.zoom, self.bar)
            .0
            .beats(self.bar, self.settings.feel)
    }

    pub(crate) fn snap(self, beat: f64) -> f64 {
        let beat = beat.max(0.0);
        if !self.settings.snap {
            return beat;
        }
        let GridSpan {
            start,
            end,
            interval,
            last_index,
        } = self.span(beat, false);
        // Round within the bar first. The following bar or meter change wins only
        // when strictly closer than the last interior subdivision (Nota SnapBeat).
        let index = ((beat - start) / interval)
            .round_ties_even()
            .min(last_index);
        let snapped = start + index * interval;
        if snapped >= end || end - beat < (snapped - beat).abs() {
            end
        } else {
            snapped
        }
    }

    pub(crate) fn nudge(self, beat: f64, direction: f64) -> f64 {
        let probe = (beat + direction * 1e-8).max(0.0);
        let (left, right) = self.neighbours(probe, false);
        if direction < 0.0 { left } else { right }
    }

    /// The snap lines on either side of a beat.
    pub(crate) fn around(self, beat: f64) -> [f64; 2] {
        self.neighbours(beat.max(0.0), false).into()
    }

    fn span(self, beat: f64, draw: bool) -> GridSpan {
        let regions = self.meter.regions();
        let i = regions
            .partition_point(|region| region.start_beat <= beat)
            .saturating_sub(1);
        let MeterRegion {
            marker, start_beat, ..
        } = regions[i];
        let width = marker.beats_per_bar();
        let (snap, visible) = self.settings.resolve(self.zoom, self.bar);
        let step = if draw { visible } else { snap };
        let mut interval = step.beats(width, self.settings.feel);
        let local = (beat - start_beat).max(0.0);
        let (start, end, last_index) = if interval >= width - BAR_EPSILON {
            // Lines stay at least one point apart. Snapping keeps the step Nota resolves.
            if draw && interval * self.zoom < 1.0 {
                interval *= (1.0 / (interval * self.zoom)).ceil();
            }
            (start_beat, f64::INFINITY, f64::INFINITY)
        } else {
            let bar = (local / width).floor();
            let last = ((width - BAR_EPSILON) / interval).ceil() - 1.0;
            (
                start_beat + bar * width,
                start_beat + (bar + 1.0) * width,
                last,
            )
        };
        let end = regions
            .get(i + 1)
            .map_or(end, |next| end.min(next.start_beat));
        GridSpan {
            start,
            end,
            interval,
            last_index,
        }
    }

    fn neighbours(self, beat: f64, draw: bool) -> (f64, f64) {
        let GridSpan {
            start,
            end,
            interval,
            ..
        } = self.span(beat, draw);
        let index = ((beat - start).max(0.0) / interval).floor();
        let mut left = start + index * interval;
        let mut right = (start + (index + 1.0) * interval).min(end);
        if left > beat {
            right = left.min(end);
            left = start + (index - 1.0).max(0.0) * interval;
        }
        (left, right)
    }

    pub(crate) fn lines(self, from: f64, to: f64, phrase: PhraseBars) -> GridLines {
        let mut lines = GridLines::default();
        if !self.zoom.is_finite()
            || self.zoom <= 0.0
            || !from.is_finite()
            || !to.is_finite()
            || to < from
        {
            return lines;
        }
        let mut probe = from.max(0.0);
        for _ in 0..MAX_LINES {
            let (left, right) = self.neighbours(probe, true);
            let beat = if left >= probe { left } else { right };
            if beat > to || beat < probe {
                break;
            }
            let region = self.meter.at_beat(beat);
            let bars = (beat - region.start_beat) / region.marker.beats_per_bar();
            if (bars - bars.round()).abs() < 1e-8 {
                lines.bars.push((
                    region
                        .marker
                        .bar
                        .saturating_add(bars.round() as u32)
                        .saturating_add(1),
                    beat,
                ));
            } else {
                lines.subdivisions.push(beat);
            }
            probe = (beat + 0.5 / self.zoom).max(beat.next_up());
        }
        let mut bar = self.meter.bar_at_beat(from);
        let last = self.meter.bar_at_beat(to);
        let phrases = phrase.bars();
        if phrases != 0 {
            for _ in 0..MAX_LINES {
                let Some(next) = bar.checked_add((phrases - bar % phrases) % phrases) else {
                    break;
                };
                if next > last {
                    break;
                }
                let beat = self.meter.beat_at_bar(next);
                if beat >= from {
                    lines.phrases.push(beat);
                }
                let next_visible = self.meter.bar_at_beat(beat + 0.5 / self.zoom);
                let Some(next) = next.max(next_visible).checked_add(1) else {
                    break;
                };
                bar = next;
            }
        }
        let regions = self.meter.regions();
        let first = regions
            .partition_point(|region| region.start_beat <= from)
            .saturating_sub(1);
        for (index, region) in regions
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, region)| region.start_beat <= to)
        {
            let marker = region.marker;
            if marker.grid_accents == 0
                || marker.grid_count == 0
                || marker.beats_per_bar() * self.zoom / f64::from(marker.grid_count) < 3.0
            {
                continue;
            }
            let end = regions
                .get(index + 1)
                .map_or(last, |next| last.min(next.marker.bar - 1));
            for bar in self.meter.bar_at_beat(from).max(marker.bar)..=end {
                for line in self
                    .meter
                    .grid_lines(bar)
                    .filter(|line| line.accent && (from..=to).contains(&line.beat))
                {
                    lines.accents.push(line.beat);
                    if lines.accents.len() == MAX_LINES {
                        return lines;
                    }
                }
            }
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_density_and_fixed_resolution_snap_independently_of_paint_thinning() {
        let meter = MeterMap::default();
        for (density, want) in [
            (Density::Narrow, 0.25),
            (Density::Medium, 0.5),
            (Density::Wide, 1.0),
        ] {
            let grid = EditGrid {
                meter: &meter,
                settings: GridSettings {
                    density,
                    ..GridSettings::default()
                },
                zoom: 32.0,
                bar: 4.,
            };
            assert_eq!(grid.snap(want * 0.7), want);
            assert!(
                grid.lines(0.0, 2.0, PhraseBars::Off)
                    .subdivisions
                    .contains(&want)
            );
        }

        let settings = GridSettings {
            auto: false,
            fixed: Step(0),
            feel: Feel::Triplet,
            ..GridSettings::default()
        };
        let grid = EditGrid {
            meter: &meter,
            settings,
            zoom: 32.0,
            bar: 4.,
        };
        assert!((grid.snap(0.11) - 1.0 / 12.0).abs() < 1e-12);
        assert!(
            !grid
                .lines(0.0, 4.0, PhraseBars::Off)
                .subdivisions
                .contains(&(1.0 / 12.0))
        );
        let free = EditGrid {
            settings: GridSettings {
                snap: false,
                ..settings
            },
            ..grid
        };
        assert_eq!(free.snap(0.11), 0.11);
        assert_eq!(grid.step(), free.step());

        let zoomed = EditGrid {
            meter: &meter,
            settings: GridSettings::default(),
            zoom: 524_288.0,
            bar: 4.,
        };
        let sample_grid = zoomed.lines(1.0, 1.001, PhraseBars::Off);
        assert_eq!(
            sample_grid.subdivisions[1] - sample_grid.subdivisions[0],
            1.0 / 4096.0
        );

        let dotted = EditGrid {
            meter: &meter,
            settings: GridSettings {
                feel: Feel::Dotted,
                ..settings
            },
            zoom: 512.0,
            bar: 4.,
        };
        assert_eq!(dotted.snap(0.18), 0.1875);
    }

    #[test]
    fn f0268_midpoint_snaps_use_even_steps_inside_the_bar_and_keep_the_last_subdivision() {
        let grid = EditGrid {
            meter: &MeterMap::default(),
            settings: GridSettings {
                auto: false,
                ..GridSettings::default()
            },
            zoom: 64.,
            bar: 4.,
        };
        assert_eq!(
            [0.5, 1.5, 2.5, 3.5, 4.5].map(|beat| grid.snap(beat)),
            [0., 2., 2., 3., 4.]
        );
        let bars = EditGrid {
            settings: GridSettings {
                fixed: Step(5),
                ..grid.settings
            },
            ..grid
        };
        assert_eq!([2., 6., 10.].map(|beat| bars.snap(beat)), [0., 8., 8.]);
    }

    #[test]
    fn f0268_fixed_notes_longer_than_a_bar_keep_their_step_until_a_meter_change() {
        let meter = MeterMap::new(&[MeterMarker::new(0, 1, 4), MeterMarker::new(5, 4, 4)]).unwrap();
        let grid = EditGrid {
            meter: &meter,
            settings: GridSettings {
                auto: false,
                fixed: Step(4),
                ..GridSettings::default()
            },
            zoom: 64.,
            bar: 4.,
        };
        assert_eq!(grid.snap(1.2), 2.);
        assert_eq!(grid.snap(4.6), 5.);
        assert_eq!(grid.nudge(2., 1.), 4.);
        assert_eq!(
            grid.lines(0., 5., PhraseBars::Off).bars,
            [(1, 0.), (3, 2.), (5, 4.), (6, 5.)]
        );
    }

    #[test]
    fn f0268_auto_snap_stops_at_four_bars_however_far_the_view_zooms_out() {
        let meter = MeterMap::default();
        // An hour-long audio clip reaches these scales. 0.05 px per beat puts four bars under 1 px.
        for zoom in [0.5, 0.05, 0.001] {
            let grid = EditGrid {
                meter: &meter,
                settings: GridSettings::default(),
                zoom,
                bar: 4.,
            };
            assert_eq!(grid.step(), 16.);
            assert_eq!(
                [9., 39., 41.].map(|beat| grid.snap(beat)),
                [16., 32., 48.],
                "{zoom}"
            );
        }
    }

    #[test]
    fn multi_bar_grid_restarts_at_meter_changes_and_snaps_to_the_boundary() {
        let meter = MeterMap::new(&[MeterMarker::new(0, 4, 4), MeterMarker::new(3, 7, 8)]).unwrap();
        let grid = EditGrid {
            meter: &meter,
            settings: GridSettings {
                auto: false,
                fixed: Step(6),
                ..GridSettings::default()
            },
            zoom: 8.0,
            bar: 4.,
        };
        assert_eq!(
            grid.lines(6.0, 20.0, PhraseBars::Off).bars,
            [(3, 8.0), (4, 12.0), (6, 19.0)]
        );
        assert_eq!(grid.snap(11.0), 12.0);
        assert_eq!(grid.nudge(12.0, -1.0), 8.0);
        assert_eq!(grid.nudge(12.0, 1.0), 19.0);
    }

    #[test]
    fn phrase_and_accent_lines_follow_project_bars_and_ignore_snap_toggle() {
        let meter = MeterMap::new(&[
            MeterMarker {
                grid_count: 5,
                grid_accents: 0b00100,
                ..MeterMarker::new(0, 4, 4)
            },
            MeterMarker {
                grid_count: 7,
                grid_accents: 0b0001000,
                ..MeterMarker::new(2, 7, 8)
            },
        ])
        .unwrap();
        let grid = EditGrid {
            meter: &meter,
            settings: GridSettings {
                snap: false,
                ..GridSettings::default()
            },
            zoom: 32.0,
            bar: 4.,
        };
        let lines = grid.lines(5.0, 30.0, PhraseBars::Four);
        assert_eq!(lines.phrases, [15.0, 29.0]);
        assert_eq!(lines.accents, [5.6, 9.5, 13.0, 16.5, 20.0, 23.5, 27.0]);
        assert!(grid.lines(5.0, 30.0, PhraseBars::Off).phrases.is_empty());
        let distant = EditGrid {
            zoom: 0.000001,
            ..grid
        };
        let lines = distant.lines(0.0, 1.0e8, PhraseBars::Four);
        assert!(lines.accents.is_empty());
        assert!((50..=250).contains(&lines.phrases.len()));
        assert!((90..=110).contains(&lines.bars.len()));
    }

    #[test]
    fn meter_accents_editor_updates_only_the_selected_region_grid_fields() {
        use egui::accesskit::{Action, ActionRequest};
        let original = MeterMarker {
            grid_count: 6,
            grid_accents: 0b001010,
            click_count: 7,
            click_accents: 0b001000,
            ..MeterMarker::new(2, 7, 8)
        };
        let enabled = std::cell::Cell::new(original);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = |events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if let Some(marker) = meter_accent_editor(ui, enabled.get()) {
                            enabled.set(marker);
                        }
                    });
                },
            )
        };
        let info = frame(Vec::new()).platform_output.accesskit_update.unwrap();
        let id = |label| {
            info.nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .unwrap()
                .0
        };
        let event = |target| {
            egui::Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            })
        };
        frame(vec![event(id("6"))]);
        assert_eq!(
            enabled.get(),
            MeterMarker {
                grid_accents: 0b101010,
                ..original
            }
        );
        frame(vec![event(id("Clear"))]);
        assert_eq!(
            enabled.get(),
            MeterMarker {
                grid_accents: 0,
                ..original
            }
        );
    }
}
