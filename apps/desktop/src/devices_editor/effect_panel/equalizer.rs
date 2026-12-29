// SPDX-License-Identifier: AGPL-3.0-only
// EQ graphs and editing follow Nota's Eq8Views, DynamicEqCurve and EqProCore at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Pos2, Rect, Ui};
use ndms_session::Stamp;

use super::{Gesture, Panel, fraction, frequency, kind};

mod actions;
mod controls;
mod dock;
mod graph;
mod labels;
mod matching;
#[cfg(test)]
mod tests;

const SHAPES: [&str; 10] = [
    "Low cut",
    "Low shelf",
    "Bell",
    "Notch",
    "High shelf",
    "High cut",
    "Band pass",
    "Tilt shelf",
    "Flat tilt",
    "All pass",
];
const CHANNELS: [&str; 5] = ["Stereo", "Mid", "Side", "Left", "Right"];
const SLOPES: [&str; 9] = [
    "12 dB/oct",
    "24 dB/oct",
    "48 dB/oct",
    "6 dB/oct",
    "18 dB/oct",
    "36 dB/oct",
    "72 dB/oct",
    "96 dB/oct",
    "Brickwall",
];
const SLOPE_ORDER: [usize; 9] = [3, 0, 4, 1, 5, 2, 6, 7, 8];
const GRAPH_RANGES: [f64; 5] = [3.0, 6.0, 12.0, 18.0, 30.0];
const VIEW_LARGE: usize = 0;
const VIEW_SMALL: usize = 1;
const VIEW_XL: usize = 2;

#[derive(Clone, Copy)]
struct Layout {
    stride: usize,
    slope: usize,
    channel: usize,
    output: usize,
    view: usize,
    phase: usize,
    graph_range: usize,
    piano: usize,
    labels: usize,
    solo: usize,
    analyzer: [usize; 7],
    scope: ScopeLayout,
}

#[derive(Clone, Copy)]
struct ScopeLayout {
    header: usize,
    analysis_valid: usize,
    sidechain_valid: usize,
    input_db: usize,
    output_db: usize,
    latency: usize,
}

const EQ: Layout = Layout {
    stride: 5,
    slope: 40,
    channel: 48,
    output: 57,
    view: 63,
    phase: 64,
    graph_range: 66,
    piano: 71,
    labels: 62,
    solo: 72,
    analyzer: [59, 60, 61, 67, 68, 69, 70],
    scope: ScopeLayout {
        header: 16,
        analysis_valid: 5,
        sidechain_valid: 8,
        input_db: 0,
        output_db: 1,
        latency: 6,
    },
};
const DYNAMIC: Layout = Layout {
    stride: 10,
    slope: 93,
    channel: 101,
    output: 80,
    view: 92,
    phase: 134,
    graph_range: 131,
    piano: 132,
    labels: 133,
    solo: 82,
    analyzer: [125, 126, 127, 128, 136, 129, 130],
    scope: ScopeLayout {
        header: 32,
        analysis_valid: 18,
        sidechain_valid: 24,
        input_db: 19,
        output_db: 20,
        latency: 23,
    },
};

impl Layout {
    fn is_dynamic(self) -> bool {
        self.stride == DYNAMIC.stride
    }
}

#[derive(Clone, Copy)]
struct Band {
    on: bool,
    shape: usize,
    hz: f64,
    gain: f64,
    q: f64,
    slope: usize,
    channel: usize,
    mode: usize,
    range: f64,
}

impl Band {
    fn read(panel: &Panel<'_>, layout: Layout, b: usize) -> Self {
        let base = b * layout.stride;
        let dynamic = layout.is_dynamic();
        Self {
            on: panel.value(base) >= 0.5,
            shape: choice(panel, base + 1),
            hz: panel.value(base + 2),
            gain: panel.value(base + 3),
            q: panel.value(base + 4),
            slope: choice(panel, layout.slope + b),
            channel: choice(panel, layout.channel + b),
            mode: if dynamic { choice(panel, base + 5) } else { 0 },
            range: if dynamic { panel.value(base + 7) } else { 0.0 },
        }
    }

