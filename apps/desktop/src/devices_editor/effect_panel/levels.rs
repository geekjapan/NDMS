// SPDX-License-Identifier: AGPL-3.0-only
// Graphs adapted from Nota CeilingViews and LevelViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::collections::VecDeque;

use eframe::egui::{self, Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, Ui};
use ndms_session::{Command, Stamp};

use super::{
    Panel,
    compact::{Controls, Scale},
    tabs,
};
use crate::devices_editor::parameters::graph_entry::{self, Edit, Field};
use crate::mixer::parse_parameter_quantity;
use crate::theme::{mix, role};

const HEIGHT: f32 = 132.0;
const CEILING_HEADER: usize = 40;
const LEVEL_CELLS: usize = 64;
const LOUDNESS_CELLS: usize = 120;
const LEVEL_END: usize = CEILING_HEADER + 7 * LEVEL_CELLS;
const LOUDNESS_END: usize = LEVEL_END + 3 * LOUDNESS_CELLS;
const LEVEL_SECONDS: f64 = 8.0;
const LEVEL_TICK: f64 = 1.0 / 60.0;

const CEILING_TARGETS: &[(i32, &str)] = &[
    (-23, "broadcast"),
    (-18, "audiobook"),
    (-16, "podcast"),
    (-14, "streaming"),
    (-11, "loud"),
    (-9, "club"),
    (-8, "very loud"),
];
const LEVEL_TARGETS: &[(i32, &str)] = &[
    (-9, "club"),
    (-11, "loud master"),
    (-14, "streaming"),
    (-16, "podcast, Apple"),
    (-18, "audiobook"),
    (-23, "EBU R128"),
    (-24, "ATSC A/85"),
    (-27, "cinema dialogue"),
];

enum Target {
    Ceiling,
    Level { reference: bool },
}

fn target_menu(ui: &mut Ui, panel: &mut Panel<'_>, mode: Target, target: f32) {
    let (index, standards, caption) = match mode {
        Target::Ceiling => (10, CEILING_TARGETS, format!("Target {target:.0} LUFS")),
        Target::Level { reference } => {
            let source = if reference { "Ref" } else { "Target" };
            (0, LEVEL_TARGETS, format!("{source} {target:.1} LUFS"))
        }
    };
    let reference = matches!(mode, Target::Level { reference: true });
    let response = egui::ComboBox::from_id_salt(("target-lufs", panel.stamp.revision))
        .selected_text(caption)
        .width(ui.available_width().min(200.0))
        .truncate()
        .height(310.0)
        .show_ui(ui, |ui| {
            for &(db, name) in standards {
                let selected = !reference && (target - db as f32).abs() < 0.05;
                if ui
                    .selectable_label(selected, format!("−{} LUFS · {name}", -db))
                    .clicked()
                {
                    if reference {
                        panel.commands.push(Command::SetDeviceSidechain {
                            device: panel.card.id,
                            source: None,
                        });
                    }
                    let value = match mode {
                        Target::Ceiling => f64::from(db),
                        Target::Level { .. } => f64::from(db + 36) / 36.0,
                    };
                    panel.set(index, value);
                    ui.close();
                }
            }
            if let Target::Level { .. } = mode
                && let Some(owner) = panel.owner()
            {
                ui.separator();
                if ui
                    .selectable_label(!reference, "Fixed target (no reference)")
                    .clicked()
                    && reference
                {
                    panel.commands.push(Command::SetDeviceSidechain {
                        device: panel.card.id,
                        source: None,
                    });
                    ui.close();
                }
                let routes = panel.session.sidechain_routes();
                let tracks = super::super::array(&panel.session.document().manifest()["tracks"]);
                for (i, row) in tracks.iter().enumerate() {
                    let Some(source) = panel.session.track_id(i).filter(|id| *id != owner) else {
                        continue;
                    };
                    let current = panel.card.value["sidechainSource"] == i
                        && panel.card.value["sidechainPart"].as_u64().is_none();
                    let available = routes.len() < ndms_session::SIDECHAIN_ROUTE_CAPACITY
                        || routes.contains(&(i, -1));
                    let label = format!("Match track · {}", super::super::track_name(row, i));
                    if ui
                        .add_enabled(available, egui::Button::selectable(current, label))
                        .clicked()
                        && !current
                    {
                        panel.commands.push(Command::SetDeviceSidechain {
                            device: panel.card.id,
                            source: Some(source),
                        });
                        ui.close();
                    }
                }
            }
        })
        .response;
    panel.automation(ui, index, &response);
}

fn ceiling_scope<'a>(panel: &Panel<'a>) -> &'a [f32] {
    panel
        .scope
        .get(..CEILING_HEADER)
        .filter(|scope| scope[20] > 0.0 && panel.card.value["bypassed"] != true)
        .map(|_| panel.scope)
        .unwrap_or_default()
}

const CHARACTERS: &[&str] = &["Clean", "Punch", "Glue"];

