// SPDX-License-Identifier: AGPL-3.0-only
// Valve and shared harmonic views follow Nota ValveViews/VintageViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::sync::Arc;

use eframe::egui::{self, Align2, FontId, Painter, Rect, Shape, Stroke, Ui};
use ndms_effects::Effect;
use serde_json::json;

use super::compact::{Controls, PERCENT, Scale};
use super::{Gesture, Panel, oversampling, physical::Dial, tabs};
use crate::theme::role;

const MODELS: [&str; 7] = ["Clean", "Boost", "Blues", "Rock", "Lead", "Heavy", "Bass"];
const CABINETS: [&str; 5] = [
    "Match",
    "1×12 Open",
    "2×12 Combo",
    "4×12 Closed",
    "1×15 Bass",
];
const GATE: usize = 12;
const GAIN: usize = 1;
const MIDDLE: usize = 3;
const CAB_ON: usize = 8;
const AXIS: usize = 11;
const OVERSAMPLE: usize = 13;
const MID_FREQ: usize = 14;
const DISTANCE: usize = 15;
const RESPONSE_START: usize = 32;
const RESPONSE_POINTS: usize = 96;
const SCOPE: usize = RESPONSE_START + 4 * RESPONSE_POINTS;
const HEIGHT: f32 = 124.0;

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    response(ui, panel, &AMP);
    controls.choice(ui, panel, 0, "Model", &MODELS);
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 1, ("Gain", ""), Scale::Native, 1);
        controls.number(ui, panel, 2, ("Bass", ""), Scale::Native, 1);
        controls.number(ui, panel, 4, ("Treble", ""), Scale::Native, 1);
        controls.number(ui, panel, 7, ("Dry/wet %", "%"), PERCENT, 0);
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let tab = tabs(ui, &["Amp", "Cab", "Harmonics"]);
    let controls = Controls::new(panel);
    panel.sections(
        ui,
        |ui, panel| match tab {
            1 => {
                response(ui, panel, &CAB);
                controls.choice(ui, panel, 9, "Cabinet", &CABINETS);
                controls.segments(ui, panel, 10, "Mic", &["Dyn", "Cond", "Ribbon"]);
                controls.segments(ui, panel, 16, "Mic position", &["Cap", "Edge"]);
                panel.dials(
                    ui,
                    &[Dial::new(DISTANCE, "Distance"), Dial::new(AXIS, "Axis")],
                );
            }
            2 => {
                harmonics_tab(ui, panel);
                controls.toggle(ui, panel, 19, "Even only");
            }
            _ => {
                response(ui, panel, &AMP);
                oversampling(ui, panel, OVERSAMPLE, "OS");
                controls.choice(ui, panel, 0, "Model", &MODELS);
                panel.dials(ui, &[Dial::new(MID_FREQ, "Mid freq")]);
                controls.number(ui, panel, MIDDLE, ("Middle", ""), Scale::Native, 1);
            }
        },
        |ui, panel| {
            match tab {
                1 => {
                    controls.toggle(ui, panel, CAB_ON, "Cabinet sim");
                    let low = if panel.value(17) <= 0.005 {
                        "Low cut · off"
                    } else {
                        "Low cut"
                    };
                    let high = if panel.value(18) >= 0.995 {
                        "High cut · off"
                    } else {
                        "High cut"
                    };
                    panel.dials(ui, &[Dial::new(17, low), Dial::new(18, high)]);
                }
                2 => {
                    output_levels(ui, panel, &controls, 20, 13);
                    noise_gate(ui, panel, &controls);
                }
                _ => {
                    ui.strong(loc("Tone"));
                    if let Some(&alias) = panel.scope.get(15).filter(|db| db.is_finite()) {
                        ui.label(if alias <= -119. {
                            "Aliasing < −120 dBc".to_owned()
                        } else {
                            format!("Aliasing {alias:.0} dBc")
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        controls.toggle(ui, panel, 21, "Bright");
                        controls.toggle(ui, panel, 22, "Deep");
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        for (index, label) in [(2, "Bass"), (4, "Treble"), (5, "Presence")] {
                            controls.number(ui, panel, index, (label, ""), Scale::Native, 1);
                        }
                    });
                }
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                controls.number(ui, panel, GAIN, ("Gain", ""), Scale::Native, 1);
                controls.number(ui, panel, 7, ("Dry/wet %", "%"), PERCENT, 0);
                controls.number(
                    ui,
                    panel,
                    6,
                    ("Output dB", "db"),
                    Scale::Linear(2.4, -12.),
                    1,
                );
            });
        },
    );
}