    fn has_gain(self) -> bool {
        matches!(self.shape, 1 | 2 | 4 | 7 | 8)
    }

    fn has_q(self) -> bool {
        self.shape != 8
    }

    fn slope_choices(self) -> &'static [usize] {
        match self.shape {
            0 | 5 => &SLOPE_ORDER,
            1 | 2 | 4 | 7 => &SLOPE_ORDER[..6],
            _ => &[],
        }
    }

    fn node(self, axis: Axis) -> Pos2 {
        axis.point(
            self.hz,
            if self.has_gain() {
                self.gain * axis.scale
            } else {
                0.0
            },
        )
    }

    fn range_handle(self, axis: Axis) -> Pos2 {
        axis.point(self.hz, self.gain + self.range)
    }
}

#[derive(Clone, Copy)]
struct Axis {
    rect: Rect,
    range: f64,
    scale: f64,
}

impl Axis {
    fn x(self, hz: f64) -> f32 {
        egui::lerp(self.rect.x_range(), fraction(hz) as f32)
    }

    fn y(self, db: f64) -> f32 {
        egui::lerp(
            self.rect.y_range(),
            (0.5 - db / (2.0 * self.range)).clamp(0.0, 1.0) as f32,
        )
    }

    fn point(self, hz: f64, db: f64) -> Pos2 {
        egui::pos2(self.x(hz), self.y(db))
    }

    fn frequency_at(self, x: f32) -> f64 {
        frequency(f64::from((x - self.rect.left()) / self.rect.width()))
    }

    // Nodes and the transfer curve show scaled gain. Edits store the pre-scale value.
    fn authored_gain(self, y: f32) -> f64 {
        if self.scale > 0.01 {
            (self.gain_at(y) / self.scale).clamp(-30., 30.)
        } else {
            0.
        }
    }

    fn gain_at(self, y: f32) -> f64 {
        let t = f64::from(((y - self.rect.top()) / self.rect.height()).clamp(0.0, 1.0));
        (1.0 - 2.0 * t) * self.range
    }
}

#[derive(Clone, Copy)]
struct Selection {
    band: usize,
    group: u8,
}

impl Selection {
    fn select(&mut self, band: usize) {
        self.band = band;
        self.group = 0;
    }

    fn press(&mut self, band: usize, shift: bool) {
        if shift {
            self.group = (self.group | (1 << self.band)) ^ (1 << band);
            if self.group != 0 {
                self.band = self.group.trailing_zeros() as usize;
            }
        } else if !self.contains(band) {
            self.select(band);
        } else {
            self.band = band;
        }
    }

    fn contains(self, band: usize) -> bool {
        if self.group == 0 {
            self.band == band
        } else {
            self.group & (1 << band) != 0
        }
    }
}

#[derive(Clone, Copy)]
enum Target {
    Band(usize),
    Range(usize),
    Spectrum(usize),
    Piano,
    Empty,
}

#[derive(Clone, Copy)]
struct Grab {
    stamp: Stamp,
    target: Target,
    additive: bool,
    start: Pos2,
}

fn choice(panel: &Panel<'_>, index: usize) -> usize {
    let p = &panel.info[index];
    panel
        .value(index)
        .round()
        .clamp(p.minimum.into(), p.maximum.into()) as usize
}

fn hz_text(hz: f64) -> String {
    if hz < 1_000.0 {
        format!("{hz:.0} Hz")
    } else {
        format!("{:.2} kHz", hz / 1_000.0)
    }
}

fn piano_note(hz: f64) -> f64 {
    (69.0 + 12.0 * (hz / 440.0).log2()).round()
}

fn note_hz(note: f64) -> f64 {
    440.0 * ((note - 69.0) / 12.0).exp2()
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    show_as(ui, panel, None);
}

