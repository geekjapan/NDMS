// SPDX-License-Identifier: AGPL-3.0-only
// Compressor views follow Nota CompViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Sense, Shape, Stroke, StrokeKind, Ui};

use super::compact::{Controls, Scale};
use super::{Panel, fraction, frequency, physical::Dial, tabs};
use crate::devices_editor::filter_graph::spectrum_bands;
use crate::theme::role;

mod meter;

const HEADER: usize = 14;
const HISTORY: usize = 2048;
const KEY: usize = HEADER + 2 * HISTORY;

const CHARACTERS: [&str; 5] = ["Clean", "Glue", "Punch", "Opto", "FET"];
fn curve_view(ui: &mut Ui, panel: &mut Panel<'_>, readings: &mut meter::Readings) {
    if ui.available_width() >= 220.0 {
        ui.columns(2, |columns| {
            curve(&mut columns[0], panel);
            gain_history(&mut columns[1], readings, 116.0);
        });
    } else {
        curve(ui, panel);
        gain_history(ui, readings, 48.0);
    }
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let mut readings = meter::Readings::update(ui, panel);
    curve_view(ui, panel, &mut readings);
    readings.save(ui, panel);
    controls.segments(ui, panel, 12, "Character", &CHARACTERS);
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 0, ("Thresh dB", "db"), Scale::Native, 1);
        controls.number(ui, panel, 1, ("Ratio ∶1", "ratio"), Scale::Native, 1);
        controls.number(ui, panel, 3, ("Release ms", "ms"), Scale::Native, 0);
        controls.number(ui, panel, 6, ("Dry/wet %", "%"), Scale::Native, 0);
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let mut readings = meter::Readings::update(ui, panel);
    let tab = tabs(ui, &["Curve", "Motion", "Sidechain"]);
    let controls = Controls::new(panel);
    panel.columns(
        ui,
        |ui, panel| match tab {
            1 => {
                motion(ui, panel);
                panel.dials(
                    ui,
                    &[
                        Dial::new(2, "Attack"),
                        Dial::new(3, "Release"),
                        Dial::new(17, "Hold"),
                    ],
                );
            }
            2 => {
                key(ui, panel);
                panel.dials(
                    ui,
                    &[Dial::new(13, "HP"), Dial::new(14, "LP"), Dial::new(18, "Q")],
                );
            }
            _ => {
                curve_view(ui, panel, &mut readings);
                controls.segments(ui, panel, 12, "Character", &CHARACTERS);
                panel.dials(
                    ui,
                    &[
                        Dial::new(0, "Threshold"),
                        Dial::new(1, "Ratio"),
                        Dial::new(5, "Knee"),
                    ],
                );
            }
        },
        |ui, panel| {
            match tab {
                1 => {
                    ui.label(loc("Timing"));
                    controls.toggle(ui, panel, 9, "Auto-release");
                    panel.dials(ui, &[Dial::new(7, "Lookahead")]);
                }
                2 => {
                    ui.label(loc("Key"));
                    ui.horizontal_wrapped(|ui| {
                        controls.toggle(ui, panel, 19, "External key");
                        controls.toggle(ui, panel, 15, "Listen");
                    });
                    panel.dials(ui, &[Dial::new(16, "SC gain")]);
                }
                _ => {
                    ui.label(loc("Dynamics"));
                    controls.segments(ui, panel, 8, "Detection", &["Peak", "RMS", "Auto"]);
                    ui.horizontal_wrapped(|ui| {
                        controls.toggle(ui, panel, 10, "Auto gain");
                        controls.toggle(ui, panel, 20, "Stereo link");
                    });
                    panel.dials(ui, &[Dial::new(11, "Range")]);
                }
            }
            if let Some(header) = panel.scope.get(..HEADER) {
                if tab == 0 {
                    ui.label(format!(
                        "In {} dB · Out {} dB",
                        meter::level(header[2]),
                        meter::level(header[3])
                    ));
                }
                ui.label(format!("Reduction {} dB", meter::reduction(header[4])));
            }
            panel.dials(ui, &[Dial::new(6, "Dry/wet"), Dial::new(4, "Makeup")]);
        },
    );
    if panel.scope.len() >= HEADER {
        match tab {
            0 => {
                ui.label(readings.summary(panel.scope));
            }
            1 => {
                ui.label(format!("GR peak {} dB", meter::reduction(readings.peak())));
            }
            _ => {}
        }
    }
    readings.save(ui, panel);
}

