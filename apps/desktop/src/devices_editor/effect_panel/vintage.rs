// SPDX-License-Identifier: AGPL-3.0-only
// Vintage views follow Nota VintageViews at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, FontId, Shape, Stroke, Ui};

use super::compact::{Controls, PERCENT, Scale};
use super::{
    Panel, oversampling,
    physical::Dial,
    tabs,
    valve::{
        drag_delta, grid, harmonics, interpolate, output_levels, preview_scope, scope_thd,
        signal_level,
    },
};
use crate::theme::role;

use crate::devices_editor::parameters::units::WOW_SYNC_NAMES;
const MODES: [&str; 6] = ["Vinyl", "Cassette", "Reel", "VHS", "Tube", "Analog"];
const DRIVE: usize = 1;
const WOW: usize = 3;
const FLUTTER: usize = 4;
const MIX: usize = 8;
const OUTPUT: usize = 9;
const OVERSAMPLE: usize = 10;
const WOW_RATE: usize = 16;
const FLUTTER_RATE: usize = 17;
const WOW_SYNC: usize = 18;
const HEADER: usize = 32;
const CURVE_POINTS: usize = 48;
const CURVE_END: usize = HEADER + CURVE_POINTS;
const HISTORY: usize = 1024;
const HEIGHT: f32 = 124.0;

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    curve(ui, panel);
    controls.choice(ui, panel, 0, "Character", &MODES);
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, DRIVE, ("Drive %", "%"), PERCENT, 0);
        controls.number(ui, panel, 2, ("Tone", ""), Scale::Linear(10.0, -5.0), 1);
        controls.number(ui, panel, 3, ("Wow %", "%"), PERCENT, 0);
        controls.number(ui, panel, MIX, ("Dry/wet %", "%"), PERCENT, 0);
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let tab = tabs(ui, &["Curve", "Wear", "Output"]);
    let controls = Controls::new(panel);
    panel.sections(
        ui,
        |ui, panel| match tab {
            1 => {
                wear(ui, panel);
                panel.dials(
                    ui,
                    &[
                        Dial::new(WOW, "Wow"),
                        Dial::new(FLUTTER, "Flutter"),
                        Dial::new(6, "Crackle"),
                    ],
                );
            }
            2 => {
                output(ui, panel);
                controls.toggle(ui, panel, 23, "Even only");
            }
            _ => {
                curve(ui, panel);
                if let Some(&asym) = panel.scope.get(21).filter(|v| v.is_finite()) {
                    ui.label(format!("Asymmetry {:.0}%", asym * 100.));
                }
                oversampling(ui, panel, OVERSAMPLE, "OS");
                controls.choice(ui, panel, 0, "Mode", &MODES);
                panel.dials(ui, &[Dial::new(DRIVE, "Drive")]);
                controls.number(ui, panel, 2, ("Tone", ""), Scale::Linear(10.0, -5.0), 1);
            }
        },
        |ui, panel| {
            match tab {
                1 => {
                    controls.toggle(ui, panel, WOW_SYNC, "Wow sync");
                    let synced = panel.value(WOW_SYNC) >= 0.5;
                    if synced {
                        controls.segments(ui, panel, WOW_RATE, "Wow rate", &WOW_SYNC_NAMES);
                    }
                    let rates = [
                        Dial::new(WOW_RATE, "Wow rate"),
                        Dial::new(FLUTTER_RATE, "Flutter rate"),
                        Dial::new(7, "Wear"),
                    ];
                    panel.dials(ui, &rates[usize::from(synced)..]);
                    ui.horizontal_wrapped(|ui| {
                        controls.toggle(ui, panel, 20, "Wear follows input");
                        controls.toggle(ui, panel, 21, "Stereo drift");
                    });
                }
                2 => {
                    output_levels(ui, panel, &controls, 15, 22);
                    panel.dials(ui, &[Dial::new(5, "Noise"), Dial::new(19, "Hiss HP")]);
                    let stage = (panel.value(22) * 2.).round() as usize;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(loc("Output stage"));
                        for (choice, label) in [(1, "Tube"), (2, "Analog")] {
                            let response = ui.selectable_label(stage == choice, label);
                            controls.automation(ui, panel, 22, &response, None);
                            if response.clicked() {
                                panel.set(
                                    22,
                                    if stage == choice {
                                        0.
                                    } else {
                                        choice as f64 * 0.5
                                    },
                                );
                            }
                        }
                    });
                }
                _ => {
                    controls.toggle(ui, panel, 14, "Character");
                    controls.segments(ui, panel, 13, "Tone model", &["Warm", "Flat", "Dark"]);
                    panel.dials(ui, &[Dial::new(11, "Tone low"), Dial::new(12, "Tone high")]);
                    if let Some((_, loudest)) = harmonic_balance(panel.scope) {
                        ui.label(format!("Wear {:.0}% · {loudest}", panel.value(7) * 100.));
                    }
                }
            }
            ui.separator();
            panel.dials(
                ui,
                &[Dial::new(MIX, "Dry/wet"), Dial::new(OUTPUT, "Output")],
            );
        },
    );
}