pub(super) fn show_as(ui: &mut Ui, panel: &mut Panel<'_>, placement: Option<&super::View>) {
    let layout = if kind(panel.card) == Some(13) {
        DYNAMIC
    } else {
        EQ
    };
    let placement = placement.filter(|view| !matches!(view, super::View::Child(_)));
    // The dock owns size changes. A detached editor stays expanded without mutating View.
    let view = match placement {
        Some(super::View::Xl(_)) => VIEW_XL,
        Some(super::View::Compact(true)) => VIEW_SMALL,
        Some(super::View::Compact(false)) => VIEW_LARGE,
        _ => choice(panel, layout.view),
    };
    let height = match placement {
        Some(super::View::Xl(height)) => *height,
        _ if view == VIEW_SMALL => 122.,
        _ if view == VIEW_XL => 254.,
        _ => 174.,
    };
    ui.push_id((panel.stamp.generation, panel.card.id), |ui| {
        let mut bands = std::array::from_fn(|b| Band::read(panel, layout, b));
        let selection_id = ui.id().with("selection");
        let mut selected = ui
            .data(|d| d.get_temp::<Selection>(selection_id))
            .unwrap_or_else(|| Selection {
                band: bands.iter().position(|b| b.on && b.has_gain()).unwrap_or(0),
                group: 0,
            });
        let has_track_device = panel.session.device_order().any(|id| id == panel.card.id);
        let mut plot = |ui: &mut Ui, panel: &mut Panel<'_>| {
            controls::header(ui, panel, layout, placement.is_none().then_some(view));
            let reference = (has_track_device && !layout.is_dynamic())
                .then(|| matching::reference(ui, panel.stamp.generation))
                .flatten();
            let rename = graph::show(
                ui,
                panel,
                layout,
                &mut bands,
                &mut selected,
                reference.as_ref(),
                height,
            );
            dock::bands(ui, panel, layout, &bands, &mut selected);
            let labels = has_track_device.then(|| labels::read(ui, panel));
            if view != VIEW_SMALL {
                controls::routing(ui, panel, layout, selected.band, labels.as_ref(), rename);
            } else if let Some(labels) = labels {
                labels::show(ui, panel, selected.band, &labels, rename);
            }
            (selected.band, bands[selected.band])
        };
        let inspector = |ui: &mut Ui, panel: &mut Panel<'_>, (index, band)| {
            if matches!(placement, Some(super::View::Xl(_))) {
                controls::sidechain(ui, panel);
            }
            controls::band(ui, panel, layout, view, index, band);
            if view != VIEW_SMALL {
                controls::engine(ui, panel, layout, view);
                if has_track_device && !layout.is_dynamic() {
                    matching::show(ui, panel, view);
                }
            }
        };
        let right = if view == VIEW_XL { 228. } else { 198. };
        let left = ui.available_width() - right - ui.spacing().item_spacing.x;
        if view != VIEW_SMALL && left >= 260. {
            ui.horizontal_top(|ui| {
                let state = ui
                    .vertical(|ui| {
                        ui.set_width(left);
                        plot(ui, panel)
                    })
                    .inner;
                ui.vertical(|ui| {
                    ui.set_width(right);
                    inspector(ui, panel, state);
                });
            });
        } else {
            if view == VIEW_SMALL {
                ui.set_max_width(ui.available_width().min(260.));
            }
            let state = plot(ui, panel);
            inspector(ui, panel, state);
        }
        ui.data_mut(|d| d.insert_temp(selection_id, selected));
    });
}

fn nearest(pos: Pos2, points: impl Iterator<Item = (usize, Pos2)>) -> Option<usize> {
    points
        .map(|(b, point)| (b, point.distance_sq(pos)))
        .filter(|&(_, distance)| distance <= 9.5_f32.powi(2))
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(b, _)| b)
}

// Split pairs initially share a point. On a tie, rotate away from the
// selected band as in Eq8Views.Hit and DynamicEqCurve.Hit.
fn hit_node(pos: Pos2, axis: Axis, bands: &[Band; 8], selected: usize) -> Option<usize> {
    nearest(
        pos,
        (0..8).rev().map(|offset| {
            let b = (selected + offset) % 8;
            (b, bands[b].node(axis))
        }),
    )
}

