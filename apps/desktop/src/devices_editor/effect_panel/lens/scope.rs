// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::VecDeque;

use eframe::egui::{self, Id, Painter, Pos2, Rect, Shape, Stroke, Ui};

use super::{
    CURVE, Controls, Linear, Log, PERCENT, Panel, choices, mark, message, note, on, read, sample,
    text, x_at, x_fraction,
};
use crate::devices_editor::sidechain;
use crate::theme::role;

const RAW_MAX: usize = 16_384;
const SYNC_HEADER: usize = 8;
const SYNC_COLUMNS: usize = 1024;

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
    // The trigger keeps capturing while the graph shows beats, so the readings, Re-arm and
    // Export stay as in LensDeviceBody.cs:355-383.
    let capture = Capture::read(panel);
    let mut positions = [26, 27].map(|index| panel.value(index) as f32);
    if synced {
        draw_synced(ui, panel, height);
    } else {
        draw_triggered(
            ui,
            panel,
            id,
            cursors.then_some(&mut positions),
            height,
            capture.as_ref(),
        );
    }
    readings(ui, panel, capture.as_ref(), cursors.then_some(positions));
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(!synced, |ui| {
            timed(ui, |ui| {
                controls.number(ui, panel, 15, ("Time/Div", "ms"), Log(0.02, 20.), 3);
            });
        });
        controls.number(ui, panel, 16, ("Volt/Div", ""), Log(0.02, 2.), 2);
        ui.add_enabled_ui(!synced, |ui| {
            controls.number(ui, panel, 19, ("Trig level", ""), Linear(2., -1.), 2);
        });
    });
    if cursors {
        let span = Linear(span_ms(panel), 0.);
        timed(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                controls.number(ui, panel, 26, ("A pos", "ms"), span, 3);
                controls.number(ui, panel, 27, ("B pos", "ms"), span, 3);
            });
        });
    } else {
        if let Some(track) = panel.key_owner() {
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
            controls.number(ui, panel, 22, ("Persist s", "s"), Log(0.05, 2.), 2);
            controls.number(ui, panel, 23, ("Traces", ""), Linear(7., 1.), 0);
            controls.number(ui, panel, 24, ("Bright %", "%"), PERCENT, 0);
        });
    }
}

/// The press, the pointer and the peak that a dragged cursor snapped to.
type Snap = (ndms_session::Stamp, Pos2, Pos2, f32);

fn span_ms(panel: &Panel<'_>) -> f64 {
    8. * 0.02 * 1000_f64.powf(panel.value(15))
}

/// A time in the unit that suits it (LensDeviceBody.cs Ms).
fn time(ms: f64) -> String {
    if ms >= 1000.0 {
        format!("{:.2} s", ms / 1000.0)
    } else if ms >= 1.0 {
        format!("{ms:.2} ms")
    } else {
        format!("{:.0} µs", ms * 1000.0)
    }
}

/// Shows the number fields inside as times. Typing still takes any time unit.
fn timed(ui: &mut Ui, show: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        ui.style_mut().number_formatter = egui::style::NumberFormatter::new(|ms, _| time(ms));
        show(ui);
    });
}

/// At most this many decimals, as .NET's "0.##".
fn trimmed(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    text.trim_end_matches('0').trim_end_matches('.').into()
}

/// "1 bar", "2 beats" or "1/4 beat" (LensViews.cs:479-486).
fn span_name(beats: f64, beats_per_bar: f64) -> String {
    let bars = beats / beats_per_bar;
    if beats > beats_per_bar - 1e-6 && (bars - bars.round()).abs() < 1e-6 {
        let plural = if bars.round() == 1.0 { "" } else { "s" };
        format!("{bars:.0} bar{plural}")
    } else if beats < 1.0 - 1e-6 {
        format!("1/{:.0} beat", 1.0 / beats)
    } else {
        let plural = if (beats - 1.0).abs() < 1e-6 { "" } else { "s" };
        format!("{} beat{plural}", trimmed(beats, 2))
    }
}

