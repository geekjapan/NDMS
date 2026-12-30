// SPDX-License-Identifier: AGPL-3.0-only
// Views follow Nota FlangerViews, PhaserViews and ChorusViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::f64::consts::{PI, TAU};

use eframe::egui::{self, Align2, Color32, FontId, Painter, Rect, Shape, Stroke, StrokeKind, Ui};

use super::{Panel, compact::Controls, fraction, frequency, kind};
use crate::theme::role;

mod controls;
pub(super) use controls::{Lfo, sections};

// FlangerViews.cs:156-157, PhaserViews.cs:167-168, ChorusViews.cs:47
fn voice_inks(chorus: bool) -> [Color32; 3] {
    let second = if chorus {
        "TextSecondary"
    } else {
        "TextTertiary"
    };
    ["VizInk", second, "TextTertiary"].map(role)
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    card(ui, panel, Some(controls));
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    card(ui, panel, None);
}

fn card(ui: &mut Ui, panel: &mut Panel<'_>, compact: Option<&Controls>) {
    match kind(panel.card) {
        Some(kind @ (23 | 24)) => controls::sweep(ui, panel, kind == 24, compact),
        Some(25) => controls::chorus(ui, panel, compact),
        _ => (),
    }
}

fn axis(p: &Painter, at: egui::Pos2, align: Align2, label: &str) {
    p.text(at, align, label, FontId::monospace(9.0), role("TextAxis"));
}

fn display_plot(ui: &mut Ui, height: f32) -> Option<Rect> {
    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), height));
    if rect.width() < 16.0 || !ui.is_rect_visible(rect) {
        return None;
    }
    ui.painter().rect(
        rect,
        3,
        role("BgSunken"),
        Stroke::new(1.0, role("GraphBorder")),
        StrokeKind::Inside,
    );
    Some(rect)
}

fn normalized(panel: &Panel<'_>, index: usize) -> f64 {
    panel.value(index).clamp(0.0, 1.0)
}

fn selector(value: f64, max: usize) -> usize {
    (value * max as f64).round() as usize
}

fn scope(panel: &Panel<'_>, slot: usize) -> Option<f64> {
    panel
        .scope
        .get(slot)
        .copied()
        .filter(|v| v.is_finite())
        .map(f64::from)
}

fn phase(panel: &Panel<'_>, slot: usize) -> Option<f64> {
    scope(panel, slot).filter(|v| (0.0..2.0).contains(v))
}

fn wave(shape: usize, position: f64) -> f64 {
    let f = position.rem_euclid(1.0);
    match shape {
        0 => (TAU * f).sin(),
        1 if f < 0.25 => 4.0 * f,
        1 if f < 0.75 => 2.0 - 4.0 * f,
        1 => 4.0 * f - 4.0,
        _ => 2.0 * (f + 0.5).rem_euclid(1.0) - 1.0,
    }
}

fn drag_delta(ui: &Ui, gesture: super::Gesture) -> egui::Vec2 {
    let fine = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command);
    (gesture.at - gesture.start) * if fine { 0.2 } else { 1.0 }
}

#[derive(Clone, Copy)]
enum Response {
    Comb,
    AllPass { rate: f64, stages: usize },
}

impl Response {
    fn lag(self, hz: f64, tap: f64) -> f64 {
        match self {
            Self::Comb => TAU * hz * tap * 0.001,
            Self::AllPass { rate, stages } => {
                let t = |f: f64| (PI * f.min(rate * 0.49999) / rate).tan();
                2.0 * stages as f64 * (t(hz) / t(tap)).atan()
            }
        }
    }

    fn notch_frequencies(self, tap: f64, negative: bool) -> impl Iterator<Item = f64> {
        let (first, end) = match self {
            Self::Comb if negative => (2, 3),
            Self::Comb => (1, 2),
            Self::AllPass { stages, .. } if negative => (2, stages),
            Self::AllPass { stages, .. } => (1, stages),
        };
        (first..end).step_by(2).map(move |k| match self {
            Self::Comb => 500.0 * k as f64 / tap,
            Self::AllPass { rate, stages } => {
                let t = (PI * tap.min(rate * 0.49999) / rate).tan();
                rate / PI * (t * (PI * k as f64 / (2.0 * stages as f64)).tan()).atan()
            }
        })
    }
}

