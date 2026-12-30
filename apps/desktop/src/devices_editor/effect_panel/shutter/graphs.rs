// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ShutterViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, FontId, Painter, Pos2, Rect, Shape, Stroke, Ui};

use super::{
    ATTACK, FLOOR, HOLD, HP, LP, MODE, Panel, RELEASE, RETRIGGER, RETURN, SCOPE_LEN, SHAPE,
    THRESHOLD, exp, threshold_db,
};
use crate::theme::role;

const HISTORY: usize = 128;
const HEIGHT: f32 = 120.0;
const INPUT: usize = 24;
const GAIN: usize = INPUT + HISTORY;
const DB_FLOOR: f64 = -72.0;
const WINDOW: [f32; 3] = [0.25, 1.0, 4.0];
const WINDOW_NAMES: [&str; 3] = ["250 ms", "1 s", "4 s"];

fn history(scope: &[f32], start: usize) -> Option<&[f32]> {
    let count = (*scope.get(21)? as usize).min(HISTORY);
    scope
        .get(start..start + HISTORY)?
        .get(HISTORY - count..)
        .filter(|values| values.len() > 1 && values.iter().all(|value| value.is_finite()))
}

pub(super) fn freeze_id(ui: &Ui) -> egui::Id {
    ui.id().with("signal-freeze")
}

fn frozen(ui: &Ui) -> Option<Vec<f32>> {
    ui.data(|d| d.get_temp(freeze_id(ui)))
}

pub(super) fn signal_actions(ui: &mut Ui, panel: &mut Panel<'_>, freeze_id: egui::Id) {
    let live = panel.observer.is_some() && panel.card.value["bypassed"] != true;
    let frozen = ui.data(|d| d.get_temp::<Vec<f32>>(freeze_id).is_some());
    if ui
        .add_enabled(
            live || frozen,
            egui::Button::new(if frozen { "Frozen" } else { "Live" }),
        )
        .on_hover_text(loc("Freeze or resume the Signal graph"))
        .clicked()
    {
        ui.data_mut(|d| {
            if frozen {
                d.remove::<Vec<f32>>(freeze_id);
            } else {
                d.insert_temp(freeze_id, panel.scope.to_vec());
            }
        });
    }
    if live {
        let index = window_index(panel.scope);
        let mut selected = index;
        egui::ComboBox::from_id_salt("signal-window")
            .width(ui.available_width().min(78.0))
            .truncate()
            .show_index(ui, &mut selected, WINDOW_NAMES.len(), |i| WINDOW_NAMES[i])
            .on_hover_text(loc("Signal history window"));
        if selected != index {
            panel.device_action(1, selected as i32, 0.0);
        }
        if ui.button(loc("Reset meters")).clicked() {
            panel.device_action(0, 0, 0.0);
        }
    }
}

fn window_index(scope: &[f32]) -> usize {
    let seconds = scope.get(20).copied().unwrap_or(1.0);
    WINDOW.iter().position(|&w| w == seconds).unwrap_or(1)
}

fn plot_rect(rect: Rect) -> Rect {
    Rect::from_min_max(
        rect.min + egui::vec2(4.0, 16.0),
        rect.max - egui::vec2(4.0, 15.0),
    )
}

fn point_x(rect: Rect, i: usize, count: usize) -> f32 {
    egui::lerp(rect.x_range(), (i as f32 + 0.5) / count as f32)
}

fn plot_label(p: &Painter, rect: Rect, anchor: Align2, value: &str) {
    // NotaGraph.cs:39-40
    let ink = role(match anchor {
        Align2::LEFT_TOP => "TextMuted",
        _ => "TextAxis",
    });
    p.text(
        anchor.pos_in_rect(&rect.shrink(4.0)),
        anchor,
        value,
        FontId::monospace(9.0),
        ink,
    );
}

fn grid(p: &Painter, rect: Rect) {
    for ratio in [0.25, 0.5, 0.75] {
        p.hline(
            rect.x_range(),
            egui::lerp(rect.y_range(), ratio),
            Stroke::new(1.0, role("VizGrid")),
        );
        p.vline(
            egui::lerp(rect.x_range(), ratio),
            rect.y_range(),
            Stroke::new(1.0, role("VizGrid")),
        );
    }
}

