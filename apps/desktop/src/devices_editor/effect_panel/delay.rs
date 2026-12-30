// SPDX-License-Identifier: AGPL-3.0-only
// Delay's repeat and filter plots follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, Stroke, StrokeKind, Ui};

use super::compact::{Controls, PERCENT, Scale, cell};
use super::{Panel, frequency, physical::Dial, tabs};
use crate::theme::role;

pub(super) mod graph;
use graph::{Cut, History, LEVEL_POINTS, POINT_SECONDS, axis, duration, handle, hz_label, levels};

const SYNC: usize = 0;
const TIME_L: usize = 1;
const DIV_L: usize = 3;
const LINK: usize = 5;
const FEEDBACK: usize = 6;
const SPREAD: usize = 7;
const PING: usize = 8;
const FREEZE: usize = 11;
const DIVISIONS: [f64; 8] = [0.25, 1.0 / 3.0, 0.5, 0.75, 2.0 / 3.0, 1.0, 1.5, 2.0];
const NAMES: [&str; 8] = ["1/16", "1/8T", "1/8", "1/8.", "1/4T", "1/4", "1/4.", "1/2"];
const WINDOWS: [f64; 11] = [0.25, 0.4, 0.6, 0.8, 1.2, 1.6, 2.4, 3.2, 4.8, 6.4, 9.6];
const FLOOR_DB: f64 = -48.0;

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    repeats(ui, panel);
    controls.segments(ui, panel, SYNC, "Time mode", &["ms", "Sync"]);
    let synced = panel.value(SYNC) >= 0.5;
    let linked = panel.value(LINK) >= 0.5;
    ui.horizontal_wrapped(|ui| {
        if synced {
            controls.choice(ui, panel, DIV_L, "L time", &NAMES);
        } else {
            controls.number(
                ui,
                panel,
                TIME_L,
                ("L time ms", "ms"),
                Scale::Linear(2000.0, 0.0),
                1,
            );
        }
        if linked {
            linked_time(ui, panel);
        } else if synced {
            controls.choice(ui, panel, DIV_L + 1, "R time", &NAMES);
        } else {
            controls.number(
                ui,
                panel,
                TIME_L + 1,
                ("R time ms", "ms"),
                Scale::Linear(2000.0, 0.0),
                1,
            );
        }
        if panel.value(FREEZE) >= 0.5 {
            cell(ui, |ui| {
                ui.label(loc("Feedback"));
                ui.label(loc("HOLD"));
            });
        } else {
            controls.number(ui, panel, FEEDBACK, ("Feedback %", "%"), PERCENT, 0);
        }
        controls.number(ui, panel, 12, ("Dry/wet %", "%"), PERCENT, 0);
    });
}