fn magnitude_db(mix: f64, feedback: f64, lag: f64) -> f64 {
    let dry = (2.0 * (1.0 - mix)).min(1.0);
    let wet = (2.0 * mix).min(1.0);
    let mix_wet = if feedback < 0.0 { -wet } else { wet };
    // Combine the paths over the feedback denominator before taking the magnitude.
    let (sin, cos) = lag.sin_cos();
    let parallel = mix_wet - dry * feedback;
    let gain = (dry + parallel * cos).hypot(parallel * sin)
        / (1.0 - feedback * cos).hypot(feedback * sin)
        / (dry + wet);
    20.0 * gain.max(1e-4).log10()
}

fn response_layer(
    p: &Painter,
    rect: Rect,
    response: Response,
    tap: f64,
    mix: f64,
    feedback: f64,
    color: Color32,
) {
    let x = |hz| egui::lerp(rect.x_range(), fraction(hz) as f32);
    let y = |db: f64| egui::lerp(rect.y_range(), ((12.0 - db) / 48.0).clamp(0.0, 1.0) as f32);
    let db = |lag| magnitude_db(mix, feedback, lag);
    let n = (rect.width().ceil() as usize).clamp(64, 512);
    let mut bins: Vec<_> = (0..=n).map(|i| frequency(i as f64 / n as f64)).collect();
    if matches!(response, Response::AllPass { .. }) {
        bins.extend(
            response
                .notch_frequencies(tap, feedback < 0.0)
                .filter(|f| (20.0..20_000.0).contains(f)),
        );
        bins.sort_unstable_by(f64::total_cmp);
    }
    let stroke = Stroke::new(1.5, color);
    let curve = bins
        .iter()
        .enumerate()
        .map(|(i, &hz)| {
            let lag = response.lag(hz, tap);
            if matches!(response, Response::Comb)
                && let Some(&next) = bins.get(i + 1)
            {
                let end = response.lag(next, tap);
                let half_cycles = (lag / PI).ceil();
                if end - lag > 1.2 {
                    let mut min = db(lag).min(db(end));
                    let mut max = db(lag).max(db(end));
                    // A comb column's extrema are its endpoints or the enclosed multiples of π.
                    for k in [half_cycles, half_cycles + 1.0] {
                        if k * PI <= end {
                            let value = db(k * PI);
                            min = min.min(value);
                            max = max.max(value);
                        }
                    }
                    p.vline(x(hz), y(max)..=y(min), stroke);
                }
            }
            egui::pos2(x(hz), y(db(lag)))
        })
        .collect();
    p.add(Shape::line(curve, stroke));
    if mix > 0.0 {
        // FlangerViews.cs:152, PhaserViews.cs:193
        let ink = match response {
            Response::Comb => role("BorderStrong"),
            Response::AllPass { .. } => color,
        };
        for hz in response.notch_frequencies(tap, feedback < 0.0) {
            if (20.0..20_000.0).contains(&hz) {
                let bottom = if matches!(response, Response::Comb) {
                    rect.bottom()
                } else {
                    rect.top() + 6.0
                };
                p.vline(x(hz), rect.top()..=bottom, Stroke::new(1.0, ink));
            }
        }
    }
}

