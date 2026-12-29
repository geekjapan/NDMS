// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::VecDeque;

use eframe::egui::{self, Color32, Id, Painter, Rect, Shape, Stroke, Ui};

use super::{
    CURVE, Controls, Linear, Log, PERCENT, Panel, choices, mark, message, note, on, read, sample,
    text, x_at, x_fraction,
};
use crate::devices_editor::sidechain;
use crate::theme::{GRID, INK, LINE, MUTED, TRACKS};

const RAW_MAX: usize = 16_384;
const SYNC_HEADER: usize = 8;
const SYNC_COLUMNS: usize = 1024;
const KEY: Color32 = TRACKS[0];

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>, id: Id, height: f32, controls: &Controls) {
    let synced = on(panel, 37);
    let cursors = on(panel, 25);
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, 37, "Sync");
        if synced {
            choices(
                ui,
                panel,
                controls,
                38,
                &[
                    "¼ beat", "½ beat", "1 beat", "2 beats", "1 bar", "2 bars", "4 bars",
                ],
            );
        } else {
            choices(ui, panel, controls, 17, &["Auto", "Normal", "Single"]);
            choices(ui, panel, controls, 18, &["Rising", "Falling"]);
        }
    });
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, 21, "Afterglow");
        controls.toggle(ui, panel, 25, "Cursors");
        choices(ui, panel, controls, 41, &["Overlay", "Stacked"]);
        if cursors {
            controls.toggle(ui, panel, 28, "Snap to peaks");
        } else {
            controls.toggle(ui, panel, 39, "Key");
        }
    });
    if synced {
        draw_synced(ui, panel, height);
        // The grid has no draggable trigger or cursors. The side panel
        // still measures and exports the separate raw trigger capture.
        if cursors {
            let mut raw = [0.; RAW_MAX];
            let mut trace = [0.; CURVE];
            let (capture, rate) = read_capture(panel, &mut raw, &mut trace);
            if capture.is_some() {
                ui.small("Triggered capture");
                measure(
                    ui,
                    panel,
                    panel.value(26) as f32,
                    panel.value(27) as f32,
                    &trace,
                );
            }
            capture_actions(ui, panel, capture, rate);
        } else if let Some(scope) = panel.scope.get(..13) {
            ui.small(format!("Vpp {:.3} · RMS {:.3}", scope[10], scope[11]));
        }
    } else {
        draw_triggered(ui, panel, id, cursors, height);
    }
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(!synced, |ui| {
            super::time_number(ui, panel, controls, 15, "Time/Div", Log(0.02, 20.));
        });
        controls.number(ui, panel, 16, ("Volt/Div", ""), Log(0.02, 2.), 2);
        ui.add_enabled_ui(!synced, |ui| {
            controls.number(ui, panel, 19, ("Trig level", ""), Linear(2., -1.), 2);
        });
    });
    if cursors {
        let span = Linear(span_ms(panel), 0.);
        ui.horizontal_wrapped(|ui| {
            super::time_number(ui, panel, controls, 26, "A pos", span);
            super::time_number(ui, panel, controls, 27, "B pos", span);
        });
    } else {
        if let Some(track) = controls.track {
            let label = ui.label("Key source");
            // Lens draws a whole track. The AUX and carrier menus also offer individual parts.
            if let Some(change) = sidechain::picker(
                ui,
                panel.session,
                track,
                sidechain::Route::track(panel.card.value),
                (label.id, "No key"),
                false,
                false,
            ) {
                panel
                    .commands
                    .push(ndms_session::Command::SetDeviceSidechain {
                        device: panel.card.id,
                        source: change.source,
                    });
            }
        }
        ui.horizontal_wrapped(|ui| {
            controls.number(ui, panel, 40, ("Key gain dB", "db"), Linear(48., -24.), 1);
            controls.number(ui, panel, 20, ("Holdoff ms", "ms"), Linear(200., 0.), 0);
            super::time_number(ui, panel, controls, 22, "Persist", Log(0.05, 2.));
            controls.number(ui, panel, 23, ("Traces", ""), Linear(7., 1.), 0);
            controls.number(ui, panel, 24, ("Bright %", "%"), PERCENT, 0);
        });
    }
}

fn span_ms(panel: &Panel<'_>) -> f64 {
    8. * 0.02 * 1000_f64.powf(panel.value(15))
}

