// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota BeatRepeatViews and BeatRepeatDeviceBody at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Rect, Sense, Shape, Stroke, StrokeKind, Ui};

use super::compact::{Controls, PERCENT, Scale};
use super::{Panel, physical::Dial, tabs};
use crate::theme::role;

const OFFSET: usize = 1;
const GATE: usize = 5;
const FILTER_ON: usize = 10;
const FILTER_FREQ: usize = 11;
const FILTER_WIDTH: usize = 12;
const CELLS: usize = 64;
const LEVELS: usize = 32;
const WAVE: usize = LEVELS + 3 * CELLS;
const SCOPE_LEN: usize = WAVE + 128;
const FILTER_LOW: f64 = 50.0;
const FILTER_HIGH: f64 = 18_000.0;

const REPEAT: usize = 15;
const LATCH: usize = 16;

fn repeat_button(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let key = ui.id().with("held-repeat");
    let held = ui.data(|data| data.get_temp::<ndms_session::Stamp>(key)) == Some(panel.stamp);
    let on = panel.value(REPEAT) >= 0.5;
    let latch = panel.value(LATCH) >= 0.5;
    let response = ui
        .add(egui::Button::selectable(held || on, loc("Repeat")).sense(Sense::click_and_drag()))
        .on_hover_text(if latch {
            "Toggle repeat"
        } else {
            "Hold to repeat the current slice"
        });
    controls.automation(ui, panel, REPEAT, &response, None);
    let pressed = (response.is_pointer_button_down_on() || response.clicked())
        && ui.input(|i| i.pointer.primary_pressed());
    if latch {
        if pressed || (response.clicked() && !response.clicked_by(egui::PointerButton::Primary)) {
            panel.set(REPEAT, f64::from(!on));
        }
        return;
    }
    let cancelled = !response.enabled()
        || ui.input(|i| {
            !i.focused || i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed()
        });
    let holding = !cancelled
        && (held || pressed)
        && response.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_down());
    if holding {
        ui.data_mut(|data| data.insert_temp(key, panel.stamp));
    } else if held {
        ui.data_mut(|data| data.remove::<ndms_session::Stamp>(key));
    }
    if cancelled || !(holding || held) {
        return;
    }
    panel.number_touch(REPEAT, f64::from(holding), !holding);
    if !holding && !crate::record::parameters::graph_recording(ui.ctx(), panel.stamp) {
        panel.set(REPEAT, 0.);
    }
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let (bar, interval, grid) = timing(panel);
    timeline(ui, panel, bar, interval, grid);
    ui.horizontal_wrapped(|ui| {
        controls.choice(ui, panel, 0, "Interval", &INTERVALS);
        repeat_button(ui, panel, controls);
        if panel.value(LATCH) < 0.5
            && ui
                .add_enabled(
                    panel.observer.is_some() && panel.card.value["bypassed"] != true,
                    egui::Button::new(loc("Trigger")),
                )
                .on_hover_text(loc("Trigger one repeat burst"))
                .clicked()
        {
            panel.device_action(1, 0, 0.0);
        }
    });
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 4, ("Chance %", "%"), PERCENT, 0);
        controls.number(
            ui,
            panel,
            GATE,
            ("Gate /16", "/16"),
            Scale::Linear(16.0, 0.0),
            0,
        );
        controls.number(ui, panel, 9, ("Decay %", "%"), PERCENT, 0);
        controls.number(ui, panel, 14, ("Dry/wet %", "%"), PERCENT, 0);
    });
}