fn dash(p: &Painter, rect: Rect, y: f32, color: egui::Color32, size: f32) {
    p.extend(Shape::dashed_line(
        &[egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
        Stroke::new(1.0, color),
        size,
        3.0,
    ));
}

pub(super) fn signal(ui: &mut Ui, panel: &mut Panel<'_>, height: f32) {
    let Some(plot) = panel.plot(ui, height, "Signal · drag Threshold or Return") else {
        return;
    };
    let rect = plot_rect(plot.rect);
    let y = |db: f64| egui::lerp(rect.y_range(), (db / DB_FLOOR).clamp(0.0, 1.0) as f32);
    let mut threshold = threshold_db(panel.value(THRESHOLD));
    let mut return_db = panel.value(RETURN) * 24.0;
    let mut active = None;
    if let Some(g) = plot.drag(ui) {
        let from_threshold = (g.start.y - y(threshold)).abs();
        let from_return = (g.start.y - y(threshold - return_db)).abs();
        let db = f64::from((g.at.y - rect.top()) / rect.height()) * DB_FLOOR;
        if from_return <= 6.0 && from_return + 1.0 < from_threshold {
            active = Some(RETURN);
            return_db = panel.edit(g, RETURN, (threshold - db) / 24.0) * 24.0;
        } else {
            active = Some(THRESHOLD);
            threshold = threshold_db(panel.edit(g, THRESHOLD, (db + 70.0) / 70.0));
        }
    }

    let p = ui.painter().with_clip_rect(plot.rect);
    grid(&p, rect);
    let frozen = frozen(ui);
    let scope = frozen.as_deref().unwrap_or(panel.scope);
    if let (Some(input), Some(output)) = (history(scope, INPUT), history(scope, SCOPE_LEN)) {
        let count = input.len();
        let input_ink = role("TextTertiary").gamma_multiply_u8(0x99);
        for (i, &db) in input.iter().enumerate() {
            let x = point_x(rect, i, count);
            p.line_segment(
                [egui::pos2(x, y(db.into())), egui::pos2(x, rect.bottom())],
                Stroke::new(
                    (rect.width() / count as f32 * 0.55).clamp(1.0, 2.4),
                    input_ink,
                ),
            );
        }
        p.add(Shape::line(
            output
                .iter()
                .enumerate()
                .map(|(i, &db)| egui::pos2(point_x(rect, i, count), y(db.into())))
                .collect(),
            Stroke::new(1.5, role("VizInk")),
        ));
    }
    dash(
        &p,
        rect,
        y(threshold),
        role(if active == Some(THRESHOLD) {
            "Accent"
        } else {
            "VizInk"
        }),
        4.0,
    );
    dash(
        &p,
        rect,
        y(threshold - return_db),
        role(if active == Some(RETURN) {
            "Accent"
        } else {
            "BorderStrong"
        }),
        2.0,
    );
    let name = if panel.value(MODE) >= 0.5 {
        "Signal · Duck"
    } else {
        "Signal · Gate"
    };
    plot_label(&p, plot.rect, Align2::LEFT_TOP, name);
    if rect.width() >= 148.0 {
        // ShutterViews.cs:190
        let mut legend = egui::text::LayoutJob::default();
        for (text, token) in [("In · ", "TextTertiary"), ("Out", "VizInk")] {
            let format = egui::TextFormat::simple(FontId::monospace(9.0), role(token));
            legend.append(text, 0.0, format);
        }
        let legend = p.layout_job(legend);
        let corner = plot.rect.shrink(4.0).right_top();
        let at = Align2::RIGHT_TOP.anchor_size(corner, legend.size()).min;
        p.galley(at, legend, role("TextTertiary"));
    }
    let window = format!("−{}", WINDOW_NAMES[window_index(scope)]);
    plot_label(&p, plot.rect, Align2::LEFT_BOTTOM, &window);
    plot_label(
        &p,
        plot.rect,
        Align2::RIGHT_BOTTOM,
        if frozen.is_some() { "frozen" } else { "now" },
    );
    let close = y(threshold - return_db);
    let open = y(threshold);
    let hit = plot.response.interact_pointer_pos().map(|p| {
        let d = (p.y - close).abs();
        usize::from(d <= 6. && d + 1. < (p.y - open).abs())
    });
    panel.graph_fields(
        ui,
        &plot,
        [
            (THRESHOLD, egui::pos2(rect.center().x, open)),
            (RETURN, egui::pos2(rect.center().x, close)),
        ],
        hit,
    );
}

fn db(value: f32) -> String {
    if value <= -119.0 {
        "−∞ dB".into()
    } else {
        format!("{value:.1} dB")
    }
}

pub(super) fn meters(ui: &mut Ui, panel: &Panel<'_>) {
    let scope = panel.scope;
    let Some(data) = scope.get(..19).filter(|data| data[10] > 0.0) else {
        ui.label(loc("Detector idle"));
        return;
    };
    let duck = panel.value(MODE) >= 0.5;
    let state = match (data[5] as usize, duck) {
        (0, true) => "Clear",
        (0, false) => "Closed",
        (1, _) => "Attack",
        (2, true) => "Ducking",
        (2, false) => "Open",
        (3, _) => "Hold",
        _ => "Release",
    };
    ui.group(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                // ShutterDeviceBody.cs:619-624
                role(if matches!(data[5] as usize, 1 | 3 | 4) {
                    "AccentBright"
                } else {
                    "TextPrimary"
                }),
                format!("{state} · {:.0}%", data[1] * 100.0),
            );
            ui.label(format!(
                "{} {}",
                if data[13] >= 0.5 { "Key in" } else { "In" },
                db(if data[13] >= 0.5 { data[14] } else { data[0] })
            ));
            ui.label(format!("Out {}", db(data[6])));
            ui.label(format!("GR {} · peak {}", db(-data[2]), db(-data[18])));
            ui.label(format!("{:.0} openings/bar", data[8]));
        });
    });
}

