// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ShutterViews and ShutterDeviceBody at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Pos2, Rect, Shape, Stroke, Ui};
use ndms_session::{AutomationLaneKey, AutomationTarget, Command, Stamp, TrackId};

mod graphs;

const THRESHOLD: usize = 0;
const RETURN: usize = 1;
const ATTACK: usize = 2;
const HOLD: usize = 3;
const RELEASE: usize = 4;
const FLOOR: usize = 5;
const LOOKAHEAD: usize = 6;
const MODE: usize = 7;
const HP: usize = 8;
const LP: usize = 9;
const LISTEN: usize = 10;
const SHAPE: usize = 11;
const RETRIGGER: usize = 12;
const FILTER: usize = 13;
const PEAK_HOLD: usize = 14;
const EXTERNAL: usize = 15;

use super::{Panel, tabs};
use crate::theme::{GRID, INK, LINE, MUTED, SOLO};

const TARGET: usize = 16;
const RATE: usize = 17;
const DEPTH: usize = 18;
const SYNC: usize = 19;
const SMOOTH: usize = 20;
const SWING: usize = 21;
const STEPS: usize = 22;
const LEVELS: usize = 23;
const MIDI_RETRIGGER: usize = 24;
const GATED: usize = 25;
const COMPLEXITY: usize = 26;
const FIRST_STEP: usize = 28;
const VIEW: usize = 60;
const MAX_STEPS: usize = 32;
const PATTERN_SCOPE: usize = 408;
const SCOPE_LEN: usize = PATTERN_SCOPE + 8;

#[derive(Clone, Copy)]
enum Tool {
    Draw,
    Line,
    Erase,
    Flip,
}

#[derive(Clone)]
struct PatternStroke {
    stamp: Stamp,
    origin: Pos2,
    tool: Tool,
    steps: [f32; MAX_STEPS],
}

pub(in super::super) fn preferred_width(value: &serde_json::Value) -> f32 {
    if small_view(value) { 260.0 } else { 700.0 }
}

fn small_view(value: &serde_json::Value) -> bool {
    value["params"][VIEW]
        .as_f64()
        .is_some_and(|view| view >= 0.5)
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>, modular_small: Option<bool>) {
    let small = modular_small.unwrap_or_else(|| small_view(panel.card.value));
    ui.set_width(ui.available_width().min(if small { 260.0 } else { 700.0 }));
    if modular_small.is_none() {
        ui.horizontal(|ui| {
            for (selected, title, tip) in [
                (true, "S", "Small Shutter view"),
                (false, "L", "Large Shutter view"),
            ] {
                if ui
                    .selectable_label(selected == small, title)
                    .on_hover_text(tip)
                    .clicked()
                {
                    panel.set(VIEW, f64::from(selected));
                }
            }
        });
    }

    let controls = Controls {
        track: (0..super::super::array(&panel.session.document().manifest()["tracks"]).len())
            .find_map(|index| {
                (panel
                    .session
                    .device_id_at_track_index(index, panel.card.stage, panel.card.slot)
                    == Some(panel.card.id))
                .then(|| panel.session.track_id(index))
                .flatten()
            }),
    };

    if small {
        graphs::signal(ui, panel, 86.0);
        ui.horizontal_wrapped(|ui| controls.mode(ui, panel));
        if ui.available_width() >= 225.0 {
            ui.columns(2, |columns| {
                for (column, indices) in columns
                    .iter_mut()
                    .zip([[THRESHOLD, RELEASE], [ATTACK, FLOOR]])
                {
                    for index in indices {
                        controls.number(column, panel, index);
                    }
                }
            });
        } else {
            for index in [THRESHOLD, ATTACK, RELEASE, FLOOR] {
                controls.number(ui, panel, index);
            }
        }
        return;
    }

    match tabs(ui, &["Signal", "Envelope", "Sidechain", "Pattern"]) {
        1 => {
            graphs::envelope(ui, panel);
            controls_row(ui, |ui| {
                for index in [ATTACK, HOLD, RELEASE] {
                    controls.number(ui, panel, index);
                }
                controls.choice(ui, panel, SHAPE, "Shape", &["Linear", "Log", "Snap"]);
                controls.toggle(ui, panel, RETRIGGER, "Retrigger");
            });
        }
        2 => {
            graphs::sidechain(ui, panel);
            controls_row(ui, |ui| {
                for index in [HP, LP] {
                    controls.number(ui, panel, index);
                }
                controls.toggle(ui, panel, FILTER, "Detector filter");
                controls.toggle(ui, panel, LISTEN, "Listen");
                controls.toggle(ui, panel, EXTERNAL, "External key");
            });
            controls.key(ui, panel);
        }
        3 => pattern(ui, panel, &controls),
        _ => {
            graphs::signal(ui, panel, 120.0);
            let freeze_id = graphs::freeze_id(ui);
            controls_row(ui, |ui| {
                controls.choice(ui, panel, LOOKAHEAD, "Lookahead", &["0 ms", "1 ms", "5 ms"]);
                controls.toggle(ui, panel, PEAK_HOLD, "Peak hold");
                graphs::signal_actions(ui, panel, freeze_id);
            });
            graphs::meters(ui, panel);
        }
    }
    controls_row(ui, |ui| {
        controls.mode(ui, panel);
        for index in [FLOOR, THRESHOLD, RETURN] {
            controls.number(ui, panel, index);
        }
    });
}

fn controls_row(ui: &mut Ui, draw: impl FnOnce(&mut Ui)) {
    if ui.available_width() < 225.0 {
        ui.vertical(draw);
    } else {
        ui.horizontal_wrapped(draw);
    }
}