fn heard(input: f32, saturated: f32, mix: f32, gain: f32) -> f32 {
    input * (1.0 - mix) + saturated * gain * mix
}

fn curve(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        HEIGHT,
        "Drag ↕ drive on transfer · double-click to reset",
    ) else {
        return;
    };
    let mut drive = panel.value(DRIVE);
    if let Some(gesture) = plot.drag(ui) {
        drive = panel.edit(gesture, DRIVE, drive + drag_delta(plot.rect, gesture).1);
    }
    let preview = (panel.scope.is_empty() || plot.gesture.is_some())
        .then(|| preview_scope(ui, panel, 8, CURVE_END, &[(DRIVE, drive)]))
        .flatten();
    let scope = preview.as_deref().unwrap_or(panel.scope);
    let rect = plot.rect;
    let area = rect
        .shrink2(egui::vec2(5.0, 4.0))
        .with_max_y(rect.bottom() - 17.0);
    let painter = ui.painter().with_clip_rect(rect);
    grid(&painter, area, 4);

    if let Some(points) = scope
        .get(HEADER..CURVE_END)
        .filter(|points| points.iter().all(|v| v.is_finite()))
    {
        let mix = panel.value(MIX) as f32;
        let comp_db = scope[22];
        let gain = 10.0_f32.powf(((panel.value(OUTPUT) as f32 - 0.5) * 24.0 + comp_db) / 20.0);
        let peak = points
            .iter()
            .map(|point| point.abs() * gain.max(1.0))
            .fold(1.0, f32::max);
        let at = |input, output: f32| {
            egui::pos2(
                egui::lerp(area.x_range(), input),
                egui::lerp(area.y_range(), 1.0 - (output / peak).clamp(0.0, 1.0)),
            )
        };
        painter.extend(Shape::dashed_line(
            &[at(0.0, 0.0), at(1.0, 1.0)],
            Stroke::new(1.0, role("BorderStrong")),
            3.0,
            5.0,
        ));
        let heard_points: Vec<_> = points
            .iter()
            .enumerate()
            .map(|(i, &output)| {
                let input = i as f32 / (CURVE_POINTS - 1) as f32;
                heard(input, output, mix, gain)
            })
            .collect();
        let differs = points
            .iter()
            .zip(&heard_points)
            .any(|(&wet, &heard)| (wet - heard).abs() > 0.01);
        let line = |points: &[f32], stroke| {
            Shape::line(
                points
                    .iter()
                    .enumerate()
                    .map(|(i, &output)| at(i as f32 / (CURVE_POINTS - 1) as f32, output))
                    .collect(),
                stroke,
            )
        };
        if differs {
            painter.add(line(&heard_points, Stroke::new(1.2, role("TextTertiary"))));
        }
        painter.add(line(points, Stroke::new(1.8, role("VizInk"))));
        if let Some(&peak) = panel
            .scope
            .first()
            .filter(|&&peak| peak.is_finite() && peak > 0.002)
        {
            let peak = peak.clamp(0.0, 1.0);
            // NotaGraph.cs:139
            let ink = role(if plot.gesture.is_some() {
                "Accent"
            } else {
                "TextSecondary"
            });
            painter.circle_filled(at(peak, interpolate(points, peak)), 3.5, ink);
        }
        if rect.width() >= 127.0 {
            for (x, text, align) in [
                (area.left(), "−∞", Align2::LEFT_TOP),
                (area.center().x, "−6 dB", Align2::CENTER_TOP),
                (area.right(), "0 dBFS", Align2::RIGHT_TOP),
            ] {
                painter.text(
                    egui::pos2(x, area.bottom() + 2.0),
                    align,
                    text,
                    FontId::monospace(10.0),
                    role("TextAxis"),
                );
            }
        }
        if differs {
            ui.label("Transfer curve · heard at Mix and Output");
        } else {
            ui.label("Transfer curve");
        }
    } else {
        ui.label(loc("Transfer curve unavailable"));
    }
    ui.label(format!("Drive {:.0}%", drive * 100.0));
    panel.pad_fields(ui, &plot, [DRIVE]);
}

#[derive(Clone, Copy, Default, PartialEq)]
enum WearView {
    Wow,
    Flutter,
    #[default]
    Both,
}

impl WearView {
    fn parameters(self) -> (usize, usize, &'static str) {
        match self {
            Self::Flutter => (FLUTTER, FLUTTER_RATE, "Flutter"),
            _ => (WOW, WOW_RATE, "Wow"),
        }
    }
}