// The dial's position may be logarithmic or reversed (Range). Assistive
// technology reads and sets the engineering units, including for step actions.
pub(super) fn accessible_value(
    ui: &Ui,
    field: &egui::Response,
    info: &ndms_effects::ParameterInfo,
    original: f64,
) -> Option<f64> {
    use egui::accesskit::{Action, ActionData};
    let lo = f64::from(info.minimum);
    let hi = f64::from(info.maximum);
    let step = (hi - lo) / 150.;
    let requested = ui.input(|input| {
        if !field.enabled() || !input.focused || input.key_pressed(egui::Key::Escape) {
            return None;
        }
        let steps = input.num_accesskit_action_requests(field.id, Action::Increment) as f64
            - input.num_accesskit_action_requests(field.id, Action::Decrement) as f64;
        input
            .accesskit_action_requests(field.id, Action::SetValue)
            .filter_map(|request| match request.data {
                Some(ActionData::NumericValue(v)) if v.is_finite() => Some(v),
                _ => None,
            })
            .last()
            .or_else(|| (steps != 0.).then_some(original + steps * step))
            .map(|v| v.clamp(lo, hi))
    });
    let current = requested.unwrap_or(original);
    ui.ctx().accesskit_node_builder(field.id, |node| {
        node.set_min_numeric_value(lo);
        node.set_max_numeric_value(hi);
        node.set_numeric_value(current);
        node.set_numeric_value_step(step);
        for (action, enabled) in [
            (Action::Increment, current < hi),
            (Action::Decrement, current > lo),
        ] {
            if enabled {
                node.add_action(action)
            } else {
                node.remove_action(action)
            }
        }
    });
    requested
}

fn reduction(input: f64, threshold: f64, ratio: f64, knee: f64, range: f64) -> f64 {
    let over = input - threshold;
    let slope = 1.0 - ratio.max(1.0).recip();
    let level = if knee > 0.01 && over.abs() < knee * 0.5 {
        (over + knee * 0.5).powi(2) / (2.0 * knee)
    } else {
        over.max(0.0)
    };
    (level * slope).min(range)
}

fn curve(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        116.0,
        "Drag ↔ threshold · ↕ ratio · double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let mut threshold = panel.value(0);
    let mut ratio = panel.value(1);
    if let Some(g) = plot.drag(ui) {
        let delta = g.at - g.start;
        threshold = panel.edit(g, 0, threshold + 60.0 * f64::from(delta.x / rect.width()));
        ratio = panel.edit(g, 1, ratio * (-f64::from(delta.y) / 40.0).exp2());
    }
    let (knee, range) = (panel.value(5), panel.value(11));
    let point = |db: f64| {
        let out = db - reduction(db, threshold, ratio, knee, range);
        egui::pos2(
            rect.right() + (db / 60.0) as f32 * rect.width(),
            rect.top() - (out / 60.0) as f32 * rect.height(),
        )
    };
    let p = ui.painter().with_clip_rect(plot.rect);
    for i in 1..4 {
        let t = i as f32 * 0.25;
        p.vline(
            egui::lerp(rect.x_range(), t),
            rect.y_range(),
            Stroke::new(1.0, role("VizGrid")),
        );
        p.hline(
            rect.x_range(),
            egui::lerp(rect.y_range(), t),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
    p.line_segment(
        [rect.left_bottom(), rect.right_top()],
        Stroke::new(1.0, role("BorderStrong")),
    );
    // CompViews.cs:139
    p.vline(
        point(threshold).x,
        rect.y_range(),
        Stroke::new(1.0, role("BorderDefault")),
    );
    p.add(Shape::line(
        (0..=80).map(|i| point(i as f64 * 0.75 - 60.0)).collect(),
        Stroke::new(1.8, role("VizInk")),
    ));
    // CompViews.cs:152
    let node = if plot.gesture.is_some() || plot.response.hovered() {
        "Accent"
    } else {
        "TextSecondary"
    };
    p.circle_filled(point(threshold), 4.0, role(node));
    if let Some(&peak) = panel.scope.get(5).filter(|&&peak| peak > 0.001) {
        p.circle_filled(
            point(20.0 * f64::from(peak.min(1.0)).log10()),
            2.5,
            role("TextPrimary"),
        );
    }
    ui.label(format!(
        "{threshold:.1} dB · {ratio:.1}∶1 · knee {knee:.1} dB"
    ));
    panel.pad_fields(ui, &plot, [0, 1]);
}

fn gain_history(ui: &mut Ui, readings: &mut meter::Readings, height: f32) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::click());
    if response.clicked()
        || (response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()))
    {
        readings.history.fill(0.);
    }
    response.on_hover_text(loc("Gain reduction history · Click to clear"));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter().with_clip_rect(rect);
    p.rect(
        rect,
        3,
        role("BgSunken"),
        Stroke::new(1.0, role("GraphBorder")),
        StrokeKind::Inside,
    );
    let area = rect.shrink(4.0);
    let peak = readings.peak();
    let scale = if peak > 18. {
        36.
    } else if peak > 9. {
        18.
    } else {
        12.
    };
    if peak > 0.05 {
        p.hline(
            area.x_range(),
            egui::lerp(area.y_range(), (peak / scale).min(1.)),
            Stroke::new(1., role("TextTertiary")),
        );
    }
    let history = &readings.history;
    let points = history
        .iter()
        .enumerate()
        .map(|(i, db)| {
            egui::pos2(
                egui::lerp(area.x_range(), i as f32 / (history.len() - 1) as f32),
                egui::lerp(area.y_range(), (db / scale).clamp(0.0, 1.0)),
            )
        })
        .collect();
    p.add(Shape::line(points, Stroke::new(1.5, role("VizInk"))));
    ui.label(loc("Gain reduction"));
}

