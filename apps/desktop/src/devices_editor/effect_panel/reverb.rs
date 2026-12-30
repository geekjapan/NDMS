// SPDX-License-Identifier: AGPL-3.0-only
// Reverb's decay and tone plots follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, Rect, Shape, Stroke, StrokeKind, Ui};

use super::compact::{Controls, PERCENT, Scale};
use super::delay::graph::{
    self, Cut, History, LEVEL_POINTS, POINT_SECONDS, axis, duration, handle, hz_label, levels,
};
use super::{Panel, frequency, tabs};
use crate::theme::role;

const DECAY: usize = 0;
const DAMP: usize = 1;
const PRE: usize = 2;
const SIZE: usize = 3;
const ALGORITHM: usize = 10;
const FREEZE: usize = 11;
const EARLY: usize = 15;
const EARLY_MS: [f64; 8] = [7.3, 11.9, 16.1, 23.4, 29.7, 37.9, 47.3, 61.1];
const EARLY_GAIN: [f32; 8] = [1.0, 0.78, 0.86, 0.62, 0.66, 0.5, 0.42, 0.34];
const WINDOWS: [f64; 9] = [0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0];

fn space(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, small: bool, measured: &Trace) {
    tail(ui, panel, measured);
    if !small {
        graph::wet_level(ui, panel.scope);
    }
    controls.segments(
        ui,
        panel,
        ALGORITHM,
        "Algorithm",
        &["Hall", "Room", "Plate", "Chamber"],
    );
    ui.horizontal_wrapped(|ui| {
        controls.dial(ui, panel, DECAY, ("Decay s", "s"), Scale::Log(0.2, 12.0), 2);
        controls.dial(ui, panel, PRE, ("Pre ms", "ms"), Scale::Linear(200., 0.), 0);
        controls.dial(ui, panel, SIZE, ("Size %", "%"), PERCENT, 0);
        if small {
            controls.dial(ui, panel, 12, ("Dry/wet %", "%"), PERCENT, 0);
        }
    });
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let measured = measure(ui, panel);
    space(ui, panel, controls, true, &measured);
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let measured = measure(ui, panel);
    let c = Controls::new(panel);
    let modulation = tabs(ui, &["Space", "Tone · Mod"]) == 1;
    super::space::layout(
        ui,
        panel,
        |ui, panel| {
            if modulation {
                tone(ui, panel);
                c.switches(ui, panel, &[(17, "Vintage"), (16, "Mod on tail")]);
                ui.horizontal_wrapped(|ui| {
                    c.dial(
                        ui,
                        panel,
                        5,
                        ("Low cut Hz", "hz"),
                        Scale::Log(20., 1000.),
                        0,
                    );
                    c.dial(
                        ui,
                        panel,
                        6,
                        ("High cut Hz", "hz"),
                        Scale::Log(1000., 20000.),
                        0,
                    );
                    c.dial(ui, panel, DAMP, ("HF damp %", "%"), PERCENT, 0);
                });
            } else {
                space(ui, panel, &c, false, &measured);
            }
        },
        |ui, panel| {
            if modulation {
                ui.horizontal_wrapped(|ui| {
                    c.number(ui, panel, 8, ("Rate Hz", "hz"), Scale::Log(0.05, 5.), 2);
                    c.number(ui, panel, 9, ("Depth %", "%"), PERCENT, 0);
                    c.number(ui, panel, 7, ("Width %", "%"), PERCENT, 0);
                    c.number(
                        ui,
                        panel,
                        18,
                        ("Mono f Hz", "hz"),
                        Scale::LowOff(30., 500.),
                        0,
                    );
                });
                c.switches(ui, panel, &[(20, "Latency comp")]);
            } else {
                c.switches(
                    ui,
                    panel,
                    &[
                        (FREEZE, "Freeze"),
                        (EARLY, "Early reflections"),
                        (19, "Wet only"),
                    ],
                );
                c.number(ui, panel, 4, ("Diffuse %", "%"), PERCENT, 0);
                super::live_actions(ui, 2, panel, false);
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                c.dial(ui, panel, 14, ("Dry dB", "db"), Scale::ChamberDry, 1);
                c.dial(ui, panel, 12, ("Dry/wet %", "%"), PERCENT, 0);
                c.dial(ui, panel, 13, ("Out dB", "db"), Scale::ReverbOut, 1);
            });
            if panel.value(19) >= 0.5 {
                ui.weak(loc("Wet only · Dry and Dry/wet bypassed"));
            }
        },
    );
}