/// The bar and beat of a song position, counted from one (LensViews.cs:489-497).
fn bar_beat(beat: f64, beats_per_bar: f64) -> String {
    let bar = (beat / beats_per_bar + 1e-9).floor();
    let inside = beat - bar * beats_per_bar;
    let inside = if (inside - inside.round()).abs() < 1e-6 {
        inside.round()
    } else {
        inside
    };
    format!("{}.{}", bar + 1.0, trimmed(inside + 1.0, 2))
}

/// The last triggered window, which Lens keeps taking in both graph modes.
struct Capture {
    samples: Vec<f32>,
    rate: f32,
    trace: [f32; CURVE],
}

impl Capture {
    fn read(panel: &Panel<'_>) -> Option<Self> {
        let mut raw = vec![0.0; RAW_MAX];
        let count = read(panel, 3, &mut raw);
        raw.truncate(count);
        let rate = *panel.scope.get(18)?;
        (panel.scope.len() >= 22
            && raw.len() >= 2
            && rate.is_finite()
            && rate >= 1.0
            && rate < u32::MAX as f32
            && raw.iter().all(|sample| sample.is_finite()))
        .then(|| Self {
            // Another read could already show the next window, and Export writes these samples.
            trace: ndms_effects::lens_trace(&raw),
            samples: raw,
            rate,
        })
    }
}

fn readings(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    capture: Option<&Capture>,
    cursors: Option<[f32; 2]>,
) {
    if let Some(capture) = capture {
        let status = if panel.scope[19] >= 0.5 {
            "Held"
        } else if panel.scope[7] >= 0.5 {
            "Triggered"
        } else {
            "Free-run"
        };
        ui.label(format!(
            "{status} · {} · Vpp {:.3} · RMS {:.3}",
            time(panel.scope[12].into()),
            panel.scope[10],
            panel.scope[11]
        ));
        if let Some([a, b]) = cursors {
            let delta_ms = (b - a).abs() * span_ms(panel) as f32;
            let hz = if delta_ms > 0.0 {
                1000.0 / delta_ms
            } else {
                0.0
            };
            let delta_v = sample(&capture.trace, b) - sample(&capture.trace, a);
            ui.label(format!(
                "Δt {delta_ms:.3} ms · {hz:.1} Hz · ΔV {delta_v:+.3} · {}",
                note(hz)
            ));
        }
        let hz = panel.scope[9];
        if hz > 0.0 {
            ui.small(crate::settings::loc_format(
                "Period {0} ms · {1} Hz",
                &[&format!("{:.3}", 1000.0 / hz), &format!("{hz:.1}")],
            ));
        }
    }
    if cursors.is_none() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(panel.observer.is_some(), egui::Button::new("Re-arm"))
            .clicked()
        {
            panel.device_action(0, 0, 0.0);
        }
        if ui
            .add_enabled(capture.is_some(), egui::Button::new("Export WAV"))
            .on_hover_text("Save the captured scope window")
            .clicked()
            && let Some(capture) = capture
        {
            panel.export_mono_wave(
                "Nota Lens capture.wav",
                capture.rate.round() as u32,
                capture.samples.clone(),
            );
        }
    });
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

