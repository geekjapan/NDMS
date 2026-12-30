// SPDX-License-Identifier: AGPL-3.0-only
// Utility graph and controls adapted from Nota UtilityViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::f64::consts::PI;

use eframe::egui::{self, Align2, Painter, Pos2, Rect, Shape, Stroke, Ui};

use super::compact::{Controls, PERCENT, Scale};
use super::{Gesture, Panel, fraction, frequency, tabs};
use crate::theme::{numeric, role};

const HEADER: usize = 48;
const HISTORY: usize = 80;
const BANDS: usize = 32;
const BAND_START: usize = HEADER + 6 * HISTORY;
const SLOPES: [usize; 3] = [6, 12, 24];

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    field(ui, panel);
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 0, ("Gain dB", "db"), Scale::Native, 1);
        controls.number(ui, panel, 2, ("Width %", "%"), Scale::Native, 0);
        controls.number(ui, panel, 1, ("Balance %", "balance"), PERCENT, 0);
        controls
            .number(ui, panel, 4, ("Mono Hz", "hz"), Scale::Native, 0)
            .on_hover_text(loc("Cutoff for Mono Below"));
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    match tabs(ui, &["Field", "Mono", "Levels"]) {
        1 => mono(ui, panel),
        2 => levels(ui, panel),
        _ => field(ui, panel),
    }
}

struct WidthCurve {
    ratio: f64,
    cutoff: Option<f64>,
    slope: usize,
    rate: f64,
}

impl WidthCurve {
    fn new(panel: &Panel<'_>, width: f64, cutoff: f64) -> Self {
        let width = width / 100.0;
        let ratio = if panel.value(9) >= 0.5 {
            (width.min(1.0) / (2.0 - width).clamp(1e-4, 1.0)).min(4.0)
        } else {
            width
        };
        Self {
            ratio,
            cutoff: (panel.value(5) >= 0.5).then_some(cutoff),
            slope: panel.value(10).round().clamp(0.0, 2.0) as usize,
            rate: panel.rate,
        }
    }

    fn at(&self, hz: f64) -> f64 {
        let Some(cutoff) = self.cutoff else {
            return self.ratio;
        };
        let pass = if self.slope == 0 {
            let pole = (-2.0 * PI * cutoff.min(self.rate * 0.49) / self.rate).exp();
            let sine = 2.0 * (PI * hz.min(self.rate * 0.499) / self.rate).sin();
            pole * sine / (1.0 - pole).hypot(pole.sqrt() * sine)
        } else {
            let warped = |hz: f64| (PI * hz.min(self.rate * 0.49) / self.rate).tan();
            let ratio = warped(cutoff) / warped(hz);
            1.0_f64.hypot(ratio * ratio).recip().powi(self.slope as i32)
        };
        self.ratio * pass
    }
}

struct ObservedBands<'a> {
    pan: &'a [f32],
    width: &'a [f32],
    level: &'a [f32],
    loudest: f32,
}

impl<'a> ObservedBands<'a> {
    fn read(scope: &'a [f32]) -> Option<Self> {
        let bands = scope.get(BAND_START..BAND_START + 4 * BANDS)?;
        if scope[33] <= 0.5 {
            return None;
        }
        let level = &bands[3 * BANDS..];
        let loudest = level.iter().copied().fold(-120.0, f32::max);
        Some(Self {
            pan: &bands[..BANDS],
            width: &bands[BANDS..2 * BANDS],
            level,
            loudest,
        })
    }

    fn audible(&self, i: usize, range_db: f32) -> bool {
        self.level[i] > -100.0
            && self.level[i] >= self.loudest - range_db
            && self.pan[i].is_finite()
            && self.width[i].is_finite()
    }
}

fn band_hz(i: usize) -> f64 {
    30.0 * (16_000.0_f64 / 30.0).powf((i as f64 + 0.5) / BANDS as f64)
}

fn drag_width(panel: &mut Panel<'_>, g: Gesture, rect: Rect) -> f64 {
    let width = panel.value(2).clamp(0.0, 400.0);
    let normalized = if width <= 100.0 {
        width / 200.0
    } else {
        0.5 + (width - 100.0) / 600.0
    };
    let moved = (normalized + movement(g.start.y - g.at.y, rect.height())).clamp(0.0, 1.0);
    let next = if moved <= 0.5 {
        moved * 200.0
    } else {
        100.0 + (moved - 0.5) * 600.0
    };
    panel.edit(g, 2, next)
}

fn movement(delta: f32, size: f32) -> f64 {
    0.6 * f64::from(delta / size.max(40.0))
}