fn target(
    pos: Pos2,
    axis: Axis,
    bands: &[Band; 8],
    selected: usize,
    alt: bool,
    piano: bool,
) -> Target {
    if piano && pos.y > axis.rect.bottom() + 2.0 {
        return Target::Piano;
    }
    if let Some(b) = hit_node(pos, axis, bands, selected) {
        return if alt && bands[b].has_gain() {
            Target::Range(b)
        } else {
            Target::Band(b)
        };
    }
    nearest(
        pos,
        bands
            .iter()
            .enumerate()
            .filter(|(_, band)| band.on && band.mode > 0 && band.has_gain())
            .map(|(b, band)| (b, band.range_handle(axis))),
    )
    .map_or(Target::Empty, Target::Range)
}

fn add_band(
    panel: &mut Panel<'_>,
    layout: Layout,
    axis: Axis,
    pos: Pos2,
    bands: &[Band; 8],
    selection: &mut Selection,
) {
    let Some(b) = bands.iter().position(|band| !band.on) else {
        return;
    };
    let mut hz = axis.frequency_at(pos.x);
    if panel.value(layout.piano) >= 0.5 {
        hz = note_hz(piano_note(hz));
    }
    let gain = axis.authored_gain(pos.y);
    let shape = match (fraction(hz), gain) {
        (x, db) if x < 0.14 && db < -6.0 => 0,
        (x, _) if x < 0.22 => 1,
        (x, db) if x > 0.86 && db < -6.0 => 5,
        (x, _) if x > 0.78 => 4,
        _ => 2,
    };
    configure_band(
        panel,
        layout,
        b,
        Band {
            on: true,
            shape,
            hz,
            gain: if matches!(shape, 0 | 5) { 0.0 } else { gain },
            q: if layout.is_dynamic() { 1. } else { 0.71 },
            slope: 0,
            channel: 0,
            mode: 0,
            ..bands[b]
        },
        selection,
    );
}

fn configure_band(
    panel: &mut Panel<'_>,
    layout: Layout,
    b: usize,
    band: Band,
    selection: &mut Selection,
) {
    for (index, value) in band_values(layout, b, band) {
        panel.set(index, value);
    }
    selection.select(b);
}

fn band_values(layout: Layout, b: usize, band: Band) -> impl Iterator<Item = (usize, f64)> {
    let base = b * layout.stride;
    [
        (base, f64::from(band.on)),
        (base + 1, band.shape as f64),
        (base + 2, band.hz),
        (base + 3, band.gain),
        (base + 4, band.q),
        (layout.slope + b, band.slope as f64),
        (layout.channel + b, band.channel as f64),
    ]
    .into_iter()
    .chain(layout.is_dynamic().then_some((base + 5, band.mode as f64)))
}

fn edit_bands(
    panel: &mut Panel<'_>,
    layout: Layout,
    bands: &mut [Band; 8],
    selection: Selection,
    axis: Axis,
    g: Gesture,
    modifiers: egui::Modifiers,
) {
    let delta = g.at - g.start;
    let sense = if modifiers.shift { 0.15 } else { 1.0 };
    let q_only = (modifiers.ctrl || modifiers.mac_cmd) && bands[selection.band].has_q();
    let origin = fraction(bands[selection.band].hz);
    let mut hz = frequency(origin + f64::from(delta.x / axis.rect.width()) * sense);
    if panel.value(layout.piano) >= 0.5 && !modifiers.shift {
        hz = note_hz(piano_note(hz));
    }
    let dx = fraction(hz) - origin;
    let gain_delta = (axis.authored_gain(g.at.y) - axis.authored_gain(g.start.y)) * sense;
    for (b, band) in bands
        .iter_mut()
        .enumerate()
        .filter(|(b, _)| selection.contains(*b))
    {
        let base = b * layout.stride;
        if q_only {
            if band.has_q() {
                band.q = panel.edit(
                    g,
                    base + 4,
                    band.q * (-f64::from(delta.y) / 45.0 * sense).exp(),
                );
            }
        } else {
            band.hz = panel.edit(g, base + 2, frequency(fraction(band.hz) + dx));
            if band.has_gain() && axis.scale > 0.01 {
                band.gain = panel.edit(g, base + 3, band.gain + gain_delta);
            }
        }
    }
}
