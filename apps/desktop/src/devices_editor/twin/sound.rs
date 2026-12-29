// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.
// Control groupings and selector positions from TwinInstrumentCard at ea4778c2.
use super::{Controls, Tab};
use crate::settings::loc;
use eframe::egui::Ui;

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

pub(super) fn show(ui: &mut Ui, controls: &mut Controls<'_>, tab: Tab, part: &str, bank: &str) {
    let side = format!("{part}.{bank}.");
    let id = |suffix: &str| format!("{side}{suffix}");
    match tab {
        Tab::Osc => {
            for n in 1..=2 {
                ui.strong(format!("Oscillator {n}"));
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
                        ui.weak("LP · BP · HP · Notch");
                    } else {
                        ui.label(loc("Slope"));
                        controls.choice(ui, &id("ldslope"), &["12 dB", "24 dB"]);
                    }
                });
            }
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
            ui.strong("Curves");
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
        }
        Tab::Fx => {
            controls.toggle(ui, &format!("{part}.fxon"), "Part FX");
            ui.horizontal_wrapped(|ui| {
                controls.toggle(ui, &id("modfxon"), "Mod FX");
                controls.choice(
                    ui,
                    &id("modfxtype"),
                    &["Chorus", "Flanger", "Phaser", "Ensemble"],
                );
            });
            numbers(
                ui,
                controls,
                &id("modfx"),
                &[("rate", "Rate"), ("depth", "Depth"), ("mix", "Mix")],
            );
            ui.horizontal_wrapped(|ui| {
                controls.toggle(ui, &id("dlyon"), "Delay");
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
            numbers(
                ui,
                controls,
                &id("dly"),
                &[("fb", "Feedback"), ("mix", "Mix")],
            );
            controls.toggle(ui, &id("revon"), "Reverb");
            numbers(
                ui,
                controls,
                &id("rev"),
                &[("size", "Size"), ("damp", "Damping"), ("mix", "Mix")],
            );
        }
        _ => unreachable!(),
    }
}