fn noise_gate(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let id = ui.id().with("last-gate");
    let level = panel.value(GATE);
    let mut enabled = level > 0.001;
    let response = ui.checkbox(&mut enabled, "Noise gate");
    controls.automation(ui, panel, GATE, &response, None);
    if response.changed() {
        if enabled {
            panel.set(
                GATE,
                ui.data(|data| data.get_temp::<f64>(id)).unwrap_or(0.3),
            );
        } else {
            ui.data_mut(|data| data.insert_temp(id, level));
            panel.set(GATE, 0.);
        }
    }
    if level > 0.001
        && let Some(&gain) = panel.scope.get(14)
    {
        ui.label(if gain > 0.5 { "Gate open" } else { "Gate shut" });
    }
    panel.dials(
        ui,
        &[Dial::new(
            GATE,
            if level > 0.001 { "Gate" } else { "Gate · off" },
        )],
    );
}

pub(super) fn output_levels(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    controls: &Controls,
    auto: usize,
    comp: usize,
) {
    controls.toggle(ui, panel, auto, "Auto-compensation");
    if let Some(&gain) = panel.scope.get(comp) {
        let db = |level: f32| {
            if level > 1e-5 {
                format!("{:.1} dB", 20. * level.log10())
            } else {
                "−∞ dB".to_owned()
            }
        };
        ui.label(format!(
            "In {} · Out {}",
            db(panel.scope[0]),
            db(panel.scope[1])
        ));
        if panel.value(auto) >= 0.5 {
            ui.label(format!("Comp {gain:+.1} dB"));
        }
    }
}

pub(super) fn drag_delta(rect: Rect, g: Gesture) -> (f64, f64) {
    (
        0.6 * f64::from((g.at.x - g.start.x) / rect.width().max(40.0)),
        0.6 * f64::from((g.start.y - g.at.y) / rect.height().max(40.0)),
    )
}

#[derive(Clone)]
struct Preview {
    rate: f64,
    params: Vec<f32>,
    scope: Arc<[f32]>,
}

// Use the DSP's own readback for static graphs and local drag previews.
pub(super) fn preview_scope(
    ui: &Ui,
    panel: &Panel<'_>,
    kind: u32,
    count: usize,
    edits: &[(usize, f64)],
) -> Option<Arc<[f32]>> {
    let id = ui.id().with(("color-preview", kind, count));
    let mut params: Vec<f32> = (0..panel.info.len())
        .map(|i| panel.value(i) as f32)
        .collect();
    for &(i, value) in edits {
        params[i] = value as f32;
    }
    if let Some(last) = ui.data(|data| data.get_temp::<Preview>(id))
        && last.rate == panel.rate
        && last.params == params
    {
        return Some(last.scope);
    }
    let mut effect = Effect::prepare(
        &json!({"builtinKind": kind, "params": params}),
        panel.rate,
        256,
    )
    .ok()?;
    let mut scope = vec![0.0; count];
    let count = effect.enable_observation()?.read_scope(&mut scope);
    scope.truncate(count);
    let scope = Arc::from(scope);
    ui.data_mut(|data| {
        data.insert_temp(
            id,
            Preview {
                rate: panel.rate,
                params,
                scope: Arc::clone(&scope),
            },
        );
    });
    Some(scope)
}

