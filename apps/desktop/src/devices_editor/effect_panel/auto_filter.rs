// SPDX-License-Identifier: AGPL-3.0-only
// Auto Filter views follow Nota AutoFilterCurve, AutoFilterViews and AutoFilterPreview at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, Pos2, Rect, Shape, Stroke, Ui};
use ndms_effects::{LfoReadback, auto_filter_lfo_value, auto_filter_sample_hold};

use super::compact::{
    Controls, LFO_DIVISIONS, PERCENT, Scale, WIDE, card_columns, number_row, selector_row,
};
use super::{Panel, physical::Dial, tabs};
use crate::devices_editor::filter_graph::{SPECTRUM_SAMPLES, spectrum_bands};
use crate::devices_editor::parameters::units::FILTER_DRIVE;
use crate::theme::{numeric, role};

const HEADER: usize = 16;
const HISTORY: usize = 2048;
const INPUT: usize = HEADER + 2 * HISTORY;
const ENV_AMOUNT: usize = 5;
const LFO_AMOUNT: usize = 9;
const LFO_OFFSET: usize = 24;
const TARGET: usize = 21;
const TARGETS: [&str; 3] = ["Freq", "Reso", "Both"];
/// Three dials in a row, the output strip under the right panel.
const RIGHT: f32 = 296.0;
/// The graph and its caption stand as high as the three dials beside them. XL grows from here.
const WIDE_GRAPH: f32 = 240.0;

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    response_graph(ui, panel, 120.0);
    number_row(ui, |ui| {
        controls.number(
            ui,
            panel,
            0,
            ("Freq Hz", "hz"),
            Scale::Log(hz(0.0), hz(1.0)),
            0,
        );
        controls.number(ui, panel, 1, ("Res %", "%"), PERCENT, 0);
        controls.number(
            ui,
            panel,
            13,
            ("Drive %", "%"),
            Scale::Percent(FILTER_DRIVE),
            0,
        );
        controls.number(ui, panel, 14, ("Dry/wet %", "%"), PERCENT, 0);
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    show_at_height(ui, panel, None);
}

pub(super) fn show_at_height(ui: &mut Ui, panel: &mut Panel<'_>, height: Option<f32>) {
    let controls = Controls::new(panel);
    let tab = tabs(ui, &["Filter", "Envelope", "LFO"]);
    if ui.available_width() >= WIDE {
        let height = Some(height.unwrap_or(0.0).max(WIDE_GRAPH));
        card_columns(ui, [None, Some(RIGHT)], |[centre, right]| {
            plot_tab(centre, panel, &controls, tab, height, true);
            settings(right, panel, &controls, tab);
        });
    } else {
        plot_tab(ui, panel, &controls, tab, height, false);
        settings(ui, panel, &controls, tab);
    }
}

fn plot_tab(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    controls: &Controls,
    tab: usize,
    height: Option<f32>,
    wide: bool,
) {
    match tab {
        1 => {
            target_title(ui, panel, controls, "Envelope");
            envelope(ui, panel, height.unwrap_or(116.0));
        }
        2 => {
            target_title(ui, panel, controls, "LFO");
            lfo(ui, panel, height.unwrap_or(116.0));
        }
        _ => response(ui, panel, height.unwrap_or(120.0), controls, wide),
    }
}

fn settings(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, tab: usize) {
    match tab {
        1 => envelope_controls(ui, panel, controls),
        2 => lfo_controls(ui, panel, controls),
        _ => {
            ui.label(loc("Modulation"));
            ui.horizontal_wrapped(|ui| {
                ui.label(loc("Target"));
                controls.segments(ui, panel, TARGET, "Target", &TARGETS);
            });
            panel.dials(
                ui,
                &[
                    Dial::new(ENV_AMOUNT, "Env amount"),
                    Dial::new(LFO_AMOUNT, "LFO amount"),
                    Dial::new(23, "Smooth"),
                ],
            );
        }
    }
    if tab != 2 {
        key_gain(ui, panel);
    }
    ui.separator();
    panel.dials(
        ui,
        &[
            Dial::new(13, "Drive"),
            Dial::new(14, "Dry/wet"),
            Dial::new(17, "Gain"),
        ],
    );
}

fn key_gain(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(track) = panel.key_owner() else {
        return;
    };
    let row = panel.card.value;
    let Some(source) = row["sidechainSource"]
        .as_u64()
        .and_then(|i| panel.session.track_id(i as usize))
    else {
        return;
    };
    let part = match row["sidechainPart"].as_i64() {
        None | Some(-1) => None,
        Some(value) => match u8::try_from(value) {
            Ok(value) => Some(value),
            Err(_) => return,
        },
    };
    let current = row["sidechainGain"].as_f64().unwrap_or(0.);
    ui.push_id(("key-gain", panel.stamp.revision), |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Key gain dB"));
            let (gain, response, _) = crate::mixer::number_response_with_unit(
                ui,
                current,
                -24.0..=24.0,
                0.2,
                1,
                "Key gain dB",
                Some("db"),
            );
            let reset = ui.small_button(loc("Reset gain")).clicked() || response.double_clicked();
            let next = if reset { Some(0.) } else { gain };
            if let Some(gain) = next.filter(|&gain| gain != current) {
                panel
                    .commands
                    .push(ndms_session::Command::SetTrackSidechain {
                        track,
                        device_index: Some(panel.card.slot),
                        source: Some(source),
                        part,
                        tap_pre: None,
                        gain_db: Some(gain),
                    });
            }
        });
    });
}