struct Readings {
    on: bool,
    inks: [&'static str; 2],
    rows: [(&'static str, String, f64, f64); 2],
}

impl Readings {
    fn show(self, ui: &mut Ui) {
        for ((label, value, low, high), color) in self.rows.into_iter().zip(self.inks.map(role)) {
            let text = if self.on { value.as_str() } else { "—" };
            ui.label(format!("{label} {text}"));
            let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 5.));
            let x = |v: f64| egui::lerp(rect.x_range(), v.clamp(0., 1.) as f32);
            let p = ui.painter_at(rect);
            p.hline(
                rect.x_range(),
                rect.center().y,
                Stroke::new(3., role("Groove")),
            );
            if self.on {
                p.hline(x(low)..=x(high), rect.center().y, Stroke::new(3., color));
            }
        }
    }
}

fn feedback_mode(phaser: bool, feedback: f64) -> &'static str {
    if feedback.abs() >= 0.85 {
        "resonant"
    } else if feedback <= -0.15 {
        "negative"
    } else if feedback >= 0.15 {
        "positive"
    } else if phaser {
        "clean"
    } else {
        "through"
    }
}

fn sweep(ui: &mut Ui, panel: &mut Panel<'_>, phaser: bool, hz: f64) -> Readings {
    let on = panel.card.value["bypassed"] != true;
    let label = if phaser {
        "All-pass response"
    } else {
        "Comb response"
    };
    ui.strong(label);
    let help = if phaser {
        "Drag horizontally for Center and vertically for Feedback. Double-click to reset."
    } else {
        "Drag horizontally for Delay and vertically for Feedback. Double-click to reset."
    };
    let plot = panel.plot(ui, 112.0, help);
    let mut base = normalized(panel, 1);
    let mut feedback = normalized(panel, 3);
    if let Some(plot) = &plot
        && let Some(g) = plot.drag(ui)
    {
        let delta = drag_delta(ui, g);
        let dx = f64::from(delta.x / plot.rect.width().max(120.0));
        let dy = f64::from(delta.y / plot.rect.height());
        let scale = if phaser {
            1.5
        } else {
            -1000.0_f64.ln() / 80.0_f64.ln()
        };
        base = panel.edit(g, 1, base + dx * scale);
        feedback = panel.edit(g, 3, feedback - dy);
    }
    let feedback = (feedback - 0.5) * 1.9;
    let rate_hz = panel.rate;
    let response = if phaser {
        base = 50.0 * 100.0_f64.powf(base);
        Response::AllPass {
            rate: rate_hz,
            stages: [2, 4, 6, 8, 12][selector(normalized(panel, 9), 4)],
        }
    } else {
        base = 0.1 * 80.0_f64.powf(base);
        Response::Comb
    };
    let depth = normalized(panel, 2);
    let waveform = selector(normalized(panel, 5), 2);
    let stereo = normalized(panel, 8) * 0.5;
    let value = |w: f64| {
        if phaser {
            (base * (3.0 * depth * w).exp2()).clamp(10.0_f64.min(rate_hz * 0.45), rate_hz * 0.45)
        } else {
            base * (1.0 + 0.92 * depth * w)
        }
    };
    let trace = |ch, position| value(wave(waveform, position + ch as f64 * stereo));
    let live = on
        .then(|| {
            scope(panel, 6).filter(|v| *v > 0.0)?;
            let head = phase(panel, 5)?;
            let taps = if plot.as_ref().is_some_and(|plot| plot.gesture.is_some()) {
                [trace(0, head), trace(1, head)]
            } else {
                [
                    scope(panel, 3).filter(|v| *v > 0.0)?,
                    scope(panel, 4).filter(|v| *v > 0.0)?,
                ]
            };
            Some((head, taps))
        })
        .flatten();
    let taps = live.map_or([base; 2], |(_, taps)| taps);
    let mix = normalized(panel, 4);
    let inks = voice_inks(false);
    if let Some(plot) = &plot {
        let rect = plot.rect.shrink(5.0);
        let p = ui.painter().with_clip_rect(plot.rect);
        let x = |hz| egui::lerp(rect.x_range(), fraction(hz) as f32);
        let zero = rect.top() + rect.height() / 4.0;
        // FlangerViews.cs:143
        p.hline(
            rect.x_range(),
            zero,
            Stroke::new(1.0, role("BorderDefault")),
        );
        if rect.width() >= 96.0 {
            for (hz, label) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
                p.vline(x(hz), rect.y_range(), Stroke::new(1.0, role("VizGrid")));
                axis(
                    &p,
                    egui::pos2(x(hz) + 3.0, rect.bottom()),
                    Align2::LEFT_BOTTOM,
                    label,
                );
            }
            axis(
                &p,
                egui::pos2(rect.left() + 2.0, zero),
                Align2::LEFT_BOTTOM,
                "0 dB",
            );
        }
        if on {
            if phaser && (20.0..20_000.0).contains(&taps[0]) {
                p.vline(
                    x(taps[0]),
                    rect.y_range(),
                    Stroke::new(1.0, role("BorderStrong")),
                );
            }
            for ch in (0..2).rev() {
                response_layer(&p, rect, response, taps[ch], mix, feedback, inks[ch]);
            }
        }
    }
    let amount = if phaser {
        format!("Center {base:.0} Hz")
    } else {
        format!("Delay {base:.2} ms")
    };
    ui.label(format!("{amount} · Feedback {:+.0}%", feedback * 100.0));
    if on {
        let mode = feedback_mode(phaser, feedback);
        let [l, r] = taps;
        ui.label(if phaser {
            format!("{mode} · L {l:.0} · R {r:.0} Hz")
        } else {
            format!("{mode} · L {l:.2} · R {r:.2} ms")
        });
    }
    let max = 2.0 * base;
    let map = |v| if phaser { fraction(v) } else { v / max };
    if let Some(rect) = display_plot(ui, 64.0) {
        timeline(
            ui,
            rect,
            if phaser { 24 } else { 23 },
            2,
            on,
            |ch, t| map(trace(ch, t)),
            live.map(|(head, taps)| (head, [map(taps[0]), map(taps[1]), 0.0])),
        );
        if phaser {
            timeline_labels(ui, rect, "20 Hz", "20 kHz");
        } else {
            timeline_labels(ui, rect, "0 ms", &format!("{max:.2} ms"));
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(inks[0], "L");
        ui.colored_label(inks[1], "R");
        ui.label(format!("{hz:.2} Hz · 2 × {:.2} s", hz.recip()));
        if !on {
            ui.label(loc("Bypassed"));
        }
    });
    if let Some(plot) = &plot {
        panel.pad_fields(ui, plot, [1, 3]);
    }
    let lag = if feedback < 0. { TAU } else { PI };
    let db = magnitude_db(mix, feedback, lag);
    let (notch, lo, hi) = if phaser {
        let first = response.notch_frequencies(taps[0], feedback < 0.).next();
        let span = (3. * depth).exp2();
        (first, base / span, base * span)
    } else {
        // With no wet signal the reference phase scan keeps its first bin.
        let factor = 1000. * if mix == 0. { 1. / 180. } else { lag / TAU };
        (
            Some(factor / taps[0]),
            factor / value(1.),
            factor / value(-1.),
        )
    };
    let notch = notch.map_or_else(|| "—".into(), |hz| format!("{hz:.0} Hz"));
    let null = format!("{db:.1} dB").replace('-', "−");
    Readings {
        on,
        inks: ["BorderStrong", "TextSecondary"],
        rows: [
            ("First L notch", notch, fraction(lo), fraction(hi)),
            ("Null", null, 0., -db / 36.),
        ],
    }
}