struct Controls {
    track: Option<TrackId>,
}

impl Controls {
    fn mode(&self, ui: &mut Ui, panel: &mut Panel<'_>) {
        let current = panel.value(MODE) >= 0.5;
        for (duck, name) in [(false, "Gate"), (true, "Duck")] {
            let response = ui.selectable_label(duck == current, name);
            self.automation(ui, panel, MODE, &response);
            if response.clicked() {
                panel.set(MODE, f64::from(duck));
            }
        }
    }

    fn toggle(&self, ui: &mut Ui, panel: &mut Panel<'_>, index: usize, name: &str) {
        let mut value = panel.value(index) >= 0.5;
        let response = ui.checkbox(&mut value, name);
        self.automation(ui, panel, index, &response);
        if response.changed() {
            panel.set(index, f64::from(value));
        }
    }

    fn choice(
        &self,
        ui: &mut Ui,
        panel: &mut Panel<'_>,
        index: usize,
        name: &str,
        options: &[&str],
    ) -> Option<usize> {
        let last = options.len() - 1;
        let current = (panel.value(index) * last as f64).round() as usize;
        let mut selected = current;
        let response = ui
            .push_id(index, |ui| {
                let draw = |ui: &mut Ui| {
                    let label = ui.label(name);
                    egui::ComboBox::from_id_salt("choice")
                        .width(ui.available_width().min(72.0))
                        .truncate()
                        .show_index(ui, &mut selected, options.len(), |i| options[i])
                        .labelled_by(label.id)
                };
                if ui.available_width() < 134.0 {
                    ui.vertical(draw).inner
                } else {
                    ui.horizontal(draw).inner
                }
            })
            .inner;
        self.automation(ui, panel, index, &response);
        if current != selected {
            panel.set(index, selected as f64 / last as f64);
            Some(selected)
        } else {
            None
        }
    }

    fn number(&self, ui: &mut Ui, panel: &mut Panel<'_>, index: usize) {
        let (title, min, max, logarithmic, decimals) = match index {
            THRESHOLD => ("Threshold dB", -70.0, 0.0, false, 1),
            RETURN => ("Return dB", 0.0, 24.0, false, 1),
            ATTACK => ("Attack ms", 0.01, 100.0, true, 2),
            HOLD => ("Hold ms", 0.1, 500.0, true, 2),
            RELEASE => ("Release ms", 1.0, 2000.0, true, 1),
            FLOOR => ("Floor dB", -120.0, 0.0, false, 1),
            HP => ("HP Hz", 20.0, 2000.0, true, 0),
            LP => ("LP Hz", 200.0, 20000.0, true, 0),
            DEPTH => ("Depth %", 0.0, 100.0, false, 0),
            SMOOTH => ("Smooth %", 0.0, 100.0, false, 0),
            SWING => ("Swing %", 0.0, 75.0, false, 0),
            COMPLEXITY => ("Complexity %", 0.0, 100.0, false, 0),
            _ => unreachable!(),
        };
        let raw = panel.value(index);
        let normal = |value: f64| {
            if logarithmic {
                (value / min).ln() / (max / min).ln()
            } else if index == FLOOR {
                ((value + 70.0) / 70.0).max(0.0)
            } else {
                (value - min) / (max - min)
            }
        };
        let original = if logarithmic {
            exp(raw, min, max)
        } else if index == FLOOR {
            if raw <= 0.001 {
                -120.0
            } else {
                threshold_db(raw)
            }
        } else {
            egui::lerp(min..=max, raw)
        };
        ui.horizontal(|ui| {
            let scope = crate::devices_editor::parameters::focus::Scope::new(
                ui,
                panel.card.id,
                panel.stamp,
            );
            let nav = scope.before_number(ui, ui.id().with(("shutter-number", index)));
            let before = panel.commands.len();
            let unit = if logarithmic && matches!(index, HP | LP) {
                "hz"
            } else if logarithmic {
                "ms"
            } else if title.ends_with('%') {
                "%"
            } else {
                "db"
            };
            let (commit, response, touch) = crate::mixer::number_response_with_unit(
                ui,
                original,
                min..=max,
                (max - min) / 250.0,
                decimals,
                title,
                Some(unit),
            );
            let label = ui.add(egui::Label::new(title).truncate());
            let response = response.labelled_by(label.id);
            let response = if index == FLOOR {
                response.on_hover_text("−120 dB represents silence")
            } else {
                response
            };
            self.automation(ui, panel, index, &response);
            if let Some((value, released)) = touch {
                record_touch(ui, panel, index, normal(value), released);
            }
            if let Some(value) = commit {
                panel.set(index, normal(value));
            }
            scope.after_number(ui, nav, &response, panel.commands.len() != before, || {
                format!("{original:.decimals$}")
            });
        });
    }

    fn automation(&self, ui: &Ui, panel: &Panel<'_>, index: usize, response: &egui::Response) {
        super::super::parameters::cv_control(ui, response, index);
        if let Some(track) = self.track {
            crate::control_automation::Control {
                session: panel.session,
                track: Some(track),
                key: AutomationLaneKey(2, panel.card.slot as i64, index as i64),
                target: AutomationTarget::Device {
                    device: panel.card.id,
                    param: index,
                },
                reset: Command::SetDeviceParameter {
                    device: panel.card.id,
                    index,
                    value: f64::from(panel.info[index].default),
                },
            }
            .show(ui, response);
        }
    }