const INTERVALS: [&str; 6] = ["1/8", "1/4", "1/2", "1 Bar", "2 Bars", "4 Bars"];
const GRIDS: [&str; 8] = [
    "1/4", "1/8", "1/16", "1/32", "1/4T", "1/8T", "1/16T", "1/32T",
];

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let (bar, interval, grid) = timing(panel);
    let tab = tabs(ui, &["Timeline", "Slices", "Filter"]);
    let controls = Controls::new(panel);
    let passes = (choice(panel.value(GATE), 16) as f32 / 16. * interval / grid)
        .round_ties_even()
        .max(1.) as usize;
    let later = (passes - 1).clamp(1, 4);
    panel.columns(
        ui,
        |ui, panel| match tab {
            1 => {
                slices(ui, panel, interval, grid);
                panel.dials(ui, &[Dial::new(OFFSET, "Offset"), Dial::new(GATE, "Gate")]);
            }
            2 => {
                filter(ui, panel, later);
                let on = panel.value(FILTER_ON) >= 0.5;
                panel.dials(
                    ui,
                    &[
                        Dial::new(FILTER_FREQ, "Frequency").highlight(on),
                        Dial::new(FILTER_WIDTH, "Width").highlight(on),
                    ],
                );
            }
            _ => {
                timeline(ui, panel, bar, interval, grid);
                panel.dials(ui, &[Dial::new(4, "Chance"), Dial::new(3, "Variation")]);
            }
        },
        |ui, panel| {
            match tab {
                1 => capture(ui, panel, &controls, grid, passes),
                2 => filter_controls(ui, panel, &controls, later),
                _ => {
                    controls.segments(ui, panel, 13, "Mode", &["Mix", "Insert", "Gate"]);
                    ui.horizontal_wrapped(|ui| {
                        repeat_button(ui, panel, &controls);
                        controls.toggle(ui, panel, LATCH, "Latch");
                    });
                    repeat_state(ui, panel);
                }
            }
            panel.dials(
                ui,
                &[
                    Dial::new(9, "Decay"),
                    Dial::new(14, "Dry/wet"),
                    Dial::new(8, "Volume"),
                ],
            );
        },
    );
}

fn repeat_state(ui: &mut Ui, panel: &Panel<'_>) {
    let read = |i| observed(panel.scope, i).unwrap_or(0.);
    let pass = (read(4) - 1.).max(1.);
    let forced = read(18) > 0.5;
    let state = match read(3) as i32 {
        2 if forced => format!(
            "{} · repeat {pass:.0}",
            if panel.value(LATCH) >= 0.5 {
                "Latch"
            } else {
                "Held"
            }
        ),
        2 => format!("Repeat {pass:.0}/{:.0}", (read(5) - 1.).max(1.)),
        1 => format!("Capture · {:.0} ms", read(11)),
        _ if read(24) > 0.5 => format!("Waiting · every {}", INTERVALS[choice(panel.value(0), 5)]),
        _ => "Stopped".into(),
    };
    ui.label(state);
    if forced {
        ui.label(format!("Slice {:.0} ms · {:+.1} st", read(11), read(20)));
    } else {
        ui.label(format!(
            "Bar {:.0} · beat {:.1}",
            read(13).max(1.),
            read(14).max(1.)
        ));
    }
}

fn grid_index(panel: &Panel<'_>) -> usize {
    let raw = choice(panel.value(2), 5);
    if raw >= 4 {
        raw + 1
    } else if panel.value(17) >= 0.5 {
        raw + 4
    } else {
        raw
    }
}

fn capture(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, grid: f32, passes: usize) {
    let selected = grid_index(panel);
    ui.label(loc("Interval"));
    controls.segments(ui, panel, 0, "Interval", &INTERVALS);
    ui.horizontal_wrapped(|ui| {
        ui.label(loc("Grid"));
        let response = egui::ComboBox::from_id_salt("grid-length")
            .selected_text(GRIDS[selected])
            .width(72.)
            .show_ui(ui, |ui| {
                for (i, name) in GRIDS.iter().enumerate() {
                    if ui.selectable_label(i == selected, *name).clicked() {
                        panel.set(2, (i % 4) as f64 / 5.);
                        panel.set(17, f64::from(i >= 4));
                    }
                }
            })
            .response;
        controls.automation(ui, panel, 2, &response, None);
    });
    let bpm = tempo(panel);
    ui.label(format!(
        "Capture {} · slice {:.0} ms",
        GRIDS[selected],
        f64::from(grid) * 60000. / bpm
    ));
    let interval = INTERVALS[choice(panel.value(0), 5)];
    ui.label(format!(
        "Every {interval} → {} repeat{}",
        passes - 1,
        if passes == 2 { "" } else { "s" }
    ));
}

