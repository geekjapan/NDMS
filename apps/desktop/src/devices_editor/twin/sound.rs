// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.
// Control groupings and selector positions from TwinInstrumentCard at ea4778c2.
use super::{Controls, Tab, TwinPart, TwinSide, views};
use crate::devices_editor::fields::dimmed;
use crate::settings::loc;
use crate::theme;
use eframe::egui::{Sense, Shape, Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2};
use ndms_instruments::LfoPlayback;

const DIVISIONS: &[&str] = &[
    "8 bars", "4 bars", "2 bars", "1 bar", "1/2", "1/4.", "1/4", "1/8.", "1/4T", "1/8", "1/8T",
    "1/16", "1/16T", "1/32",
];

fn numbers(ui: &mut Ui, controls: &mut Controls<'_>, prefix: &str, items: &[(&str, &str)]) {
    ui.horizontal_wrapped(|ui| {
        for &(id, title) in items {
            controls.number(ui, &format!("{prefix}{id}"), title);
        }
    });
}

pub(super) fn macros(ui: &mut Ui, controls: &mut Controls<'_>, part: &str) {
    ui.horizontal_wrapped(|ui| {
        for n in 1..=8 {
            controls.number(ui, &format!("{part}.macro{n}"), &format!("Macro {n}"));
        }
    });
}

/// One cycle of the LFO and where the newest voice stands in it (TwinViews.cs:322-347).
fn lfo_graph(ui: &mut Ui, controls: &Controls<'_>, address: [usize; 3], playing: LfoPlayback) {
    let mut samples = [0.0; 240];
    let Ok((count, playing)) = controls.state().and_then(|state| {
        ndms_instruments::instrument_lfo_preview(
            controls.chain.session.document(),
            &serde_json::json!({"kind": super::KIND}),
            Some(&state),
            address,
            Some(playing),
            &mut samples,
        )
    }) else {
        return;
    };
    let size = vec2(ui.available_width().min(480.0), 62.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let name = if playing.phase >= 0.0 {
        format!("LFO {}, at {:.0}%", address[2] + 1, playing.phase * 100.0)
    } else {
        format!("LFO {}", address[2] + 1)
    };
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Other, true, &name));
    if count < 2 || rect.width() < 16.0 {
        return;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, theme::color(theme::WELL));
    let middle = rect.center().y;
    painter.hline(
        rect.x_range(),
        middle,
        Stroke::new(1.0, theme::color(theme::GRID)),
    );
    let points = samples[..count]
        .iter()
        .enumerate()
        .map(|(at, sample)| {
            let x = rect.left() + rect.width() * at as f32 / count as f32;
            pos2(x, middle - sample * (rect.height() * 0.5 - 4.0))
        })
        .collect();
    painter.add(Shape::line(
        points,
        Stroke::new(1.5, theme::color(theme::SELECTED)),
    ));
    if playing.phase >= 0.0 {
        painter.vline(
            rect.left() + rect.width() * playing.phase,
            rect.shrink(2.0).y_range(),
            Stroke::new(1.0, theme::color(theme::AMBER)),
        );
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
}

fn selector(ui: &mut Ui, items: &[&str]) -> usize {
    let id = ui.id().with("section");
    let mut choice = ui.data(|d| d.get_temp(id)).unwrap_or(0usize);
    ui.horizontal_wrapped(|ui| {
        for (i, label) in items.iter().enumerate() {
            ui.selectable_value(&mut choice, i, *label);
        }
    });
    ui.data_mut(|d| d.insert_temp(id, choice));
    choice
}