fn rt60(value: f64) -> f64 {
    0.2 * 60.0_f64.powf(value)
}

fn decay_at(hz: f64, rt: f64, damp: f64, loop_seconds: f64, rate: f64) -> f64 {
    let damp = damp * 0.4;
    let omega = std::f64::consts::TAU * hz / rate;
    let magnitude = (1.0 - damp) / (1.0 - 2.0 * damp * omega.cos() + damp * damp).sqrt();
    let gain = 10.0_f64.powf(-3.0 * loop_seconds / rt).min(0.995) * magnitude;
    -3.0 * loop_seconds / gain.log10()
}

fn fitting_window(ranges: &[f64], need: f64) -> f64 {
    ranges
        .iter()
        .copied()
        .find(|&w| w >= need)
        .unwrap_or_else(|| ranges[ranges.len() - 1])
}

fn algorithm(panel: &Panel<'_>) -> usize {
    (panel.value(ALGORITHM) * 3.0).round().clamp(0.0, 3.0) as usize
}

/// ReverbTailView measures on every readout tick, also behind the other tab and while frozen.
/// It lives as long as its card, so a card that was not drawn in the last pass starts over.
fn measure(ui: &Ui, panel: &Panel<'_>) -> Trace {
    #[derive(Clone, Default)]
    struct Card {
        pass: u64,
        trace: Trace,
    }

    let pass = ui.ctx().cumulative_pass_nr();
    let now = ui.input(|input| input.time);
    let trace = ui.data_mut(|data| {
        let card = data.get_temp_mut_or_default::<Card>(ui.id().with("measured-tail"));
        if card.pass + 1 < pass {
            card.trace = Trace::default();
        }
        card.pass = pass;
        card.trace.update(History::read(panel.scope), now);
        card.trace.clone()
    });
    if trace.hit.is_some() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    trace
}