#[derive(Clone, Default)]
struct Persistence {
    instance: u32,
    next: f64,
    traces: VecDeque<(f64, [f32; CURVE])>,
}

fn lane(rect: Rect, stacked: bool, key: bool) -> Rect {
    if !stacked {
        return rect;
    }
    if key {
        Rect::from_min_max(
            egui::pos2(rect.left(), rect.center().y),
            rect.right_bottom(),
        )
    } else {
        Rect::from_min_max(rect.left_top(), egui::pos2(rect.right(), rect.center().y))
    }
}

fn voltage_y(lane: Rect, sample: f32, volts: f32) -> f32 {
    lane.center().y - (sample / (2.0 * volts)).clamp(-1.0, 1.0) * lane.height() * 0.5
}

fn draw_trace(painter: &Painter, lane: Rect, trace: &[f32], volts: f32, stroke: Stroke) {
    painter.add(Shape::line(
        trace
            .iter()
            .enumerate()
            .map(|(i, &value)| {
                let at = i as f32 / (trace.len() - 1) as f32;
                egui::pos2(x_at(lane, at), voltage_y(lane, value, volts))
            })
            .collect(),
        stroke,
    ));
}

fn snap(values: &[f32], position: f32) -> f32 {
    if values.len() < 3 {
        return position;
    }
    let center = (position * (values.len() - 1) as f32).round() as usize;
    let spread = (values.len() / 40).max(1);
    let start = center.saturating_sub(spread).max(1);
    let end = (center + spread).min(values.len() - 2);
    (start..=end)
        .filter(|&i| {
            let at = values[i].abs();
            let before = values[i - 1].abs();
            let after = values[i + 1].abs();
            at >= before && at >= after && (at > before || at > after)
        })
        .max_by(|&a, &b| {
            values[a]
                .abs()
                .total_cmp(&values[b].abs())
                .then_with(|| b.abs_diff(center).cmp(&a.abs_diff(center)))
        })
        .map_or(position, |i| i as f32 / (values.len() - 1) as f32)
}

fn scale(panel: &Panel<'_>) -> (f32, f32) {
    let volts = 0.02 * 100.0_f32.powf(panel.value(16) as f32);
    let key_gain = 10.0_f32.powf((-24.0 + 48.0 * panel.value(40) as f32) / 20.0);
    (volts, key_gain)
}