pub(super) fn small_ceiling(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let scope = ceiling_scope(panel);
    ceiling_level(ui, panel, scope, true);
    controls.segments(ui, panel, 4, "Character", CHARACTERS);
    ui.label(format!(
        "GR {} · S {}",
        readout(scope, 9, "dB"),
        readout(scope, 4, "LUFS")
    ));
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 1, ("Gain dB", "db"), Scale::Native, 1);
        controls.number(ui, panel, 0, ("Ceiling dB", "db"), Scale::Native, 1);
        let release = if panel.value(3) >= 0.5 {
            "Auto release ms"
        } else {
            "Release ms"
        };
        controls.number(ui, panel, 2, (release, "ms"), Scale::Native, 1);
    });
}

pub(super) fn ceiling(ui: &mut Ui, panel: &mut Panel<'_>) {
    let scope = ceiling_scope(panel);
    let controls = Controls::new(panel);
    match tabs(ui, &["Level", "Reduction", "Loudness"]) {
        1 => {
            ceiling_reduction(ui, panel, scope);
            toggle(ui, panel, &controls, 3, "Auto release");
        }
        2 => {
            ceiling_loudness(ui, panel, scope);
            ceiling_holds(ui, panel, scope, 1, "Reset loudness");
        }
        _ => {
            ceiling_level(ui, panel, scope, false);
            controls.segments(ui, panel, 4, "Character", CHARACTERS);
            ui.horizontal_wrapped(|ui| {
                toggle(ui, panel, &controls, 7, "True Peak");
                toggle(ui, panel, &controls, 8, "Delta");
            });
            ceiling_holds(ui, panel, scope, 0, "Reset peaks");
        }
    }
}

fn ceiling_holds(ui: &mut Ui, panel: &mut Panel<'_>, scope: &[f32], action: u32, label: &str) {
    ui.horizontal_wrapped(|ui| {
        let peak = format!("Held TP {}", readout(scope, 10, "dBTP"));
        if scope
            .get(10)
            .is_some_and(|tp| *tp > panel.value(0) as f32 + 0.05)
        {
            // CeilingDeviceBody.cs:404
            ui.colored_label(role("DangerBright"), peak);
        } else {
            ui.label(peak);
        }
        ui.label(format!("Max GR {}", readout(scope, 9, "dB")));
    });
    if ui
        .add_enabled(!scope.is_empty(), egui::Button::new(label))
        .clicked()
    {
        panel.device_action(action, 0, 0.0);
    }
}

fn toggle(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, index: usize, label: &str) {
    let mut on = panel.value(index) >= 0.5;
    let response = ui.checkbox(&mut on, label);
    controls.automation(ui, panel, index, &response, None);
    if response.changed() {
        panel.set(index, f64::from(on));
    }
}

fn graph(rect: Rect) -> Rect {
    Rect::from_min_max(
        rect.min + egui::vec2(5.0, 5.0),
        rect.max - egui::vec2(5.0, 18.0),
    )
}

fn y(rect: Rect, db: f32, lo: f32, hi: f32) -> f32 {
    egui::lerp(rect.y_range(), ((hi - db) / (hi - lo)).clamp(0.0, 1.0))
}

fn axis(p: &Painter, rect: Rect, seconds: &str) {
    for (x, align, label) in [
        (rect.left() + 5.0, Align2::LEFT_BOTTOM, seconds),
        (rect.right() - 5.0, Align2::RIGHT_BOTTOM, "now"),
    ] {
        p.text(
            egui::pos2(x, rect.bottom() - 3.0),
            align,
            label,
            FontId::monospace(10.0),
            role("TextAxis"),
        );
    }
}

