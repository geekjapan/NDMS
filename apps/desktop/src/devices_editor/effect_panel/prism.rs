// SPDX-License-Identifier: AGPL-3.0-only
// The spectrum, transfer and detector controls follow Nota PrismViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke, Ui, epaint::Mesh};

use super::compact::{Controls, PERCENT, Scale, WIDE, card_columns, number_row};
use super::{Panel, fraction, frequency, physical::Dial, tabs};
use crate::devices_editor::filter_graph::{SPECTRUM_SAMPLES, spectrum_bands};
use crate::devices_editor::parameters::units::Quantity;
use crate::theme::role;

const NAMES: [&str; 3] = ["Low", "Mid", "High"];
const GAP: f64 = 0.0335;
const VIEW_DB: f64 = 72.0;
const SPECTRUM_FLOOR: f32 = -120.0;
const CROSSOVER: Scale = Scale::Log(20., 20_000.);
const MODES: [&str; 3] = ["3 bands", "2 bands", "1 band"];
/// Three number fields in a row under the right panel.
const RIGHT: f32 = 316.0;

mod meters;

#[derive(Clone, Default)]
struct SpectrumHistory {
    last_tick: Option<f64>,
    layers: [Option<[f32; 128]>; 2],
}

fn output(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    number_row(ui, |ui| {
        controls.number(ui, panel, 0, ("Amount %", "%"), PERCENT, 0);
        controls.number(ui, panel, 12, ("Dry/wet %", "%"), PERCENT, 0);
        controls.number(
            ui,
            panel,
            1,
            ("Output dB", "db"),
            Scale::Linear(48., -24.),
            1,
        );
    });
}

/// PrismViews.cs:33.
fn colors() -> [Color32; 3] {
    ["TextSecondary", "VizInk", "TextTertiary"].map(role)
}

struct Bands {
    count: usize,
    selected: usize,
}

impl Bands {
    fn active(&self) -> std::ops::Range<usize> {
        if self.count == 1 { 1..2 } else { 0..self.count }
    }
}

fn base(band: usize) -> usize {
    13 + band * 13
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    card(ui, panel, controls, true);
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    card(ui, panel, &Controls::new(panel), false);
}

fn card(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, small: bool) {
    let band_id = ui.id().with("prism-band");
    let mut bands = Bands {
        count: 3 - (panel.value(2) as f32 * 2.0).round() as usize,
        selected: ui.data(|d| d.get_temp::<usize>(band_id)).unwrap_or(1),
    };
    if !bands.active().contains(&bands.selected) {
        bands.selected = 1;
    }
    if small {
        spectrum(ui, panel, bands.count, &mut bands.selected, 116.0);
        controls.segments(ui, panel, 2, "Bands", &MODES);
        output(ui, panel, controls);
    } else {
        let tab = tabs(ui, &["Bands", "Band detail", "Time"]);
        if ui.available_width() >= WIDE {
            card_columns(ui, [None, Some(RIGHT)], |[centre, right]| {
                center(centre, panel, controls, &mut bands, tab, true);
                settings(right, panel, controls, &mut bands, tab, true);
            });
        } else {
            center(ui, panel, controls, &mut bands, tab, false);
            settings(ui, panel, controls, &mut bands, tab, false);
        }
    }
    ui.data_mut(|d| d.insert_temp(band_id, bands.selected));
}