    fn key(&self, ui: &mut Ui, panel: &mut Panel<'_>) {
        let Some(track) = self.track else { return };
        let label = ui.label(crate::settings::loc("Sidechain source"));
        let device = panel.card.id;
        if let Some(edit) = super::super::sidechain::effect(
            ui,
            panel.session,
            track,
            device,
            panel.card.slot,
            panel.card.value,
            (label.id, "Internal"),
        ) {
            let external = match &edit {
                Command::SetDeviceSidechain { source, .. }
                | Command::SetTrackSidechain {
                    source,
                    tap_pre: None,
                    ..
                } => Some(source.is_some()),
                _ => None,
            };
            panel.commands.push(edit);
            if let Some(external) = external {
                panel.set(EXTERNAL, f64::from(external));
            }
        }
    }
}

fn record_touch(ui: &Ui, panel: &Panel<'_>, index: usize, value: f64, released: bool) {
    crate::record::parameters::touch(
        ui.ctx(),
        panel.stamp,
        Command::SetDeviceParameter {
            device: panel.card.id,
            index,
            value: value.clamp(0.0, 1.0),
        },
        released,
    );
}

fn exp(value: f64, low: f64, high: f64) -> f64 {
    low * (high / low).powf(value)
}

fn threshold_db(value: f64) -> f64 {
    -70.0 + value * 70.0
}

fn pattern(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let tool = [Tool::Draw, Tool::Line, Tool::Erase, Tool::Flip][ui
        .push_id("pattern-tools", |ui| {
            tabs(ui, &["Draw", "Line", "Erase", "Flip"])
        })
        .inner];
    let Some(plot) = panel.plot(ui, 106.0, "Shutter pattern · drag to edit steps") else {
        return;
    };
    let choice = |index| (panel.value(index).clamp(0.0, 1.0) * 2.0).round() as usize;
    let count = [8, 16, MAX_STEPS][choice(STEPS)];
    let levels = [4.0, 8.0, 16.0][choice(LEVELS)];
    let target = choice(TARGET);
    let depth = panel.value(DEPTH) as f32;
    let smooth = panel.value(SMOOTH) as f32 * 0.5;
    let swing = panel.value(SWING) as f32 * 0.375;
    let rect = plot.rect;
    let base = std::array::from_fn(|i| panel.value(FIRST_STEP + i) as f32);
    let id = ui.id().with("pattern-stroke");
    let mut steps = base;
    if let Some(g) = plot.gesture {
        let at = |pos: Pos2| {
            let col = ((pos.x - rect.left()) / rect.width() * count as f32) as usize;
            let value = 1.0 - (pos.y - rect.top()) / rect.height();
            (col.min(count - 1), quantize(value, levels))
        };
        let origin = at(g.start);
        let current = at(g.at);
        let mut stroke = ui
            .data(|d| d.get_temp::<PatternStroke>(id))
            .filter(|stroke| stroke.stamp == panel.stamp && stroke.origin == g.start)
            .unwrap_or_else(|| {
                let mut steps = base;
                paint(&mut steps, levels, tool, origin, origin, base[origin.0]);
                PatternStroke {
                    stamp: panel.stamp,
                    origin: g.start,
                    tool,
                    steps,
                }
            });
        if matches!(stroke.tool, Tool::Line) {
            stroke.steps = base;
        }
        paint(
            &mut stroke.steps,
            levels,
            stroke.tool,
            origin,
            current,
            base[origin.0],
        );
        steps = stroke.steps;
        let stroke_gesture = super::Gesture { reset: false, ..g };
        for (i, &step) in steps[..count].iter().enumerate() {
            panel.edit(stroke_gesture, FIRST_STEP + i, f64::from(step));
        }
        if g.commit {
            ui.data_mut(|d| d.remove::<PatternStroke>(id));
        } else {
            ui.data_mut(|d| d.insert_temp(id, stroke));
        }
    } else if !ui.input(|input| input.pointer.primary_down()) {
        ui.data_mut(|d| d.remove::<PatternStroke>(id));
    }

    let values = &mut steps[..count];
    for value in &mut *values {
        *value = quantize(*value, levels);
    }
    let play = playback(panel.scope, target, count);
    let ink = [MUTED.gamma_multiply(0.65), INK, MUTED][target];
    let p = ui.painter().with_clip_rect(rect);
    let column = rect.width() / count as f32;
    let x = |i: usize| rect.left() + i as f32 * column;
    if let Some((_, step)) = play {
        p.rect_filled(
            Rect::from_x_y_ranges(x(step)..=x(step + 1), rect.y_range()),
            0,
            SOLO.gamma_multiply(0.18),
        );
    }
    for i in 1..levels as usize {
        let y = rect.bottom() - i as f32 * rect.height() / levels;
        p.hline(rect.x_range(), y, Stroke::new(1.0, GRID));
    }
    for (i, &value) in values.iter().enumerate() {
        if i > 0 {
            let color = if i % 4 == 0 { LINE } else { GRID };
            p.vline(x(i), rect.y_range(), Stroke::new(1.0, color));
        }
        if value > 0.0 {
            let inset = (column * 0.2).min(1.0);
            let y = rect.bottom() - value * rect.height();
            p.rect_filled(
                Rect::from_min_max(
                    egui::pos2(x(i) + inset, y),
                    egui::pos2(x(i + 1) - inset, rect.bottom()),
                ),
                0,
                ink.gamma_multiply(0.22),
            );
            p.hline(x(i) + inset..=x(i + 1) - inset, y, Stroke::new(1.0, ink));
        }
    }
    let y = |value: f32| rect.top() + 4.0 + depth * (1.0 - value) * (rect.height() - 8.0);
    let mut curve = Vec::with_capacity(2 * count + 1);
    for (i, &value) in values.iter().enumerate() {
        let start = x(i) + if i % 2 == 1 { swing * column } else { 0.0 };
        curve.push(egui::pos2(start, y(values[(i + count - 1) % count])));
        curve.push(egui::pos2(start + smooth * column, y(value)));
    }
    curve.push(egui::pos2(rect.right(), y(values[count - 1])));
    p.add(Shape::line(curve, Stroke::new(1.6, ink)));

    let mode = ["Pattern off", "Volume", "Map · Pattern Out"][target];
    if let Some((phase, step)) = play {
        let position = egui::lerp(rect.x_range(), phase);
        p.vline(position, rect.y_range(), Stroke::new(1.0, SOLO));
        ui.label(format!("{mode} · Step {}/{count}", step + 1));
    } else {
        ui.label(format!("{mode} · {count} steps · {levels:.0} levels"));
    }
    pattern_controls(ui, panel, controls, &base[..count], levels);
}