fn field(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        116.0,
        "Stereo field · Drag sideways for balance or vertically for width · Double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(3.0);
    let mut width = panel.value(2);
    let mut balance = panel.value(1);
    panel.automation(ui, 2, &plot.response);
    if let Some(g) = plot.gesture {
        width = drag_width(panel, g, plot.rect);
        balance = panel.edit(
            g,
            1,
            balance + 2.0 * movement(g.at.x - g.start.x, plot.rect.width()),
        );
    }
    let curve = WidthCurve::new(panel, width, panel.value(4));
    let p = ui.painter().with_clip_rect(rect);
    let y = |i| egui::lerp(rect.y_range(), 1.0 - (i as f32 + 0.5) / BANDS as f32);
    let x = |pan: f32| egui::lerp(rect.x_range(), 0.5 + 0.5 * pan.clamp(-1.0, 1.0));
    let axis = role("TextAxis");
    for position in [-0.5, 0.0, 0.5] {
        p.vline(
            x(position),
            rect.y_range(),
            Stroke::new(
                1.0,
                if position == 0.0 {
                    role("BorderDefault")
                } else {
                    role("VizGrid")
                },
            ),
        );
    }
    for (hz, label) in [(100.0_f64, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
        let t = (hz / 30.0).ln() / (16_000.0_f64 / 30.0).ln();
        let y = egui::lerp(rect.y_range(), 1.0 - t as f32);
        p.hline(rect.x_range(), y, Stroke::new(1.0, role("VizGrid")));
        if rect.width() >= 140.0 {
            p.text(
                egui::pos2(rect.left() + 3.0, y),
                Align2::LEFT_BOTTOM,
                label,
                numeric(9.0),
                axis,
            );
        }
    }
    for side in [-1.0, 1.0] {
        let points: Vec<_> = (0..BANDS)
            .map(|i| {
                let ratio = curve.at(band_hz(i)) as f32;
                egui::pos2(x(side * ratio / 1.0_f32.hypot(ratio)), y(i))
            })
            .collect();
        dashed(&p, &points, role("BorderStrong"));
    }
    if let Some(bands) = ObservedBands::read(panel.scope) {
        let mut pan = Vec::with_capacity(BANDS);
        let dot = role("TextTertiary");
        for i in (0..BANDS).filter(|&i| bands.audible(i, 42.0)) {
            // UtilityViews.cs:88-89.
            let level = ((bands.level[i] - bands.loudest) / 42.0 + 1.0).clamp(0.15, 1.0);
            for side in [-1.0, 1.0] {
                p.circle_filled(
                    egui::pos2(x(bands.pan[i] + side * bands.width[i]), y(i)),
                    1.7,
                    dot.gamma_multiply_u8((40.0 + level * 190.0) as u8),
                );
            }
            let (sum, weight) = (i.saturating_sub(1)..=(i + 1).min(BANDS - 1))
                .filter(|&j| bands.audible(j, 42.0))
                .fold((0.0, 0.0), |(sum, weight), j| {
                    let power = 10.0_f32.powf((bands.level[j] - bands.loudest) / 10.0);
                    let weight_here = if j == i { 2.0 * power } else { power };
                    (sum + weight_here * bands.pan[j], weight + weight_here)
                });
            pan.push(egui::pos2(x(sum / weight), y(i)));
        }
        p.add(Shape::line(pan, Stroke::new(1.5, role("VizInk"))));
    }
    let font = numeric(9.0);
    p.text(
        rect.left_bottom(),
        Align2::LEFT_BOTTOM,
        "L",
        font.clone(),
        axis,
    );
    p.text(rect.right_bottom(), Align2::RIGHT_BOTTOM, "R", font, axis);
    p.circle_filled(
        egui::pos2(x(balance as f32), rect.bottom() - 3.0),
        2.5,
        role("Accent"),
    );
    let side = if balance < 0.0 { "L" } else { "R" };
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("Width {width:.0} %"));
        if balance.abs() < 0.005 {
            ui.label("Balance C");
        } else {
            ui.label(format!("Balance {side} {:.0} %", balance.abs() * 100.0));
        }
    });
    if let Some(correlation) = panel
        .scope
        .get(4)
        .copied()
        .filter(|corr| corr.is_finite() && panel.scope[1] > 1e-5)
    {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
        let p = ui.painter().with_clip_rect(rect);
        p.hline(
            rect.x_range(),
            rect.center().y,
            Stroke::new(3.0, role("Rule")),
        );
        p.line_segment(
            [rect.left_center(), rect.center()],
            Stroke::new(3.0, role("Warning").gamma_multiply_u8(0x8C)),
        );
        p.vline(
            rect.center().x,
            rect.y_range(),
            Stroke::new(1.0, role("TextTertiary")),
        );
        let color = if correlation < 0.0 {
            role("Danger")
        } else if correlation < 0.3 {
            role("Warning")
        } else {
            role("Success")
        };
        let x = egui::lerp(rect.x_range(), (correlation.clamp(-1.0, 1.0) + 1.0) / 2.0);
        p.vline(x, rect.y_range(), Stroke::new(3.0, color));
        ui.label(format!("Correlation {correlation:+.2}"));
    } else {
        ui.label("No live stereo reading");
    }
}