fn center(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    controls: &Controls,
    bands: &mut Bands,
    tab: usize,
    wide: bool,
) {
    let height = if wide { 160.0 } else { 116.0 };
    if tab == 0 {
        spectrum(ui, panel, bands.count, &mut bands.selected, height);
    }
    ui.horizontal_wrapped(|ui| {
        for i in bands.active() {
            ui.selectable_value(&mut bands.selected, i, NAMES[i]);
        }
    });
    match tab {
        // PrismDeviceBody.cs:295-370: the curve over its knee, the two knob rows beside it.
        1 if wide && ui.available_width() >= 340.0 => {
            let band = bands.selected;
            card_columns(ui, [Some(height), None], |[curve, knobs]| {
                transfer(curve, panel, band, height);
                panel.dials(curve, &[Dial::new(base(band) + 11, "Knee")]);
                detail(knobs, panel, controls, band, false);
            });
        }
        1 => {
            transfer(ui, panel, bands.selected, height);
            detail(ui, panel, controls, bands.selected, true);
        }
        2 => {
            time(ui, panel, bands.selected, height);
            for band in bands.active() {
                let base = base(band);
                let auto = format!("{} auto release", NAMES[band]);
                let dials = [
                    Dial::new(base + 2, "Attack"),
                    Dial::new(base + 3, "Release"),
                ];
                ui.separator();
                if wide {
                    card_columns(ui, [Some(130.0), None], |[name, times]| {
                        controls.toggle(name, panel, base + 12, &auto);
                        panel.dials(times, &dials);
                    });
                } else {
                    controls.toggle(ui, panel, base + 12, &auto);
                    panel.dials(ui, &dials);
                }
            }
        }
        _ if wide => overview(ui, panel, controls, bands),
        _ => {}
    }
}

fn detail(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, band: usize, knee: bool) {
    let base = base(band);
    ui.label(format!("{} · Above", NAMES[band]));
    let above = [
        Dial::new(base, "Threshold"),
        Dial::new(base + 1, "Ratio"),
        Dial::new(base + 2, "Attack"),
        Dial::new(base + 3, "Release"),
        Dial::new(base + 4, "Gain"),
        Dial::new(base + 11, "Knee"),
    ];
    panel.dials(ui, if knee { &above } else { &above[..5] });
    ui.separator();
    controls.toggle(ui, panel, base + 5, "Below");
    let up = panel.value(base + 7) < 0.5;
    panel.dials(
        ui,
        &[
            Dial::new(base + 6, "Threshold"),
            Dial::new(base + 7, "Ratio"),
            Dial::new(base + 8, "Attack"),
            Dial::new(base + 9, "Release"),
            Dial::new(base + 10, if up { "Floor (+dB)" } else { "Floor (−dB)" }),
        ],
    );
}

fn overview(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, bands: &mut Bands) {
    number_row(ui, |ui| {
        for (index, label) in [(3, "Low/Mid Hz"), (4, "Mid/High Hz")]
            .into_iter()
            .take(bands.count - 1)
        {
            controls.number(ui, panel, index, (label, "hz"), CROSSOVER, 0);
        }
    });
    for band in bands.active() {
        let name = NAMES[band];
        let base = base(band);
        ui.separator();
        let above = Quantity::AboveRatio.format(panel.value(base + 1));
        let below = if panel.value(base + 5) >= 0.5 {
            Quantity::BelowRatio.format(panel.value(base + 7))
        } else {
            "off".to_owned()
        };
        let row = ui.scope(|ui| {
            if ui
                .selectable_label(
                    band == bands.selected,
                    format!("{name} · {above} / {below}"),
                )
                .on_hover_text(loc("Above / below threshold ratios"))
                .clicked()
            {
                bands.selected = band;
            }
            number_row(ui, |ui| {
                controls.number(
                    ui,
                    panel,
                    base,
                    (&format!("{name} above dB"), "db"),
                    Scale::Linear(60., -60.),
                    1,
                );
                controls.number(
                    ui,
                    panel,
                    base + 6,
                    (&format!("{name} below dB"), "db"),
                    Scale::Linear(80., -80.),
                    1,
                );
                controls.number(
                    ui,
                    panel,
                    base + 4,
                    (&format!("{name} gain dB"), "db"),
                    Scale::Linear(48., -24.),
                    1,
                );
                controls.toggle(ui, panel, base + 5, &format!("{name} below"));
            });
        });
        if row.response.contains_pointer() && ui.input(|input| input.pointer.primary_pressed()) {
            bands.selected = band;
        }
    }
}