struct Envelope {
    times: [f64; 3],
    floor: f64,
    shape: usize,
    duck: bool,
    span: f64,
}

const ENVELOPE_HANDLES: [usize; 4] = [ATTACK, HOLD, RELEASE, FLOOR];

impl Envelope {
    fn read(panel: &Panel<'_>) -> Self {
        let times = [
            exp(panel.value(ATTACK), 0.01, 100.0),
            exp(panel.value(HOLD), 0.1, 500.0),
            exp(panel.value(RELEASE), 1.0, 2000.0),
        ];
        let raw_floor = panel.value(FLOOR);
        let floor = if raw_floor <= 0.001 {
            0.0
        } else {
            10.0_f64.powf(threshold_db(raw_floor) / 20.0)
        };
        let shape = (panel.value(SHAPE) * 2.0).round() as usize;
        let [attack, hold, release] = times;
        let needed = if shape == 1 {
            (attack * 3.0 + hold + release * 3.0) * 1.2
        } else {
            (attack + hold + release) * 1.45
        };
        let span = [
            5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10_000.0,
        ]
        .into_iter()
        .find(|&span| span >= needed)
        .unwrap_or(10_000.0);
        Self {
            times,
            floor,
            shape,
            duck: panel.value(MODE) >= 0.5,
            span,
        }
    }

    fn x(&self, rect: Rect, time: f64) -> f32 {
        egui::lerp(rect.x_range(), 0.12 + (time / self.span) as f32)
    }

    fn y(rect: Rect, gain: f64) -> f32 {
        egui::lerp(rect.y_range(), 1.0 - gain.clamp(0.0, 1.0) as f32)
    }

    fn point(&self, rect: Rect, time: f64) -> Pos2 {
        let [attack, hold, release] = self.times;
        let release_start = attack + hold;
        let mut engagement = if time <= 0.0 {
            0.0
        } else if self.shape == 1 {
            let rise = 1.0 - (-time.min(release_start) / attack).exp();
            rise * (-(time - release_start).max(0.0) / release).exp()
        } else {
            (time / attack).min(1.0) * (1.0 - (time - release_start).max(0.0) / release).max(0.0)
        };
        if self.shape == 2 {
            engagement = 1.0 - (1.0 - engagement).powi(3);
        }
        let gain = if self.duck {
            1.0 - (1.0 - self.floor) * engagement
        } else {
            self.floor + (1.0 - self.floor) * engagement
        };
        egui::pos2(self.x(rect, time), Self::y(rect, gain))
    }