fn time_grid(p: &Painter, rect: Rect) {
    for x in [0.25, 0.5, 0.75] {
        p.vline(
            egui::lerp(rect.x_range(), x),
            rect.y_range(),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
}

fn line(p: &Painter, rect: Rect, y: f32, color: Color32) {
    p.hline(rect.x_range(), y, Stroke::new(1.0, color));
}

fn dashed(p: &Painter, points: Vec<Pos2>, color: Color32) {
    if points.len() >= 2 {
        p.extend(Shape::dashed_line(
            &points,
            Stroke::new(1.0, color),
            4.0,
            3.0,
        ));
    }
}

fn dashed_line(p: &Painter, rect: Rect, y: f32, color: Color32) {
    dashed(
        p,
        vec![egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
        color,
    );
}

fn band(p: &Painter, rect: Rect, upper: f32, lower: f32, wash: u8) {
    p.rect_filled(
        Rect::from_x_y_ranges(rect.x_range(), upper..=lower),
        0.0,
        role("VizInk").gamma_multiply_u8(wash),
    );
}

fn column(p: &Painter, x: f32, width: f32, top: f32, bottom: f32, color: Color32) {
    if bottom > top {
        p.rect_filled(
            Rect::from_min_max(egui::pos2(x, top), egui::pos2(x + width, bottom)),
            0.0,
            color,
        );
    }
}

fn columns(rect: Rect) -> impl Iterator<Item = (f32, f32)> {
    let step = rect.width() / LEVEL_CELLS as f32;
    (0..LEVEL_CELLS).map(move |i| (rect.left() + i as f32 * step, step * 0.82))
}

fn legend(ui: &mut Ui, entries: &[(&str, Color32)]) {
    ui.horizontal_wrapped(|ui| {
        for &(label, color) in entries {
            ui.colored_label(color, label);
        }
    });
}

fn readout(scope: &[f32], index: usize, unit: &str) -> String {
    scope
        .get(index)
        .filter(|value| value.is_finite() && **value > -119.0)
        .map_or("—".into(), |value| format!("{value:.1} {unit}"))
}

fn ceiling_level(ui: &mut Ui, panel: &mut Panel<'_>, scope: &[f32], small: bool) {
    let Some(plot) = panel.plot(ui, HEIGHT, "Drag the ceiling line · double-click to reset")
    else {
        return;
    };
    let mut rect = graph(plot.rect);
    let strip = rect.bottom();
    rect.max.y -= 16.0;
    let history = scope.get(CEILING_HEADER..LEVEL_END);
    let peak = history
        .map(|values| values[..LEVEL_CELLS].iter().copied().fold(0.0, f32::max))
        .unwrap_or(0.0);
    let hi = ((peak / 6.0).ceil() * 6.0 + 6.0).clamp(6.0, 30.0);
    let hold = ui.id().with("ceiling-vertical-scale");
    let hi = if plot.gesture.is_some() || ui.input(|input| input.pointer.primary_down()) {
        ui.data(|d| d.get_temp::<(Stamp, f32)>(hold))
            .filter(|(stamp, _)| *stamp == panel.stamp)
            .map_or(hi, |(_, scale)| scale)
    } else {
        ui.data_mut(|d| d.insert_temp(hold, (panel.stamp, hi)));
        hi
    };
    let level_y = |db| y(rect, db, -36.0, hi);
    let mut ceiling = panel.value(0) as f32;
    let gesture = plot
        .drag(ui)
        .filter(|g| (g.start.y - level_y(ceiling)).abs() <= 5.0);
    if let Some(g) = gesture {
        let db = hi - (g.at.y - rect.top()) / rect.height() * (hi + 36.0);
        ceiling = panel.edit(g, 0, f64::from(db)) as f32;
    }
    let p = ui.painter().with_clip_rect(plot.rect);
    let cy = level_y(ceiling);
    time_grid(&p, rect);
    line(&p, rect, level_y(0.0), role("VizGrid"));
    if let Some(history) = history {
        // CeilingViews.cs:83-102
        let source = role("TextTertiary").gamma_multiply_u8(0x66);
        let [over, limited] = [role("Danger"), role("VizInk")];
        for (i, (x, width)) in columns(rect).enumerate() {
            let input = level_y(history[i]);
            let output = level_y(history[LEVEL_CELLS + i]);
            let gr = (history[2 * LEVEL_CELLS + i] / 12.0).clamp(0.0, 1.0);
            column(&p, x, width, input, rect.bottom(), source);
            column(&p, x, width, input, cy, over);
            column(&p, x, width, output, rect.bottom(), limited);
            column(
                &p,
                x,
                width,
                rect.bottom() + 3.0,
                rect.bottom() + 3.0 + gr * (strip - rect.bottom() - 4.0),
                limited,
            );
        }
    }
    line(&p, rect, rect.bottom(), role("GraphBorder"));
    let handle = role(if gesture.is_some() {
        "Accent"
    } else {
        "VizInk"
    });
    line(&p, rect, cy, handle);
    axis(&p, plot.rect, "−4 s");
    panel.pad_fields(ui, &plot, [0]);
    if small {
        return;
    }
    let unit = if panel.value(7) >= 0.5 {
        "dBTP"
    } else {
        "dBFS"
    };
    ui.label(format!("Ceiling {ceiling:.1} {unit}"));
    legend(
        ui,
        &[
            ("In", role("TextTertiary").gamma_multiply_u8(0x66)),
            ("Out", role("VizInk")),
            ("Over", role("DangerBright")),
            ("Reduction", role("VizInk")),
        ],
    );
    ui.label(format!(
        "In {} · Out {} · TP {}",
        readout(scope, 0, "dBFS"),
        readout(scope, 1, "dBFS"),
        readout(scope, 6, "dBTP")
    ));
    ui.label(format!(
        "Peak in {} · Peak out {}",
        readout(scope, 7, "dBFS"),
        readout(scope, 8, "dBFS")
    ));
    ui.label(format!(
        "S {} · I {}",
        readout(scope, 4, "LUFS"),
        readout(scope, 5, "LUFS")
    ));
    let window = if scope.get(23).is_some_and(|peak| *peak > -119.0) {
        format!(
            "in {} → out {}",
            readout(scope, 23, "dBFS"),
            readout(scope, 24, "dBFS")
        )
    } else {
        "no signal".into()
    };
    ui.label(format!("Window 4 s · {window}"));
    if let Some(over) = scope.get(13) {
        ui.weak(format!("Over ceiling {:.1}% · last 4 s", over * 100.0));
    }
}

fn ceiling_reduction(ui: &mut Ui, panel: &Panel<'_>, scope: &[f32]) {
    let Some(plot) = panel.plot(ui, HEIGHT, "Gain reduction · last 4 seconds") else {
        return;
    };
    let rect = graph(plot.rect);
    let p = ui.painter().with_clip_rect(plot.rect);
    let start = CEILING_HEADER + 2 * LEVEL_CELLS;
    let history = scope.get(start..start + 2 * LEVEL_CELLS);
    let maximum = history
        .map(|history| history[..LEVEL_CELLS].iter().copied().fold(0.0, f32::max))
        .unwrap_or(0.0);
    let scale = match maximum {
        ..=2.7 => 3.0,
        ..=5.5 => 6.0,
        ..=11.0 => 12.0,
        _ => 24.0,
    };
    let gr_y = |gr: f32| y(rect, -gr, -scale, 0.0);
    for fraction in [0.25, 0.5, 0.75] {
        line(&p, rect, gr_y(scale * fraction), role("VizGrid"));
    }
    if let Some(history) = history {
        let [clipped, reduced] = [role("TextTertiary"), role("VizInk")];
        for (i, (x, width)) in columns(rect).enumerate() {
            let color = if history[LEVEL_CELLS + i] > 0.5 {
                clipped
            } else {
                reduced
            };
            column(&p, x, width, rect.top(), gr_y(history[i]), color);
        }
    }
    if let Some(&mean) = scope
        .get(14)
        .filter(|&&mean| mean.is_finite() && mean > 0.05)
    {
        // CeilingViews.cs:172
        dashed_line(&p, rect, gr_y(mean), role("TextSecondary"));
    }
    axis(&p, plot.rect, "−4 s");
    legend(
        ui,
        &[
            ("GR", role("VizInk")),
            ("To the clip", role("TextTertiary")),
            ("Mean", role("TextSecondary")),
        ],
    );
    ui.label(format!(
        "0 to −{scale:.0} dB · Mean {}",
        readout(scope, 14, "dB")
    ));
    ui.label(format!(
        "Release {} · Latency {}",
        readout(scope, 16, "ms"),
        readout(scope, 22, "samples")
    ));
    if panel.value(8) >= 0.5 {
        ui.colored_label(role("AccentBright"), "Delta · input minus output");
    } else {
        let detector = if panel.value(7) >= 0.5 {
            "True peak ×4"
        } else {
            "Sample peak"
        };
        let source = if panel.card.value["sidechainSource"].as_u64().is_some() {
            "External key"
        } else {
            "Internal key"
        };
        ui.label(format!("{detector} · {source}"));
    }
    if let Some(clips) = scope.get(19) {
        if panel.value(3) >= 0.5 {
            ui.label(format!(
                "Release range {:.0}–{:.0} ms",
                scope[17], scope[18]
            ));
        }
        ui.weak(format!("Transients reaching clip {clips:.0}"));
    }
}

fn trace(p: &Painter, points: impl Iterator<Item = Option<Pos2>>, color: Color32, is_dashed: bool) {
    let mut line = Vec::new();
    for point in points.chain(std::iter::once(None)) {
        if let Some(pos) = point {
            line.push(pos);
        } else if line.len() >= 2 {
            if is_dashed {
                dashed(p, std::mem::take(&mut line), color);
            } else {
                p.add(Shape::line(
                    std::mem::take(&mut line),
                    Stroke::new(1.35, color),
                ));
            }
        } else {
            line.clear();
        }
    }
}

fn ceiling_loudness(ui: &mut Ui, panel: &mut Panel<'_>, scope: &[f32]) {
    let Some(plot) = panel.plot(
        ui,
        HEIGHT,
        "Drag the loudness target line · double-click to reset",
    ) else {
        return;
    };
    let rect = graph(plot.rect);
    let center = panel.value(10) as f32;
    let mut target = center;
    let loudness_y = |lufs| y(rect, lufs, center - 10.0, center + 10.0);
    let drag = plot
        .drag(ui)
        .filter(|g| (g.start.y - rect.center().y).abs() <= 5.0);
    if let Some(g) = drag {
        let next = target + (rect.center().y - g.at.y) * 20.0 / rect.height();
        target = panel.edit(g, 10, f64::from(next.round_ties_even())) as f32;
    }
    let p = ui.painter().with_clip_rect(plot.rect);
    time_grid(&p, rect);
    for delta in [-4.0, 4.0] {
        line(&p, rect, loudness_y(center + delta), role("VizGrid"));
    }
    band(
        &p,
        rect,
        loudness_y(target + 1.0),
        loudness_y(target - 1.0),
        0x14,
    );
    // CeilingViews.cs:227
    let handle = role(if drag.is_some() {
        "Accent"
    } else {
        "TextSecondary"
    });
    dashed_line(&p, rect, loudness_y(target), handle);
    if let Some(history) = scope.get(LEVEL_END..LOUDNESS_END) {
        let inks = [role("TextTertiary"), role("VizInk"), role("TextSecondary")];
        for (channel, color) in history.chunks_exact(LOUDNESS_CELLS).zip(inks) {
            trace(
                &p,
                channel.iter().enumerate().map(|(i, &sample)| {
                    (sample.is_finite() && sample > -69.0).then(|| {
                        let x = i as f32 / (LOUDNESS_CELLS - 1) as f32;
                        egui::pos2(egui::lerp(rect.x_range(), x), loudness_y(sample))
                    })
                }),
                color,
                false,
            );
        }
        let current = history[2 * LOUDNESS_CELLS - 1];
        if current.is_finite() && current > -69.0 {
            p.circle_filled(
                egui::pos2(rect.right(), loudness_y(current)),
                2.5,
                role("TextSecondary"),
            );
        }
    }
    axis(&p, plot.rect, "−60 s");
    target_menu(ui, panel, Target::Ceiling, target);
    legend(
        ui,
        &[
            ("M", role("TextTertiary")),
            ("S", role("VizInk")),
            ("I", role("TextSecondary")),
        ],
    );
    ui.label(format!(
        "M {} · S {} · I {}",
        readout(scope, 3, "LUFS"),
        readout(scope, 4, "LUFS"),
        readout(scope, 5, "LUFS")
    ));
    let measured = scope
        .get(5)
        .copied()
        .filter(|i| i.is_finite() && *i > -119.0);
    let plr = if measured.is_some() {
        readout(scope, 12, "dB")
    } else {
        "—".into()
    };
    ui.label(format!("LRA {} · PLR {plr}", readout(scope, 11, "LU")));
    if let Some(integrated) = measured {
        let difference = integrated - target;
        let verdict = if difference.abs() <= 1.0 {
            "On target"
        } else if difference > 0.0 {
            "Loud"
        } else {
            "Quiet"
        };
        // CeilingDeviceBody.cs:470
        ui.colored_label(
            role(if difference.abs() <= 1.0 {
                "Success"
            } else {
                "Warning"
            }),
            format!("{verdict} · {difference:+.1} LU from target"),
        );
    } else {
        ui.weak(loc("Measuring"));
    }
    panel.pad_fields(ui, &plot, [10]);
}

#[derive(Clone, Copy)]
struct LevelTick {
    time: f64,
    values: [f32; 3],
}

#[derive(Clone)]
struct LevelHistory {
    stamp: Stamp,
    ticks: VecDeque<LevelTick>,
}

impl LevelHistory {
    fn push(&mut self, time: f64, values: [f32; 3]) {
        if self
            .ticks
            .back()
            .is_some_and(|tick| time - tick.time < LEVEL_TICK - 1e-9)
        {
            return;
        }
        while self
            .ticks
            .front()
            .is_some_and(|tick| time - tick.time > LEVEL_SECONDS)
        {
            self.ticks.pop_front();
        }
        self.ticks.push_back(LevelTick { time, values });
    }
}

fn manual_value(db: f64, max: f64) -> f64 {
    0.5 + (db.clamp(-max, max) * 10.0).round_ties_even() / 480.0
}

fn level_action(ui: &mut Ui, panel: &mut Panel<'_>, scope: &[f32]) {
    let read = !scope.is_empty();
    if panel.value(2) >= 0.5 {
        if ui
            .add_enabled(read, egui::Button::new(loc("Reset")))
            .on_hover_text("Restart the loudness measurement")
            .clicked()
        {
            panel.device_action(0, 0, 0.0);
        }
    } else if ui
        .add_enabled(read && scope[18] > 0.5, egui::Button::new("Match"))
        .on_hover_text("Set the manual gain to match the measured input")
        .clicked()
    {
        let trim = (panel.value(3) - 0.5) * 24.0;
        let gain = f64::from(scope[3]) - f64::from(scope[9]) - trim;
        panel.set(9, manual_value(gain, panel.value(6) * 24.));
    }
}

fn gain_mode(ui: &mut Ui, panel: &mut Panel<'_>, level: Option<f64>) {
    let manual = panel.value(2) < 0.5;
    ui.horizontal_wrapped(|ui| {
        let button = ui.selectable_label(manual, loc("Manual"));
        panel.automation(ui, 2, &button);
        if button.clicked() && !manual {
            if let Some(level) = level {
                panel.set(9, manual_value(level, panel.value(6) * 24.));
            }
            panel.set(2, 0.0);
        }
        let button = ui.selectable_label(!manual, loc("Auto"));
        panel.automation(ui, 2, &button);
        if button.clicked() && manual {
            panel.set(2, 1.0);
        }
    });
}

pub(super) fn level(ui: &mut Ui, panel: &mut Panel<'_>) {
    let controls = Controls::new(panel);
    level_card(ui, panel, &controls, false);
}

pub(super) fn small_level(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    level_card(ui, panel, controls, true);
}

fn level_card(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, small: bool) {
    let scope = panel
        .scope
        .get(..21)
        .filter(|scope| scope[17] > 0.0 && scope.iter().all(|sample| sample.is_finite()))
        .unwrap_or_default();
    let reference = panel.card.value["sidechainSource"].as_u64().is_some();
    let bypassed = panel.card.value["bypassed"] == true;
    let manual_target = -36.0 + 36.0 * panel.value(0) as f32;
    let target = scope
        .get(7)
        .filter(|&&reference_lufs| reference && reference_lufs > -119.0)
        .map_or(manual_target, |_| scope[3]);
    let tab = if small {
        0
    } else {
        tabs(ui, &["Loudness", "Meters"])
    };
    let now = ui.input(|input| input.time);
    let id = ui.id().with(("level-history", panel.card.id));
    let read = !bypassed && !scope.is_empty();
    let scope = if read { scope } else { &[] };
    if !small {
        level_action(ui, panel, scope);
    }
    let history = ui.data_mut(|data| {
        if !read {
            data.remove::<LevelHistory>(id);
            return None;
        }
        let history = data.get_temp_mut_or_insert_with(id, || LevelHistory {
            stamp: panel.stamp,
            ticks: VecDeque::new(),
        });
        if history.stamp != panel.stamp {
            history.stamp = panel.stamp;
            history.ticks.clear();
        }
        history.push(now, [scope[2], scope[11], target]);
        (tab == 0).then(|| history.clone())
    });
    if tab == 0 {
        level_loudness(ui, panel, history.as_ref(), now, target, reference, small);
        if small {
            gain_mode(ui, panel, scope.get(12).copied().map(f64::from));
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(!reference, |ui| {
                    controls.number(
                        ui,
                        panel,
                        0,
                        ("Target LUFS", "lufs"),
                        Scale::Linear(36., -36.),
                        1,
                    );
                });
                controls.number(ui, panel, 3, ("Trim dB", "db"), Scale::Linear(24., -12.), 1);
                controls.number(ui, panel, 5, ("Window s", "s"), Scale::Log(0.4, 10.), 1);
                controls.number(
                    ui,
                    panel,
                    6,
                    ("Max gain dB", "db"),
                    Scale::Linear(24., 0.),
                    1,
                );
            });
            return;
        }
        controls.segments(ui, panel, 1, "Scale", &["Mom", "Short", "Integ"]);
        if bypassed {
            ui.label("Bypass");
        } else if !read || scope[18] < 0.5 {
            ui.label(loc("Waiting for signal"));
        } else {
            let status = if scope[15] > 0.5 {
                "Holding"
            } else if scope[19].abs() < 1.0 {
                "Locked ±1 LU"
            } else {
                "Tracking"
            };
            ui.label(format!(
                "{status} · In {} · Out {}",
                readout(scope, 9, "LUFS"),
                readout(scope, 10, "LUFS")
            ));
            ui.label(format!(
                "Correction {:+.1} dB · Δ {:+.1} LU",
                scope[12] - scope[13],
                scope[19]
            ));
            let peak = format!("TP {}", readout(scope, 5, "dBTP"));
            if panel.value(7) >= 0.5 && scope[5] > -6.0 + panel.value(8) as f32 * 6.0 + 0.05 {
                ui.colored_label(role("Danger"), peak);
            } else {
                ui.label(peak);
            }
        }
    } else {
        ui.label(
            [
                "Momentary · 400 ms",
                "Short-term · 3 s",
                "Integrated · gated",
            ][(panel.value(1) * 2.).round() as usize],
        );
        level_meters(ui, panel, scope, target);
        controls.segments(ui, panel, 4, "Response", &["Fast", "Slow"]);
        toggle(ui, panel, controls, 7, "True-peak safe");
    }
    if read && scope[18] >= 0.5 {
        let reason = if scope[15] > 0.5 {
            "Silence · holding"
        } else if panel.value(7) >= 0.5 && scope[20] > 0.3 {
            "Limited by true peak"
        } else if panel.value(2) < 0.5 {
            "Manual gain"
        } else {
            match scope[14].round() as i32 {
                1 => "Limited by max gain",
                2 => "Limited by max cut",
                _ if panel.value(4) >= 0.5 => "Auto · slow",
                _ => "Auto · fast",
            }
        };
        // AutoGainDeviceBody.cs:400
        let limited = (panel.value(7) >= 0.5 && scope[20] > 0.3)
            || (panel.value(2) >= 0.5 && scope[14].round() > 0.0);
        ui.colored_label(
            role(if limited { "Warning" } else { "TextTertiary" }),
            reason,
        );
    }
    correction(ui, panel, scope, bypassed);
}

fn correction(ui: &mut Ui, panel: &mut Panel<'_>, scope: &[f32], bypassed: bool) {
    let manual = panel.value(2) < 0.5;
    let max = panel.value(6) * 24.0;
    let level = scope.get(12).copied().map(f64::from);
    let gain = (panel.value(9) - 0.5) * 48.0;
    let mut db = if bypassed {
        0.0
    } else if manual {
        gain.clamp(-max, max)
    } else {
        level.map_or(0.0, |level| level - f64::from(scope[13]))
    };
    let width = ui.available_width();
    ui.horizontal_top(|ui| {
        let fader = ui
            .allocate_ui_with_layout(
                egui::vec2(18.0, 88.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let hint = "Manual · Drag ↕ · Option-click to type · Double-click to reset";
                    panel.plot(ui, 88.0, hint)
                },
            )
            .inner;
        let Some(plot) = fader else {
            return;
        };
        let editable = manual && !bypassed;
        if editable
            && !graph_entry::option_clicked(ui, &plot.response)
            && let Some(g) = plot.gesture
            && (g.reset || g.at.y != g.start.y)
        {
            let fine = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command);
            let delta = f64::from(g.start.y - g.at.y) / 140.0 * 2.0 * max;
            db = (panel.edit(
                g,
                9,
                manual_value(gain + delta * if fine { 0.1 } else { 1.0 }, max),
            ) - 0.5)
                * 48.0;
        }
        let bar = plot.rect.shrink(3.0);
        let zero = bar.center().y;
        let y = zero - (db / max.max(0.01)).clamp(-1.0, 1.0) as f32 * bar.height() / 2.0;
        // DeviceFaders.cs:23,43-48
        let ink = if bypassed {
            role("Well")
        } else if manual && plot.gesture.is_some() {
            mix(role("AccentSoft"), role("Accent"), 0.45)
        } else if manual {
            role("AccentSoft")
        } else {
            role("TextTertiary").gamma_multiply_u8(0x48)
        };
        let painter = ui.painter_at(plot.rect);
        painter.rect_filled(
            Rect::from_x_y_ranges(bar.x_range(), zero.min(y)..=zero.max(y)),
            1,
            ink,
        );
        painter.hline(bar.x_range(), zero, Stroke::new(1.0, role("BorderStrong")));
        if editable {
            painter.hline(plot.rect.x_range(), y, Stroke::new(2.0, role("Accent")));
            plot.response
                .clone()
                .on_hover_cursor(egui::CursorIcon::ResizeVertical);
        }
        ui.vertical(|ui| {
            gain_mode(ui, panel, level);
            if bypassed {
                // AutoGainDeviceBody.cs:253-255,395
                ui.colored_label(role("TextDisabled"), "Correction off");
            } else if manual {
                ui.label(format!("Gain {db:+.1} dB"));
            } else if level.is_some() {
                ui.label(format!("Applied {db:+.1} dB"));
            } else {
                ui.weak(loc("Applied —"));
            }
            ui.colored_label(role("TextDisabled"), format!("Max ±{max:.1} dB"));
        });
        if editable {
            let stamp = panel.stamp;
            let bounds = Rect::from_min_size(plot.rect.min, egui::vec2(width, plot.rect.height()));
            let field = Field {
                label: "Gain",
                center: bounds.center(),
                initial: format!("{gain:+.1} dB"),
            };
            let lanes = [Controls::new(panel).lane(panel, 9)];
            let changed = graph_entry::show_automated(
                ui,
                &plot.response,
                (panel.card.id, stamp),
                bounds,
                &[field],
                (Some(0), &lanes),
                |_, edit| {
                    let value = match edit {
                        Edit::Reset => Some(f64::from(panel.info[9].default)),
                        Edit::Type(text) => {
                            parse_parameter_quantity(text, "db").map(|v| 0.5 + v / 48.0)
                        }
                    };
                    let before = panel.commands.len();
                    if let Some(value) = value {
                        panel.set(9, value);
                    }
                    panel.commands.len() != before
                },
            );
            if let Some(owner) = changed {
                plot.carry_new_press(ui, stamp, owner);
            }
        }
    });
}