fn linked_time(ui: &mut Ui, panel: &Panel<'_>) {
    let time = if panel.value(SYNC) >= 0.5 {
        NAMES[division(panel.value(DIV_L))].to_owned()
    } else {
        format!("{:.1} ms", panel.value(TIME_L) * 2000.0)
    };
    cell(ui, |ui| {
        ui.weak(loc("R time · linked"));
        ui.weak(time);
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let tab = tabs(ui, &["Time", "Filter", "Loop · Wow"]);
    let controls = Controls::new(panel);
    panel.columns(
        ui,
        |ui, panel| {
            if tab == 1 {
                filter(ui, panel);
                panel.dials(ui, &[Dial::new(16, "Low cut"), Dial::new(17, "High cut")]);
                return;
            }
            repeats(ui, panel);
            graph::wet_level(ui, panel.scope);
            if tab == 2 {
                panel.dials(
                    ui,
                    &[
                        Dial::new(15, "Diffuse"),
                        Dial::new(9, "Wow rate"),
                        Dial::new(10, "Wow depth"),
                    ],
                );
                controls.toggle(ui, panel, 18, "Tape mode");
                return;
            }
            controls.segments(ui, panel, SYNC, "Time mode", &["ms", "Sync"]);
            ui.horizontal_wrapped(|ui| {
                controls.toggle(ui, panel, LINK, "Link");
                controls.toggle(ui, panel, PING, "Ping");
                controls.toggle(ui, panel, 19, "Fade");
            });
            let linked = panel.value(LINK) >= 0.5;
            let feedback = Dial::new(FEEDBACK, "Feedback").highlight(panel.value(FREEZE) < 0.5);
            if panel.value(SYNC) >= 0.5 {
                ui.horizontal_wrapped(|ui| {
                    controls.choice(ui, panel, DIV_L, "L time", &NAMES);
                    if linked {
                        linked_time(ui, panel);
                    } else {
                        controls.choice(ui, panel, DIV_L + 1, "R time", &NAMES);
                    }
                });
                panel.dials(ui, &[feedback]);
            } else if linked {
                panel.dials(ui, &[Dial::new(TIME_L, "L time"), feedback]);
                ui.weak(format!(
                    "R time · linked · {:.1} ms",
                    panel.value(TIME_L) * 2000.
                ));
            } else {
                panel.dials(
                    ui,
                    &[
                        Dial::new(TIME_L, "L time"),
                        Dial::new(TIME_L + 1, "R time"),
                        feedback,
                    ],
                );
            }
        },
        |ui, panel| {
            let left = if panel.value(SYNC) >= 0.5 {
                DIVISIONS[division(panel.value(DIV_L))] * beat_seconds(panel)
            } else {
                panel.value(TIME_L) * 2.
            };
            match tab {
                1 => {
                    let feedback = panel.value(FEEDBACK);
                    let (count, time) = if panel.value(FREEZE) >= 0.5 || feedback >= 0.999 {
                        ("∞".to_owned(), "∞".to_owned())
                    } else {
                        let count = if feedback <= 0.001 {
                            1
                        } else {
                            (FLOOR_DB / (20. * feedback.log10())).ceil() as usize + 1
                        };
                        let time = left * count as f64;
                        (
                            count.to_string(),
                            if time >= 1. {
                                format!("{time:.1} s")
                            } else {
                                duration(time)
                            },
                        )
                    };
                    ui.label(format!("Repeats to −48 dB · {count}"));
                    ui.label(format!("Ring time · {time}"));
                }
                2 => {
                    controls.toggle(ui, panel, FREEZE, "Freeze");
                    if panel.value(FREEZE) >= 0.5 {
                        ui.label(loc("Input muted"));
                    }
                    ui.label(format!("Loop · {}", duration(left)));
                    let low = panel.quantity(16).format(panel.value(16));
                    let high = panel.quantity(17).format(panel.value(17));
                    ui.label(format!("Repeats {low} — {high}"));
                }
                _ => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(loc("Stereo"));
                        tap_tempo(ui, panel);
                    });
                    panel.dials(
                        ui,
                        &[
                            Dial::new(SPREAD, "Spread"),
                            Dial::new(20, "Width"),
                            Dial::new(21, "Bass mono"),
                        ],
                    );
                    ui.horizontal_wrapped(|ui| {
                        controls.toggle(ui, panel, 22, "Wet only");
                        controls.toggle(ui, panel, 23, "Latency comp");
                    });
                }
            }
            let dry = panel.value(22) < 0.5;
            panel.dials(
                ui,
                &[
                    Dial::new(14, "Dry").highlight(dry),
                    Dial::new(12, "Dry/wet").highlight(dry),
                    Dial::new(13, "Out"),
                ],
            );
        },
    );
}

#[derive(Clone, Copy, Default)]
struct TapSeries {
    last: f64,
    sum: f64,
    count: u32,
}

impl TapSeries {
    fn tap(&mut self, now: f64) -> Option<f64> {
        let gap = now - self.last;
        self.last = now;
        if !(80.0..=2000.0).contains(&gap) {
            self.sum = 0.;
            self.count = 0;
            return None;
        }
        self.sum += gap;
        self.count += 1;
        Some(self.sum / f64::from(self.count))
    }
}

fn tap_tempo(ui: &mut Ui, panel: &mut Panel<'_>) {
    let button = ui
        .button("Tap tempo")
        .on_hover_text(loc("Average taps 80–2000 ms apart"));
    let id = ui
        .id()
        .with(("delay-taps", panel.stamp.generation, panel.card.id));
    let now = ui.input(|i| (i.time * 1_000_000.).round() / 1000.);
    let pressed = (button.is_pointer_button_down_on() || button.clicked())
        && ui.input(|i| i.pointer.primary_pressed())
        || (button.clicked() && !button.clicked_by(egui::PointerButton::Primary));
    let time = ui.data_mut(|data| {
        let taps = data.get_temp_mut_or_insert_with(id, || TapSeries {
            last: now,
            ..Default::default()
        });
        if pressed { taps.tap(now) } else { None }
    });
    if let Some(ms) = time {
        panel.set(SYNC, 0.);
        panel.set(TIME_L, ms / 2000.);
        if panel.value(LINK) < 0.5 {
            panel.set(TIME_L + 1, ms / 2000.);
        }
    }
}