fn settings(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    controls: &Controls,
    bands: &mut Bands,
    tab: usize,
    wide: bool,
) {
    if tab == 0 {
        controls.segments(ui, panel, 2, "Bands", &MODES);
        meters::show(ui, panel, controls, bands);
        if !wide {
            overview(ui, panel, controls, bands);
        }
    } else if tab == 1 {
        let band = bands.selected;
        controls.toggle(ui, panel, 7, "Auto makeup");
        if let Some((&reduction, &boost)) = panel.scope.get(band).zip(panel.scope.get(3 + band)) {
            ui.label(format!(
                "{} · −{reduction:.1} / +{boost:.1} dB",
                NAMES[band]
            ));
        }
        if let Some(&level) = panel.scope.get(6 + band) {
            if level <= -119. {
                ui.label("Level −∞ dB");
            } else {
                ui.label(format!("Level {level:.1} dB"));
            }
        }
        controls.toggle(ui, panel, 8, "Soft clip");
        if let Some(&clip) = panel
            .scope
            .get(16)
            .filter(|&&v| v > 0.05 && panel.value(8) >= 0.5)
        {
            // PrismDeviceBody.cs:568
            ui.colored_label(role("Warning"), format!("−0.3 dBFS · {clip:.1} dB"));
        } else {
            let ink = if panel.value(8) >= 0.5 {
                "TextPrimary"
            } else {
                "TextTertiary"
            };
            ui.colored_label(role(ink), "−0.3 dBFS");
        }
    } else {
        controls.segments(ui, panel, 5, "Detector", &["Peak", "RMS"]);
        number_row(ui, |ui| {
            controls.number(
                ui,
                panel,
                6,
                ("Lookahead ms", "ms"),
                Scale::Linear(10., 0.),
                1,
            );
            controls.toggle(ui, panel, 9, "Listen");
        });
        if let Some(scope) = panel.scope.get(..16) {
            let source = if scope[15] >= 0.5 {
                "External key"
            } else {
                "Input"
            };
            ui.label(format!("{source} · {:.0} samples", scope[14]));
        }
    }
    ui.separator();
    output(ui, panel, controls);
}

fn plot_line(rect: Rect, samples: &[f32], y: impl Fn(f32) -> f32, stroke: Stroke) -> Shape {
    Shape::line(
        samples
            .iter()
            .enumerate()
            .map(|(i, &sample)| {
                egui::pos2(
                    egui::lerp(rect.x_range(), i as f32 / (samples.len() - 1) as f32),
                    y(sample),
                )
            })
            .collect(),
        stroke,
    )
}

fn spectrum_layers(ui: &Ui, panel: &Panel<'_>) -> [Option<[f32; 128]>; 2] {
    let id = ui.id().with("prism-spectrum");
    let Some(observer) = panel.observer else {
        ui.data_mut(|d| d.remove::<SpectrumHistory>(id));
        return [None; 2];
    };
    let now = ui.input(|i| i.time);
    let mut history = ui
        .data(|d| d.get_temp::<SpectrumHistory>(id))
        .unwrap_or_default();
    if history.last_tick.is_some_and(|last| now - last < 0.032) {
        return history.layers;
    }
    history.last_tick = Some(now);
    let mut samples = [0.0; SPECTRUM_SAMPLES];
    for (layer, previous) in history.layers.iter_mut().enumerate() {
        let size = observer.read_recorded_layer_wave(layer as i32, &mut samples);
        let measured = spectrum_bands(panel.rate, &samples[..size], frequency);
        let mut current = measured.unwrap_or([SPECTRUM_FLOOR; 128]);
        if let Some(previous) = previous {
            for (db, held) in current.iter_mut().zip(previous) {
                *db = db.max(*held - 2.5);
            }
        }
        *previous = current
            .iter()
            .any(|&db| db > SPECTRUM_FLOOR)
            .then_some(current);
    }
    let layers = history.layers;
    ui.data_mut(|d| d.insert_temp(id, history));
    layers
}