    fn boundaries(&self) -> [f64; 3] {
        let [attack, hold, release] = self.times;
        [attack, attack + hold, attack + hold + release]
    }

    fn nodes(&self, rect: Rect) -> [Pos2; 4] {
        let [a, h, r] = self.boundaries().map(|time| self.point(rect, time));
        [
            a,
            h,
            r,
            egui::pos2(rect.right() - 8.0, Self::y(rect, self.floor)),
        ]
    }
}

fn envelope_hit(at: Pos2, nodes: [Pos2; 4]) -> Option<usize> {
    nodes
        .iter()
        .enumerate()
        .filter_map(|(i, point)| {
            let distance = (point.x - at.x).abs() + 0.5 * (point.y - at.y).abs();
            (distance < 14.).then_some((i, distance))
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(i, _)| i)
        .or_else(|| ((nodes[3].y - at.y).abs() <= 6.).then_some(3))
}

pub(super) fn envelope(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(ui, HEIGHT, "Envelope · drag Attack, Hold, Release or Floor")
    else {
        return;
    };
    let rect = plot_rect(plot.rect);
    let mut envelope = Envelope::read(panel);
    let mut active = None;
    if let Some(g) = plot.drag(ui) {
        let nearest = envelope_hit(g.start, envelope.nodes(rect));
        if let Some(i) = nearest {
            active = Some(i);
            let index = ENVELOPE_HANDLES[i];
            let delta = if i == 3 {
                f64::from((g.start.y - g.at.y) / rect.height().max(40.0) * 0.9)
            } else {
                f64::from((g.at.x - g.start.x) / rect.width().max(60.0) * 0.8)
            };
            let value = panel.edit(g, index, panel.value(index) + delta);
            match index {
                ATTACK => envelope.times[0] = exp(value, 0.01, 100.0),
                HOLD => envelope.times[1] = exp(value, 0.1, 500.0),
                RELEASE => envelope.times[2] = exp(value, 1.0, 2000.0),
                FLOOR => {
                    envelope.floor = if value <= 0.001 {
                        0.0
                    } else {
                        10.0_f64.powf(threshold_db(value) / 20.0)
                    }
                }
                _ => unreachable!(),
            }
        }
    }

    let p = ui.painter().with_clip_rect(plot.rect);
    grid(&p, rect);
    let mut times: Vec<_> = (0..=160)
        .map(|i| (i as f64 / 160.0 - 0.12) * envelope.span)
        .collect();
    times.extend([0.0]);
    times.extend(envelope.boundaries());
    times.sort_by(f64::total_cmp);
    p.add(Shape::line(
        times.into_iter().map(|t| envelope.point(rect, t)).collect(),
        Stroke::new(1.5, role("VizInk")),
    ));
    dash(
        &p,
        rect,
        Envelope::y(rect, envelope.floor),
        role("TextTertiary"),
        4.0,
    );
    for (i, node) in envelope.nodes(rect).into_iter().enumerate() {
        if rect.expand(1.0).contains(node) {
            // ShutterViews.cs:322-323
            let ink = role(if active == Some(i) {
                "Accent"
            } else if i == 3 {
                "TextTertiary"
            } else {
                "TextSecondary"
            });
            p.circle_filled(node, 3.5, ink);
        }
    }
    let name = if envelope.duck {
        "Duck envelope"
    } else if panel.value(RETRIGGER) >= 0.5 {
        "Gate envelope · Trigger"
    } else {
        "Gate envelope"
    };
    plot_label(&p, plot.rect, Align2::LEFT_TOP, name);
    plot_label(
        &p,
        plot.rect,
        Align2::RIGHT_BOTTOM,
        &format!("{:.0} ms", envelope.span),
    );
    let [attack, hold, release] = envelope.times;
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("One opening {:.1} ms", attack + hold + release));
        if let Some(openings) = panel.scope.get(8) {
            ui.label(format!("{openings:.0} openings/bar"));
        }
    });
    let nodes = envelope.nodes(rect);
    let hit = plot
        .response
        .interact_pointer_pos()
        .and_then(|p| envelope_hit(p, nodes));
    panel.graph_fields(
        ui,
        &plot,
        std::array::from_fn::<_, 4, _>(|i| (ENVELOPE_HANDLES[i], nodes[i])),
        hit,
    );
}