fn mono(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        116.0,
        "Width by frequency · Drag sideways for mono cutoff or vertically for width · Double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(3.0);
    let mut cutoff = panel.value(4);
    let mut width = panel.value(2);
    panel.automation(ui, 4, &plot.response);
    if let Some(g) = plot.gesture {
        let delta = g.at - g.start;
        cutoff = panel.edit(
            g,
            4,
            cutoff * 100.0_f64.powf(movement(delta.x, plot.rect.width())),
        );
        width = drag_width(panel, g, plot.rect);
    }
    let curve = WidthCurve::new(panel, width, cutoff);
    let x = |hz| egui::lerp(rect.x_range(), fraction(hz) as f32);
    let y = |ratio: f64| {
        let amount = if ratio <= 1.0 {
            ratio * 0.5
        } else {
            0.5 + ratio.min(4.0).log2() / 4.0
        };
        egui::lerp(rect.y_range(), 1.0 - amount as f32)
    };
    let p = ui.painter().with_clip_rect(rect);
    let grey = role("TextTertiary");
    for hz in [100.0, 1000.0, 10_000.0] {
        p.vline(x(hz), rect.y_range(), Stroke::new(1.0, role("VizGrid")));
    }
    for ratio in [0.5, 1.0, 2.0] {
        p.hline(
            rect.x_range(),
            y(ratio),
            Stroke::new(
                1.0,
                if ratio == 1.0 {
                    role("BorderDefault")
                } else {
                    role("VizGrid")
                },
            ),
        );
    }
    if let Some(hz) = curve.cutoff {
        let edge = x(hz);
        let shaded = Rect::from_min_max(rect.min, egui::pos2(edge, rect.bottom()));
        p.rect_filled(shaded, 0.0, grey.gamma_multiply_u8(0x1A));
        p.vline(
            edge,
            rect.y_range(),
            Stroke::new(1.0, grey.gamma_multiply_u8(0xB0)),
        );
        // NotaGraph.cs:139.
        p.circle_filled(
            egui::pos2(edge, y(curve.at(hz))),
            3.5,
            if plot.gesture.is_some() {
                role("Accent")
            } else {
                role("TextSecondary")
            },
        );
    }
    if let Some(bands) = ObservedBands::read(panel.scope) {
        let mut points = Vec::with_capacity(BANDS);
        for i in 0..BANDS {
            if bands.audible(i, 50.0) {
                let side = f64::from(bands.width[i]).clamp(0.0, 0.9999);
                let ratio = (side / (1.0 - side * side).sqrt()).min(4.0);
                points.push(egui::pos2(x(band_hz(i)), y(ratio)));
            } else {
                dashed(&p, &points, grey.gamma_multiply_u8(0x90));
                points.clear();
            }
        }
        dashed(&p, &points, grey.gamma_multiply_u8(0x90));
    }
    p.add(Shape::line(
        (0..=96)
            .map(|i| {
                let hz = frequency(f64::from(i) / 96.0);
                egui::pos2(x(hz), y(curve.at(hz)))
            })
            .collect(),
        Stroke::new(1.6, role("VizInk")),
    ));
    if rect.width() >= 140.0 {
        let font = numeric(9.0);
        p.text(
            rect.left_bottom(),
            Align2::LEFT_BOTTOM,
            "20 Hz",
            font.clone(),
            role("TextAxis"),
        );
        p.text(
            rect.right_bottom(),
            Align2::RIGHT_BOTTOM,
            "20 kHz",
            font,
            role("TextAxis"),
        );
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(if curve.cutoff.is_some() {
            format!("Mono below {cutoff:.0} Hz")
        } else {
            format!("Mono off · {cutoff:.0} Hz")
        });
        ui.label(format!("{} dB/oct", SLOPES[curve.slope]));
        ui.label(format!("Width {width:.0} %"));
    });
    ui.horizontal_wrapped(|ui| {
        for hz in [60, 120, 240] {
            let button = ui
                .selectable_label(
                    curve.cutoff.is_some() && (cutoff - f64::from(hz)).abs() < 0.5,
                    format!("{hz} Hz"),
                )
                .on_hover_text("Enable bass mono at this frequency");
            panel.automation(ui, 4, &button);
            if button.clicked() {
                panel.set(4, f64::from(hz));
                panel.set(5, 1.0);
            }
        }
    });
}