fn envelope_controls(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let keyed = panel.card.value["sidechainSource"].as_u64().is_some();
    ui.horizontal_wrapped(|ui| {
        controls.toggle(
            ui,
            panel,
            15,
            if keyed {
                "Envelope on key"
            } else {
                "Envelope on"
            },
        );
        let amount = panel.value(ENV_AMOUNT) - 0.5;
        for (name, up) in [("Up", true), ("Down", false)] {
            let response = ui.selectable_label((amount >= 0.) == up, name);
            controls.automation(ui, panel, ENV_AMOUNT, &response, None);
            if response.clicked() {
                let depth = if amount.abs() < 0.004 {
                    0.19
                } else {
                    amount.abs()
                };
                panel.set(ENV_AMOUNT, if up { 0.5 + depth } else { 0.5 - depth });
            }
        }
        controls.toggle(ui, panel, 8, "Hold");
    });
    panel.dials(
        ui,
        &[
            Dial::new(ENV_AMOUNT, "Env amount"),
            Dial::new(6, "Attack"),
            Dial::new(7, "Release"),
            Dial::new(22, "Hold time"),
        ],
    );
}

fn lfo_controls(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, 16, "LFO on");
        controls.toggle(ui, panel, 25, "Retrig");
        let phase = panel.value(20);
        let enabled = phase > 0.001;
        let label = if enabled {
            format!("Stereo {:.0}°", phase * 180.)
        } else {
            "Stereo".into()
        };
        let stereo = ui
            .selectable_label(enabled, label)
            .on_hover_text(loc("Toggle 90° stereo phase · Right-click to advance 45°"));
        if stereo.clicked() {
            panel.set(20, if enabled { 0. } else { 0.5 });
        } else if enabled && stereo.secondary_clicked() {
            panel.set(
                20,
                if phase + 0.25 > 1.001 {
                    0.25
                } else {
                    phase + 0.25
                },
            );
        }
    });
    controls.segments(ui, panel, 11, "Wave", &["Sine", "Tri", "Saw", "Sqr", "S&H"]);
    controls.segments(ui, panel, 19, "Rate", &["Free", "Sync"]);
    let dials = [
        Dial::new(10, "Rate"),
        Dial::new(LFO_AMOUNT, "LFO amount"),
        Dial::new(12, "Morph"),
        Dial::new(LFO_OFFSET, "Phase"),
        Dial::new(20, "Stereo phase"),
    ];
    let synced = panel.value(19) >= 0.5;
    if synced {
        controls.segments(ui, panel, 10, "Rate", &LFO_DIVISIONS);
    }
    panel.dials(ui, &dials[usize::from(synced)..]);
}