fn spectrum(ui: &mut Ui, panel: &mut Panel<'_>, count: usize, band: &mut usize, height: f32) {
    let Some(plot) = panel.plot(
        ui,
        height,
        "Drag a crossover · double-click to reset · click to select band",
    ) else {
        return;
    };
    let rect = plot.rect;
    let x = |value: f64| egui::lerp(rect.x_range(), value as f32);
    let mut cross = [panel.value(3), panel.value(4)];
    let hit = |at: f32, cross: [f64; 2]| (0..count - 1).find(|&i| (at - x(cross[i])).abs() <= 6.0);
    let mut hot = ui
        .input(|input| input.pointer.hover_pos())
        .and_then(|pos| rect.contains(pos).then(|| hit(pos.x, cross)).flatten());
    let mut dragged = None;
    if let Some(g) = plot.drag(ui) {
        if let Some(index) = hit(g.start.x, cross) {
            dragged = Some(index);
            hot = dragged;
            if g.reset || g.at != g.start {
                let next = f64::from((g.at.x - rect.left()) / rect.width());
                let next = match (index, count) {
                    (0, 3) => next.min(cross[1] - GAP),
                    (0, _) => next.min(0.97),
                    _ => next.max(cross[0] + GAP),
                };
                cross[index] = panel.edit(g, 3 + index, next);
            }
        } else if g.commit && !g.reset && g.start.distance(g.at) <= 3.0 {
            *band = if count == 1 {
                1
            } else {
                usize::from(g.start.x >= x(cross[0]))
                    + usize::from(count == 3 && g.start.x >= x(cross[1].max(cross[0])))
            };
        }
    }
    if hot.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let (edges, first): (&[f64], usize) = match count {
        1 => (&[0.0, 1.0], 1),
        2 => (&[0.0, cross[0], 1.0], 0),
        _ => (&[0.0, cross[0], cross[1].max(cross[0]), 1.0], 0),
    };
    for (i, span) in edges.windows(2).enumerate() {
        let id = first + i;
        // PrismViews.cs:188
        let color = colors()[id].gamma_multiply_u8(if id == *band { 0x22 } else { 0x14 });
        p.rect_filled(
            Rect::from_x_y_ranges(x(span[0])..=x(span[1]), rect.y_range()),
            0.0,
            color,
        );
    }
    // PrismViews.cs:189-228
    let grid = Stroke::new(1.0, role("SurfaceCard"));
    for hz in [100.0, 1_000.0, 10_000.0] {
        p.vline(x(fraction(hz)), rect.y_range(), grid);
    }
    let mut any = false;
    let y = |db: f32| egui::lerp(rect.y_range(), ((-6.0 - db) / 90.0).clamp(0.0, 1.0));
    for (layer, bands) in spectrum_layers(ui, panel).iter().enumerate() {
        let Some(bands) = bands else {
            continue;
        };
        any = true;
        if layer == 0 {
            let mut mesh = Mesh::default();
            let color = role("BorderStrong").gamma_multiply(0.18);
            for (index, &db) in bands.iter().enumerate() {
                let at = x(index as f64 / (bands.len() - 1) as f64);
                mesh.colored_vertex(egui::pos2(at, rect.bottom()), color);
                mesh.colored_vertex(egui::pos2(at, y(db)), color);
                if index > 0 {
                    let i = index as u32 * 2;
                    mesh.add_triangle(i - 2, i - 1, i);
                    mesh.add_triangle(i, i - 1, i + 1);
                }
            }
            p.add(Shape::mesh(mesh));
        }
        p.add(plot_line(
            rect,
            bands,
            y,
            Stroke::new(
                if layer == 0 { 1.0 } else { 1.4 },
                if layer == 0 {
                    role("BorderStrong")
                } else {
                    role("TextSecondary")
                },
            ),
        ));
    }
    for (i, &value) in cross[..count - 1].iter().enumerate() {
        let active = hot == Some(i);
        // PrismViews.cs:230
        let tint = if dragged == Some(i) {
            role("Accent")
        } else {
            colors()[i + 1]
        };
        p.vline(
            x(value),
            rect.y_range(),
            Stroke::new(if active { 2.0 } else { 1.0 }, tint),
        );
        p.circle_filled(egui::pos2(x(value), rect.top() + 6.0), 3.0, tint);
    }
    ui.horizontal_wrapped(|ui| {
        for (i, &value) in cross[..count - 1].iter().enumerate() {
            ui.label(format!(
                "{}/{} {:.0} Hz",
                NAMES[i],
                NAMES[i + 1],
                frequency(value)
            ));
        }
    });
    if any {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(role("TextTertiary"), crate::settings::loc("Input"));
            ui.colored_label(role("TextSecondary"), crate::settings::loc("Output"));
        });
    } else {
        ui.label("No live spectrum");
    }
    let edge = |i| egui::pos2(x(cross[i]), rect.center().y);
    if count == 3 {
        panel.graph_fields(ui, &plot, [(3, edge(0)), (4, edge(1))], hot);
    } else if count == 2 {
        panel.graph_fields(ui, &plot, [(3, edge(0))], hot);
    }
}