fn tail(ui: &mut Ui, panel: &mut Panel<'_>, trace: &Trace) {
    let Some(plot) = panel.plot(
        ui,
        132.0,
        "Decay · drag Pre or RT60 sideways · double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink2(egui::vec2(7.0, 16.0)).with_min_x(
        plot.rect.left()
            + if plot.rect.width() >= 120.0 {
                29.0
            } else {
                7.0
            },
    );
    let mut pre = panel.value(PRE) * 0.2;
    let mut rt = rt60(panel.value(DECAY));
    let frozen = panel.value(FREEZE) >= 0.5;
    let window = fitting_window(&WINDOWS, (pre + if frozen { 2.0 } else { rt }) * 1.15);
    let x = |sec: f64| egui::lerp(rect.x_range(), (sec / window).clamp(0.0, 1.0) as f32);
    let y = |db: f32| egui::lerp(rect.y_range(), (-db / 72.0).clamp(0.0, 1.0));
    // ReverbViews.cs:128,295-298
    let hot = plot
        .drag(ui)
        .map(|g| g.start)
        .or_else(|| plot.response.hover_pos())
        .map(|at| {
            let dist = |sec, db| (at.x - x(sec)).abs() + (at.y - y(db)).abs() * 0.5;
            dist(pre, 0.0) <= dist(pre + rt, -60.0)
        });
    if let Some(g) = plot.drag(ui).filter(|_| !frozen) {
        let dist = |sec, db| (g.start.x - x(sec)).abs() + (g.start.y - y(db)).abs() * 0.5;
        let sec = f64::from((g.at.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * window;
        if dist(pre, 0.0) <= dist(pre + rt, -60.0) {
            pre = panel.edit(g, PRE, sec / 0.2) * 0.2;
        } else {
            let normalized = ((sec - pre).clamp(0.2, 12.0) / 0.2).ln() / 60.0_f64.ln();
            rt = rt60(panel.edit(g, DECAY, normalized));
        }
    }

    let p = ui.painter().with_clip_rect(plot.rect);
    // ReverbViews.cs:194-282
    let [grid, mark] = ["VizGrid", "TextTertiary"].map(role);
    for db in [0, -20, -40, -60] {
        let ink = if db == -60 { mark } else { grid };
        p.hline(rect.x_range(), y(db as f32), Stroke::new(1.0, ink));
        if rect.left() - plot.rect.left() > 20.0 {
            axis(
                &p,
                egui::pos2(rect.left() - 4.0, y(db as f32)),
                Align2::RIGHT_CENTER,
                db,
            );
        }
    }
    let step = if window <= 1.0 {
        0.25
    } else if window <= 3.0 {
        0.5
    } else if window <= 8.0 {
        1.0
    } else {
        2.0
    };
    for i in 0..(window / step).ceil() as usize {
        let t = i as f64 * step;
        p.vline(x(t), rect.y_range(), Stroke::new(1.0, grid));
        if rect.width() * (step / window) as f32 >= 40.0 {
            let label = if i == 0 { "0".to_owned() } else { duration(t) };
            axis(
                &p,
                egui::pos2(x(t), rect.bottom() + 2.0),
                Align2::CENTER_TOP,
                label,
            );
        }
    }
    if frozen {
        let frame = role("BorderBrass");
        p.rect_stroke(plot.rect, 3, Stroke::new(1.0, frame), StrokeKind::Inside);
        p.line_segment(
            [egui::pos2(x(pre), y(0.0)), rect.right_top()],
            Stroke::new(1.8, role("AccentBright")),
        );
        // ReverbViews.cs:224
        ui.colored_label(role("AccentBright"), "HOLD · Tail held · input muted");
        return;
    }

    let project = |(sec, db)| egui::pos2(x(sec), y(db));
    let points = |series: &[(f64, f32)]| {
        series
            .iter()
            .copied()
            .take_while(|(t, _)| *t <= window)
            .map(project)
            .collect::<Vec<_>>()
    };
    graph::wash(&p, &points(&trace.input), rect.bottom());
    let wet = points(&trace.wet);
    let measured = wet.len() > 1;
    if measured {
        p.add(Shape::line(wet, Stroke::new(1.2, role("TextSecondary"))));
    }

    let high = decay_at(
        8_000.0_f64.min(panel.rate * 0.5),
        rt,
        panel.value(DAMP),
        0.03,
        panel.rate,
    );
    let endpoint = |decay: f64| {
        let end = window.min(pre + decay * 1.2);
        egui::pos2(x(end), y((-60.0 * (end - pre) / decay) as f32))
    };
    let pre_at = egui::pos2(x(pre), y(0.0));
    let high_line = [pre_at, endpoint(high)];
    p.extend(Shape::dashed_line(
        &high_line,
        Stroke::new(1.1, role("VizInk").gamma_multiply_u8(0x66)),
        4.0,
        3.0,
    ));
    p.line_segment([pre_at, endpoint(rt)], Stroke::new(1.8, role("VizInk")));
    if panel.value(EARLY) >= 0.5 {
        let scale = [1.0, 0.45, 0.28, 0.7][algorithm(panel)] * (0.5 + panel.value(SIZE) * 0.8);
        let ink = role("TextSecondary").gamma_multiply_u8(0xB0);
        for (ms, gain) in EARLY_MS.into_iter().zip(EARLY_GAIN) {
            let x = x(pre + ms * 0.001 * scale);
            p.vline(
                x,
                y(0.0) + 5.0..=y(0.0) + 5.0 + gain * 18.0,
                Stroke::new(1.0, ink),
            );
        }
    }
    handle(&p, pre_at, hot == Some(true));
    handle(&p, egui::pos2(x(pre + rt), y(-60.0)), hot == Some(false));
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("Pre {} · RT60 {}", duration(pre), duration(rt)));
        ui.weak(if measured {
            "8 kHz · Your tail"
        } else {
            "8 kHz"
        });
    });
    let decay = egui::pos2(x(pre + rt), y(-60.));
    let hit = ui.input(|i| i.pointer.interact_pos()).map(|p| {
        let dist = |at: egui::Pos2| (p.x - at.x).abs() + (p.y - at.y).abs() * 0.5;
        usize::from(dist(pre_at) <= dist(decay))
    });
    panel.graph_fields(ui, &plot, [(DECAY, decay), (PRE, pre_at)], hit);
}