fn draw_triggered(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    id: Id,
    mut cursors: Option<&mut [f32; 2]>,
    height: f32,
    capture: Option<&Capture>,
) {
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
    let key = capture.is_some()
        && on(panel, 39)
        && panel.scope.get(20).is_some_and(|value| *value >= 0.5);
    let stacked = key && on(panel, 41);
    let main = lane(rect, stacked, false);
    let key_lane = lane(rect, stacked, true);
    let mut trigger = 2.0 * panel.value(19) as f32 - 1.0;
    if let Some(g) = plot.gesture {
        let grabbed = cursors.as_deref_mut().and_then(|positions| {
            let [a, b] = positions.map(|at| (g.start.x - x_at(rect, at)).abs());
            (a.min(b) <= 6.0)
                .then(|| usize::from(b < a))
                .map(|at| (at, positions))
        });
        if let Some((cursor, positions)) = grabbed {
            let position = x_fraction(rect, g.at.x);
            // LensViews.cs:350-363 snaps as the pointer moves. The running trace, and a release
            // that does not move, leave the cursor on the peak it already holds.
            let peak = id.with("snapped-cursor");
            let position = match ui.data(|data| data.get_temp::<Snap>(peak)) {
                _ if !on(panel, 28) => position,
                Some((stamp, start, at, held))
                    if (stamp, start, at) == (panel.stamp, g.start, g.at) =>
                {
                    held
                }
                _ => capture.map_or(position, |capture| snap(&capture.trace, position)),
            };
            ui.data_mut(|data| {
                if g.commit {
                    data.remove::<Snap>(peak);
                } else {
                    data.insert_temp::<Snap>(peak, (panel.stamp, g.start, g.at, position));
                }
            });
            positions[cursor] = panel.edit(g, 26 + cursor, f64::from(position)) as f32;
        } else if (g.start.y - voltage_y(main, trigger, volts)).abs() <= 8.0 {
            let next = 0.5 + 2.0 * volts * (main.center().y - g.at.y) / main.height();
            trigger = 2.0 * panel.edit(g, 19, f64::from(next)) as f32 - 1.0;
        }
    }

    // LensViews.cs:131-133, 396, 451-456.
    let faint = role("GridBeat");
    for i in 1..8 {
        painter.vline(
            x_at(rect, i as f32 / 8.0),
            rect.y_range(),
            Stroke::new(1.0, if i == 4 { role("WellGrid") } else { faint }),
        );
    }
    for band in [main, key_lane] {
        for i in 1..4 {
            painter.hline(
                band.x_range(),
                egui::lerp(band.y_range(), i as f32 / 4.0),
                Stroke::new(1.0, if i == 2 { role("GridBar") } else { faint }),
            );
        }
        if !stacked {
            break;
        }
    }

    if let Some(capture) = capture {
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
            let trail = role("VizInk");
            for (at, old) in &state.traces {
                let opacity = (1.0 - (now - at) / life) as f32;
                draw_trace(
                    &painter,
                    main,
                    old,
                    volts,
                    Stroke::new(1.0, trail.gamma_multiply_u8((90.0 * opacity) as u8)),
                );
            }
            if !held
                && now >= state.next
                && state
                    .traces
                    .front()
                    .is_none_or(|(_, old)| *old != capture.trace)
            {
                state.next = now + life / max as f64;
                state.traces.push_front((now, capture.trace));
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
            &capture.trace,
            volts,
            Stroke::new(1.0 + bright, role("VizInk")),
        );
        if key {
            let mut trace = [0.0; CURVE];
            if read(panel, 5, &mut trace) == CURVE && trace.iter().all(|value| value.is_finite()) {
                draw_trace(
                    &painter,
                    key_lane,
                    &trace,
                    volts / key_gain,
                    Stroke::new(1.0 + 0.8 * bright, role("Teal")),
                );
            }
        }
    } else {
        ui.data_mut(|data| data.remove::<Persistence>(id.with("afterglow")));
        message(&painter, rect, "Waiting for capture");
    }
    painter.hline(
        rect.x_range(),
        voltage_y(main, trigger, volts),
        Stroke::new(1.0, role("TextTertiary")),
    );
    painter.vline(
        x_at(rect, 0.25),
        rect.y_range(),
        Stroke::new(1.0, role("VizInk").gamma_multiply_u8(0x80)),
    );
    axis(&painter, rect, "0", &time(span_ms(panel)));
    if let Some(positions) = cursors {
        for (&mut at, name) in positions.iter_mut().zip(["A", "B"]) {
            let x = x_at(rect, at);
            mark(&painter, rect, x, 0xAA);
            let label_x = (x + 3.0).min(rect.right() - 8.0);
            painter.text(
                egui::pos2(label_x, rect.top()),
                egui::Align2::LEFT_TOP,
                name,
                egui::FontId::monospace(10.0),
                role("AccentBright"),
            );
        }
    }
}