fn level_loudness(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    history: Option<&LevelHistory>,
    now: f64,
    target: f32,
    reference: bool,
    small: bool,
) {
    let label = if reference {
        "Reference track controls the target"
    } else {
        "Drag ↕ target · double-click to reset"
    };
    let Some(plot) = panel.plot(ui, HEIGHT, label) else {
        return;
    };
    let rect = graph(plot.rect);
    let p = ui.painter().with_clip_rect(plot.rect);
    let loudness_y = |lufs| y(rect, lufs, -40.0, 0.0);
    let mut target = target;
    let drag = plot.drag(ui).filter(|_| !reference);
    if let Some(g) = drag {
        let fine = ui.input(|input| {
            input.modifiers.shift || input.modifiers.ctrl || input.modifiers.command
        });
        let delta = f64::from((g.start.y - g.at.y) / (plot.rect.height() - 20.0).max(40.0));
        let next = panel.value(0) + delta * (40.0 / 36.0) * if fine { 0.2 } else { 1.0 };
        target = -36.0 + 36.0 * panel.edit(g, 0, next) as f32;
    }
    time_grid(&p, rect);
    for lufs in [-10.0, -20.0, -30.0] {
        let at = loudness_y(lufs);
        line(&p, rect, at, role("VizGrid"));
        if (at - loudness_y(target)).abs() > 9.0 {
            p.text(
                egui::pos2(rect.left() + 2.0, at),
                Align2::LEFT_TOP,
                format!("{lufs:.0}"),
                FontId::monospace(9.0),
                role("TextAxis"),
            );
        }
    }
    band(
        &p,
        rect,
        loudness_y(target + 1.0),
        loudness_y(target - 1.0),
        0x10,
    );
    let x = |time: f64| {
        egui::lerp(
            rect.x_range(),
            (1.0 - (now - time) / LEVEL_SECONDS).clamp(0.0, 1.0) as f32,
        )
    };
    if let Some(history) = history {
        // LevelViews.cs:140-145
        for (index, color) in [
            (0, role("TextTertiary")),
            (2, role("TextSecondary")),
            (1, role("VizInk")),
        ] {
            if index == 2 && (drag.is_some() || !reference) {
                continue;
            }
            let mut previous = None;
            let points = history.ticks.iter().flat_map(|tick| {
                let split = previous.is_some_and(|time| tick.time - time > 0.12);
                previous = Some(tick.time);
                let point = (tick.values[index] > -119.0)
                    .then(|| egui::pos2(x(tick.time), loudness_y(tick.values[index])));
                split
                    .then_some(None)
                    .into_iter()
                    .chain(std::iter::once(point))
            });
            trace(&p, points, color, index == 2);
        }
        if let Some(tick) = history.ticks.back().filter(|tick| tick.values[1] > -119.0) {
            p.circle_filled(
                egui::pos2(x(tick.time), loudness_y(tick.values[1])),
                2.5,
                role("VizInk"),
            );
        }
    }
    if !reference || history.is_none() {
        dashed_line(&p, rect, loudness_y(target), role("TextSecondary"));
    }
    axis(&p, plot.rect, "−8 s");
    if !small || reference {
        target_menu(ui, panel, Target::Level { reference }, target);
    }
    if !small {
        legend(
            ui,
            &[
                ("In", role("TextTertiary")),
                ("Out", role("VizInk")),
                ("Target", role("TextSecondary")),
            ],
        );
    }
    if !reference {
        panel.pad_fields(ui, &plot, [0]);
    }
}