fn filter_controls(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, later: usize) {
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, FILTER_ON, "Filter on");
        for (mode, label) in ["LP", "BP", "HP"].into_iter().enumerate() {
            let response = ui.selectable_label(choice(panel.value(18), 2) == mode, label);
            controls.automation(ui, panel, 18, &response, None);
            if response.clicked() {
                panel.set(18, mode as f64 / 2.);
                panel.set(FILTER_ON, 1.);
            }
        }
    });
    controls.toggle(ui, panel, 19, "Narrow with repeats");
    panel.dials(ui, &[Dial::new(6, "Pitch"), Dial::new(7, "Pitch decay")]);
    let pitch = (panel.value(6) - 0.5) * 24.;
    let decay = panel.value(7) * 6.;
    if decay > 0.01 {
        ui.label(format!(
            "{pitch:+.1} → {:+.1} st by repeat {later}",
            pitch - decay * (later - 1) as f64
        ));
    }
}

fn tempo(panel: &Panel<'_>) -> f64 {
    observed(panel.scope, 12)
        .filter(|b| *b > 1.)
        .map_or_else(|| panel.preview_bpm().max(1.), f64::from)
}

fn timing(panel: &Panel<'_>) -> (f32, f32, f32) {
    let bar = observed(panel.scope, 26)
        .filter(|b| *b > 0.0)
        .unwrap_or(4.0);
    let interval = [0.5, 1.0, 2.0, bar, 2.0 * bar, 4.0 * bar][choice(panel.value(0), 5)];
    let index = grid_index(panel);
    let grid = [1., 0.5, 0.25, 0.125][index % 4] * if index >= 4 { 2. / 3. } else { 1. };
    (bar, interval, grid)
}

fn observed(scope: &[f32], index: usize) -> Option<f32> {
    scope.get(index).copied().filter(|v| v.is_finite())
}

fn choice(value: f64, subdivisions: usize) -> usize {
    (value.clamp(0.0, 1.0) * subdivisions as f64).round() as usize
}

fn offset(value: f64) -> f32 {
    (choice(value, 16) % 16) as f32 / 16.0
}