fn selected_wear(ui: &mut Ui, panel: &mut Panel<'_>) -> WearView {
    let id = ui.id().with("wear-source");
    let mut selected = ui
        .data(|data| data.get_temp::<WearView>(id))
        .unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        for (view, label) in [
            (WearView::Wow, "Wow"),
            (WearView::Flutter, "Flutter"),
            (WearView::Both, "Both"),
        ] {
            ui.selectable_value(&mut selected, view, label);
        }
        if panel.observer.is_some()
            && panel.card.value["bypassed"] != true
            && ui
                .button("Reset wear")
                .on_hover_text(loc("Restart wow, flutter and crackle"))
                .clicked()
        {
            panel.device_action(0, 0, 0.0);
        }
    });
    ui.data_mut(|data| data.insert_temp(id, selected));
    selected
}

fn wear(ui: &mut Ui, panel: &mut Panel<'_>) {
    let view = selected_wear(ui, panel);
    let (depth, rate, name) = view.parameters();
    let graph_label = match view {
        WearView::Wow => "Drag ↔ wow rate · ↕ wow depth · double-click to reset",
        WearView::Flutter => "Drag ↔ flutter rate · ↕ flutter depth · double-click to reset",
        WearView::Both => "Drag ↔ wow rate · ↕ both depths · double-click to reset",
    };
    let Some(plot) = panel.plot(ui, HEIGHT, graph_label) else {
        return;
    };
    let (mut amount, mut speed, mut flutter) =
        (panel.value(depth), panel.value(rate), panel.value(FLUTTER));
    if let Some(gesture) = plot.drag(ui) {
        let (dx, dy) = drag_delta(plot.rect, gesture);
        let next = panel.edit(gesture, depth, amount + dy);
        speed = panel.edit(gesture, rate, speed + dx);
        if view == WearView::Both {
            flutter = panel.edit(gesture, FLUTTER, flutter + next - amount);
        }
        amount = next;
    }

    let rect = plot.rect;
    let area = rect.shrink(5.0);
    let painter = ui.painter().with_clip_rect(rect);
    grid(&painter, area, 6);
    painter.extend(Shape::dashed_line(
        &[area.left_center(), area.right_center()],
        Stroke::new(1.0, role("BorderStrong")),
        2.0,
        4.0,
    ));
    if let Some((wow, flut, seconds)) = history(panel.scope) {
        let [show_wow, show_flutter] = [view != WearView::Flutter, view != WearView::Wow];
        let flutter_trace = |i: usize| flut[i] + if show_wow { wow[i] } else { 0.0 };
        let peak = (0..wow.len())
            .map(|i| {
                let first = if show_wow { wow[i].abs() } else { 0.0 };
                let second = if show_flutter {
                    flutter_trace(i).abs()
                } else {
                    0.0
                };
                first.max(second)
            })
            .fold(0.0, f32::max);
        let range = peak.max(5.0) * 1.15;
        let width = (area.width() as usize).clamp(2, wow.len());
        let paint_trace = |sample: &dyn Fn(usize) -> f32, stroke| {
            let points = (0..width)
                .map(|i| {
                    let unit = i as f32 / (width - 1) as f32;
                    let slot = i * (wow.len() - 1) / (width - 1);
                    egui::pos2(
                        egui::lerp(area.x_range(), unit),
                        area.center().y - area.height() * 0.5 * sample(slot) / range,
                    )
                })
                .collect();
            painter.add(Shape::line(points, stroke));
        };
        if show_flutter {
            paint_trace(&flutter_trace, Stroke::new(1.2, role("TextTertiary")));
        }
        if show_wow {
            paint_trace(&|i| wow[i], Stroke::new(1.6, role("VizInk")));
        }
        let names = match view {
            WearView::Wow => "Wow",
            WearView::Flutter => "Flutter",
            WearView::Both => "Wow · Wow + Flutter",
        };
        ui.label(format!("Pitch drift · {seconds:.1} s · ±{range:.0} ¢"));
        ui.label(names);
    } else {
        ui.label(loc("No live pitch history"));
    }
    let frequency = wear_rate(
        panel.scope,
        panel.value(WOW_SYNC) >= 0.5,
        view,
        speed,
        plot.gesture.is_some(),
    );
    ui.label(format!("{name} {:.0}% · {frequency}", amount * 100.0));
    if view == WearView::Both {
        ui.label(format!("Flutter {:.0}%", flutter * 100.0));
    }
    if let Some(&[wow, flutter, band, hiss]) = panel.scope.get(8..12) {
        let band = match f64::from(band) {
            hz if hz > 0.0 => format!("band {}", super::delay::graph::hz_label(hz)),
            _ => "band open".into(),
        };
        let hiss = if hiss > -119.0 {
            format!("hiss {hiss:.0} dB")
        } else {
            "no hiss".into()
        };
        ui.label(format!(
            "Now ±{:.0} ¢ · {band} · {hiss}",
            (wow + flutter).abs()
        ));
    }
    panel.pad_fields(ui, &plot, [depth, rate]);
}