fn motion(ui: &mut Ui, panel: &Panel<'_>) {
    let Some(history) = panel.scope.get(HEADER..KEY) else {
        ui.label(loc("No live envelope"));
        return;
    };
    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 108.0));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter().with_clip_rect(rect);
    let (input, reduction) = history.split_at(HISTORY);
    let window = meter::window(panel);
    let input = &input[HISTORY - window..];
    let reduction = &reduction[HISTORY - window..];
    let peak = reduction.iter().copied().fold(0., f32::max);
    let scale = if peak > 24. {
        48.
    } else if peak > 12. {
        24.
    } else if peak > 6. {
        12.
    } else {
        6.
    };
    let points = |data: &[f32], factor: f32| {
        data.iter()
            .enumerate()
            .map(|(i, &sample)| {
                let x = i as f32 / (window - 1) as f32;
                egui::pos2(
                    egui::lerp(rect.x_range(), x),
                    egui::lerp(rect.y_range(), (sample / factor).clamp(0.0, 1.0)),
                )
            })
            .collect()
    };
    // CompViews.cs:289
    p.add(Shape::line(
        points(input, -60.0),
        Stroke::new(1.3, role("TextTertiary")),
    ));
    p.hline(
        rect.x_range(),
        egui::lerp(rect.y_range(), panel.value(0) as f32 / -60.0),
        Stroke::new(1.0, role("BorderStrong")),
    );
    p.add(Shape::line(
        points(reduction, scale),
        Stroke::new(1.5, role("VizInk")),
    ));
    ui.label(format!(
        "{window} ms · Attack {:.1} ms · Release {:.0} ms",
        panel.scope[6], panel.scope[7]
    ));
    ui.label(meter::timing(reduction));
}