struct Curve {
    threshold: [f64; 2],
    ratio: [f64; 2],
    below: bool,
    amount: f64,
    floor: f64,
    knee: f64,
}

impl Curve {
    fn read(panel: &Panel<'_>, base: usize) -> Self {
        Self {
            threshold: [
                60.0 * (panel.value(base) - 1.0),
                80.0 * (panel.value(base + 6) - 1.0),
            ],
            ratio: [panel.value(base + 1), panel.value(base + 7)],
            below: panel.value(base + 5) >= 0.5,
            amount: panel.value(0),
            floor: panel.value(base + 10) * 48.0,
            knee: panel.value(base + 11) * 24.0,
        }
    }

    fn output(&self, input: f64) -> f64 {
        let soft = |offset: f64| {
            if self.knee > 0.01 && offset.abs() <= self.knee * 0.5 {
                (offset + 0.5 * self.knee).powi(2) / (2.0 * self.knee)
            } else {
                offset.max(0.0)
            }
        };
        let above = self.ratio[0] * self.amount * soft(input - self.threshold[0]);
        let below = if self.below {
            let slope = (4.0_f64.powf(2.0 * (self.ratio[1] - 0.5)) - 1.0) * self.amount;
            (-slope * soft(self.threshold[1] - input)).clamp(-self.floor, self.floor)
        } else {
            0.0
        };
        input - above + below
    }

    fn point(&self, rect: Rect, input: f64) -> Pos2 {
        egui::pos2(
            egui::lerp(rect.x_range(), (1.0 + input / VIEW_DB) as f32),
            egui::lerp(
                rect.y_range(),
                (-self.output(input) / VIEW_DB).clamp(-0.2, 1.2) as f32,
            ),
        )
    }

    fn handle(&self, rect: Rect, index: usize) -> Pos2 {
        self.point(rect, self.threshold[index])
            .clamp(rect.min, rect.max)
    }
}