/// The ends of the time axis, in the lower corners.
fn axis(painter: &Painter, rect: Rect, left: &str, right: &str) {
    text(painter, rect.left_bottom(), egui::Align2::LEFT_BOTTOM, left);
    text(
        painter,
        rect.right_bottom(),
        egui::Align2::RIGHT_BOTTOM,
        right,
    );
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
    let synced = mode >= 0.5;
    let [beats, per_bar, first] = [span, beats_per_bar, start].map(f64::from);
    // Beats, or quarters of a span of one beat or less (LensViews.cs:510-524).
    let step = if beats <= 1.0 + 1e-6 {
        beats / 4.0
    } else {
        1.0
    };
    let lines = (beats / step).round();
    for line in 1..lines as usize {
        let at = (first + line as f64 * step) / per_bar;
        let strong = synced && (at - at.round()).abs() < 1e-6;
        let beat = at * per_bar;
        // LensViews.cs:513-518.
        let ink = if strong {
            role("GridBar")
        } else if !synced {
            role("GridBeat")
        } else if (beat - beat.round()).abs() < 1e-6 {
            role("WellGrid")
        } else {
            role("GridBeat").gamma_multiply_u8(0x88)
        };
        painter.vline(
            x_at(rect, line as f32 / lines as f32),
            rect.y_range(),
            Stroke::new(1.0, ink),
        );
    }
    let [main_ink, key_ink] = [role("VizInk"), role("Teal")];
    for (i, column) in data
        .chunks_exact(5)
        .enumerate()
        .filter(|(_, samples)| samples.iter().all(|x| x.is_finite()))
    {
        let x = x_at(rect, i as f32 / (SYNC_COLUMNS - 1) as f32);
        let opacity = if column[4] > 0.5 { 0x73 } else { 0xFF };
        painter.vline(
            x,
            voltage_y(main, column[1], volts)..=voltage_y(main, column[0], volts),
            Stroke::new(1.0, main_ink.gamma_multiply_u8(opacity)),
        );
        if key {
            let volts = volts / key_gain;
            painter.vline(
                x,
                voltage_y(key_lane, column[3], volts)..=voltage_y(key_lane, column[2], volts),
                Stroke::new(1.0, key_ink.gamma_multiply_u8(opacity)),
            );
        }
    }
    let name = span_name(beats, per_bar);
    if synced {
        mark(&painter, rect, x_at(rect, playhead.clamp(0.0, 1.0)), 0xC0);
        let ends = [first, first + beats].map(|beat| bar_beat(beat, per_bar));
        axis(&painter, rect, &ends[0], &ends[1]);
    } else {
        axis(&painter, rect, &format!("−{name}"), "now");
    }
    ui.label(format!(
        "{name} · {} BPM{}",
        trimmed(bpm.into(), 1),
        if synced { "" } else { " · Stopped" }
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_and_beat_labels_choose_the_pinned_unit() {
        // LensDeviceBody.cs Ms and LensViews.cs:479-497, 606.
        for (ms, label) in [
            (0.02, "20 µs"),
            (0.16, "160 µs"),
            (1.0, "1.00 ms"),
            (20.0, "20.00 ms"),
            (1250.0, "1.25 s"),
        ] {
            assert_eq!(time(ms), label);
        }
        for (beats, per_bar, label) in [
            (0.25, 4.0, "1/4 beat"),
            (0.5, 4.0, "1/2 beat"),
            (1.0, 4.0, "1 beat"),
            (2.0, 4.0, "2 beats"),
            (4.0, 4.0, "1 bar"),
            (16.0, 4.0, "4 bars"),
            (3.0, 3.0, "1 bar"),
            (7.0, 3.5, "2 bars"),
            (2.0, 1.5, "2 beats"),
        ] {
            assert_eq!(span_name(beats, per_bar), label, "{beats} in {per_bar}");
        }
        for (beat, label) in [
            (0.0, "1.1"),
            (18.0, "5.3"),
            (2.25, "1.3.25"),
            (7.5, "2.4.5"),
        ] {
            assert_eq!(bar_beat(beat, 4.0), label);
        }
    }
}