fn key(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        116.0,
        "Drag the closest cutoff · ↕ Q · double-click to reset cutoff",
    ) else {
        return;
    };
    let rect = plot.rect;
    let x = |hz| egui::lerp(rect.x_range(), fraction(hz) as f32);
    let y = |db: f64| egui::lerp(rect.y_range(), (-db / 90.0).clamp(0.0, 1.0) as f32);
    let mut cutoffs = [panel.value(13), panel.value(14)];
    let mut q = panel.value(18);
    // CompViews.cs:481
    let aim = plot.gesture.map(|g| g.start);
    let hot = aim
        .or_else(|| plot.response.hover_pos())
        .map(|at| usize::from((at.x - x(cutoffs[1])).abs() < (at.x - x(cutoffs[0])).abs()));
    if let Some(g) = plot.drag(ui) {
        let near =
            usize::from((g.start.x - x(cutoffs[1])).abs() < (g.start.x - x(cutoffs[0])).abs());
        let hz = frequency(f64::from((g.at.x - rect.left()) / rect.width()));
        cutoffs[near] = panel.edit(g, 13 + near, hz);
        let dy = g.start.y - g.at.y;
        if !g.reset && dy.abs() > 3.0 {
            q = panel.edit(g, 18, q * (f64::from(dy) / 50.0).exp2());
        }
    }
    let p = ui.painter().with_clip_rect(rect);
    let mut peak = String::new();
    if let Some(bands) = panel
        .scope
        .get(KEY..)
        .and_then(|key| spectrum_bands::<128>(panel.rate, key, frequency))
    {
        if let Some((i, _)) = bands.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) {
            let hz = frequency((i as f64 + 0.5) / bands.len() as f64);
            peak = format!(" · peak ≈{hz:.0} Hz");
        }
        p.add(Shape::line(
            bands
                .iter()
                .enumerate()
                .map(|(i, &db)| {
                    egui::pos2(
                        egui::lerp(rect.x_range(), (i as f32 + 0.5) / bands.len() as f32),
                        y(db.into()),
                    )
                })
                .collect(),
            Stroke::new(1.3, role("VizInk")),
        ));
    }
    let [hp, lp] = cutoffs;
    let response = (0..=96)
        .map(|i| {
            let t = i as f64 / 96.0;
            let hz = frequency(t);
            let gain = |r: f64| (1.0 - r * r).hypot(r / q).recip();
            let high = if hp > 20.5 { gain(hp / hz) } else { 1.0 };
            let low = if lp < 19999.0 { gain(hz / lp) } else { 1.0 };
            egui::pos2(
                egui::lerp(rect.x_range(), t as f32),
                y(20.0 * (high * low).max(1e-6).log10() - 6.0),
            )
        })
        .collect();
    // CompViews.cs:476-483
    p.add(Shape::line(
        response,
        Stroke::new(1.5, role("TextSecondary")),
    ));
    for (i, cutoff) in cutoffs.into_iter().enumerate() {
        let [line, node] = if hot == Some(i) {
            ["AccentBright", "Accent"].map(role)
        } else {
            ["BorderStrong", "TextSecondary"].map(role)
        };
        p.vline(x(cutoff), rect.y_range(), Stroke::new(1.0, line));
        p.circle_filled(egui::pos2(x(cutoff), y(-9.0)), 4.0, node);
    }
    ui.label(format!("HP {hp:.0} · LP {lp:.0} Hz · Q {q:.2}"));
    if panel.value(15) >= 0.5 {
        ui.colored_label(role("AccentBright"), "Key audible · program muted");
    } else if panel.scope.len() >= KEY {
        if panel.scope[5] <= 1.122e-5 {
            ui.label("Key silent");
        } else {
            let bpm = if panel.scope[9] > 1. {
                panel.scope[9]
            } else {
                120.
            };
            let rate = meter::hits(&panel.scope[HEADER + HISTORY..KEY]) as f32
                * (4. * 60000. / bpm)
                / HISTORY as f32;
            ui.label(format!(
                "Key {} dB{peak} · {rate:.1} triggers / bar",
                meter::level(panel.scope[5])
            ));
        }
    }
    let [low, high] = cutoffs.map(|freq| egui::pos2(x(freq), y(-9.)));
    let hit = ui.input(|i| i.pointer.interact_pos()).map(|p| {
        if (p.x - high.x).abs() < (p.x - low.x).abs() {
            2
        } else {
            0
        }
    });
    panel.handle_fields(
        ui,
        &plot,
        [(13, low), (18, low), (14, high), (18, high)],
        hit,
        2,
    );
}

#[test]
fn transfer_preserves_unity_soft_knee_and_limited_reduction() {
    assert_eq!(reduction(-36.0, -18.0, 4.0, 6.0, 48.0), 0.0);
    assert_eq!(reduction(-18.0, -18.0, 4.0, 6.0, 48.0), 0.5625);
    assert_eq!(reduction(-6.0, -18.0, 4.0, 0.0, 48.0), 9.0);
    assert_eq!(reduction(-6.0, -18.0, 4.0, 6.0, 5.0), 5.0);
    assert_eq!(reduction(-6.0, -18.0, 1.0, 6.0, 48.0), 0.0);
}

#[cfg(test)]
mod tests;