const PATTERNS: [(&str, [u8; 16]); 7] = [
    ("Push", [8, 0, 8, 8, 0, 8, 8, 0, 8, 0, 8, 8, 0, 8, 0, 8]),
    ("Offbeat", [0, 0, 8, 0, 0, 0, 8, 0, 0, 0, 8, 0, 0, 0, 8, 0]),
    (
        "Trance 16",
        [8, 0, 8, 0, 8, 8, 0, 8, 8, 0, 8, 0, 8, 8, 0, 8],
    ),
    ("Stutter", [8, 8, 8, 8, 0, 0, 0, 0, 8, 0, 8, 0, 8, 8, 0, 0]),
    ("Halftime", [8, 8, 8, 0, 0, 0, 0, 0, 8, 8, 8, 0, 0, 0, 4, 0]),
    ("Ramp Up", [1, 2, 3, 4, 5, 6, 7, 8, 1, 2, 3, 4, 5, 6, 7, 8]),
    ("Chop", [8, 0, 6, 0, 8, 3, 0, 5, 8, 0, 6, 2, 8, 0, 4, 0]),
];

fn pattern_controls(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    controls: &Controls,
    base: &[f32],
    levels: f32,
) {
    let count = base.len();
    let template = |shape: &[u8; 16], index: usize| f32::from(shape[index * 16 / count]) / 8.0;
    let current = PATTERNS.iter().position(|(_, shape)| {
        base.iter()
            .enumerate()
            .all(|(i, &value)| quantize(value, levels) == quantize(template(shape, i), levels))
    });
    let mut write: Option<(Vec<f32>, f32)> = None;
    let clipboard_id = egui::Id::new(("shutter-pattern-clipboard", panel.stamp.generation));
    controls_row(ui, |ui| {
        let mut selected = None;
        let shape_label = ui.label("Pattern shape");
        egui::ComboBox::from_id_salt("pattern-shapes")
            .width(ui.available_width().min(86.0))
            .truncate()
            .selected_text(current.map_or("Custom", |i| PATTERNS[i].0))
            .show_ui(ui, |ui| {
                for (index, (label, _)) in PATTERNS.iter().enumerate() {
                    if ui
                        .selectable_label(current == Some(index), *label)
                        .clicked()
                    {
                        selected = Some(index);
                    }
                }
            })
            .response
            .labelled_by(shape_label.id);
        if let Some(index) = selected {
            write = Some((
                (0..count)
                    .map(|i| template(&PATTERNS[index].1, i))
                    .collect(),
                levels,
            ));
        }
        if ui
            .button("Dice")
            .on_hover_text("Randomize using Complexity")
            .clicked()
        {
            use std::hash::{BuildHasher, RandomState};

            let random = RandomState::new();
            let roll = |index: usize, value| {
                ((random.hash_one((index, value)) >> 40) as f32) / 16_777_216.0
            };
            let complexity = panel.value(COMPLEXITY) as f32;
            let steps = (0..count)
                .map(|i| {
                    if i != 0 && roll(i, false) >= 0.35 + complexity * 0.45 {
                        0.0
                    } else if complexity < 0.3 {
                        1.0
                    } else {
                        (1.0 - roll(i, true) * complexity * 0.9).clamp(0.125, 1.0)
                    }
                })
                .collect();
            write = Some((steps, levels));
        }
        controls.number(ui, panel, COMPLEXITY);
    });
    controls_row(ui, |ui| {
        if let Some(pick) = controls.choice(ui, panel, STEPS, "Steps", &["8", "16", "32"]) {
            write = Some((resample(base, [8, 16, 32][pick]), levels));
        }
        if let Some(pick) = controls.choice(ui, panel, LEVELS, "Levels", &["4", "8", "16"]) {
            write = Some((base.to_vec(), [4.0, 8.0, 16.0][pick]));
        }
        if ui.button(crate::settings::loc("Copy")).clicked() {
            ui.data_mut(|d| d.insert_temp(clipboard_id, base.to_vec()));
        }
        let clipboard = ui.data(|d| d.get_temp::<Vec<f32>>(clipboard_id));
        if ui
            .add_enabled(
                clipboard.is_some(),
                egui::Button::new(crate::settings::loc("Paste")),
            )
            .clicked()
            && let Some(clipboard) = clipboard
        {
            write = Some((resample(&clipboard, count), levels));
        }
        if ui.button(crate::settings::loc("Clear")).clicked() {
            write = Some((vec![0.0; count], levels));
        }
    });
    controls_row(ui, |ui| {
        controls.choice(ui, panel, TARGET, "Target", &["Off", "Volume", "Map"]);
        controls.toggle(ui, panel, SYNC, "Sync");
        let rate = if panel.value(SYNC) >= 0.5 {
            ["1/4", "1/2", "1 bar", "2 bars", "4 bars"]
        } else {
            ["4 Hz", "2 Hz", "1 Hz", "0.5 Hz", "0.25 Hz"]
        };
        controls.choice(ui, panel, RATE, "Rate", &rate);
        controls.number(ui, panel, DEPTH);
    });
    controls_row(ui, |ui| {
        controls.number(ui, panel, SMOOTH);
        controls.number(ui, panel, SWING);
        ui.add_enabled_ui(
            panel.value(MIDI_RETRIGGER) >= 0.5
                || panel.card.value["sidechainPart"].as_u64().is_none(),
            |ui| controls.toggle(ui, panel, MIDI_RETRIGGER, "MIDI retrigger"),
        )
        .response
        .on_disabled_hover_text("MIDI retrigger needs a whole-track sidechain source");
        controls.toggle(ui, panel, GATED, "Gated");
    });
    if let Some((steps, levels)) = write {
        for (i, value) in steps.into_iter().enumerate() {
            panel.set(FIRST_STEP + i, f64::from(quantize(value, levels)));
        }
    }
}