fn history(scope: &[f32]) -> Option<(&[f32], &[f32], f32)> {
    let count = (*scope.get(25)? as usize).min(HISTORY);
    let ms = *scope.get(26)?;
    if count < 2 || !ms.is_finite() || ms <= 0.0 {
        return None;
    }
    let wow = scope.get(CURVE_END..CURVE_END + count)?;
    let flutter = scope.get(CURVE_END + HISTORY..CURVE_END + HISTORY + count)?;
    wow.iter().chain(flutter).all(|v| v.is_finite()).then_some((
        wow,
        flutter,
        count as f32 * ms / 1000.0,
    ))
}

fn wear_rate(scope: &[f32], sync: bool, view: WearView, normalized: f64, preview: bool) -> String {
    let flutter = view == WearView::Flutter;
    if !preview
        && let Some(&hz) = scope
            .get(if flutter { 7 } else { 6 })
            .filter(|hz| hz.is_finite() && **hz > 0.0)
        && (flutter || !sync || scope.get(4).is_some_and(|&bpm| bpm > 0.0))
    {
        format!("{hz:.2} Hz")
    } else if !flutter && sync {
        WOW_SYNC_NAMES[(normalized * 5.0).round() as usize].to_string()
    } else {
        let (lo, ratio) = if flutter {
            (2.0, 10.0_f64)
        } else {
            (0.1, 40.0_f64)
        };
        format!("{:.2} Hz", lo * ratio.powf(normalized))
    }
}

fn harmonic_balance(scope: &[f32]) -> Option<(&'static str, &'static str)> {
    // H2 through H7 are in dB relative to H1. Compare their summed powers.
    let levels = scope.get(14..20)?;
    let mut power = [0.0; 2];
    let mut strongest = 0;
    for (i, &db) in levels.iter().enumerate() {
        if !db.is_finite() {
            return None;
        }
        power[i % 2] += 10.0_f64.powf(f64::from(db) / 10.0);
        if db > levels[strongest] {
            strongest = i;
        }
    }
    let [even, odd] = power;
    let balance = if even + odd < 1e-9 {
        "clean"
    } else if even > odd * 1.5 {
        "even dominant"
    } else if odd > even * 1.5 {
        "odd dominant"
    } else {
        "even + odd"
    };
    let loudest = if levels[strongest] > -100.0 {
        [
            "2nd harmonic",
            "3rd harmonic",
            "4th harmonic",
            "5th harmonic",
            "6th harmonic",
            "7th harmonic",
        ][strongest]
    } else {
        "No harmonics"
    };
    Some((balance, loudest))
}

fn output(ui: &mut Ui, panel: &mut Panel<'_>) {
    let Some(plot) = panel.plot(
        ui,
        HEIGHT,
        "Drag ↕ drive on harmonics · double-click to reset",
    ) else {
        return;
    };
    let mut drive = panel.value(DRIVE);
    if let Some(gesture) = plot.drag(ui) {
        drive = panel.edit(gesture, DRIVE, drive + drag_delta(plot.rect, gesture).1);
    }
    let preview = (panel.scope.is_empty() || plot.gesture.is_some())
        .then(|| preview_scope(ui, panel, 8, HEADER, &[(DRIVE, drive)]))
        .flatten();
    let scope = preview.as_deref().unwrap_or(panel.scope);
    let telemetry = scope_thd(scope, 12, 11, 20);
    let hiss = telemetry.and_then(|(_, &db, &test)| {
        (db.is_finite() && db > -119.0).then_some((db, db - 20.0 * test.log10()))
    });
    harmonics(
        ui,
        plot.rect,
        scope.get(13..20),
        hiss.map(|(_, relative)| relative),
    );
    if let Some((&thd, _, &level)) = telemetry {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("THD {:.1}%", thd * 100.0));
            if let Some((balance, strongest)) = harmonic_balance(scope) {
                ui.label(balance);
                ui.label(strongest);
            }
        });
        if let Some((db, relative)) = hiss {
            ui.label(format!("Hiss floor {db:.0} dBFS · {relative:.0} dBc"));
        }
        signal_level(ui, preview.is_some(), level);
    } else {
        ui.label(loc("Harmonics unavailable"));
    }
    ui.label(format!("Drive {:.0}%", drive * 100.0));
    panel.pad_fields(ui, &plot, [DRIVE]);
}

#[cfg(test)]
mod tests;