fn transfer(ui: &mut Ui, panel: &mut Panel<'_>, band: usize, height: f32) {
    let Some(plot) = panel.plot(
        ui,
        height,
        "Drag a dot ↔ threshold · ↕ ratio · double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let base = base(band);
    let mut curve = Curve::read(panel, base);
    let hit = |pos, curve: &Curve| {
        let distances = [0, 1].map(|i| curve.handle(rect, i).distance(pos));
        let index = usize::from(distances[1] < distances[0]);
        (distances[index] <= 8.0).then_some(index)
    };
    let mut hot = ui
        .input(|input| input.pointer.hover_pos())
        .and_then(|pos| plot.rect.contains(pos).then(|| hit(pos, &curve)).flatten());
    let mut dragged = None;
    if let Some(g) = plot.drag(ui)
        && let Some(index) = hit(g.start, &curve)
    {
        dragged = Some(index);
        hot = dragged;
        let (offset, span, travel) = if index == 0 {
            (0, 60.0, 160.0)
        } else {
            (6, 80.0, 240.0)
        };
        let delta = g.at - g.start;
        if g.reset || delta != egui::Vec2::ZERO {
            let next =
                panel.value(base + offset) + f64::from(delta.x / rect.width()) * VIEW_DB / span;
            curve.threshold[index] = span * (panel.edit(g, base + offset, next) - 1.0);
            let next = curve.ratio[index] + f64::from(delta.y) / travel;
            curve.ratio[index] = panel.edit(g, base + offset + 1, next);
        }
        if index == 1 && !g.reset && !curve.below {
            curve.below = panel.edit(g, base + 5, 1.0) >= 0.5;
        }
    }
    if hot.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
    }
    let p = ui
        .painter()
        .with_clip_rect(plot.rect.intersect(ui.clip_rect()));
    // PrismViews.cs:368-388
    let grid = Stroke::new(1.0, role("SurfaceCard"));
    p.hline(rect.x_range(), rect.center().y, grid);
    p.vline(rect.center().x, rect.y_range(), grid);
    p.line_segment(
        [rect.left_bottom(), rect.right_top()],
        Stroke::new(1.0, role("SurfaceRaised")),
    );
    p.add(Shape::line(
        (0..=144)
            .map(|i| curve.point(rect, -VIEW_DB + f64::from(i) * 0.5))
            .collect(),
        Stroke::new(2.0, colors()[band]),
    ));
    if let Some(&level) = panel
        .scope
        .get(6 + band)
        .filter(|&&db| db.is_finite() && db > -72.0)
    {
        p.circle_filled(
            curve.point(rect, f64::from(level.min(0.0))),
            2.2,
            role("TextPrimary"),
        );
    }
    for index in 0..2 {
        let pos = curve.handle(rect, index);
        let tint = if dragged == Some(index) {
            role("Accent")
        } else if index == 0 {
            role("TextPrimary")
        } else if curve.below {
            role("TextSecondary")
        } else {
            role("TextDisabled")
        };
        if index == 0 || curve.below || hot == Some(index) {
            p.circle_filled(pos, 3.6, tint);
        } else {
            p.circle_stroke(pos, 3.6, Stroke::new(1.0, role("TextDisabled")));
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("Above {:.1} dB", curve.threshold[0]));
        if curve.below {
            // PrismViews.cs:392
            ui.colored_label(
                role("TextSecondary"),
                format!("Below {:.1} dB", curve.threshold[1]),
            );
        } else {
            ui.colored_label(role("TextDisabled"), "Below off");
        }
    });
    let [above, below] = [0, 1].map(|i| curve.handle(rect, i));
    panel.handle_fields(
        ui,
        &plot,
        [
            (base, above),
            (base + 1, above),
            (base + 6, below),
            (base + 7, below),
        ],
        hot.map(|i| i * 2),
        2,
    );
}

fn time(ui: &mut Ui, panel: &Panel<'_>, band: usize, height: f32) {
    let Some(plot) = panel.plot(ui, height, "Selected band's detector envelope") else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let p = ui
        .painter()
        .with_clip_rect(plot.rect.intersect(ui.clip_rect()));
    let y = |db: f32| egui::lerp(rect.y_range(), (-db / 60.0).clamp(0.0, 1.0));
    // PrismViews.cs:424-451
    let grid = Stroke::new(1.0, role("SurfaceCard"));
    for db in [-12.0, -24.0, -36.0, -48.0] {
        p.hline(rect.x_range(), y(db), grid);
    }
    let curve = Curve::read(panel, base(band));
    p.hline(
        rect.x_range(),
        y(curve.threshold[0] as f32),
        Stroke::new(1.0, colors()[band].gamma_multiply_u8(0x90)),
    );
    if curve.below && curve.threshold[1] >= -60.0 {
        p.hline(
            rect.x_range(),
            y(curve.threshold[1] as f32),
            Stroke::new(1.0, role("BorderStrong")),
        );
    }
    let mut any = false;
    if let Some(observer) = panel.observer {
        let mut samples = [0.0; 256];
        for (offset, color) in [role("BorderStrong"), colors()[band]]
            .into_iter()
            .enumerate()
        {
            let count =
                observer.read_recorded_layer_wave((2 + band * 2 + offset) as i32, &mut samples);
            if count >= 2 {
                any = true;
                p.add(plot_line(
                    rect,
                    &samples[..count],
                    |sample| y(20.0 * sample.max(1e-6).log10()),
                    Stroke::new(1.4, color),
                ));
            }
        }
    }
    if any {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(role("TextTertiary"), "Band input");
            ui.colored_label(role("TextPrimary"), crate::settings::loc("Detector"));
        });
    } else {
        ui.label("No live detector envelope");
    }
}

#[cfg(test)]
mod tests;