fn timeline(
    ui: &mut Ui,
    rect: Rect,
    kind: i32,
    voices: usize,
    on: bool,
    trace: impl Fn(usize, f64) -> f64,
    live: Option<(f64, [f64; 3])>,
) {
    let p = ui.painter().with_clip_rect(rect);
    let area = rect.shrink2(egui::vec2(4.0, 8.0));
    let point = |t: f64, v: f64| {
        egui::pos2(
            egui::lerp(area.x_range(), t as f32 / 2.0),
            egui::lerp(area.y_range(), (1.0 - v.clamp(0.0, 1.0)) as f32),
        )
    };
    let inks = voice_inks(kind == 25);
    // FlangerViews.cs:241,263-265, PhaserViews.cs:247,269-271, ChorusViews.cs:134-138,175-180
    let [cycle, now, first] = match kind {
        25 => ["GridBeat", "TextAxis", "Accent"],
        24 => ["GraphBorder", "TextTertiary", "Accent"],
        _ => ["GraphBorder", "TextTertiary", "VizInk"],
    }
    .map(role);
    p.vline(area.center().x, area.y_range(), Stroke::new(1.0, cycle));
    p.hline(
        area.x_range(),
        area.center().y,
        Stroke::new(1.0, role("BorderDefault")),
    );
    if !on {
        return;
    }
    for ch in (0..voices).rev() {
        p.add(Shape::line(
            (0..=256)
                .map(|i| {
                    let t = f64::from(i) / 128.0;
                    point(t, trace(ch, t))
                })
                .collect(),
            Stroke::new(1.4, inks[ch]),
        ));
    }
    if let Some((head, values)) = live {
        p.vline(point(head, 0.0).x, area.y_range(), Stroke::new(1.0, now));
        for ch in (0..voices).rev() {
            let at = point(head, values[ch]);
            p.circle_filled(at, 4.5, role("BgSunken"));
            p.circle_filled(at, 3.0, if ch == 0 { first } else { inks[ch] });
        }
    }
}