#[derive(Clone, Default)]
struct Trace {
    input: Vec<(f64, f32)>,
    wet: Vec<(f64, f32)>,
    hit: Option<(f64, f64, f32)>,
}

impl Trace {
    fn update(&mut self, history: Option<History<'_>>, now: f64) {
        let Some(history) = history else {
            *self = Self::default();
            return;
        };
        if let Some(hit) = history.hit() {
            let input = &history.input[hit..];
            let wet = &history.wet[hit..];
            let peak = |samples: &[f32]| samples.iter().copied().fold(-120.0, f32::max);
            let wet_peak = peak(wet);
            if wet_peak <= -70.0 {
                *self = Self::default();
                return;
            }
            self.input = levels(input, 0.0, peak(input)).collect();
            self.wet = levels(wet, 0.0, wet_peak).collect();
            self.hit = Some((
                now,
                (LEVEL_POINTS - 1 - hit) as f64 * POINT_SECONDS,
                wet_peak,
            ));
        } else if let Some((seen, age, ref_db)) = self.hit {
            let elapsed = age + (now - seen).max(0.0);
            if elapsed > WINDOWS[WINDOWS.len() - 1] {
                *self = Self::default();
                return;
            }
            let oldest = elapsed - (LEVEL_POINTS - 1) as f64 * POINT_SECONDS;
            // The onset left the ring; retain the measured prefix preceding the new window.
            self.wet.retain(|&(sec, _)| sec < oldest);
            self.wet
                .extend(levels(history.wet, oldest, ref_db).filter(|(sec, _)| *sec >= 0.0));
        }
    }
}

fn tone(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        122.0,
        "Decay by frequency · drag low/high cut · double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink2(egui::vec2(7.0, 16.0));
    let ([low, high], held) = graph::edit_cuts(
        ui,
        panel,
        &plot,
        rect,
        [
            Cut {
                param: 5,
                min: 20.0,
                max: 1000.0,
            },
            Cut {
                param: 6,
                min: 1000.0,
                max: 20_000.0,
            },
        ],
    );
    let frozen = panel.value(FREEZE) >= 0.5;
    let rt = rt60(panel.value(DECAY));
    let damp = panel.value(DAMP);
    let span = (0.55 + panel.value(SIZE) * 1.05) * [1.0, 0.62, 0.82, 0.9][algorithm(panel)];
    let loop_seconds = 1378.0 * span / 44_100.0;
    let decay = |hz| decay_at(hz, rt, damp, loop_seconds, panel.rate);
    let full = fitting_window(&[0.5, 1.0, 2.0, 4.0, 8.0, 12.0, 16.0], decay(20.0) * 1.12);
    let point = |hz| {
        let t = if frozen {
            0.0
        } else {
            1.0 - (decay(hz) / full).clamp(0.0, 1.0)
        };
        egui::pos2(graph::x_at(rect, hz), egui::lerp(rect.y_range(), t as f32))
    };

    let p = ui.painter().with_clip_rect(plot.rect);
    graph::frequency_grid(&p, rect);
    let grid = role("VizGrid");
    p.hline(rect.x_range(), rect.center().y, Stroke::new(1.0, grid));
    if !frozen && rect.width() >= 100.0 {
        axis(&p, rect.left_top(), Align2::LEFT_BOTTOM, duration(full));
        axis(
            &p,
            rect.left_center(),
            Align2::LEFT_BOTTOM,
            duration(full / 2.0),
        );
    }
    let has_spectrum = graph::spectrum(ui, &p, rect, panel, graph::Spectrum::Tail);
    let low_x = point(low.1).x;
    let high_x = point(high.1).x;
    for (enabled, from, to) in [
        (low.0 > 0.001, rect.left(), low_x),
        (true, high_x, rect.right()),
    ] {
        if enabled {
            p.rect_filled(
                Rect::from_x_y_ranges(from..=to, rect.y_range()),
                0.0,
                role("TextPrimary").gamma_multiply_u8(0x0A),
            );
        }
    }
    p.add(Shape::line(
        (0..=96)
            .map(|i| point(frequency(f64::from(i) / 96.0)))
            .collect(),
        Stroke::new(1.7, role(if frozen { "AccentBright" } else { "VizInk" })),
    ));
    let hot = held.or_else(|| {
        let at = plot.response.hover_pos()?;
        Some(usize::from((at.x - high_x).abs() < (at.x - low_x).abs()))
    });
    for (i, (hz, enabled)) in [(low.1, low.0 > 0.001), (high.1, true)]
        .into_iter()
        .enumerate()
    {
        let at = point(hz);
        // SpaceGraphs.cs:242-244
        let ink = role(if hot == Some(i) {
            "Accent"
        } else if enabled {
            "TextSecondary"
        } else {
            "TextDisabled"
        });
        p.vline(at.x, rect.y_range(), Stroke::new(1.0, ink));
        p.circle(at, 3.5, ink, Stroke::new(1.5, role("BgSunken")));
    }
    ui.horizontal_wrapped(|ui| {
        let low_label = if low.0 <= 0.001 {
            "off".to_owned()
        } else {
            hz_label(low.1)
        };
        ui.label(format!(
            "Low cut {low_label} · High cut {}",
            hz_label(high.1)
        ));
        if frozen {
            // ReverbDeviceBody.cs:306-307
            ui.colored_label(role("AccentBright"), "HOLD · Tail held · input muted");
        } else {
            ui.weak(format!(
                "250 Hz {} · 4 kHz {}",
                duration(decay(250.0)),
                duration(decay(4_000.0))
            ));
        }
        if has_spectrum {
            ui.weak(loc("Tail spectrum"));
        }
    });
    let fields = [(5, point(low.1)), (6, point(high.1))];
    let hit = ui
        .input(|i| i.pointer.interact_pos())
        .map(|p| usize::from((p.x - fields[1].1.x).abs() < (p.x - fields[0].1.x).abs()));
    panel.graph_fields(ui, &plot, fields, hit);
}