fn gain_match(
    ui: &mut Ui,
    scope: &[f32],
    mode: usize,
    target: Option<f32>,
) -> Option<ndms_effects::UtilityGain> {
    let gain = scope
        .get(..36)
        .filter(|s| s[24] == mode as f32)
        .and_then(|s| ndms_effects::UtilityGain::measured(target.unwrap_or(s[18]), s[35]));
    ui.add_enabled(gain.is_some(), egui::Button::new("Gain match"))
        .on_hover_text("Set Gain once using the last 3 s before Gain and Level match")
        .clicked()
        .then_some(gain)
        .flatten()
}

pub(in crate::devices_editor) fn master_gain_match(
    ui: &mut Ui,
    card: super::Card<'_>,
    observer: Option<&ndms_effects::EffectObserver>,
) -> Option<ndms_effects::UtilityGain> {
    let info = ndms_effects::builtin_parameters(4)?;
    let value = |index: usize| {
        let p = info[index];
        card.value["params"][index]
            .as_f64()
            .map_or(p.default, |v| v as f32)
            .clamp(p.minimum, p.maximum)
    };
    let mut header = [0.0; HEADER];
    let count = observer
        .filter(|_| card.value["bypassed"] != true)
        .map_or(0, |o| o.read_desktop_scope(&mut header));
    ui.horizontal_wrapped(|ui| {
        let gain = gain_match(
            ui,
            &header[..count],
            value(14).round() as usize,
            (value(12) >= 0.5).then(|| value(13)),
        );
        ui.label(format!("Gain {:+.1} dB", value(0)));
        gain
    })
    .inner
}

fn levels(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        116.0,
        "Input and output history · Drag vertically for target · Double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(3.0);
    let mut target = panel.value(13);
    panel.automation(ui, 13, &plot.response);
    if let Some(g) = plot.gesture {
        target = panel.edit(
            g,
            13,
            target + 36.0 * movement(g.start.y - g.at.y, plot.rect.height()),
        );
    }
    let mode = panel.value(14).round().clamp(0.0, 2.0) as usize;
    let (meter, unit, index) = [
        ("LUFS-S", "LUFS", 5),
        ("Peak", "dBFS", 9),
        ("RMS", "dBFS", 7),
    ][mode];
    let p = ui.painter().with_clip_rect(rect);
    let y = |db: f32| egui::lerp(rect.y_range(), (-db / 48.0).clamp(0.0, 1.0));
    for db in [0.0, -12.0, -24.0, -36.0, -48.0] {
        p.hline(rect.x_range(), y(db), Stroke::new(1.0, role("VizGrid")));
    }
    let target_mode = panel.value(12) >= 0.5;
    if target_mode {
        let target_y = y(target as f32);
        dashed(
            &p,
            &[
                egui::pos2(rect.left(), target_y),
                egui::pos2(rect.right(), target_y),
            ],
            role("TextTertiary"),
        );
    }
    let start = HEADER + 2 * mode * HISTORY;
    if let Some(pair) = panel.scope.get(start..start + 2 * HISTORY) {
        let input = role("TextTertiary").gamma_multiply_u8(0xA0);
        for (series, color) in pair.chunks_exact(HISTORY).zip([input, role("VizInk")]) {
            let mut points = Vec::with_capacity(HISTORY);
            for (i, &db) in series.iter().enumerate() {
                if db.is_finite() && db > -100.0 {
                    let x = egui::lerp(rect.x_range(), i as f32 / (HISTORY - 1) as f32);
                    points.push(egui::pos2(x, y(db)));
                } else if !points.is_empty() {
                    history_segment(&p, std::mem::take(&mut points), color);
                }
            }
            history_segment(&p, points, color);
        }
    }
    if rect.width() >= 90.0 {
        let font = numeric(9.0);
        p.text(
            rect.left_bottom(),
            Align2::LEFT_BOTTOM,
            "−8 s",
            font.clone(),
            role("TextAxis"),
        );
        p.text(
            rect.right_bottom(),
            Align2::RIGHT_BOTTOM,
            "Now",
            font,
            role("TextAxis"),
        );
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(meter);
        // UtilityViews.cs:315, UtilityDeviceBody.cs:407.
        let inks = [("In", role("TextSecondary")), ("Out", role("TextPrimary"))];
        for (offset, (name, color)) in inks.into_iter().enumerate() {
            let value = panel
                .scope
                .get(index + offset)
                .filter(|&&db| db.is_finite() && db > -119.0);
            let text = value.map_or_else(
                || format!("{name} —"),
                |db| format!("{name} {db:.1} {unit}"),
            );
            ui.colored_label(color, text);
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(if target_mode {
            format!("Target {target:.1} {unit}")
        } else {
            format!("Match input · Target {target:.1} {unit}")
        });
        if let Some(db) = panel
            .scope
            .get(11)
            .filter(|&&db| db.is_finite() && db > -119.0)
        {
            ui.label(format!("True peak {db:.1} dBTP"));
        }
    });
    let live = panel.observer.is_some() && panel.card.value["bypassed"] != true;
    ui.horizontal_wrapped(|ui| {
        // The Master chain offers the match above its card, in every tab.
        if panel.owner() != Some(ndms_session::TrackId::MASTER)
            && let Some(gain) = gain_match(
                ui,
                if live { panel.scope } else { &[] },
                mode,
                target_mode.then(|| panel.value(13) as f32),
            )
        {
            panel.set(0, f64::from(gain.db()));
        }
        if ui
            .button("Reset")
            .on_hover_text("Return Gain to 0 dB and reset meters")
            .clicked()
        {
            if live {
                panel.device_action(1, 0, 0.0);
            } else {
                panel.set(0, 0.0);
            }
        }
        ui.label(format!("Gain {:+.1} dB", panel.value(0)));
    });
    if live && let Some(s) = panel.scope.get(..18) {
        ui.horizontal_wrapped(|ui| {
            if s[16] > -119.0 && s[17] > -119.0 {
                ui.label(format!("Δ {:+.1} dB", s[17] - s[16]));
            }
            if panel.value(11) >= 0.5 {
                ui.label(format!("Level match {:+.1} dB", s[14]));
            }
            if panel.value(15) >= 0.5 {
                ui.label(format!("TP reduction {:.1} dB", s[15]));
            }
        });
    }
}