fn timeline_labels(ui: &Ui, rect: Rect, min: &str, max: &str) {
    if rect.width() >= 64.0 {
        let p = ui.painter().with_clip_rect(rect);
        axis(
            &p,
            rect.left_top() + egui::vec2(5.0, 2.0),
            Align2::LEFT_TOP,
            max,
        );
        axis(
            &p,
            rect.left_bottom() + egui::vec2(5.0, -2.0),
            Align2::LEFT_BOTTOM,
            min,
        );
    }
}

fn detune(depth_ms: f64, hz: f64, cos: f64) -> f64 {
    1200.0 * (1.0 - depth_ms * 0.001 * TAU * hz * cos).max(0.01).log2()
}

fn chorus(ui: &mut Ui, panel: &mut Panel<'_>, on: bool) -> Readings {
    let mode = selector(normalized(panel, 1), 2);
    let voices = if mode == 1 { 3 } else { 2 };
    let base = [8.0, 12.0, 3.0][mode];
    let offset = if mode == 1 {
        [0.0, 1.0 / 3.0, 2.0 / 3.0]
    } else {
        [0.0, 0.5 * normalized(panel, 4), 0.0]
    };
    let view = ui.id().with("voice units");
    let mut cents = ui.data(|d| d.get_temp::<bool>(view)).unwrap_or(mode == 2);
    ui.horizontal_wrapped(|ui| {
        ui.strong(loc("Voices"));
        for (value, label) in [(false, "Delay"), (true, "Detune")] {
            if ui.selectable_value(&mut cents, value, label).clicked() {
                ui.data_mut(|d| d.insert_temp(view, cents));
            }
        }
    });
    let plot = panel.plot(
        ui,
        112.0,
        "Drag vertically for Amount. Double-click to reset.",
    );
    let mut amount = normalized(panel, 6);
    if let Some(plot) = &plot
        && let Some(g) = plot.drag(ui)
    {
        let dy = drag_delta(ui, g).y;
        amount = panel.edit(g, 6, amount - f64::from(dy / plot.rect.height()));
    }
    let hz = controls::CHORUS.hz(panel);
    let depth = amount * [5.0, 6.0, 2.5][mode];
    let max_cents = detune(depth, hz, -1.0);
    let cents_range = (max_cents * 1.3).max(4.0);
    let map = |v| {
        if cents {
            0.5 + v / (2.0 * cents_range)
        } else {
            v / (2.0 * base)
        }
    };
    let trace = |voice: usize, t: f64| {
        let angle = TAU * (t + offset[voice]);
        if cents {
            detune(depth, hz, angle.cos())
        } else {
            base + depth * angle.sin()
        }
    };
    let live = on
        .then(|| {
            scope(panel, 10).filter(|v| *v > 0.0)?;
            if scope(panel, 19)? != voices as f64 || scope(panel, 20)? != mode as f64 {
                return None;
            }
            let head = phase(panel, 9)?;
            let mut values = [0.0; 3];
            for (voice, value) in values.iter_mut().enumerate().take(voices) {
                *value = if plot.as_ref().is_some_and(|plot| plot.gesture.is_some()) {
                    trace(voice, head)
                } else if cents {
                    scope(panel, 6 + voice)?
                } else {
                    scope(panel, 3 + voice).filter(|v| *v > 0.0)?
                };
            }
            Some((head, values.map(map)))
        })
        .flatten();
    if let Some(plot) = &plot {
        let rect = plot.rect;
        timeline(
            ui,
            rect,
            25,
            voices,
            on,
            |voice, t| map(trace(voice, t)),
            live,
        );
        let (min, max) = if cents {
            (
                format!("−{cents_range:.1} ct"),
                format!("+{cents_range:.1} ct"),
            )
        } else {
            ("0 ms".into(), format!("{:.1} ms", 2.0 * base))
        };
        timeline_labels(ui, rect, &min, &max);
    }
    ui.label(format!(
        "Amount {:.0}% · {:.2}–{:.2} ms · ±{max_cents:.1} ct",
        amount * 100.0,
        base - depth,
        base + depth
    ));
    ui.label(format!("{hz:.2} Hz · 2 × {:.2} s", hz.recip()));
    let width = normalized(panel, 8);
    let inks = voice_inks(true);
    if let Some(field) = display_plot(ui, 36.0) {
        let rect = field.shrink(5.0);
        let p = ui.painter().with_clip_rect(field);
        let center = rect.center();
        // ChorusViews.cs:207-209,227
        let line = Stroke::new(1.0, role("GraphBorder"));
        let off = role("TextDisabled");
        p.hline(rect.x_range(), center.y, line);
        p.vline(center.x, rect.y_range(), line);
        let spread = width as f32 * rect.width() * 0.38;
        let voice_sides: &[f32] = if voices == 3 {
            &[-1.0, 0.0, 1.0]
        } else {
            &[-1.0, 1.0]
        };
        for (voice, &side) in voice_sides.iter().enumerate().rev() {
            let cents = live.and_then(|(head, _)| {
                if plot.as_ref().is_some_and(|plot| plot.gesture.is_some()) {
                    Some(detune(depth, hz, (TAU * (head + offset[voice])).cos()))
                } else {
                    scope(panel, 6 + voice)
                }
            });
            let y = cents.unwrap_or(0.0) / cents_range;
            let at = egui::pos2(
                center.x + side * spread,
                center.y - y.clamp(-1.0, 1.0) as f32 * rect.height() * 0.45,
            );
            p.circle_filled(at, 3.0, if on { inks[voice] } else { off });
        }
        if rect.width() >= 64.0 {
            axis(&p, rect.left_center(), Align2::LEFT_BOTTOM, "L");
            axis(&p, rect.right_center(), Align2::RIGHT_BOTTOM, "R");
        }
    }
    ui.horizontal_wrapped(|ui| {
        for (voice, side) in if voices == 3 {
            &["L", "C", "R"][..]
        } else {
            &["L", "R"][..]
        }
        .iter()
        .enumerate()
        {
            ui.colored_label(inks[voice], *side);
        }
        ui.label(format!("Stereo width {:.0}%", width * 200.0));
        if !on {
            ui.label(loc("Bypassed"));
        }
    });
    if let Some(plot) = &plot {
        panel.pad_fields(ui, plot, [6]);
    }
    let lo = base - depth;
    let hi = base + depth;
    Readings {
        on,
        inks: ["VizInk", "BorderStrong"],
        rows: [
            ("Detune", format!("±{max_cents:.1} ct"), 0., max_cents / 60.),
            ("Delay", format!("{lo:.2}–{hi:.2} ms"), lo / 24., hi / 24.),
        ],
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod workflow;