/// The graph's title names what its source moves, and picks it (AutoFilterDeviceBody.cs:462-480).
fn target_title(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, source: &str) {
    const NAMES: [&str; 3] = ["Freq", "Reso", "Freq + Reso"];
    let current = (panel.value(TARGET) * 2.0).round() as usize;
    let title = egui::Button::new(format!("{source} → {}", NAMES[current])).frame(false);
    let title = ui
        .horizontal(|ui| ui.add(title))
        .inner
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(loc("Pick the modulation target"));
    controls.automation(ui, panel, TARGET, &title, None);
    egui::Popup::menu(&title)
        .id(title.id.with("target"))
        .show(|ui| {
            for (i, name) in NAMES.into_iter().enumerate() {
                if ui.selectable_label(i == current, name).clicked() {
                    panel.set(TARGET, i as f64 / 2.0);
                }
            }
        });
}

fn hz(value: f64) -> f64 {
    30.0 * 600.0_f64.powf(value.clamp(0.0, 1.0))
}

fn norm(hz: f64) -> f64 {
    (hz / 30.0).log(600.0).clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
struct Response {
    kind: usize,
    steep: bool,
    morph: f64,
    cutoff: f64,
    resonance: f64,
}

impl Response {
    fn db(self, frequency: f64) -> f64 {
        let w = frequency / hz(self.cutoff);
        let w2 = w * w;
        let damping = w / (0.5 + self.resonance * 14.5);
        let den = (1.0 - w2).hypot(damping).max(1e-9);
        let gain = |kind| {
            let numerator = match kind {
                0 => 1.0,
                1 => damping,
                2 => w2,
                _ => (1.0 - w2).abs(),
            };
            let mag = numerator / den;
            if self.steep { mag * mag } else { mag }
        };
        let mag = gain(self.kind) * (1.0 - self.morph) + gain((self.kind + 1) & 3) * self.morph;
        20.0 * mag.max(1e-5).log10()
    }
}

fn response(ui: &mut Ui, panel: &mut Panel<'_>, height: f32, controls: &Controls, wide: bool) {
    let dials = [
        Dial::new(0, "Freq"),
        Dial::new(1, "Res"),
        Dial::new(4, "Morph"),
    ];
    let types = ["LP", "BP", "HP", "Notch"];
    let circuits = ["Clean", "Analog"];
    if wide {
        card_columns(ui, [None, Some(92.0)], |[graph, knobs]| {
            response_graph(graph, panel, height);
            for dial in &dials {
                panel.dials(knobs, std::slice::from_ref(dial));
            }
        });
        selector_row(ui, |ui| {
            controls.segments(ui, panel, 2, "Type", &types);
            ui.add_space(6.0);
            controls.segments(ui, panel, 3, "Slope dB/oct", &["12", "24"]);
            ui.add_space(6.0);
            controls.segments(ui, panel, 18, "Circuit", &circuits);
        });
    } else {
        response_graph(ui, panel, height);
        controls.segments(ui, panel, 2, "Type", &types);
        controls.segments(ui, panel, 3, "Slope", &["12 dB/oct", "24 dB/oct"]);
        controls.segments(ui, panel, 18, "Circuit", &circuits);
        panel.dials(ui, &dials);
    }
    let cutoff = panel
        .scope
        .first()
        .filter(|_| panel.lfo.is_some())
        .map_or_else(|| panel.value(0), |&value| f64::from(value));
    let current = hz(cutoff);
    let midi = 69. + 12. * (current / 440.).log2();
    let note = crate::editor::note_name(midi.round() as u8);
    let cents = ((midi - midi.round()) * 100.).round() as i32;
    ui.label(format!("{current:.0} Hz · {note} {cents:+} ¢"));
    range_label(ui, panel);
}

fn range_label(ui: &mut Ui, panel: &Panel<'_>) {
    if let Some((lo, hi)) = cutoff_range(panel, panel.value(0)) {
        ui.label(format!("Range {lo:.0}–{hi:.0} Hz"));
    } else {
        // Controls below keep their focus when the first modulation adds this line.
        ui.skip_ahead_auto_ids(1);
    }
}

fn cutoff_range(panel: &Panel<'_>, cutoff: f64) -> Option<(f64, f64)> {
    if (panel.value(TARGET) * 2.).round() == 1. {
        return None;
    }
    let env = if panel.value(15) >= 0.5 {
        (panel.value(ENV_AMOUNT) - 0.5) * 2.
    } else {
        0.
    };
    let lfo = if panel.value(16) >= 0.5 {
        panel.value(LFO_AMOUNT)
    } else {
        0.
    };
    if env.abs() <= 0.004 && lfo <= 0.004 {
        return None;
    }
    let fc = hz(cutoff);
    Some((
        (fc * (env.min(0.) * 6. - lfo * 4.).exp2()).max(30.),
        (fc * (env.max(0.) * 6. + lfo * 4.).exp2()).min(18_000.),
    ))
}

fn response_graph(ui: &mut Ui, panel: &mut Panel<'_>, height: f32) {
    if let Some(plot) = panel.plot(
        ui,
        height,
        "Drag ↔ cutoff · ↕ resonance · double-click to reset",
    ) {
        let mut base = Response {
            kind: (panel.value(2) * 3.0).round() as usize,
            steep: panel.value(3) >= 0.5,
            morph: panel.value(4),
            cutoff: panel.value(0),
            resonance: panel.value(1),
        };
        let rect = plot.rect.shrink(4.0);
        let held = plot.drag(ui).is_some();
        if let Some(g) = plot.drag(ui) {
            let delta = g.at - g.start;
            base.cutoff = panel.edit(g, 0, base.cutoff + f64::from(delta.x / rect.width()));
            base.resonance = panel.edit(
                g,
                1,
                base.resonance - f64::from(delta.y / (rect.height() * 0.8)),
            );
        }
        let p = ui.painter().with_clip_rect(plot.rect);
        let x = |t: f64| egui::lerp(rect.x_range(), t.clamp(0.0, 1.0) as f32);
        let y = |db: f64| egui::lerp(rect.y_range(), ((18.0 - db) / 54.0).clamp(0.0, 1.0) as f32);
        let point = |t: f64, db| egui::pos2(x(t), y(db));
        // AutoFilterCurve.cs:26-29, FilterGraphBase.cs:30,129-136,146,204,215-217
        let grid = role("VizGrid");
        for tick in [100.0, 300.0, 1000.0, 3000.0, 10_000.0] {
            p.vline(x(norm(tick)), rect.y_range(), Stroke::new(1.0, grid));
        }
        p.hline(rect.x_range(), y(0.0), Stroke::new(1.0, grid));

        if let Some((low, high)) = cutoff_range(panel, base.cutoff) {
            let lo = x(norm(low));
            let hi = x(norm(high));
            if hi - lo > 1.0 {
                let range = Rect::from_x_y_ranges(lo..=hi, rect.y_range());
                let ink = role("TextTertiary");
                p.rect_filled(range, 0, ink.gamma_multiply_u8(0x10));
                for (edge, alpha) in [(lo, 0x8C), (hi, 0x4C)] {
                    p.vline(
                        edge,
                        rect.y_range(),
                        Stroke::new(1.0, ink.gamma_multiply_u8(alpha)),
                    );
                }
            }
        }
        if let Some(spectrum) = panel
            .scope
            .get(INPUT..INPUT + SPECTRUM_SAMPLES)
            .and_then(|samples| spectrum_bands::<128>(panel.rate, samples, hz))
        {
            p.add(Shape::line(
                spectrum
                    .iter()
                    .enumerate()
                    .map(|(i, &db)| point((i as f64 + 0.5) / spectrum.len() as f64, f64::from(db)))
                    .collect(),
                Stroke::new(1.0, role("TextAxis").gamma_multiply_u8(0x8C)),
            ));
        }
        let trace = |filter: Response| -> Vec<Pos2> {
            (0..=192)
                .map(|i| {
                    let t = f64::from(i) / 192.0;
                    point(t, filter.db(hz(t)))
                })
                .collect()
        };
        if let Some(scope) = panel.scope.get(..HEADER).filter(|_| panel.lfo.is_some()) {
            let resonance = f64::from(scope[2]);
            for (channel, color) in [(1, role("TextTertiary")), (0, role("TextSecondary"))] {
                if channel == 1 && (scope[0] - scope[1]).abs() <= 0.004 {
                    continue;
                }
                let cutoff = f64::from(scope[channel]);
                if (cutoff - base.cutoff).abs() > 0.004 || (resonance - base.resonance).abs() > 0.01
                {
                    let values = trace(Response {
                        cutoff,
                        resonance,
                        ..base
                    });
                    p.extend(Shape::dashed_line(
                        &values,
                        Stroke::new(1.0, color),
                        4.0,
                        3.0,
                    ));
                }
            }
            ui.label(format!(
                "Live {:.0} Hz · {:.0}% resonance",
                hz(scope[0].into()),
                resonance * 100.0
            ));
        }
        p.add(Shape::line(
            trace(base),
            Stroke::new(1.7, role("AccentBright")),
        ));
        let dx = 1.5 / f64::from(rect.width());
        let handle_db = base
            .db(hz(base.cutoff - dx))
            .max(base.db(hz(base.cutoff + dx)));
        let handle = point(base.cutoff, handle_db);
        p.vline(
            handle.x,
            rect.y_range(),
            Stroke::new(
                1.0,
                role("Accent").gamma_multiply_u8(if held { 0x90 } else { 0x55 }),
            ),
        );
        let ring = role("AccentBright");
        let fill = if held { ring } else { role("BgSunken") };
        p.circle(handle, 4.0, fill, Stroke::new(1.5, ring));

        if let Some(hover) = ui
            .input(|i| i.pointer.hover_pos())
            .filter(|pos| rect.contains(*pos))
        {
            let freq = hz(f64::from((hover.x - rect.left()) / rect.width()));
            p.vline(
                hover.x,
                rect.y_range(),
                Stroke::new(1.0, role("TextPrimary").gamma_multiply_u8(0x70)),
            );
            if rect.width() >= 120.0 {
                p.text(
                    rect.right_top(),
                    Align2::RIGHT_TOP,
                    format!("{freq:.0} Hz"),
                    numeric(9.0),
                    role("TextPrimary"),
                );
            }
        }
        panel.handle_fields(ui, &plot, [(0, handle), (1, handle)], Some(0), 2);
        ui.label(format!(
            "Cutoff {:.0} Hz · Resonance {:.0}%",
            hz(base.cutoff),
            base.resonance * 100.0
        ));
    }
}

fn graph_grid(painter: &egui::Painter, rect: Rect, columns: usize) {
    let grid = role("VizGrid");
    for i in 1..columns {
        let x = egui::lerp(rect.x_range(), i as f32 / columns as f32);
        painter.vline(x, rect.y_range(), Stroke::new(1.0, grid));
    }
}

fn envelope(ui: &mut Ui, panel: &mut Panel<'_>, height: f32) {
    let Some(plot) = panel.plot(ui, height, "Drag ↕ envelope amount · double-click to reset")
    else {
        return;
    };
    let mut amount = panel.value(ENV_AMOUNT);
    if let Some(g) = plot.drag(ui) {
        amount = panel.edit(
            g,
            ENV_AMOUNT,
            amount + 0.5 * f64::from((g.start.y - g.at.y) / plot.rect.height()),
        );
    }
    let rect = plot.rect.shrink(4.0);
    let p = ui.painter().with_clip_rect(plot.rect);
    graph_grid(&p, rect, 6);
    let y = |value: f32| egui::lerp(rect.y_range(), 1.0 - value.clamp(0.0, 1.0));
    p.hline(
        rect.x_range(),
        y(panel.value(0) as f32),
        Stroke::new(1.0, role("BorderStrong")),
    );
    let hold = panel.value(22);
    let timing = 0.1 * 5000.0_f64.powf(panel.value(6))
        + 2000.0_f64.powf(panel.value(7))
        + if panel.value(8) >= 0.5 && hold < 0.995 {
            400.0 * hold * hold
        } else {
            0.0
        };
    let window = [600, 800, 1000, 1500, 2000]
        .into_iter()
        .find(|&ms| f64::from(ms) >= 2.5 * timing)
        .unwrap_or(2000) as usize;
    let sample_ms = (panel.rate * 0.001).round().max(1.0) * 1000.0 / panel.rate;
    let visible = (window as f64 / sample_ms)
        .round()
        .clamp(2.0, HISTORY as f64) as usize;
    if let Some(history) = panel
        .scope
        .get(HEADER..INPUT)
        .filter(|_| panel.lfo.is_some())
    {
        let (env, cutoff) = history.split_at(HISTORY);
        let trace = |samples: &[f32], map: fn(f32) -> f32, color| {
            let columns = (rect.width() as usize).clamp(2, 420).min(samples.len());
            let points = (0..columns)
                .map(|i| {
                    let peak = samples
                        [i * samples.len() / columns..(i + 1) * samples.len() / columns]
                        .iter()
                        .copied()
                        .fold(0.0, f32::max);
                    egui::pos2(
                        egui::lerp(rect.x_range(), i as f32 / (columns - 1) as f32),
                        y(map(peak)),
                    )
                })
                .collect();
            p.add(Shape::line(points, Stroke::new(1.4, color)));
        };
        let env = &env[HISTORY - visible..];
        let cutoff = &cutoff[HISTORY - visible..];
        // AutoFilterViews.cs:171-172
        trace(
            env,
            |v| (20.0 * v.max(1e-6).log10() + 48.0) / 48.0,
            role("TextTertiary"),
        );
        trace(cutoff, |v| v, role("VizInk"));
        // Count onsets in the visible window separately from the engine's total.
        let mut events = 0;
        let mut armed = true;
        for &level in env {
            if armed && level >= 0.063 {
                events += 1;
                armed = false;
            } else if level < 0.0315 {
                armed = true;
            }
        }
        let unit = if events == 1 { "event" } else { "events" };
        ui.label(format!("{events} {unit} · −24 dBFS"));
        if (panel.value(TARGET) * 2.).round() != 1. {
            let peak = cutoff.iter().copied().fold(0., f32::max);
            ui.label(format!(
                "Cutoff {:.0} → {:.0} Hz",
                hz(panel.value(0)),
                hz(peak.into())
            ));
        }
    } else {
        ui.label(loc("No live envelope"));
    }
    if panel.value(TARGET) >= 0.25 {
        ui.label(format!(
            "Resonance {:.0}% {:+.0}%",
            panel.value(1) * 100.,
            (amount - 0.5) * 200.
        ));
    }
    panel.graph_fields(ui, &plot, [(ENV_AMOUNT, rect.center())], Some(0));
    ui.label(format!(
        "{window} ms · Envelope {:+.0}%",
        (amount - 0.5) * 200.0
    ));
    if let Some(scope) = panel.scope.get(..HEADER).filter(|_| panel.lfo.is_some()) {
        let db = 20.0 * scope[3].max(1e-6).log10();
        let held = if scope[12] > 0.5 { " · Held" } else { "" };
        ui.label(format!(
            "Input envelope {db:.1} dB · {:.0} onsets{held}",
            scope[11]
        ));
    }
}

struct LfoPreview {
    wave: usize,
    morph: f64,
    offset: f64,
    stereo: f64,
    cycles: f64,
    seconds: f64,
    smooth_ms: f64,
    readback: Option<LfoReadback>,
}

impl LfoPreview {
    fn draw(&self, p: &egui::Painter, rect: Rect, amount: f64) {
        const STEPS: i32 = 256;
        let smooth = if self.smooth_ms < 0.05 {
            0.0
        } else {
            (-self.seconds / (f64::from(STEPS) * 0.001 * self.smooth_ms)).exp()
        };
        let (cycle, epoch) = self
            .readback
            .map_or((0, 0), |live| (live.cycle, live.epoch));
        let mut previous = [0.0; 2];
        let mut points: [Vec<Pos2>; 3] =
            std::array::from_fn(|_| Vec::with_capacity(STEPS as usize + 1));
        let y = |value: f64| {
            rect.center().y - rect.height() * 0.5 * amount.max(0.04) as f32 * value as f32
        };
        for i in (if smooth > 0.0 { -STEPS } else { 0 })..=STEPS {
            let t = f64::from(i) / f64::from(STEPS);
            let at = t * self.cycles;
            let held = if self.wave == 4 {
                auto_filter_sample_hold(cycle.wrapping_add(at.floor() as i64), epoch)
            } else {
                0.0
            };
            let shift = at + self.offset;
            let raw = [shift, shift + self.stereo].map(|phase| {
                auto_filter_lfo_value(self.wave, self.morph, phase.rem_euclid(1.0), held)
            });
            for (value, input) in previous.iter_mut().zip(raw) {
                *value = input + smooth * (*value - input);
            }
            if i >= 0 {
                let x = egui::lerp(rect.x_range(), t as f32);
                for (trace, value) in points.iter_mut().zip([raw[0], previous[1], previous[0]]) {
                    trace.push(egui::pos2(x, y(value)));
                }
            }
        }
        let [raw, right, left] = points;
        // AutoFilterViews.cs:226-235
        let grey = role("TextTertiary");
        if smooth > 0.0 {
            p.extend(Shape::dashed_line(&raw, Stroke::new(1.0, grey), 4.0, 4.0));
        }
        if self.stereo > 1e-4 {
            p.add(Shape::line(right, Stroke::new(1.3, grey)));
        }
        p.add(Shape::line(left, Stroke::new(1.5, role("VizInk"))));
        if let Some(live) = self.readback {
            let at = (f64::from(live.phase) - self.offset).rem_euclid(1.0) / self.cycles;
            let x = egui::lerp(rect.x_range(), at as f32);
            let accent = role("Accent");
            p.vline(x, rect.y_range(), Stroke::new(1.0, accent));
            p.circle_filled(egui::pos2(x, y(f64::from(live.value))), 3.0, accent);
        }
    }
}

fn lfo(ui: &mut Ui, panel: &mut Panel<'_>, height: f32) {
    let Some(plot) = panel.plot(
        ui,
        height,
        "Drag ↔ start phase · ↕ LFO amount · double-click to reset",
    ) else {
        return;
    };
    let mut amount = panel.value(LFO_AMOUNT);
    let mut offset = panel.value(LFO_OFFSET);
    if let Some(g) = plot.drag(ui) {
        let delta = g.at - g.start;
        amount = panel.edit(
            g,
            LFO_AMOUNT,
            amount - 0.5 * f64::from(delta.y / plot.rect.height()),
        );
        if delta.x != 0.0 || g.reset {
            offset = panel.edit(
                g,
                LFO_OFFSET,
                (offset + f64::from(delta.x / plot.rect.width().max(40.0))).rem_euclid(1.0),
            );
        }
    }
    let synced = panel.value(19) >= 0.5;
    let bpm = panel
        .scope
        .get(10)
        .copied()
        .filter(|bpm| bpm.is_finite() && *bpm > 0.0)
        .map_or_else(|| panel.preview_bpm(), f64::from);
    let rate = panel.value(10);
    let step = (rate * 7.0).round() as usize;
    let division = [8.0, 4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 0.0625][step];
    let hz = if synced {
        bpm / (60.0 * division)
    } else {
        0.01 * 4000.0_f64.powf(rate)
    };
    let cycles = if synced {
        8.0 / division
    } else {
        (hz * 2.0).clamp(1.0, 16.0)
    };
    let rect = plot.rect.shrink(4.0);
    let p = ui.painter().with_clip_rect(plot.rect);
    let columns = if cycles.fract() < 1e-6 {
        (cycles as usize).clamp(2, 16)
    } else {
        8
    };
    graph_grid(&p, rect, columns);
    p.hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, role("BorderStrong")),
    );
    if panel.value(16) >= 0.5 {
        LfoPreview {
            wave: (panel.value(11) * 4.0).round() as usize,
            morph: panel.value(12),
            offset,
            stereo: panel.value(20) * 0.5,
            cycles,
            seconds: cycles / hz,
            smooth_ms: 120.0 * panel.value(23).powi(2),
            readback: panel
                .lfo
                .filter(|_| panel.scope.get(9).is_some_and(|rate| *rate > 0.0)),
        }
        .draw(&p, rect, amount);
    } else {
        ui.label(loc("LFO off"));
    }
    panel.pad_fields(ui, &plot, [LFO_AMOUNT, LFO_OFFSET]);
    if synced {
        ui.label(format!(
            "{} at {bpm:.0} BPM · {hz:.2} Hz",
            LFO_DIVISIONS[step]
        ));
    } else {
        ui.label(format!("{hz:.2} Hz · Period {:.1} ms", 1000. / hz));
    }
    ui.label(format!(
        "±{:.0}% · Phase {:.0}°",
        amount * 100.,
        offset * 360.
    ));
    range_label(ui, panel);
    if panel.value(16) >= 0.5 && amount > 0.004 && panel.value(TARGET) >= 0.25 {
        ui.label(format!(
            "Resonance {:.0}% ±{:.0}%",
            panel.value(1) * 100.,
            amount * 50.
        ));
    }
}

#[cfg(test)]
mod tests;