fn history_segment(p: &Painter, points: Vec<Pos2>, color: egui::Color32) {
    match points.as_slice() {
        [] => {}
        [point] => {
            p.circle_filled(*point, 1.5, color);
        }
        _ => {
            p.add(Shape::line(points, Stroke::new(1.4, color)));
        }
    }
}

fn dashed(p: &Painter, points: &[Pos2], color: egui::Color32) {
    if points.len() > 1 {
        p.extend(Shape::dashed_line(
            points,
            Stroke::new(1.0, color),
            3.0,
            3.0,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        self as panel, Card,
        tests::{button, drag, frame, plot, session},
    };
    use super::*;
    use crate::devices_editor::{parameters::parameters, tests as editor};
    use egui::{CentralPanel, Context, Event, FullOutput, RawInput};
    use ndms_effects::{Effect, EffectObserver, ProcessContext};
    use ndms_session::{Command, DeviceKind, ProjectSession};

    fn click(at: Pos2) -> Vec<Event> {
        vec![Event::PointerMoved(at), button(at, true), button(at, false)]
    }

    #[test]
    fn field_and_mono_drags_preview_and_apply_as_one_edit_each() {
        let ctx = editor::test_context();
        let mut song = session(4);
        let original = song.document().manifest().clone();
        let (first, _) = frame(&ctx, &song, vec![]);
        let rect = plot(&first);
        let start = rect.center();
        let end = start + egui::vec2(rect.width() / 4.0, -rect.height() / 4.0);
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [
            Command::SetDeviceParameter { index: 2, value: width, .. },
            Command::SetDeviceParameter { index: 1, value: balance, .. }
        ] if (*width - 190.0).abs() < 0.001 && (*balance - 0.3).abs() < 0.001),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        let (updated, _) = frame(&ctx, &song, vec![]);
        editor::text_position(&updated.shapes, "Width 190 %");
        editor::text_position(&updated.shapes, "Balance R 30 %");
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);

        frame(
            &ctx,
            &song,
            click(editor::text_position(&first.shapes, "Mono")),
        );
        let (mono, _) = frame(&ctx, &song, vec![]);
        let (_, edits) = frame(
            &ctx,
            &song,
            click(editor::text_position(&mono.shapes, "60 Hz")),
        );
        assert!(
            matches!(
                &edits[..],
                [
                    Command::SetDeviceParameter {
                        index: 4,
                        value: 60.0,
                        ..
                    },
                    Command::SetDeviceParameter {
                        index: 5,
                        value: 1.0,
                        ..
                    }
                ]
            ),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
        let before_drag = song.document().manifest().clone();
        let (mono, _) = frame(&ctx, &song, vec![]);
        let rect = plot(&mono);
        let start = rect.center();
        let end = start + egui::vec2(rect.width() / 2.0, 0.0);
        let changes = drag(&ctx, &song, start, end);
        assert!(
            matches!(&changes[..], [
            Command::SetDeviceParameter { index: 4, value, .. }
        ] if (*value - 238.864).abs() < 0.01),
            "{changes:?}"
        );
        song.apply(song.stamp(), &changes).unwrap();
        editor::text_position(&frame(&ctx, &song, vec![]).0.shapes, "Mono below 239 Hz");
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before_drag);
        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    }

    fn observed_frame(
        ctx: &Context,
        song: &ProjectSession,
        live: Option<&EffectObserver>,
        width: f32,
        events: Vec<Event>,
    ) -> FullOutput {
        let track = song.track_id(0).unwrap();
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let card = Card {
            id: song.device_id(track, DeviceKind::Audio, 0).unwrap(),
            stage: DeviceKind::Audio,
            slot: 0,
            value,
        };
        let params = parameters(card.stage, value, None).unwrap();
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 420.0))),
                time: Some(ctx.input(|input| input.time) + 0.1),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let mut commands = Vec::new();
                    panel::show(
                        ui,
                        card,
                        song,
                        &params,
                        &mut commands,
                        live.map(|o| (48_000.0, o)),
                        None,
                    );
                    assert!(commands.is_empty());
                    assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
                });
            },
        )
    }

    fn process(
        effect: &mut Effect,
        signal: impl Fn(f64) -> [f32; 2],
        blocks: u64,
    ) -> Vec<[f32; 2]> {
        let mut frames = vec![[0.0; 2]; 256];
        for block in 0..blocks {
            for (i, frame) in frames.iter_mut().enumerate() {
                *frame = signal((block * 256 + i as u64) as f64 / 48_000.0);
            }
            effect.process(
                &mut frames,
                ProcessContext {
                    start_frame: block * 256,
                    beat: 0.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
        }
        frames
    }

    #[test]
    fn bass_mono_response_matches_the_processed_side_signal() {
        for slope in 0..=2 {
            let mut effect = Effect::prepare(
                &serde_json::json!({"builtinKind":4,"params":[0,0,150,0,800,1,0,0,0,1,slope]}),
                48_000,
                256,
            )
            .unwrap();
            let hz = 375.0;
            let samples = process(
                &mut effect,
                |t| {
                    let wave = (2.0 * PI * hz * t).sin() as f32;
                    [wave, 0.0]
                },
                32,
            );
            let mut energy = [0.0_f64; 2];
            for [l, r] in samples {
                energy[0] += f64::from(l + r).powi(2);
                energy[1] += f64::from(l - r).powi(2);
            }
            let measured = (energy[1] / energy[0]).sqrt();
            let curve = WidthCurve {
                ratio: 2.0,
                cutoff: Some(800.0),
                slope,
                rate: 48_000.0,
            };
            assert!(
                (measured - curve.at(hz)).abs() < 0.001,
                "{slope} {measured} {}",
                curve.at(hz)
            );
        }
    }

    #[test]
    fn master_utility_card_matches_the_selected_insert_and_rejects_stale_clicks() {
        use crate::{Desktop, Workspace, playback::DeviceMeters, settings::Language};
        use ndms_project::{PreparedAudio, ProjectDocument};
        use serde_json::json;

        let ctx = editor::test_context();
        let mut app = Desktop::empty(None, vec![]);
        let clip = PreparedAudio::stage(
            std::sync::Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.25; 2]; 96_000],
            }),
            2,
        )
        .unwrap();
        let mut doc = ProjectDocument::new()
            .with_prepared_audio_asset(clip.clone())
            .unwrap();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = json!([{"type":0,"audioClips":[{"sample":clip.path(),"startBeat":0,"lengthFrames":96_000}]}]);
        manifest["master"] = json!({"devices":[{"builtinKind":3,"bypassed":true},
            {"builtinKind":4,"params":[3,0,100,0,120,0,0,0,0,0,0,0,1,-6.0206,1]}]});
        doc = doc.with_manifest(manifest).unwrap();
        app.workspace = Some(Workspace::new(doc, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        app.device_editor.device_meters = DeviceMeters::observe(
            &mut renderer,
            ndms_realtime::GraphStamp {
                generation: stamp.generation,
                revision: stamp.revision,
            },
        )
        .unwrap();
        let press = |app: &mut Desktop, name: &str| {
            let mut draw = |events| {
                ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(320.0, 600.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        CentralPanel::default().show(ctx, |ui| {
                            app.device_editor.show_master_chain(
                                ui,
                                &app.workspace.as_ref().unwrap().session,
                                Language::English,
                                &mut vec![],
                            );
                        });
                    },
                )
            };
            let pos = editor::text_position(&draw(vec![]).shapes, name);
            draw(click(pos));
            app.device_editor.effect_request.take()
        };
        assert!(press(&mut app, "Utility").is_none());
        assert!(press(&mut app, "Gain match").is_none());
        renderer.process(&mut vec![[0.0; 2]; 48_000]);
        let request = press(&mut app, "Gain match").unwrap();
        let stale = press(&mut app, "Gain match").unwrap();
        app.card_request(&ctx, request).unwrap();
        assert!(app.card_request(&ctx, stale).is_err());
        let session = &mut app.workspace.as_mut().unwrap().session;
        let after = session.document().manifest().clone();
        let master = &after["master"]["devices"];
        assert_eq!(master[0], before["master"]["devices"][0]);
        assert!((master[1]["params"][0].as_f64().unwrap() - 9.0309).abs() < 0.001);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }

    #[test]
    fn gain_match_reads_three_seconds_before_gain_and_is_one_saved_edit() {
        for (mode, to_target, amplitude, expected) in [
            (0, false, 0.25, 6.0206),
            (1, true, 0.5, 0.0),
            (2, true, 0.25, 6.0206),
            (2, true, 0.001, 24.0),
        ] {
            let ctx = editor::test_context();
            let mut song = session(4);
            let device = song
                .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
                .unwrap();
            let settings = [
                (0, 3.0),
                (2, if to_target { 100.0 } else { 50.0 }),
                (12, f64::from(to_target)),
                (13, -6.0206),
                (14, f64::from(mode)),
            ];
            song.apply(
                song.stamp(),
                &settings.map(|(index, value)| Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                }),
            )
            .unwrap();
            let original = song.document().manifest().clone();
            let mut effect =
                Effect::prepare(&original["tracks"][0]["devices"][0], 48_000, 256).unwrap();
            let observer = effect.enable_observation().unwrap();
            let press = |song: &ProjectSession, label| {
                let draw = |events| {
                    panel::tests::frame_with_request(
                        &ctx,
                        song,
                        events,
                        248.0,
                        Some((48_000.0, &observer)),
                    )
                };
                let at = editor::text_position(&draw(vec![]).0.shapes, label);
                draw(click(at))
            };
            press(&song, "Levels");
            assert!(press(&song, "Gain match").1.is_empty());
            process(&mut effect, |_| [0.0001; 2], 600);
            assert!(press(&song, "Gain match").1.is_empty());
            process(
                &mut effect,
                |t| {
                    let value = if mode == 0 {
                        amplitude * (2.0 * PI * 1000.0 * t).sin() as f32
                    } else if mode == 1 && t > 1.0 {
                        0.125
                    } else {
                        amplitude
                    };
                    [value, -value]
                },
                600,
            );
            let (_, edits, request) = press(&song, "Gain match");
            assert!(request.is_none());
            let (_, reset_edits, reset) = press(&song, "Reset");
            assert!(reset_edits.is_empty());
            assert!(matches!(reset, Some(panel::Request::DeviceAction(action)) if action.id == 1));
            assert!(
                matches!(edits.as_slice(), [Command::SetDeviceParameter { index: 0, value, .. }]
                if (*value - expected).abs() < 0.001),
                "{mode}: {edits:?}"
            );
            song.apply(song.stamp(), &edits).unwrap();
            let matched = song.document().manifest().clone();
            song.undo(song.stamp()).unwrap();
            assert_eq!(song.document().manifest(), &original);
            song.redo(song.stamp()).unwrap();
            assert_eq!(song.document().manifest(), &matched);
            let reopened = panel::tests::reopen(&song);
            let saved = &reopened.document().manifest()["tracks"][0]["devices"][0];
            assert_eq!(
                saved["params"],
                matched["tracks"][0]["devices"][0]["params"]
            );
            let mut restored = Effect::prepare(saved, 48_000, 256).unwrap();
            let frames = process(&mut restored, |_| [0.25, -0.25], 1);
            let out = if to_target {
                0.25 * 10_f32.powf(expected as f32 / 20.0)
            } else {
                0.25
            };
            assert!((frames[0][0] - out).abs() < 1e-4);
        }
    }

    #[test]
    fn levels_target_drag_and_peak_history_use_the_selected_meter() {
        let ctx = editor::test_context();
        let mut song = session(4);
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        song.apply(
            song.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 12,
                    value: 1.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 14,
                    value: 1.0,
                },
            ],
        )
        .unwrap();
        let (field, _) = frame(&ctx, &song, vec![]);
        frame(
            &ctx,
            &song,
            click(editor::text_position(&field.shapes, "Levels")),
        );
        let (levels, _) = frame(&ctx, &song, vec![]);
        let rect = plot(&levels);
        let start = rect.center();
        let end = start - egui::vec2(0.0, rect.height() / 4.0);
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [
            Command::SetDeviceParameter { index: 13, value, .. }
        ] if (*value + 8.6).abs() < 0.001),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();

        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut utility = Effect::prepare(value, 48_000, 256).unwrap();
        let observer = utility.enable_observation().unwrap();
        process(
            &mut utility,
            |t| {
                let wave = 0.25 * (2.0 * PI * 1000.0 * t).sin() as f32;
                [wave, wave]
            },
            64,
        );
        let live = observed_frame(&ctx, &song, Some(&observer), 330.0, vec![]);
        for label in ["Target -8.6 dBFS", "In -12.0 dBFS", "Out -12.0 dBFS"] {
            editor::text_position(&live.shapes, label);
        }
        // UtilityViews.cs:312.
        assert!(live.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Path(path)
                if path.stroke.color == egui::epaint::ColorMode::Solid(role("VizInk")) && path.points.len() >= 2)
        }));
    }

    #[test]
    fn short_observations_keep_the_authored_graphs_available() {
        let ctx = editor::test_context();
        for kind in [4, 16] {
            let song = session(kind);
            let track = song.track_id(0).unwrap();
            let value = &song.document().manifest()["tracks"][0]["devices"][0];
            let card = Card {
                id: song.device_id(track, DeviceKind::Audio, 0).unwrap(),
                stage: DeviceKind::Audio,
                slot: 0,
                value,
            };
            let params = parameters(card.stage, value, None).unwrap();
            let output = ctx.run(RawInput::default(), |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let mut commands = Vec::new();
                    let mut panel = Panel {
                        audition: crate::devices_editor::effect_panel::preview::Audition::insert(
                            &song, card.id,
                        ),
                        ctx: ui.ctx().clone(),
                        card,
                        stamp: song.stamp(),
                        params: &params,
                        info: ndms_effects::builtin_parameters(kind).unwrap(),
                        commands: &mut commands,
                        rate: 48_000.0,
                        scope: &[0.0; 5],
                        lfo: None,
                        session: &song,
                        observer: None,
                        request: None,
                    };
                    if kind == 4 {
                        super::mono(ui, &mut panel);
                    } else {
                        panel::eq3::show(ui, &mut panel);
                    }
                    assert!(commands.is_empty());
                });
            });
            plot(&output);
        }
    }

    #[test]
    fn narrow_cards_render_real_readback_and_survive_missing_scopes() {
        let ctx = editor::test_context();
        let song = session(4);
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut utility = Effect::prepare(value, 48_000, 256).unwrap();
        let observer = utility.enable_observation().unwrap();
        let blank = observed_frame(&ctx, &song, Some(&observer), 106.0, vec![]);
        editor::text_position(&blank.shapes, "No live stereo reading");
        process(
            &mut utility,
            |t| {
                let wave = 0.25 * (2.0 * PI * 1000.0 * t).sin() as f32;
                [wave, -wave]
            },
            64,
        );
        let live = observed_frame(&ctx, &song, Some(&observer), 106.0, vec![]);
        editor::text_position(&live.shapes, "Correlation -1.00");

        let ctx = editor::test_context();
        let song = session(16);
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut eq = Effect::prepare(value, 48_000, 256).unwrap();
        let observer = eq.enable_observation().unwrap();
        let blank = observed_frame(&ctx, &song, None, 106.0, vec![]);
        // SpectrumFill.cs:19.
        let has_spectrum = |out: &FullOutput| {
            out.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Path(path) if path.stroke.color == egui::epaint::ColorMode::Solid(role("TextSecondary").gamma_multiply_u8(0xB2)))
        })
        };
        assert!(!has_spectrum(&blank));
        process(
            &mut eq,
            |t| {
                let wave = 0.25 * (2.0 * PI * 1000.0 * t).sin() as f32;
                [wave, wave]
            },
            64,
        );
        assert!(has_spectrum(&observed_frame(
            &ctx,
            &song,
            Some(&observer),
            106.0,
            vec![]
        )));
    }
}