fn resample(source: &[f32], size: usize) -> Vec<f32> {
    (0..size).map(|i| source[i * source.len() / size]).collect()
}

fn quantize(value: f32, levels: f32) -> f32 {
    (value.clamp(0.0, 1.0) * levels).round_ties_even() / levels
}

fn paint(
    steps: &mut [f32; MAX_STEPS],
    levels: f32,
    tool: Tool,
    origin: (usize, f32),
    current: (usize, f32),
    origin_value: f32,
) {
    let (start, start_value) = origin;
    let (column, value) = current;
    match tool {
        Tool::Draw => steps[column] = value,
        Tool::Erase => steps[column] = 0.0,
        Tool::Flip => steps[column] = if origin_value > 0.0 { 0.0 } else { 1.0 },
        Tool::Line if start == column => steps[column] = start_value,
        Tool::Line => {
            let a = start.min(column);
            let b = start.max(column);
            for (i, step) in steps.iter_mut().enumerate().take(b + 1).skip(a) {
                let t = (i as f32 - start as f32) / (column as f32 - start as f32);
                *step = quantize(egui::lerp(start_value..=value, t), levels);
            }
        }
    }
}

fn playback(scope: &[f32], target: usize, count: usize) -> Option<(f32, usize)> {
    let data = scope.get(PATTERN_SCOPE..SCOPE_LEN)?;
    let (phase, step) = (data[0], data[1]);
    (target > 0
        && data[4] == target as f32
        && data[5] == count as f32
        && (0.0..=1.0).contains(&phase)
        && (0.0..count as f32).contains(&step))
    .then_some((phase, step as usize))
}

#[cfg(test)]
mod tests {
    use eframe::egui::{CentralPanel, Event, RawInput};
    use ndms_effects::{Effect, ProcessContext, Sidechain};
    use ndms_project::ProjectDocument;
    use ndms_session::{Command, DeviceKind};

    use super::*;
    use crate::devices_editor::effect_panel::tests::{
        button, drag, frame, frame_with_live, frame_with_request, plot, session,
    };
    use crate::devices_editor::parameters::parameters;
    use crate::devices_editor::tests::{test_context, text_position};

    fn click(at: Pos2) -> Vec<Event> {
        vec![Event::PointerMoved(at), button(at, true), button(at, false)]
    }

    fn tab(ctx: &egui::Context, song: &ndms_session::ProjectSession, name: &str) {
        let (first, _) = frame(ctx, song, vec![]);
        let at = text_position(&first.shapes, name);
        frame(ctx, song, click(at));
    }