fn draw_triggered(ui: &mut Ui, panel: &mut Panel<'_>, id: Id, cursors: bool, height: f32) {
    let Some(plot) = panel.plot(
        ui,
        height,
        "Lens scope · Drag the trigger level or A/B cursors",
    ) else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let painter = ui.painter().with_clip_rect(plot.rect);
    let (volts, key_gain) = scale(panel);
    let mut raw = [0.0; RAW_MAX];
    let mut trace = [0.; CURVE];
    let (capture, rate) = read_capture(panel, &mut raw, &mut trace);
    let key = capture.is_some()
        && on(panel, 39)
        && panel.scope.get(20).is_some_and(|value| *value >= 0.5);
    let stacked = key && on(panel, 41);
    let main = lane(rect, stacked, false);
    let key_lane = lane(rect, stacked, true);
    let mut trigger = 2.0 * panel.value(19) as f32 - 1.0;
    let mut a = panel.value(26) as f32;
    let mut b = panel.value(27) as f32;
    if let Some(g) = plot.gesture {
        let da = (g.start.x - x_at(rect, a)).abs();
        let db = (g.start.x - x_at(rect, b)).abs();
        if cursors && da.min(db) <= 6.0 {
            let position = x_fraction(rect, g.at.x);
            let position = if on(panel, 28) {
                capture.map_or(position, |_| snap(&trace, position))
            } else {
                position
            };
            if da <= db {
                a = panel.edit(g, 26, f64::from(position)) as f32;
            } else {
                b = panel.edit(g, 27, f64::from(position)) as f32;
            }
        } else if (g.start.y - voltage_y(main, trigger, volts)).abs() <= 8.0 {
            let next = 0.5 + 2.0 * volts * (main.center().y - g.at.y) / main.height();
            trigger = 2.0 * panel.edit(g, 19, f64::from(next)) as f32 - 1.0;
        }
    }

    for i in 1..8 {
        painter.vline(
            x_at(rect, i as f32 / 8.0),
            rect.y_range(),
            Stroke::new(1.0, GRID),
        );
    }
    for band in [main, key_lane] {
        for i in 1..4 {
            painter.hline(
                band.x_range(),
                egui::lerp(band.y_range(), i as f32 / 4.0),
                Stroke::new(1.0, GRID),
            );
        }
        if !stacked {
            break;
        }
    }

    let hz = if capture.is_some() {
        let held = panel.scope[19] >= 0.5;
        let history = id.with("afterglow");
        if on(panel, 21) {
            let now = ui.input(|input| input.time);
            let life = 0.05 * 40.0_f64.powf(panel.value(22));
            let max = 1 + (7.0 * panel.value(23)).round() as usize;
            let instance = panel.scope[21].to_bits();
            let mut state = ui
                .data_mut(|data| data.remove_temp::<Persistence>(history))
                .filter(|state| state.instance == instance)
                .unwrap_or_else(|| Persistence {
                    instance,
                    ..Default::default()
                });
            state.traces.retain(|(stamp, _)| now - stamp < life);
            for (at, old) in &state.traces {
                let opacity = (1.0 - (now - at) / life) as f32;
                draw_trace(
                    &painter,
                    main,
                    old,
                    volts,
                    Stroke::new(1.0, MUTED.gamma_multiply(0.42 * opacity)),
                );
            }
            if !held
                && now >= state.next
                && state.traces.front().is_none_or(|(_, old)| *old != trace)
            {
                state.next = now + life / max as f64;
                state.traces.push_front((now, trace));
            }
            state.traces.truncate(max);
            ui.data_mut(|data| data.insert_temp(history, state));
        } else {
            ui.data_mut(|data| data.remove::<Persistence>(history));
        }
        let bright = panel.value(24) as f32;
        draw_trace(
            &painter,
            main,
            &trace,
            volts,
            Stroke::new(1.0 + bright, INK),
        );
        if key {
            let mut trace = [0.0; CURVE];
            if read(panel, 5, &mut trace) == CURVE && trace.iter().all(|value| value.is_finite()) {
                draw_trace(
                    &painter,
                    key_lane,
                    &trace,
                    volts / key_gain,
                    Stroke::new(1.0 + 0.8 * bright, KEY),
                );
            }
        }
        let status = if held {
            "Held"
        } else if panel.scope[7] >= 0.5 {
            "Triggered"
        } else {
            "Free-run"
        };
        ui.label(format!(
            "{status} · {:.3} ms · Vpp {:.3} · RMS {:.3}",
            panel.scope[12], panel.scope[10], panel.scope[11]
        ));
        if cursors {
            measure(ui, panel, a, b, &trace);
        }
        panel.scope[9]
    } else {
        ui.data_mut(|data| data.remove::<Persistence>(id.with("afterglow")));
        message(&painter, rect, "Waiting for capture");
        0.0
    };
    if hz > 0.0 {
        ui.small(format!("Period {:.3} ms · {hz:.1} Hz", 1000.0 / hz));
    }
    painter.hline(
        rect.x_range(),
        voltage_y(main, trigger, volts),
        Stroke::new(1.0, MUTED),
    );
    painter.vline(x_at(rect, 0.25), rect.y_range(), Stroke::new(1.0, LINE));
    if cursors {
        for (at, name) in [(a, "A"), (b, "B")] {
            let x = x_at(rect, at);
            mark(&painter, rect, x);
            let label_x = (x + 3.0).min(rect.right() - 8.0);
            text(
                &painter,
                egui::pos2(label_x, rect.top()),
                egui::Align2::LEFT_TOP,
                name,
            );
        }
        capture_actions(ui, panel, capture, rate);
    }
}

fn read_capture<'a>(
    panel: &Panel<'_>,
    raw: &'a mut [f32],
    trace: &mut [f32; CURVE],
) -> (Option<&'a [f32]>, f32) {
    let count = read(panel, 3, raw);
    let rate = panel.scope.get(18).copied().unwrap_or_default();
    let capture = raw.get(..count).filter(|samples| {
        panel.scope.len() >= 22
            && samples.len() >= 2
            && rate.is_finite()
            && rate >= 1.0
            && rate < u32::MAX as f32
            && samples.iter().all(|sample| sample.is_finite())
    });
    let capture =
        capture.filter(|_| read(panel, 2, trace) == CURVE && trace.iter().all(|p| p.is_finite()));
    (capture, rate)
}