struct Repeats {
    time: [f64; 2],
    spread: f64,
    window: f64,
    ping: bool,
    frozen: bool,
    feedback: f64,
}

impl Repeats {
    fn train(&self, lane: usize) -> (f64, f64) {
        // The set lanes follow Nota's left-input ping-pong model.
        if self.ping {
            let cycle = self.time[0] + self.time[1];
            ([self.time[0], cycle][lane], cycle)
        } else {
            let first = self.time[lane] + if lane == 0 { 0.0 } else { self.spread };
            (first, first)
        }
    }

    fn echo_db(&self, lane: usize, repeat: usize) -> f64 {
        if self.frozen {
            0.0
        } else {
            let trips = if self.ping { repeat * 2 + lane } else { repeat };
            trips as f64 * 20.0 * self.feedback.clamp(0.001, 0.999).log10()
        }
    }

    fn echoes(&self, lane: usize) -> impl Iterator<Item = (f64, f64)> {
        let (first, interval) = self.train(lane);
        let count = if self.ping { 16 } else { 32 };
        (0..count)
            .map(move |i| (first + i as f64 * interval, self.echo_db(lane, i)))
            .take_while(|&(t, _)| t <= self.window)
    }
}

fn beat_seconds(panel: &Panel<'_>) -> f64 {
    let bpm = panel
        .scope
        .get(5)
        .copied()
        .filter(|bpm| bpm.is_finite() && *bpm > 1.0)
        .map_or(120., f64::from);
    60.0 / bpm
}

fn division(value: f64) -> usize {
    (value * 7.0).round().clamp(0.0, 7.0) as usize
}

fn nearest_division(beats: f64) -> usize {
    DIVISIONS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - beats).abs().total_cmp(&(*b - beats).abs()))
        .map_or(0, |(i, _)| i)
}