pub(super) fn show(
    ui: &mut Ui,
    controls: &mut Controls<'_>,
    tab: Tab,
    (part_index, side_index): (TwinPart, TwinSide),
    live: &[[LfoPlayback; 3]; 2],
) {
    let part = if part_index == TwinPart::Lower {
        "lo"
    } else {
        "up"
    };
    let bank = if side_index == TwinSide::A { "a" } else { "b" };
    let side = format!("{part}.{bank}.");
    let address = [part_index as usize, side_index as usize];
    let id = |suffix: &str| format!("{side}{suffix}");
    match tab {
        Tab::Osc => {
            for n in 1..=2 {
                ui.strong(format!("Oscillator {n}"));
                views::wave(ui, controls, &side, n);
                numbers(
                    ui,
                    controls,
                    &id(&format!("o{n}")),
                    &[
                        ("wave", "Wave"),
                        ("pw", "Pulse width"),
                        ("metal", "Metal"),
                        ("coarse", "Coarse"),
                        ("fine", "Fine"),
                        ("level", "Level"),
                        ("bal", "To filter"),
                    ],
                );
            }
            ui.horizontal_wrapped(|ui| {
                controls.toggle(ui, &id("sync"), "Sync");
                controls.toggle(ui, &id("o2lo"), "Low");
            });
            numbers(
                ui,
                controls,
                &side,
                &[("fm21", "FM 2 → 1"), ("fmfilt", "Filter FM")],
            );
            ui.strong("Noise");
            views::noise(ui, controls, &side);
            numbers(
                ui,
                controls,
                &id("noise"),
                &[("level", "Level"), ("color", "Color"), ("bal", "To filter")],
            );
        }
        Tab::Filter => {
            for (prefix, title) in [("mm", "Multimode"), ("ld", "Ladder")] {
                ui.strong(title);
                numbers(
                    ui,
                    controls,
                    &id(prefix),
                    &[
                        ("cut", "Cutoff"),
                        ("res", "Resonance"),
                        ("env", "Envelope"),
                        ("key", "Key tracking"),
                    ],
                );
                ui.horizontal_wrapped(|ui| {
                    if prefix == "mm" {
                        controls.number(ui, &id("mmmode"), "Mode");
                        ui.weak("LP · BP · HP · notch");
                    } else {
                        ui.label(loc("Slope"));
                        controls.choice(ui, &id("ldslope"), &["12 dB", "24 dB"]);
                    }
                });
            }
            views::route(ui, controls, &side);
            numbers(
                ui,
                controls,
                &side,
                &[("route", "Routing"), ("brute", "Brute"), ("drive", "Drive")],
            );
        }
        Tab::Env => {
            let which = selector(ui, &["Filter env", "Amp env", "Mod env"]);
            let env = id(["fenv", "aenv", "menv"][which]);
            ui.horizontal_wrapped(|ui| {
                controls.choice(ui, &format!("{env}exp"), &["Linear", "Exp"]);
                if which == 2 {
                    controls.toggle(ui, &id("menvloop"), "Loop");
                    controls.number(ui, &id("menvdly"), "Delay");
                }
            });
            numbers(
                ui,
                controls,
                &env,
                &[
                    ("a", "Attack"),
                    ("d", "Decay"),
                    ("s", "Sustain"),
                    ("r", "Release"),
                    ("vel", "Velocity"),
                ],
            );
            ui.strong(loc("Curves"));
            if which != 2 {
                numbers(ui, controls, &env, &[("curve", "Attack")]);
            }
            numbers(
                ui,
                controls,
                &env,
                &[("dcurve", "Decay"), ("rcurve", "Release")],
            );
        }
        Tab::Lfo => {
            let n = selector(ui, &["LFO 1", "LFO 2", "LFO 3"]) + 1;
            let playing = live[address[0]][n - 1];
            lfo_graph(ui, controls, [address[0], address[1], n - 1], playing);
            let prefix = id(&format!("lfo{n}"));
            let lfo = |suffix: &str| format!("{prefix}{suffix}");
            ui.horizontal_wrapped(|ui| {
                controls.choice(
                    ui,
                    &lfo("shape"),
                    &["Sine", "Tri", "Saw", "Square", "S&H", "Smooth"],
                );
                controls.choice(ui, &lfo("mode"), &["Voice", "Global"]);
                controls.toggle(ui, &lfo("retrig"), "Retrigger");
                controls.toggle(ui, &lfo("sync"), "Sync");
                if controls.parameter(&lfo("sync")).1 >= 0.5 {
                    controls.choice(ui, &lfo("div"), DIVISIONS);
                } else {
                    controls.number(ui, &lfo("rate"), "Rate");
                }
            });
            numbers(
                ui,
                controls,
                &prefix,
                &[("fade", "Fade"), ("amt", "Amount")],
            );
            if n == 3 {
                numbers(
                    ui,
                    controls,
                    &prefix,
                    &[("sym", "Symmetry"), ("curve", "Curve")],
                );
            }
            numbers(ui, controls, &side, &[("vibamt", "Vibrato")]);
            ui.weak("Vibrato: LFO 1 × mod wheel");
        }
        Tab::Fx => {
            ui.horizontal_wrapped(|ui| {
                controls.toggle(ui, &format!("{part}.fxon"), "Part FX");
                ui.weak("Off bypasses all three");
            });
            // An effect that is off stays editable.
            let off = |controls: &Controls<'_>, on: &str| controls.parameter(&id(on)).1 < 0.5;
            ui.horizontal_wrapped(|ui| {
                controls.toggle(ui, &id("modfxon"), "Mod FX");
                dimmed(ui, off(controls, "modfxon"), |ui| {
                    controls.choice(
                        ui,
                        &id("modfxtype"),
                        &["Chorus", "Flanger", "Phaser", "Ensemble"],
                    );
                });
            });
            dimmed(ui, off(controls, "modfxon"), |ui| {
                views::sweep(ui, controls, &side, address);
                numbers(
                    ui,
                    controls,
                    &id("modfx"),
                    &[("rate", "Rate"), ("depth", "Depth"), ("mix", "Mix")],
                );
            });
            ui.horizontal_wrapped(|ui| {
                controls.toggle(ui, &id("dlyon"), "Delay");
                dimmed(ui, off(controls, "dlyon"), |ui| {
                    controls.toggle(ui, &id("dlysync"), "Sync");
                    controls.toggle(ui, &id("dlypingpong"), "Ping-pong");
                    if controls.parameter(&id("dlysync")).1 >= 0.5 {
                        controls.choice(
                            ui,
                            &id("dlydiv"),
                            &["1/16", "1/8T", "1/8", "1/8.", "1/4T", "1/4", "1/4.", "1/2"],
                        );
                    } else {
                        controls.number(ui, &id("dlytime"), "Time");
                    }
                });
            });
            dimmed(ui, off(controls, "dlyon"), |ui| {
                views::delay(ui, controls, &side);
                numbers(
                    ui,
                    controls,
                    &id("dly"),
                    &[("fb", "Feedback"), ("mix", "Mix")],
                );
            });
            controls.toggle(ui, &id("revon"), "Reverb");
            dimmed(ui, off(controls, "revon"), |ui| {
                views::tail(ui, controls, &side);
                numbers(
                    ui,
                    controls,
                    &id("rev"),
                    &[("size", "Size"), ("damp", "Damping"), ("mix", "Mix")],
                );
            });
        }
        _ => unreachable!(),
    }
}