#[cfg(test)]
#[test]
fn measured_decay_keeps_its_onset_after_it_leaves_the_observer_ring() {
    let mut input = [-120.0; LEVEL_POINTS];
    let mut wet = [-120.0; LEVEL_POINTS];
    input[3] = -2.0;
    wet[40] = -16.0;
    wet[400] = -40.0;
    let mut trace = Trace::default();
    trace.update(
        Some(History {
            input: &input,
            wet: &wet,
        }),
        1.0,
    );
    assert_eq!(trace.input.first().copied(), Some((0.0, 0.0)));
    assert!(
        trace
            .wet
            .iter()
            .any(|&(sec, db)| (sec - 0.144).abs() < 1e-8 && db == 0.0)
    );

    input.fill(-120.0);
    wet.fill(-64.0);
    trace.update(
        Some(History {
            input: &input,
            wet: &wet,
        }),
        1.6,
    );
    assert!(
        trace
            .wet
            .iter()
            .any(|&(sec, db)| (sec - 0.144).abs() < 1e-8 && db == 0.0)
    );
    assert!(
        trace
            .wet
            .last()
            .is_some_and(|&(sec, db)| sec > 6.5 && db == -48.0)
    );

    trace.update(None, 1.7);
    assert!(trace.input.is_empty() && trace.wet.is_empty());
}

#[cfg(test)]
#[test]
fn a_silent_tail_stays_on_screen_until_the_longest_window_has_passed() {
    // ReverbTailView.SetLive erases a trace that left the ring only past Windows[^1].
    let mut input = [-120.0; LEVEL_POINTS];
    let mut wet = [-120.0; LEVEL_POINTS];
    input[LEVEL_POINTS - 100] = -2.0;
    wet[LEVEL_POINTS - 50] = -16.0;
    let mut trace = Trace::default();
    let mut draw = |input: &[f32], wet: &[f32], now| {
        trace.update(Some(History { input, wet }), now);
        trace.wet.iter().any(|&(_, db)| db == 0.0)
    };
    assert!(draw(&input, &wet, 1.0));
    input.fill(-120.0);
    wet.fill(-120.0);
    for now in [8.0, 12.0, 16.5] {
        assert!(draw(&input, &wet, now), "{now}");
    }
    assert!(!draw(&input, &wet, 16.7));
}