fn repeats(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        142.0,
        "Repeat lanes · drag time sideways or feedback up/down · double-click to reset",
    ) else {
        return;
    };
    let rect = plot.rect.shrink2(egui::vec2(7.0, 16.0));
    let linked = panel.value(LINK) >= 0.5;
    let synced = panel.value(SYNC) >= 0.5;
    let beat = beat_seconds(panel);
    let first_param = if synced { DIV_L } else { TIME_L };
    let mut values = [panel.value(first_param), panel.value(first_param + 1)];
    let decode = |value| {
        if synced {
            DIVISIONS[division(value)] * beat
        } else {
            (value * 2.0_f64).max(0.001)
        }
    };
    let times = |values: [f64; 2]| [decode(values[0]), decode(values[usize::from(!linked)])];
    let time = times(values);
    let spread = panel.value(SPREAD) * 0.05;
    let window = if synced {
        8.0 * beat
    } else {
        WINDOWS
            .into_iter()
            .find(|&w| w >= time[0].max(time[1] + spread) * 3.2)
            .unwrap_or(WINDOWS[WINDOWS.len() - 1])
    };
    let mut repeats = Repeats {
        time,
        spread,
        window,
        ping: panel.value(PING) >= 0.5,
        frozen: panel.value(FREEZE) >= 0.5,
        feedback: panel.value(FEEDBACK),
    };
    if let Some(g) = plot.gesture {
        let lane = usize::from(g.start.y >= rect.center().y);
        let target = if linked { 0 } else { lane };
        let mut sec = f64::from((g.at.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * window;
        if lane == 1 && !linked {
            sec -= if repeats.ping { time[0] } else { spread };
        }
        let next = if synced {
            nearest_division(sec / beat) as f64 / 7.0
        } else {
            sec.max(0.001) / 2.0
        };
        values[target] = panel.edit(g, first_param + target, next);
        repeats.time = times(values);
        if !repeats.frozen {
            let next = repeats.feedback + f64::from(g.start.y - g.at.y) / 160.0;
            repeats.feedback = panel.edit(g, FEEDBACK, next);
        }
    }
    // DelayViews.cs:148,156,254
    let lane_at = |at: egui::Pos2| usize::from(at.y >= rect.center().y);
    let held = plot.gesture.map(|g| {
        if linked && !repeats.ping {
            0
        } else {
            lane_at(g.start)
        }
    });
    let hot = held.or_else(|| plot.response.hover_pos().map(lane_at));

    let p = ui.painter().with_clip_rect(plot.rect);
    if repeats.frozen {
        let frame = role("Accent");
        p.rect_stroke(plot.rect, 3, Stroke::new(1.0, frame), StrokeKind::Inside);
    }
    let grid = role("VizGrid");
    let x = |t: f64| egui::lerp(rect.x_range(), (t / window).clamp(0.0, 1.0) as f32);
    if synced {
        for i in 1..=8 {
            let at = x(f64::from(i) * beat);
            p.vline(at, rect.y_range(), Stroke::new(1.0, grid));
            if rect.width() >= 220.0 && i % 2 == 0 {
                let label = match i {
                    2 => "½ bar",
                    4 => "1 bar",
                    6 => "1½ bars",
                    _ => "2 bars",
                };
                axis(
                    &p,
                    egui::pos2(at, rect.bottom() + 2.0),
                    if i == 8 {
                        Align2::RIGHT_TOP
                    } else {
                        Align2::CENTER_TOP
                    },
                    label,
                );
            }
        }
    } else {
        let step = [0.025, 0.05, 0.1, 0.2, 0.25, 0.5, 1.0, 2.0]
            .into_iter()
            .find(|&step| window / step <= 6.0)
            .unwrap_or(2.0);
        for i in 1..=(window / step).floor() as usize {
            let t = i as f64 * step;
            p.vline(x(t), rect.y_range(), Stroke::new(1.0, grid));
            if rect.width() * (step / window) as f32 >= 44.0 {
                let align = if window - t < step * 0.5 {
                    Align2::RIGHT_TOP
                } else {
                    Align2::CENTER_TOP
                };
                axis(
                    &p,
                    egui::pos2(x(t), rect.bottom() + 2.0),
                    align,
                    duration(t),
                );
            }
        }
    }

    let measured = History::read(panel.scope).and_then(|history| {
        let hit = history.hit()?;
        let peak = history.input[hit..]
            .iter()
            .take(13)
            .copied()
            .fold(-120.0, f32::max);
        let trace: Vec<_> = levels(&history.wet[hit..], 0.0, peak)
            .take_while(|&(t, _)| t <= window)
            .collect();
        let age = (LEVEL_POINTS - 1 - hit) as f64 * POINT_SECONDS;
        Some((trace, age))
    });
    for lane in 0..2 {
        let (top, base) = if lane == 0 {
            (rect.top() + 3.0, rect.center().y - 3.0)
        } else {
            (rect.center().y + 7.0, rect.bottom() - 3.0)
        };
        let y = |db: f64| {
            egui::lerp(
                base..=top,
                ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0) as f32,
            )
        };
        // DelayViews.cs:214-255
        for (db, ink) in [(FLOOR_DB, role("GridBeat")), (-24.0, grid)] {
            p.hline(rect.x_range(), y(db), Stroke::new(1.0, ink));
        }
        if rect.width() >= 70.0 {
            p.text(
                egui::pos2(rect.left(), top - 1.0),
                Align2::LEFT_BOTTOM,
                if lane == 0 { "L" } else { "R" },
                egui::FontId::monospace(9.0),
                role("TextSecondary"),
            );
            if lane == 0 {
                axis(
                    &p,
                    egui::pos2(rect.right(), y(-24.0)),
                    Align2::RIGHT_BOTTOM,
                    "−24 dB",
                );
            }
        }

        let mut sounding = None;
        if let Some((trace, age)) = &measured {
            if trace.iter().any(|&(_, db)| f64::from(db) >= FLOOR_DB) {
                let points: Vec<_> = trace
                    .iter()
                    .map(|&(t, db)| egui::pos2(x(t), y(f64::from(db))))
                    .collect();
                graph::wash(&p, &points, base);
            }
            let (first, interval) = repeats.train(lane);
            if *age >= first && panel.scope[0] > 5e-4 {
                sounding = Some(((*age - first) / interval) as usize);
            }
        }
        let dry = role("TextTertiary");
        p.vline(rect.left(), top..=base, Stroke::new(1.4, dry));
        let mut last_label = f32::NEG_INFINITY;
        for (i, (sec, db)) in repeats.echoes(lane).enumerate() {
            let lit = i == 0 && hot == Some(lane);
            let ink = if lit || sounding == Some(i) {
                role("AccentBright")
            } else if lane == 0 {
                role("VizInk")
            } else {
                role("TextSecondary")
            };
            let at = egui::pos2(x(sec), y(db).min(base - 2.0));
            p.vline(
                at.x,
                at.y..=base,
                Stroke::new(if sounding == Some(i) { 2.4 } else { 1.6 }, ink),
            );
            if i == 0 {
                handle(&p, at, held == Some(lane));
            } else {
                p.circle_filled(at, 2.0, ink);
            }
            if i < 5
                && db > FLOOR_DB + 2.0
                && at.x - last_label >= 32.0
                && rect.right() - at.x >= 24.0
            {
                p.text(
                    at + egui::vec2(5.0, -1.0),
                    Align2::LEFT_BOTTOM,
                    format!("{db:.0}"),
                    egui::FontId::monospace(9.0),
                    role(if lit { "AccentBright" } else { "TextAxis" }), // DelayViews.cs:266
                );
                last_label = at.x;
            }
        }
    }

    ui.horizontal_wrapped(|ui| {
        for lane in 0..2 {
            let tag = if lane == 0 { "L" } else { "R" };
            let time = duration(repeats.time[lane]);
            if synced {
                let div = division(values[if linked { 0 } else { lane }]);
                ui.label(format!("{tag} {} · {time}", NAMES[div]));
            } else {
                ui.label(format!("{tag} {time}"));
            }
        }
        if repeats.frozen {
            ui.label(loc("Loop held · no decay"));
        } else {
            ui.label(format!("Feedback {:.0}%", repeats.feedback * 100.0));
        }
        if measured.is_some_and(|(trace, _)| trace.iter().any(|&(_, db)| db as f64 >= FLOOR_DB)) {
            ui.weak(loc("Your echoes"));
        }
    });
}