fn filter_db(freq: f64, hp: f64, lp: f64, sample_rate: f64) -> f64 {
    let warp = |f: f64| (std::f64::consts::PI * f.min(sample_rate * 0.45) / sample_rate).tan();
    let a = (warp(freq) / warp(hp)).powi(2);
    let b = (warp(freq) / warp(lp)).powi(2);
    20.0 * (a / (1.0 + a * a).sqrt() / (1.0 + b * b).sqrt())
        .max(1e-6)
        .log10()
}

pub(super) fn sidechain(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(ui, HEIGHT, "Sidechain · drag the detector filter cutoffs") else {
        return;
    };
    let rect = plot_rect(plot.rect);
    let x = |hz| egui::lerp(rect.x_range(), super::super::fraction(hz) as f32);
    let mut hp = exp(panel.value(HP), 20.0, 2000.0);
    let mut lp = exp(panel.value(LP), 200.0, 20000.0);
    let enabled = panel.value(super::FILTER) >= 0.5;
    let mut active = None;
    if enabled && let Some(g) = plot.drag(ui) {
        let hz = super::super::frequency(f64::from((g.at.x - rect.left()) / rect.width()));
        if (g.start.x - x(hp)).abs() <= (g.start.x - x(lp)).abs() {
            active = Some(HP);
            hp = exp(panel.edit(g, HP, (hz / 20.0).log10() / 2.0), 20.0, 2000.0);
        } else {
            active = Some(LP);
            lp = exp(
                panel.edit(g, LP, (hz / 200.0).log10() / 2.0),
                200.0,
                20_000.0,
            );
        }
    }

    let p = ui.painter().with_clip_rect(plot.rect);
    grid(&p, rect);
    if let Some(gain) = history(panel.scope, GAIN) {
        p.add(Shape::line(
            gain.iter()
                .enumerate()
                .map(|(i, &g)| {
                    egui::pos2(
                        point_x(rect, i, gain.len()),
                        egui::lerp(rect.y_range(), 0.15 + 0.85 * g.clamp(0.0, 1.0)),
                    )
                })
                .collect(),
            Stroke::new(1.0, role("TextTertiary")),
        ));
    }
    let y = |hz| {
        let db = if enabled {
            filter_db(hz, hp, lp, panel.rate)
        } else {
            0.0
        };
        egui::lerp(rect.y_range(), (-db / 36.0).clamp(0.0, 1.0) as f32)
    };
    p.add(Shape::line(
        (0..=120)
            .map(|i| {
                let hz = super::super::frequency(f64::from(i) / 120.0);
                egui::pos2(x(hz), y(hz))
            })
            .collect(),
        Stroke::new(
            1.5,
            role(if enabled {
                "TextSecondary"
            } else {
                "TextDisabled"
            }),
        ),
    ));
    if enabled {
        for (i, cutoff) in [(HP, hp), (LP, lp)] {
            p.circle_filled(
                egui::pos2(x(cutoff), y(cutoff)),
                3.5,
                role(if active == Some(i) {
                    "Accent"
                } else {
                    "TextSecondary"
                }),
            );
        }
    }
    plot_label(
        &p,
        plot.rect,
        Align2::LEFT_TOP,
        if enabled {
            "Detector filter"
        } else {
            "Detector · Full band"
        },
    );
    plot_label(&p, plot.rect, Align2::LEFT_BOTTOM, "20 Hz");
    plot_label(&p, plot.rect, Align2::RIGHT_BOTTOM, "20 kHz");
    if let Some(scope) = panel.scope.get(..15) {
        ui.label(format!(
            "{} key · detector {}",
            if scope[13] >= 0.5 {
                "External"
            } else {
                "Internal"
            },
            db(scope[3]),
        ));
    }
    if enabled {
        let hit = plot
            .response
            .interact_pointer_pos()
            .map(|p| usize::from((p.x - x(lp)).abs() < (p.x - x(hp)).abs()));
        panel.graph_fields(
            ui,
            &plot,
            [
                (HP, egui::pos2(x(hp), rect.center().y)),
                (LP, egui::pos2(x(lp), rect.center().y)),
            ],
            hit,
        );
    }
}