    #[test]
    fn map_selects_the_pattern_output_in_one_edit() {
        let ctx = test_context();
        let mut song = session(19);
        let before = song.document().manifest().clone();
        tab(&ctx, &song, "Pattern");
        let target = text_position(&frame(&ctx, &song, vec![]).0.shapes, "Off");
        frame(&ctx, &song, click(target));
        let map = text_position(&frame(&ctx, &song, vec![]).0.shapes, "Map");
        let edits = frame(&ctx, &song, click(map)).1;
        assert_eq!(changed(&edits, TARGET), 1.0);
        song.apply_manual(song.stamp(), &edits).unwrap();
        let after = song.document().manifest().clone();
        assert_eq!(after["tracks"][0]["devices"][0]["params"][TARGET], 1.0);
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &before);
        song.redo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &after);
    }

    #[test]
    fn recording_a_pattern_stroke_keeps_intermediate_steps_in_one_undo() {
        use crate::{Action, Desktop, Workspace};

        let ctx = test_context();
        let song = session(19);
        let before = song.document().manifest().clone();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(song.document().clone(), &ctx, false));
        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        tab(&ctx, &app.workspace.as_ref().unwrap().session, "Pattern");
        let mut stroke = |beat, events| {
            app.playback.beat = beat;
            let song = &app.workspace.as_ref().unwrap().session;
            let stamp = song.stamp();
            app.publish_graph_recording(&ctx);
            let (output, commands) = frame(&ctx, song, events);
            app.record_parameter_drags(&ctx);
            if !commands.is_empty() {
                app.dispatch(Action::PanelCommands(stamp, commands), &ctx);
            }
            app.finish_parameter_pointer(&ctx);
            output
        };
        let rect = plot(&stroke(1.0, vec![]));
        let point = |column: f32, value: f32| {
            egui::pos2(
                egui::lerp(rect.x_range(), (column + 0.5) / 16.0),
                egui::lerp(rect.y_range(), 1.0 - value),
            )
        };
        let start = point(0.0, 1.0);
        let end = point(1.0, 0.5);
        stroke(2.0, vec![Event::PointerMoved(start), button(start, true)]);
        stroke(2.0, vec![Event::PointerMoved(point(0.0, 0.25))]);
        stroke(3.0, vec![Event::PointerMoved(point(0.0, 0.75))]);
        stroke(4.0, vec![Event::PointerMoved(end)]);
        stroke(5.0, vec![button(end, false)]);
        let document = || {
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()
        };
        let lanes = document()["tracks"][0]["automation"].as_array().unwrap();
        assert_eq!(lanes.len(), 2);
        let recorded = |index, beat, value| {
            lanes.iter().any(|lane| {
                lane["paramIndex"] == index
                    && lane["points"]
                        .as_array()
                        .unwrap()
                        .contains(&serde_json::json!({"beat":beat, "value":value}))
            })
        };
        assert!(recorded(28, 2.0, 0.25), "{lanes:?}");
        assert!(recorded(28, 3.0, 0.75));
        assert!(recorded(29, 4.0, 0.5));
        let after = document().clone();
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &before
        );
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &after
        );
    }

    #[test]
    fn line_rounds_half_levels_to_even_before_writing_the_pattern() {
        let ctx = test_context();
        let song = session(19);
        tab(&ctx, &song, "Pattern");
        tab(&ctx, &song, "Line");
        let rect = plot(&frame(&ctx, &song, vec![]).0);
        let point = |column: f32, value: f32| {
            egui::pos2(
                egui::lerp(rect.x_range(), (column + 0.5) / 16.0),
                egui::lerp(rect.y_range(), 1.0 - value),
            )
        };
        let edits = drag(&ctx, &song, point(0.0, 0.25), point(4.0, 0.5));
        assert_eq!(changed(&edits[1..2], 29), 0.25);
        assert_eq!(changed(&edits[3..4], 31), 0.5);
    }

    #[test]
    fn every_pattern_tool_commits_once_and_restores_in_one_undo() {
        for (tool, start, end, expected) in [
            ("Draw", 0, 2, vec![(28, 0.25), (30, 0.75)]),
            ("Line", 0, 2, vec![(28, 0.25), (29, 0.5), (30, 0.75)]),
            ("Erase", 0, 2, vec![(28, 0.0), (30, 0.0)]),
            ("Flip", 1, 2, vec![(29, 1.0)]),
        ] {
            let ctx = test_context();
            let mut song = session(19);
            let original = song.document().manifest().clone();
            tab(&ctx, &song, "Pattern");
            let first = frame(&ctx, &song, vec![]).0;
            let at = text_position(&first.shapes, tool);
            frame(
                &ctx,
                &song,
                vec![Event::PointerMoved(at), button(at, true), button(at, false)],
            );
            let rect = plot(&frame(&ctx, &song, vec![]).0);
            let point = |column: usize, value: f32| {
                egui::pos2(
                    egui::lerp(rect.x_range(), (column as f32 + 0.5) / 16.0),
                    egui::lerp(rect.y_range(), 1.0 - value),
                )
            };
            let start = point(start, 0.26);
            let end = point(end, 0.74);
            let edits = drag(&ctx, &song, start, end);
            let values: Vec<_> = edits
                .iter()
                .map(|edit| match edit {
                    Command::SetDeviceParameter { index, value, .. } => (*index, *value),
                    _ => panic!("unexpected command {edit:?}"),
                })
                .collect();
            assert_eq!(values, expected, "{tool}");
            song.apply_manual(song.stamp(), &edits).unwrap();
            song.undo(song.stamp()).unwrap();
            assert_eq!(*song.document().manifest(), original, "{tool}");

            frame(
                &ctx,
                &song,
                vec![Event::PointerMoved(start), button(start, true)],
            );
            frame(&ctx, &song, vec![Event::PointerMoved(end)]);
            song.apply_manual(song.stamp(), &edits).unwrap();
            assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
        }
    }

    fn changed(edits: &[Command], index: usize) -> f64 {
        match edits {
            [
                Command::SetDeviceParameter {
                    index: got, value, ..
                },
            ] if *got == index => *value,
            _ => panic!("Expected one parameter edit for {index}: {edits:?}"),
        }
    }

    #[test]
    fn signal_envelope_and_sidechain_drag_real_parameters() {
        let ctx = test_context();
        let mut song = session(19);
        let original = song.document().manifest().clone();
        let threshold = plot(&frame(&ctx, &song, vec![]).0);
        let start = threshold.center();
        let end = egui::pos2(
            start.x,
            threshold.top() + 16.0 + (threshold.height() - 31.0) * 0.25,
        );
        let edits = drag(&ctx, &song, start, end);
        assert!((changed(&edits, THRESHOLD) - 52.0 / 70.0).abs() < 0.001);
        song.apply_manual(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);

        tab(&ctx, &song, "Envelope");
        let output = frame(&ctx, &song, vec![]).0;
        let mut nodes: Vec<Pos2> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Circle(circle) if circle.radius == 3.5 && circle.fill == INK => {
                    Some(circle.center)
                }
                _ => None,
            })
            .collect();
        nodes.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(nodes.len(), 4);
        let release = nodes[2];
        let edits = drag(&ctx, &song, release, release + egui::vec2(40.0, 0.0));
        assert!(changed(&edits, RELEASE) > 0.7);

        tab(&ctx, &song, "Sidechain");
        let rect = plot(&frame(&ctx, &song, vec![]).0).shrink2(egui::vec2(4.0, 0.0));
        let start = egui::pos2(egui::lerp(rect.x_range(), 0.2), rect.center().y);
        let end = egui::pos2(egui::lerp(rect.x_range(), 0.4), rect.center().y);
        assert!((changed(&drag(&ctx, &song, start, end), HP) - 0.6).abs() < 0.001);

        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        song.apply_manual(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: FILTER,
                value: 0.0,
            }],
        )
        .unwrap();
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
        assert!(drag(&ctx, &song, start, end).is_empty());
    }

    #[test]
    fn sidechain_picker_selects_external_key_and_undo_restores_internal() {
        let ctx = test_context();
        let mut song = ndms_session::ProjectSession::new(
            ProjectDocument::new().with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [
                    {"type": 0, "name": "Gate track", "devices": [{"builtinKind": 19, "params": [
                        0.457, 0.125, 0.175, 0.588, 0.63, 0.0, 0.5, 0.0,
                        0.301, 0.548, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0
                    ]}]},
                    {"type": 0, "name": "Synthetic key"}
                ],
            })).unwrap(),
        );
        let original = song.document().manifest().clone();
        tab(&ctx, &song, "Sidechain");
        let output = frame(&ctx, &song, vec![]).0;
        let internal = text_position(&output.shapes, "Internal");
        frame(&ctx, &song, click(internal));
        let output = frame(&ctx, &song, vec![]).0;
        let choice = text_position(&output.shapes, "Synthetic key");
        let edits = frame(&ctx, &song, click(choice)).1;
        assert_eq!(edits.len(), 2);
        song.apply_manual(song.stamp(), &edits).unwrap();
        let effect = &song.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(effect["params"][EXTERNAL], 1.0);
        assert_eq!(effect["sidechainSource"], 1);
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);

        song.apply_manual(song.stamp(), &edits).unwrap();
        let output = frame(&ctx, &song, vec![]).0;
        let enable = text_position(&output.shapes, "External key");
        let edits = frame(&ctx, &song, click(enable)).1;
        assert_eq!(changed(&edits, EXTERNAL), 0.0);
        song.apply_manual(song.stamp(), &edits).unwrap();
        let output = frame(&ctx, &song, vec![]).0;
        let tap = text_position(&output.shapes, "Post FX");
        let edits = frame(&ctx, &song, click(tap)).1;
        assert!(matches!(
            &edits[..],
            [Command::SetTrackSidechain {
                tap_pre: Some(true),
                ..
            }]
        ));
        song.apply_manual(song.stamp(), &edits).unwrap();
        let effect = &song.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(effect["params"][EXTERNAL], 0.0);
        assert_eq!(effect["sidechainTapPre"], true);
    }

    #[test]
    fn view_size_and_pattern_copy_clear_paste_commit_session_edits() {
        let ctx = test_context();
        let mut song = session(19);
        let original = song.document().manifest().clone();
        let card_width = |song: &ndms_session::ProjectSession| {
            use super::super::super::{Card, Chain, DeviceEditor, Language, array};

            let body = test_context();
            let track = song.track_id(0).unwrap();
            let tracks = array(&song.document().manifest()["tracks"]);
            let node = &tracks[0];
            let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
            let mut editor = DeviceEditor {
                selected: Some(device),
                ..Default::default()
            };
            let mut result = 0.0;
            let _ = body.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(820.0, 640.0))),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        result = editor
                            .card(
                                ui,
                                Card {
                                    id: device,
                                    stage: DeviceKind::Audio,
                                    slot: 0,
                                    value: &node["devices"][0],
                                },
                                Chain {
                                    session: song,
                                    track,
                                    tracks,
                                    node,
                                    len: 1,
                                    language: Language::English,
                                },
                                &mut Vec::new(),
                                None,
                            )
                            .width();
                    });
                },
            );
            result
        };
        let wide = frame_with_live(&ctx, &song, vec![], 820.0, None).0;
        assert_eq!(plot(&wide).width(), 700.0);
        let wide_card = card_width(&song);
        assert!((700.0..730.0).contains(&wide_card));
        let small = text_position(&wide.shapes, "S");
        let edits = frame_with_live(&ctx, &song, click(small), 820.0, None).1;
        assert_eq!(changed(&edits, VIEW), 1.0);
        song.apply_manual(song.stamp(), &edits).unwrap();

        let small = frame_with_live(&ctx, &song, vec![], 820.0, None).0;
        assert_eq!(plot(&small).width(), 260.0);
        assert_eq!(wide_card - card_width(&song), 440.0);
        text_position(&small.shapes, "Threshold dB");
        text_position(&small.shapes, "Attack ms");
        text_position(&small.shapes, "Release ms");
        text_position(&small.shapes, "Floor dB");
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);
        tab(&ctx, &song, "Pattern");
        let buttons = frame(&ctx, &song, vec![]).0;
        let copy = text_position(&buttons.shapes, "Copy");
        let clear = text_position(&buttons.shapes, "Clear");
        let paste = text_position(&buttons.shapes, "Paste");
        assert!(frame(&ctx, &song, click(copy)).1.is_empty());
        let edits = frame(&ctx, &song, click(clear)).1;
        assert_eq!(edits.len(), 10);
        assert!(
            edits
                .iter()
                .all(|edit| matches!(edit, Command::SetDeviceParameter { value: 0.0, .. }))
        );
        song.apply_manual(song.stamp(), &edits).unwrap();
        let edits = frame(&ctx, &song, click(paste)).1;
        assert_eq!(edits.len(), 10);
        assert!(
            edits
                .iter()
                .all(|edit| matches!(edit, Command::SetDeviceParameter { value: 1.0, .. }))
        );
        song.apply_manual(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        let restored = frame(&ctx, &song, click(clear)).1;
        assert!(restored.is_empty());

        let device = song
            .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        song.apply_manual(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: COMPLEXITY,
                value: 0.0,
            }],
        )
        .unwrap();
        let output = frame(&ctx, &song, vec![]).0;
        let dice = text_position(&output.shapes, "Dice");
        let edits = frame(&ctx, &song, click(dice)).1;
        assert!(matches!(
            edits.first(),
            Some(Command::SetDeviceParameter {
                index: FIRST_STEP,
                value: 1.0,
                ..
            })
        ));
        assert!(
            edits
                .iter()
                .all(|edit| matches!(edit, Command::SetDeviceParameter { value: 1.0, .. }))
        );
    }

    #[test]
    fn signal_freeze_keeps_the_actual_listen_trace_and_reset_dispatches() {
        let ctx = test_context();
        let mut song = session(19);
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
        song.apply_manual(
            song.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: LISTEN,
                    value: 1.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: FILTER,
                    value: 0.0,
                },
            ],
        )
        .unwrap();
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut effect = Effect::prepare(value, 48_000.0, 512).unwrap();
        let observer = effect.enable_observation().unwrap();
        let actions = effect.enable_actions().unwrap();
        let process = |effect: &mut Effect, key: f32, start_frame| {
            let mut input = [[0.1; 2]; 512];
            let frames = [[key; 2]; 512];
            effect.process(
                &mut input,
                ProcessContext {
                    start_frame,
                    beat: start_frame as f64 / 24_000.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: Some(Sidechain {
                        frames: &frames,
                        gain_db: 0.0,
                        mix: 1.0,
                    }),
                },
            );
            assert_eq!(input[0], [key; 2]);
        };
        process(&mut effect, 0.5, 0);
        let mut readback = [0.0; SCOPE_LEN + 128];
        assert_eq!(observer.read_scope(&mut readback), SCOPE_LEN);
        assert_eq!(observer.read_desktop_scope(&mut readback), readback.len());
        assert!((readback[SCOPE_LEN + 127] + 6.02).abs() < 0.01);

        let current =
            |events| frame_with_request(&ctx, &song, events, 430.0, Some((48_000.0, &observer)));
        let output = current(vec![]).0;
        let trace = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .find_map(|s| {
                    if let Shape::Path(path) = &s.shape
                        && path.points.len() == 128
                    {
                        return Some(path.points.clone());
                    }
                    None
                })
                .expect("Signal graph output trace")
        };
        let original = trace(&output);
        let live = text_position(&output.shapes, "Live");
        current(click(live));
        process(&mut effect, 0.25, 512);
        let frozen = current(vec![]).0;
        assert_eq!(trace(&frozen), original);
        let freeze = text_position(&frozen.shapes, "Frozen");
        current(click(freeze));
        let output = current(vec![]).0;
        assert_ne!(trace(&output), original);
        let reset = text_position(&output.shapes, "Reset meters");
        let Some(super::super::Request::DeviceAction(action)) = current(click(reset)).2 else {
            panic!("Reset should send a live action");
        };
        assert!(ndms_effects::accepts_live_action(19, action));
        assert!(actions.enqueue(action.id as i32, action.index, action.value));
        assert!(actions.enqueue(1, 2, 0.0));
        process(&mut effect, 0.25, 1024);
        assert_eq!(observer.read_scope(&mut readback), SCOPE_LEN);
        assert_eq!(readback[9], 0.0);
        assert_eq!(readback[20], 4.0);
    }

    #[test]
    fn narrow_grid_reads_real_dsp_playback_and_ignores_short_scope() {
        let ctx = test_context();
        let mut song = session(19);
        let track = song.track_id(0).unwrap();
        let stage = DeviceKind::Audio;
        let device = song.device_id(track, stage, 0).unwrap();
        song.apply_manual(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: TARGET,
                value: 1.0,
            }],
        )
        .unwrap();
        tab(&ctx, &song, "Pattern");
        let value = &song.document().manifest()["tracks"][0]["devices"][0];
        let mut effect = Effect::prepare(value, 48_000.0, 8).unwrap();
        let observer = effect.enable_observation().unwrap();
        effect.process(
            &mut [[0.0; 2]; 8],
            ProcessContext {
                start_frame: 26_400,
                beat: 1.1,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        let mut short = [0.0; SCOPE_LEN - 1];
        assert_eq!(observer.read_scope(&mut short), short.len());
        assert!(playback(&short, 2, 16).is_none());
        let card = super::super::Card {
            id: device,
            stage,
            slot: 0,
            value,
        };
        let params = parameters(stage, value, None).unwrap();

        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(115.0, 400.0))),
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    super::super::show(
                        ui,
                        card,
                        &song,
                        &params,
                        &mut Vec::new(),
                        Some((48_000.0, &observer)),
                        None,
                    );
                    assert!(ui.min_rect().right() <= right + 1.0);
                });
            },
        );
        text_position(&output.shapes, "Map · Pattern Out · Step 5/16");
    }
}