pub(super) fn interpolate(samples: &[f32], unit: f32) -> f32 {
    let index = unit.clamp(0.0, 1.0) * (samples.len() - 1) as f32;
    let low = index as usize;
    egui::lerp(
        samples[low]..=samples[(low + 1).min(samples.len() - 1)],
        index.fract(),
    )
}

#[derive(Clone, Copy)]
struct ResponseView {
    label: &'static str,
    title: &'static str,
    band: [f32; 2],
    ticks: [(f32, &'static str); 4],
    db: [f32; 2],
    horizontal: usize,
    vertical: usize,
    vertical_span: f64,
    /// The parameter whose lane the graph's menu opens.
    lane: usize,
    offset: usize,
}

const AMP: ResponseView = ResponseView {
    label: "Drag ↔ mid frequency · ↕ middle · double-click to reset",
    title: "Tone stack · flat reference",
    band: [60.0, 9000.0],
    ticks: [
        (80.0, "80"),
        (400.0, "400"),
        (1500.0, "1.5k"),
        (6000.0, "6k"),
    ],
    db: [-15.0, 15.0],
    horizontal: MID_FREQ,
    vertical: MIDDLE,
    vertical_span: 10.0,
    lane: MIDDLE,
    offset: RESPONSE_START,
};

const CAB: ResponseView = ResponseView {
    label: "Drag the mic ↔ off-axis · ↕ closer · double-click to reset",
    title: "Cabinet · on-axis reference",
    band: [50.0, 14000.0],
    ticks: [
        (60.0, "60"),
        (800.0, "800"),
        (4000.0, "4k"),
        (12000.0, "12k"),
    ],
    db: [-30.0, 10.0],
    horizontal: AXIS,
    vertical: DISTANCE,
    vertical_span: -1.0,
    lane: AXIS,
    offset: RESPONSE_START + 2 * RESPONSE_POINTS,
};

fn octave_fraction(hz: f32, [low, high]: [f32; 2]) -> f32 {
    (hz / low).ln() / (high / low).ln()
}

fn response(ui: &mut Ui, panel: &mut Panel<'_>, view: &ResponseView) {
    let Some(plot) = panel.plot(ui, HEIGHT, view.label) else {
        return;
    };
    let ResponseView {
        horizontal,
        vertical,
        ..
    } = *view;
    panel.automation(ui, view.lane, &plot.response);
    let (mut x_value, mut y_value) = (panel.value(horizontal), panel.value(vertical));
    if let Some(gesture) = plot.gesture {
        let (dx, dy) = drag_delta(plot.rect, gesture);
        x_value = panel.edit(gesture, horizontal, x_value + dx);
        y_value = panel.edit(gesture, vertical, y_value + dy * view.vertical_span);
    }
    let preview = (panel.scope.is_empty() || plot.gesture.is_some())
        .then(|| {
            preview_scope(
                ui,
                panel,
                6,
                SCOPE,
                &[(horizontal, x_value), (vertical, y_value)],
            )
        })
        .flatten();
    let scope = preview.as_deref().unwrap_or(panel.scope);
    let rect = plot.rect;
    let area = rect
        .shrink2(egui::vec2(5.0, 4.0))
        .with_max_y(rect.bottom() - 17.0);
    let painter = ui.painter().with_clip_rect(rect);
    let x = |hz| egui::lerp(area.x_range(), octave_fraction(hz, view.band));
    let y = |db: f32| {
        let [bottom, top] = view.db;
        egui::lerp(
            area.y_range(),
            ((top - db) / (top - bottom)).clamp(0.0, 1.0),
        )
    };
    let marker = match scope.get(20) {
        _ if horizontal == AXIS && panel.value(CAB_ON) < 0.5 => f32::NAN,
        _ if horizontal == AXIS => 4000.0,
        Some(&hz) if hz.is_finite() && hz > 0.0 => hz,
        _ => 200.0 * 10.0_f32.powf(x_value as f32),
    };
    for (hz, text) in view.ticks {
        painter.vline(x(hz), area.y_range(), Stroke::new(1.0, role("VizGrid")));
        if rect.width() >= 150.0 {
            // ValveViews.cs:91-92
            let near = (hz / marker).ln().abs() < 0.25;
            let ink = role(if !near {
                "TextAxis"
            } else if plot.gesture.is_some() {
                "AccentBright"
            } else {
                "TextSecondary"
            });
            painter.text(
                egui::pos2(x(hz), area.bottom() + 2.0),
                Align2::CENTER_TOP,
                text,
                FontId::monospace(10.0),
                ink,
            );
        }
    }
    for db in [-24.0, -18.0, -12.0, -6.0, 0.0, 6.0, 12.0] {
        if db > view.db[0] && db < view.db[1] {
            let ink = role(if db == 0.0 {
                "BorderDefault"
            } else {
                "VizGrid"
            });
            painter.hline(area.x_range(), y(db), Stroke::new(1.0, ink));
        }
    }

    let cab_off = horizontal == AXIS && panel.value(CAB_ON) < 0.5;
    if let Some((grid, now, reference)) = response_samples(scope, view.offset) {
        let point =
            |hz, values| egui::pos2(x(hz), y(interpolate(values, octave_fraction(hz, grid))));
        // ValveViews.cs:81-83
        let faint = role("TextTertiary").gamma_multiply_u8(0x90);
        for (values, dashed, stroke) in [
            (reference, true, Stroke::new(1.0, faint)),
            (now, false, Stroke::new(1.8, role("VizInk"))),
        ] {
            let [lo, hi] = view.band;
            let points: Vec<_> = (0..=96)
                .map(|i| point(lo * (hi / lo).powf(i as f32 / 96.0), values))
                .collect();
            if dashed {
                painter.extend(Shape::dashed_line(&points, stroke, 4.0, 4.0));
            } else {
                painter.add(Shape::line(points, stroke));
            }
        }
        if !cab_off {
            let ink = role(if plot.gesture.is_some() {
                "Accent"
            } else {
                "TextSecondary"
            });
            painter.circle_filled(point(marker, now), 4.0, ink);
        }
    } else {
        ui.label("Response unavailable");
    }

    if horizontal == AXIS {
        let distance = 30.0_f64.powf(y_value);
        ui.label(if cab_off { "Cabinet off" } else { view.title });
        ui.label(format!(
            "{distance:.1} cm · {:.0}% off-axis",
            x_value * 100.0
        ));
        if !cab_off && let Some(&delta) = scope.get(19).filter(|db| db.is_finite()) {
            ui.label(format!("{delta:+.1} dB at 4 kHz vs on-axis"));
        }
    } else {
        ui.label(view.title);
        ui.label(format!("Middle {y_value:.1} · {marker:.0} Hz"));
    }
}

fn response_samples(scope: &[f32], offset: usize) -> Option<([f32; 2], &[f32], &[f32])> {
    let [lo, hi, points] = *scope.get(24..27)? else {
        return None;
    };
    let (now, reference) = scope
        .get(offset..offset + 2 * RESPONSE_POINTS)?
        .split_at(RESPONSE_POINTS);
    (lo.is_finite()
        && hi.is_finite()
        && lo > 0.0
        && hi > lo
        && points == RESPONSE_POINTS as f32
        && now.iter().chain(reference).all(|value| value.is_finite()))
    .then_some(([lo, hi], now, reference))
}

fn harmonics_tab(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(ui, HEIGHT, "Drag ↕ gain · double-click to reset") else {
        return;
    };
    panel.automation(ui, GAIN, &plot.response);
    let mut gain = panel.value(GAIN);
    if let Some(gesture) = plot.gesture {
        gain = panel.edit(
            gesture,
            GAIN,
            gain + 10.0 * drag_delta(plot.rect, gesture).1,
        );
    }
    let preview = (panel.scope.is_empty() || plot.gesture.is_some())
        .then(|| preview_scope(ui, panel, 6, RESPONSE_START, &[(GAIN, gain)]))
        .flatten();
    let scope = preview.as_deref().unwrap_or(panel.scope);
    harmonics(ui, plot.rect, scope.get(5..12), None);
    if let Some((&thd, &alias, &level)) = scope_thd(scope, 4, 15, 12) {
        ui.label(format!("THD {:.1}% · aliasing {alias:.0} dBc", thd * 100.0))
            .on_hover_text("Preamp harmonic and folding estimate · 2.5 kHz alias probe");
        signal_level(ui, preview.is_some(), level);
    } else {
        ui.label("Harmonics and aliasing unavailable");
    }
    ui.label(format!("Gain {gain:.1}"));
}

pub(super) fn scope_thd(
    scope: &[f32],
    thd: usize,
    noise: usize,
    test: usize,
) -> Option<(&f32, &f32, &f32)> {
    Some((
        scope.get(thd).filter(|v| v.is_finite())?,
        scope.get(noise)?,
        scope.get(test).filter(|v| v.is_finite() && **v > 0.0)?,
    ))
}

pub(super) fn signal_level(ui: &mut Ui, preview: bool, level: f32) {
    let mode = if preview { "Preview" } else { "Model" };
    ui.label(format!("{mode} · probe {:.1} dBFS", 20.0 * level.log10()));
}

pub(super) fn harmonics(ui: &Ui, rect: Rect, levels: Option<&[f32]>, hiss_floor: Option<f32>) {
    let painter = ui.painter().with_clip_rect(rect);
    let area = rect
        .shrink2(egui::vec2(5.0, 4.0))
        .with_max_y(rect.bottom() - 17.0);
    let y = |db: f32| egui::lerp(area.y_range(), (-db / 96.0).clamp(0.0, 1.0));
    for db in [-72.0, -48.0, -24.0] {
        painter.hline(area.x_range(), y(db), Stroke::new(1.0, role("VizGrid")));
    }
    if let Some(db) = hiss_floor.filter(|&db| db > -96.0) {
        let y = y(db);
        painter.extend(Shape::dashed_line(
            &[egui::pos2(area.left(), y), egui::pos2(area.right(), y)],
            Stroke::new(1.0, role("TextTertiary")),
            4.0,
            3.0,
        ));
    }
    for (i, name) in ["f", "2f", "3f", "4f", "5f", "6f", "7f"]
        .into_iter()
        .enumerate()
    {
        let x = egui::lerp(area.x_range(), (i as f32 + 0.5) / 7.0);
        if rect.width() >= 115.0 {
            painter.text(
                egui::pos2(x, area.bottom() + 2.0),
                Align2::CENTER_TOP,
                name,
                FontId::monospace(10.0),
                role("TextAxis"),
            );
        }
        if let Some(&db) = levels
            .and_then(|levels| levels.get(i))
            .filter(|&&db| db > -96.0 && db.is_finite())
        {
            // VintageViews.cs:271-278
            let color = if i > 0 && hiss_floor.is_some_and(|floor| db < floor) {
                role("TextDisabled")
            } else {
                role("VizInk")
            };
            painter.line_segment(
                [egui::pos2(x, area.bottom()), egui::pos2(x, y(db))],
                Stroke::new(3.0, color),
            );
        }
    }
}

pub(super) fn grid(painter: &Painter, rect: Rect, columns: usize) {
    for i in 1..columns {
        painter.vline(
            egui::lerp(rect.x_range(), i as f32 / columns as f32),
            rect.y_range(),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
    for i in 1..4 {
        painter.hline(
            rect.x_range(),
            egui::lerp(rect.y_range(), i as f32 * 0.25),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
}

#[cfg(test)]
pub(super) mod tests;