fn response(hz: f64, low: (f64, f64), high: (f64, f64)) -> f64 {
    let hp = if low.0 > 0.001 {
        (1.0 + (low.1 / hz).powi(2)).sqrt().recip()
    } else {
        1.0
    };
    let lp = if high.0 < 0.999 {
        (1.0 + (hz / high.1).powi(2)).sqrt().recip()
    } else {
        1.0
    };
    20.0 * (hp * lp).log10()
}

fn filter(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        122.0,
        "Repeat filter · drag low/high cut · double-click to reset",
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
                param: 16,
                min: 20.0,
                max: 2_000.0,
            },
            Cut {
                param: 17,
                min: 200.0,
                max: 20_000.0,
            },
        ],
    );
    let y = |db: f64| egui::lerp(rect.y_range(), ((6.0 - db) / 42.0).clamp(0.0, 1.0) as f32);
    let point = |hz| egui::pos2(graph::x_at(rect, hz), y(response(hz, low, high)));
    let p = ui.painter().with_clip_rect(plot.rect);
    graph::frequency_grid(&p, rect);
    let lo = point(low.1);
    let hi = point(high.1);
    if lo.x < hi.x {
        let band = egui::Rect::from_x_y_ranges(lo.x..=hi.x, rect.y_range());
        p.rect_filled(band, 0.0, role("Accent").gamma_multiply_u8(0x0C));
    }
    let grid = role("VizGrid");
    for db in [0.0, -12.0, -24.0, -36.0] {
        let y = y(db);
        p.hline(rect.x_range(), y, Stroke::new(1.0, grid));
        if rect.width() >= 130.0 && db != -36.0 {
            axis(
                &p,
                egui::pos2(rect.right(), y),
                Align2::RIGHT_BOTTOM,
                format!("{db:.0} dB"),
            );
        }
    }
    let has_spectrum = graph::spectrum(ui, &p, rect, panel, graph::Spectrum::Echoes);
    p.add(egui::Shape::line(
        (0..=96)
            .map(|i| point(frequency(f64::from(i) / 96.0)))
            .collect(),
        Stroke::new(1.8, role("AccentBright")), // FilterGraphBase.cs:129
    ));
    handle(&p, lo, held == Some(0));
    handle(&p, hi, held == Some(1));
    ui.horizontal_wrapped(|ui| {
        let low_label = if low.0 <= 0.001 {
            "off".to_owned()
        } else {
            hz_label(low.1)
        };
        let high_label = if high.0 >= 0.999 {
            "off".to_owned()
        } else {
            hz_label(high.1)
        };
        ui.label(format!("Low cut {low_label} · High cut {high_label}"));
        if has_spectrum {
            ui.weak(loc("Echo spectrum"));
        }
    });
    let fields = [(16, point(low.1)), (17, point(high.1))];
    let hit = ui
        .input(|i| i.pointer.interact_pos())
        .map(|p| usize::from((p.x - fields[1].1.x).abs() < (p.x - fields[0].1.x).abs()));
    panel.graph_fields(ui, &plot, fields, hit);
}

#[cfg(test)]
mod tests;