fn timeline(ui: &mut Ui, panel: &Panel<'_>, bar: f32, interval: f32, grid: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 106.0), Sense::hover());
    if !ui.is_rect_visible(rect) || rect.width() < 16.0 {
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
    let x = |f| egui::lerp(area.x_range(), f);
    let window = 2.0 * interval;
    let steps = (window / grid).round().clamp(1.0, CELLS as f32) as usize;
    if let Some(scope) = panel.scope.get(..SCOPE_LEN) {
        // BeatRepeatViews.cs:85-87
        let slice = role("VizInk");
        let dry = role("TextTertiary").gamma_multiply_u8(0x38);
        for col in 0..steps {
            let a = col * CELLS / steps;
            let b = (col + 1) * CELLS / steps;
            let level = scope[LEVELS + a..LEVELS + b]
                .iter()
                .copied()
                .fold(-120.0, f32::max);
            let kind = scope[LEVELS + CELLS + a..LEVELS + CELLS + b]
                .iter()
                .copied()
                .fold(0.0, f32::max);
            let gain = scope[LEVELS + 2 * CELLS + a..LEVELS + 2 * CELLS + b]
                .iter()
                .copied()
                .fold(0.0, f32::max);
            let ink = match kind.round() as u8 {
                1 => slice,
                2 => slice.gamma_multiply_u8((60.0 + 150.0 * gain.clamp(0.0, 1.0)) as u8),
                _ => dry,
            };
            let height = (((level + 48.0) / 48.0).clamp(0.0, 1.0) * area.height()).max(2.0);
            let left = x(col as f32 / steps as f32);
            let right = x((col + 1) as f32 / steps as f32);
            let inset = ((right - left) * 0.2).min(1.5);
            p.rect_filled(
                Rect::from_min_max(
                    egui::pos2(left + inset, area.bottom() - height),
                    egui::pos2(right - inset, area.bottom()),
                ),
                1,
                ink,
            );
        }
    }
    for n in 1..=(window / bar).floor().clamp(0.0, 64.0) as usize {
        let f = n as f32 * bar / window;
        if f < 1.0 {
            p.vline(x(f), area.y_range(), Stroke::new(1.0, role("VizGrid")));
        }
    }
    p.extend(Shape::dashed_line(
        &[area.center_top(), area.center_bottom()],
        Stroke::new(1.0, role("BorderStrong")),
        2.0,
        3.0,
    ));
    for base in [0.0, 0.5] {
        p.vline(
            x(base + offset(panel.value(OFFSET)) * 0.5),
            area.top()..=area.top() + 5.0,
            Stroke::new(1.5, role("VizInk")),
        );
    }
    if observed(panel.scope, 24).is_some_and(|playing| playing > 0.5)
        && let Some(phase) = observed(panel.scope, 7)
    {
        p.vline(
            x(phase.clamp(0.0, 1.0)),
            area.y_range(),
            Stroke::new(2.0, role("AccentBright")),
        );
    }
    ui.label(format!("{window:.2} beats · capture / repeat / dry"));
    let span = if window >= bar {
        format!(
            "{} bar{}",
            window / bar,
            if window == bar { "" } else { "s" }
        )
    } else {
        format!("{window} beats")
    };
    let pass = if observed(panel.scope, 3) == Some(2.) {
        format!(
            " · repeat {:.0}",
            (observed(panel.scope, 4).unwrap_or(2.) - 1.).max(1.)
        )
    } else {
        String::new()
    };
    ui.label(format!(
        "{span} · {} BPM{pass}",
        (tempo(panel) * 100.).round() / 100.
    ));
}

fn slices(ui: &mut Ui, panel: &mut Panel<'_>, interval: f32, grid: f32) {
    let Some(plot) = panel.plot(
        ui,
        106.0,
        "Drag offset or gate horizontally · double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let x = |f| egui::lerp(rect.x_range(), f);
    let mut off = offset(panel.value(OFFSET));
    let mut gate = choice(panel.value(GATE), 16) as f32 / 16.0;
    let live_slice = observed(panel.scope, 3)
        .filter(|state| *state > 0.0)
        .and_then(|_| observed(panel.scope, 10))
        .filter(|beats| *beats > 0.0);
    let slice = live_slice.unwrap_or(grid) / interval;
    let gate_end = |off: f32, gate: f32| (off + gate.max(slice)).min(1.0);
    let mut active = None;
    if let Some(g) = plot.drag(ui) {
        let d_off = (g.start.x - x(off)).abs();
        let d_gate = (g.start.x - x(gate_end(off, gate))).abs();
        let f = (g.at.x - rect.left()) / rect.width();
        active = Some(OFFSET);
        if d_gate <= 8.0 && d_gate < d_off {
            active = Some(GATE);
            let next = choice(f64::from(f - off), 16);
            gate = panel.edit(g, GATE, next as f64 / 16.0) as f32;
        } else {
            let next = choice(f64::from(f), 16);
            off = offset(panel.edit(g, OFFSET, next as f64 / 16.0));
        }
    }
    let p = ui.painter().with_clip_rect(plot.rect);
    let end = gate_end(off, gate);
    p.rect_filled(
        Rect::from_x_y_ranges(x(off)..=x(end), rect.y_range()),
        0,
        role("VizInk").gamma_multiply_u8(0x20),
    );
    let steps = (interval / grid).round().clamp(1.0, 128.0) as usize;
    let rule = role("VizGrid");
    for step in 1..steps {
        p.vline(
            x(step as f32 / steps as f32),
            rect.y_range(),
            Stroke::new(1.0, rule),
        );
    }
    let middle = rect.center().y;
    p.hline(rect.x_range(), middle, Stroke::new(1.0, rule));
    if let Some(wave) = panel.scope.get(WAVE..SCOPE_LEN) {
        // BeatRepeatViews.cs:189-190
        let [input_ink, slice_ink] = [role("TextTertiary"), role("VizInk")];
        for (i, &peak) in wave.iter().enumerate() {
            let f = (i as f32 + 0.5) / wave.len() as f32;
            let h = (peak.clamp(0.0, 1.2) / 1.2).sqrt() * rect.height() * 0.5;
            if h > 0.0 {
                let ink = if (off..off + slice).contains(&f) {
                    slice_ink
                } else {
                    input_ink
                };
                p.vline(x(f), middle - h..=middle + h, Stroke::new(1.0, ink));
            }
        }
    }
    // BeatRepeatViews.cs:204-206
    let line = |index: usize, rest: &'static str| {
        let token = if active == Some(index) {
            "Accent"
        } else {
            rest
        };
        Stroke::new(1.5, role(token))
    };
    p.vline(x(off), rect.y_range(), line(OFFSET, "VizInk"));
    p.extend(Shape::dashed_line(
        &[
            egui::pos2(x(end), rect.top()),
            egui::pos2(x(end), rect.bottom()),
        ],
        line(GATE, "TextSecondary"),
        3.0,
        3.0,
    ));
    ui.label(format!(
        "Offset {:.0}/16 · Gate {:.0}/16",
        off * 16.0,
        gate * 16.0
    ));
    let hit = ui.input(|i| i.pointer.interact_pos()).map(|p| {
        let gate = (p.x - x(end)).abs();
        usize::from(gate <= 8.0 && gate < (p.x - x(off)).abs())
    });
    panel.graph_fields(
        ui,
        &plot,
        [
            (OFFSET, egui::pos2(x(off), rect.center().y)),
            (GATE, egui::pos2(x(end), rect.center().y)),
        ],
        hit,
    );
}

fn hz(f: f64) -> f64 {
    FILTER_LOW * (FILTER_HIGH / FILTER_LOW).powf(f)
}

fn response(f: f64, cutoff: f64, width: f64, mode: usize) -> f64 {
    let band = width.exp2();
    let mut q = band.sqrt() / (band - 1.0);
    if mode != 1 {
        q = q.max(0.5);
    }
    let x = f / cutoff;
    let denominator = (1.0 - x * x).hypot(x / q);
    let numerator = [1.0, x / q, x * x][mode];
    20.0 * (numerator / denominator).max(1e-6).log10()
}

fn filter(ui: &mut Ui, panel: &mut Panel<'_>, later: usize) {
    let Some(plot) = panel.plot(
        ui,
        106.0,
        "Drag ↔ frequency · ↕ width · double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(5.0);
    let enabled = panel.value(FILTER_ON) >= 0.5;
    let mut f = panel.value(FILTER_FREQ);
    let mut w = panel.value(FILTER_WIDTH);
    if enabled && let Some(g) = plot.drag(ui) {
        let delta = g.at - g.start;
        f = panel.edit(g, FILTER_FREQ, f + f64::from(delta.x / rect.width()));
        w = panel.edit(
            g,
            FILTER_WIDTH,
            w + f64::from(delta.y / (0.8 * rect.height())),
        );
    }
    let cutoff = hz(f);
    let width = 0.5 + w * 3.0;
    let mode = choice(panel.value(18), 2);
    let point = |f: f64, cutoff, width| {
        let db = response(hz(f), cutoff, width, mode);
        egui::pos2(
            egui::lerp(rect.x_range(), f as f32),
            egui::lerp(rect.y_range(), ((12.0 - db) / 48.0).clamp(0.0, 1.0) as f32),
        )
    };
    let p = ui.painter().with_clip_rect(plot.rect);
    for f in [200.0_f64, 1000.0, 5000.0] {
        let t = (f / FILTER_LOW).ln() / (FILTER_HIGH / FILTER_LOW).ln();
        p.vline(
            egui::lerp(rect.x_range(), t as f32),
            rect.y_range(),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
    for t in [0.25, 0.5, 0.75] {
        p.hline(
            rect.x_range(),
            egui::lerp(rect.y_range(), t),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
    let curve = |cutoff, width| {
        (0..=80)
            .map(|i| point(f64::from(i) / 80.0, cutoff, width))
            .collect::<Vec<_>>()
    };
    if enabled && later > 1 && panel.value(19) >= 0.5 {
        let decay = (later - 1) as f64;
        let later_cutoff = (cutoff * (-panel.value(7) * 0.5 * decay).exp2()).clamp(20.0, 20_000.0);
        let later_width = (width * 0.75_f64.powf(decay)).max(0.2);
        p.extend(Shape::dashed_line(
            &curve(later_cutoff, later_width),
            Stroke::new(1.0, role("TextSecondary")),
            4.0,
            3.0,
        ));
    }
    // BeatRepeatViews.cs:326, FilterGraphBase.cs:129
    let ink = role(if enabled {
        "AccentBright"
    } else {
        "BorderStrong"
    });
    p.add(Shape::line(curve(cutoff, width), Stroke::new(1.7, ink)));
    if enabled {
        // FilterGraphBase.cs:136
        let core = if plot.gesture.is_some() {
            ink
        } else {
            role("BgSunken")
        };
        p.circle(point(f, cutoff, width), 4.0, core, Stroke::new(1.5, ink));
    }
    ui.label(format!(
        "{} · {:.0} Hz · {:.2} oct",
        if enabled {
            ["LP", "BP", "HP"][mode]
        } else {
            "Filter off"
        },
        cutoff,
        width
    ));
    let band = if !enabled {
        "Repeats unfiltered".to_owned()
    } else {
        match mode {
            0 => format!("Repeats only · below {cutoff:.0} Hz"),
            1 => {
                let edge = 2f64.powf(width * 0.5);
                format!(
                    "Repeats only · band {:.0}…{:.0} Hz",
                    cutoff / edge,
                    cutoff * edge
                )
            }
            _ => format!("Repeats only · above {cutoff:.0} Hz"),
        }
    };
    ui.label(band);
    panel.pad_fields(ui, &plot, [FILTER_FREQ, FILTER_WIDTH]);
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Context, Event, Pos2};
    use ndms_session::{Command, DeviceKind, ProjectSession};

    use super::*;
    use crate::devices_editor::effect_panel::tests::{button, drag, frame, plot, session};
    use crate::devices_editor::tests::{test_context, text_position};

    fn click(ctx: &Context, song: &ProjectSession, at: Pos2) {
        let (_, edits) = frame(
            ctx,
            song,
            vec![Event::PointerMoved(at), button(at, true), button(at, false)],
        );
        assert!(edits.is_empty(), "{edits:?}");
    }

    #[test]
    fn slice_handles_snap_and_filter_drag_undoes_both_parameters() {
        let ctx = test_context();
        let mut song = session(11);
        let first = frame(&ctx, &song, vec![]).0;
        text_position(&first.shapes, "8.00 beats · capture / repeat / dry");
        click(&ctx, &song, text_position(&first.shapes, "Slices"));
        let slices = frame(&ctx, &song, vec![]).0;
        let rect = plot(&slices).shrink(4.0);
        let point = |f: f32| egui::pos2(egui::lerp(rect.x_range(), f), rect.center().y);
        let edits = drag(&ctx, &song, point(0.0), point(0.26));
        assert!(matches!(
            &edits[..],
            [Command::SetDeviceParameter { index: OFFSET, value, .. }] if *value == 0.25
        ));
        song.apply_manual(song.stamp(), &edits).unwrap();
        let edits = drag(&ctx, &song, point(0.75), point(0.63));
        assert!(matches!(
            &edits[..],
            [Command::SetDeviceParameter { index: GATE, value, .. }] if *value == 0.375
        ));
        song.apply_manual(song.stamp(), &edits).unwrap();
        text_position(
            &frame(&ctx, &song, vec![]).0.shapes,
            "Offset 4/16 · Gate 6/16",
        );

        click(&ctx, &song, text_position(&slices.shapes, "Filter"));
        let filtered = frame(&ctx, &song, vec![]).0;
        let rect = plot(&filtered).shrink(5.0);
        let start = rect.center();
        let end = start + egui::vec2(rect.width() * 0.2, -rect.height() * 0.2);
        let off = drag(&ctx, &song, start, end);
        assert!(off.is_empty());
        let audio = DeviceKind::Audio;
        let device = song.device_id(song.track_id(0).unwrap(), audio, 0).unwrap();
        song.apply_manual(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: FILTER_ON,
                value: 1.0,
            }],
        )
        .unwrap();
        let original = song.document().manifest().clone();
        let edits = drag(&ctx, &song, start, end);
        assert!(
            matches!(&edits[..], [
                Command::SetDeviceParameter { index: FILTER_FREQ, value: f, .. },
                Command::SetDeviceParameter { index: FILTER_WIDTH, value: w, .. },
            ] if (*f - 0.7).abs() < 1e-5 && (*w - 0.25).abs() < 1e-5),
            "{edits:?}"
        );
        song.apply_manual(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);

        frame(
            &ctx,
            &song,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&ctx, &song, vec![Event::PointerMoved(end)]);
        song.apply_manual(song.stamp(), &edits).unwrap();
        assert!(frame(&ctx, &song, vec![button(end, false)]).1.is_empty());
    }

    #[test]
    fn repeat_filter_has_expected_pass_and_stop_bands() {
        let cutoff = 1000.0;
        assert!(response(cutoff / 10.0, cutoff, 2.0, 0) > -0.1);
        assert!(response(cutoff * 10.0, cutoff, 2.0, 0) < -39.0);
        assert!(response(cutoff / 10.0, cutoff, 2.0, 2) < -39.0);
        assert!(response(cutoff * 10.0, cutoff, 2.0, 2) > -0.1);
        assert!(response(cutoff, cutoff, 2.0, 1).abs() < 1e-10);
    }
}

#[cfg(test)]
mod performance;