fn level_meters(ui: &mut Ui, panel: &Panel<'_>, scope: &[f32], target: f32) {
    let max = (panel.value(6) as f32 * 24.0).max(0.01);
    let ceiling = -6.0 + panel.value(8) as f32 * 6.0;
    let safe = panel.value(7) >= 0.5;
    let live = |index: usize| scope.get(index).copied().filter(|value| *value > -119.0);
    let correction = live(12).zip(live(13)).map(|(gain, gr)| gain - gr);
    let rows = [
        ("In", live(9), "LUFS", -40.0, 0.0, Some(target)),
        ("Out", live(10), "LUFS", -40.0, 0.0, Some(target)),
        (
            "True peak",
            live(5),
            "dBTP",
            -40.0,
            0.0,
            safe.then_some(ceiling),
        ),
        ("Correction", correction, "dB", -max, max, Some(0.0)),
    ];
    for (name, value, unit, lo, hi, marker) in rows {
        let text = value.map_or("—".into(), |value| format!("{value:.1} {unit}"));
        ui.label(format!("{name} {text}"));
        let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 5.0));
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let p = ui.painter().with_clip_rect(rect);
        let x = |db: f32| egui::lerp(rect.x_range(), ((db - lo) / (hi - lo)).clamp(0.0, 1.0));
        p.rect_filled(rect, 2.0, role("Well"));
        if let Some(value) = value {
            let start = if hi > 0.0 { x(0.0) } else { rect.left() };
            // AutoGainDeviceBody.cs:412-418
            let color = match name {
                "True peak" if safe && value > ceiling + 0.05 => role("Danger"),
                "True peak" => role("TextSecondary"),
                "Out" => role("VizInk"),
                _ => role("TextTertiary"),
            };
            p.rect_filled(
                Rect::from_x_y_ranges(start.min(x(value))..=start.max(x(value)), rect.y_range()),
                2.0,
                color,
            );
        }
        if let Some(marker) = marker {
            p.vline(
                x(marker),
                rect.y_range(),
                Stroke::new(1.0, role("TextSecondary")),
            );
        }
    }
}

#[cfg(test)]
mod tests;