fn measure(ui: &mut Ui, panel: &Panel<'_>, a: f32, b: f32, trace: &[f32; CURVE]) {
    let delta_ms = (b - a).abs() * span_ms(panel) as f32;
    let hz = if delta_ms > 0.0 {
        1000.0 / delta_ms
    } else {
        0.0
    };
    let delta_v = sample(trace, b) - sample(trace, a);
    ui.label(format!(
        "Δt {delta_ms:.3} ms · {hz:.1} Hz · ΔV {delta_v:+.3} · {}",
        note(hz)
    ));
}

fn capture_actions(ui: &mut Ui, panel: &mut Panel<'_>, capture: Option<&[f32]>, rate: f32) {
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(panel.observer.is_some(), egui::Button::new("Re-arm"))
            .clicked()
        {
            panel.device_action(0, 0, 0.0);
        }
        if ui
            .add_enabled(capture.is_some(), egui::Button::new("Export WAV"))
            .on_hover_text("Save the triggered scope window")
            .clicked()
            && let Some(samples) = capture
        {
            panel.export_mono_wave(
                "Nota Lens capture.wav",
                rate.round() as u32,
                samples.to_vec(),
            );
        }
    });
}

fn draw_synced(ui: &mut Ui, panel: &Panel<'_>, height: f32) {
    let Some(plot) = panel.plot(ui, height, "Lens beat-synced scope") else {
        return;
    };
    let rect = plot.rect.shrink(4.0);
    let painter = ui.painter().with_clip_rect(plot.rect);
    let mut buffer = [0.0; SYNC_HEADER + SYNC_COLUMNS * 5];
    if read(panel, 6, &mut buffer) != buffer.len() {
        message(&painter, rect, "Waiting for capture");
        return;
    }
    let [mode, playhead, bpm, beats_per_bar, span, start, key_live, _] = buffer[..SYNC_HEADER]
        .try_into()
        .expect("fixed size sync header");
    let data = &buffer[SYNC_HEADER..];
    if !(bpm > 0.0
        && beats_per_bar >= 1.0
        && span > 0.0
        && data.chunks_exact(5).any(|column| column[4].is_finite()))
    {
        message(&painter, rect, "Waiting for capture");
        return;
    }
    let key = key_live >= 0.5 && on(panel, 39);
    let stacked = key && on(panel, 41);
    let (volts, key_gain) = scale(panel);
    let main = lane(rect, stacked, false);
    let key_lane = lane(rect, stacked, true);
    for beat in 0..=(span.ceil() as usize).min(128) {
        let offset = beat as f32 - start.fract();
        if (0.0..=1.0).contains(&(offset / span)) {
            let strong = (start.floor() + beat as f32).rem_euclid(beats_per_bar) < 0.001;
            painter.vline(
                x_at(rect, offset / span),
                rect.y_range(),
                Stroke::new(1.0, if strong { MUTED } else { GRID }),
            );
        }
    }
    for (i, column) in data
        .chunks_exact(5)
        .enumerate()
        .filter(|(_, samples)| samples.iter().all(|x| x.is_finite()))
    {
        let x = x_at(rect, i as f32 / (SYNC_COLUMNS - 1) as f32);
        let opacity = if column[4] > 0.5 { 0.4 } else { 1.0 };
        painter.vline(
            x,
            voltage_y(main, column[1], volts)..=voltage_y(main, column[0], volts),
            Stroke::new(1.0, INK.gamma_multiply(opacity)),
        );
        if key {
            let volts = volts / key_gain;
            painter.vline(
                x,
                voltage_y(key_lane, column[3], volts)..=voltage_y(key_lane, column[2], volts),
                Stroke::new(1.0, KEY.gamma_multiply(opacity)),
            );
        }
    }
    if mode >= 0.5 {
        mark(&painter, rect, x_at(rect, playhead.clamp(0.0, 1.0)));
    }
    ui.label(format!(
        "{span} beats · {bpm:.1} BPM{}",
        if mode >= 0.5 { "" } else { " · Stopped" }
    ));
}
