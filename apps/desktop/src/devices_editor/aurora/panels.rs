// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, ComboBox, Grid, ScrollArea, Sense, Stroke, Ui, Vec2, pos2};

use super::{Chain, Controls, theme};
use crate::{devices_editor::parameters::record_touch, mixer};

const SHAPES: &[&str] = &["Sine", "Triangle", "Square", "Sample & hold"];
const SYNC: &[&str] = &["Free", "1 bar", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];
const SOURCES: &[&str] = &[
    "Env 1",
    "Env 2",
    "LFO 1",
    "LFO 2",
    "Velocity",
    "Key",
    "Mod wheel",
    "Random",
];
const MOTION: &[&str] = &[
    "Pitch",
    "Osc 2 pitch",
    "Position",
    "Cutoff",
    "Resonance",
    "Level",
    "Pan",
];
const MACRO_TARGETS: [(&str, &str); 12] = [
    ("Pitch", "pitch"),
    ("Warp", "shape"),
    ("Osc 2 pitch", "interval"),
    ("Osc 2 level", "layer"),
    ("Position", "shimmer"),
    ("Sub level", "weight"),
    ("Cutoff", "air"),
    ("Resonance", "edge"),
    ("Unison", "width"),
    ("Level", "swell"),
    ("Drive", "grit"),
    ("Pan", "place"),
];

fn cycle(response: &egui::Response, current: usize, count: usize) -> usize {
    if response.clicked() {
        (current + 1) % count
    } else if response.secondary_clicked() {
        (current + count - 1) % count
    } else {
        current
    }
}

fn row(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    // Nested labelled controls need their own line in the narrow dock.
    if ui.available_width() < 440.0 {
        add(ui);
    } else {
        ui.horizontal_wrapped(add);
    }
}

pub(super) fn sub_and_unison(ui: &mut Ui, controls: &mut Controls<'_>) {
    ui.separator();
    row(ui, |ui| {
        controls.choice(
            ui,
            "subwave",
            "Sub waveform",
            &["Sine", "Square", "Triangle"],
        );
        controls.number(ui, "sublevel", "Sub level");
        controls.scaled(ui, "suboct", "Sub octave", -3.0, 1.0, "");
    });
    row(ui, |ui| {
        controls.scaled(ui, "unison", "Unison voices", 1.0, 7.0, "");
        controls.scaled(ui, "unidetune", "Unison detune", 0.0, 50.0, "¢");
        controls.number(ui, "unispread", "Unison spread");
    });
}

pub(super) fn filters(ui: &mut Ui, controls: &mut Controls<'_>) {
    for (index, [freq, reso]) in [["cutoff", "resonance"], ["fil2freq", "fil2reso"]]
        .into_iter()
        .enumerate()
    {
        let prefix = if index == 0 { "fil1" } else { "fil2" };
        ui.collapsing(format!("Filter {} controls", index + 1), |ui| {
            controls.choice(
                ui,
                &format!("{prefix}type"),
                "Type",
                &["LP", "HP", "BP", "Notch", "Morph"],
            );
            controls.choice(ui, &format!("{prefix}slope"), "Slope", &["12 dB", "24 dB"]);
            controls.number(ui, freq, "Cutoff");
            controls.number(ui, reso, "Resonance");
            for (id, title) in [("env", "Envelope"), ("lfo", "LFO"), ("key", "Key tracking")] {
                controls.scaled(ui, &format!("{prefix}{id}"), title, -100.0, 100.0, "%");
            }
        });
    }
    row(ui, |ui| {
        for (id, title) in [
            ("routeosc1", "Oscillator 1"),
            ("routeosc2", "Oscillator 2"),
            ("routesub", "Sub"),
        ] {
            controls.choice(ui, id, title, &["Filter 1", "Filter 2", "Both", "Dry"]);
        }
        controls.choice(ui, "filseries", "Filter routing", &["Parallel", "Series"]);
    });
}

pub(super) fn envelopes(ui: &mut Ui, controls: &mut Controls<'_>) {
    for (index, prefix) in ["", "env2"].into_iter().enumerate() {
        ui.collapsing(format!("Envelope {} controls", index + 1), |ui| {
            for (id, title) in [
                ("attack", "Attack"),
                ("decay", "Decay"),
                ("sustain", "Sustain"),
                ("release", "Release"),
                ("dcurve", "Decay curve"),
                ("rcurve", "Release curve"),
            ] {
                controls.number(ui, &format!("{prefix}{id}"), title);
            }
        });
    }
}

pub(super) fn lfos(ui: &mut Ui, chain: Chain<'_>, controls: &mut Controls<'_>) {
    let selection = ui.id().with("lfo");
    let mut selected = ui.data(|data| data.get_temp::<usize>(selection).unwrap_or_default());
    ui.horizontal(|ui| {
        ui.selectable_value(&mut selected, 0, "LFO 1");
        ui.selectable_value(&mut selected, 1, "LFO 2");
    });
    ui.data_mut(|data| data.insert_temp(selection, selected));
    let mut samples = [0.0; 128];
    let document = chain.session.document();
    let params: Vec<_> = controls
        .params
        .iter()
        .flat_map(|parameter| (parameter.value() as f32).to_le_bytes())
        .collect();
    let count = ndms_instruments::instrument_lfo_preview(
        document,
        controls.card.value,
        Some(&params),
        [0, 0, selected],
        None,
        &mut samples,
    )
    .map_or(0, |(count, _)| count);
    if count > 1 {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, 3.0, theme::color(theme::WELL));
        let points = samples[..count]
            .iter()
            .enumerate()
            .map(|(index, sample)| {
                pos2(
                    rect.left() + rect.width() * index as f32 / (count - 1) as f32,
                    rect.center().y - rect.height() * 0.4 * sample,
                )
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            points,
            Stroke::new(1.5, theme::color(theme::SELECTED)),
        ));
    }
    row(ui, |ui| {
        let prefix = if selected == 0 { "lfo1" } else { "lfo2" };
        controls.choice(ui, &format!("{prefix}shape"), "Shape", SHAPES);
        controls.choice(ui, &format!("{prefix}sync"), "Sync", SYNC);
        controls.number(ui, &format!("{prefix}rate"), "Rate");
        controls.number(ui, &format!("{prefix}depth"), "Depth");
    });
    let destinations = MOTION
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            (controls.value(&format!("mtx{}_{index}", selected + 2)) - 0.5).abs() > 1e-7
        })
        .map(|(_, name)| *name)
        .collect::<Vec<_>>();
    if !destinations.is_empty() {
        ui.label(theme::secondary(destinations.join(" · ")));
    }
}

pub(super) fn matrix(ui: &mut Ui, controls: &mut Controls<'_>) {
    if ui.button("Clear all routes").clicked() {
        for source in 0..SOURCES.len() {
            for destination in 0..MOTION.len() {
                controls.set(&format!("mtx{source}_{destination}"), 0.5);
            }
        }
    }
    ScrollArea::horizontal()
        .id_salt("aurora-matrix")
        .show(ui, |ui| {
            Grid::new("routes").striped(true).show(ui, |ui| {
                ui.label("Source");
                for name in MOTION {
                    ui.label(*name);
                }
                ui.end_row();
                for (source, name) in SOURCES.iter().enumerate() {
                    ui.label(*name);
                    for (destination, target) in MOTION.iter().enumerate() {
                        let id = format!("mtx{source}_{destination}");
                        let value = controls.value(&id) * 200.0 - 100.0;
                        ui.push_id((source, destination), |ui| {
                            let normalize = |percent: f64| (percent + 100.0) / 200.0;
                            let (next, _, touch) = mixer::number_response_with_touch(
                                ui,
                                value,
                                -100.0..=100.0,
                                1.0,
                                0,
                                &format!("{name} to {target}"),
                            );
                            if let Some(param) = controls.parameter(&id) {
                                record_touch(
                                    ui,
                                    controls.card,
                                    controls.chain,
                                    param.index,
                                    touch.map(|(next, released)| (normalize(next), released)),
                                );
                            }
                            if let Some(next) = next {
                                controls.set(&id, normalize(next));
                            }
                        });
                    }
                    ui.end_row();
                }
            });
        });
}

pub(super) fn effects(ui: &mut Ui, controls: &mut Controls<'_>) {
    row(ui, |ui| {
        controls.toggle(ui, "fxdriveon", "Drive");
        controls.choice(ui, "fxdrivemode", "Drive mode", &["Tube", "Tape", "Fold"]);
        controls.number(ui, "fxdrive", "Drive amount");
        controls.number(ui, "fxtone", "Tone");
    });
    row(ui, |ui| {
        controls.toggle(ui, "fxchoruson", "Chorus");
        controls.choice(ui, "fxchorusvoices", "Chorus voices", &["1×", "2×", "4×"]);
        controls.number(ui, "fxchorus", "Chorus amount");
        controls.number(ui, "fxchorusrate", "Rate");
    });
    row(ui, |ui| {
        controls.toggle(ui, "fxreverbon", "Reverb");
        controls.choice(
            ui,
            "fxreverbmode",
            "Reverb mode",
            &["Room", "Hall", "Plate"],
        );
        controls.number(ui, "fxreverb", "Reverb amount");
        controls.number(ui, "fxreverbsize", "Size");
    });
}

pub(super) fn global(ui: &mut Ui, show_macros: bool, controls: &mut Controls<'_>) {
    ui.separator();
    row(ui, |ui| {
        controls.scaled(ui, "bend", "Pitch wheel", -100.0, 100.0, "%");
        controls.number(ui, "modwheel", "Mod wheel");
    });
    ui.collapsing("Global", |ui| {
        controls.choice(ui, "mono", "Voices", &["Poly", "Mono"]);
        let stops = [(1.0 / 11.0, "±2"), (4.0 / 11.0, "±5"), (1.0, "±12")];
        row(ui, |ui| {
            ui.label("Pitch-bend range");
            let value = controls.value("bendrange");
            let label = format!("±{}", (1.0 + 11.0 * value).round() as u8);
            ComboBox::from_id_salt("bend-range")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for (stop, label) in stops {
                        if ui
                            .selectable_label((value - stop).abs() < 1e-7, label)
                            .clicked()
                        {
                            controls.set("bendrange", stop);
                            ui.close();
                        }
                    }
                });
        });
        controls.number(ui, "gain", "Volume");
        controls.scaled(ui, "outpan", "Pan", -100.0, 100.0, "%");
    });
    egui::CollapsingHeader::new("Macros")
        .id_salt(show_macros)
        .default_open(show_macros)
        .show(ui, |ui| {
            let page_id = ui.id().with("macro-page");
            let mut page = ui.data(|data| data.get_temp::<usize>(page_id).unwrap_or_default());
            let active: [bool; 8] =
                std::array::from_fn(|m| (controls.value(&format!("mac{m}amt")) - 0.5).abs() > 0.01);
            let pages = ["1–3", "4–6", "7–8"];
            let used =
                |range: std::ops::Range<usize>| active[range].iter().filter(|&&on| on).count();
            ui.horizontal_wrapped(|ui| {
                for (index, label) in pages.into_iter().enumerate() {
                    ui.selectable_value(&mut page, index, label);
                }
                ui.label(theme::secondary(format!("{}/8 in use", used(0..8))));
            });
            let macros = |page: usize| page * 3..((page + 1) * 3).min(8);
            for index in macros(page) {
                let prefix = format!("mac{index}");
                let dest = format!("{prefix}dest");
                let limit = (MACRO_TARGETS.len() - 1) as f64;
                let current = (controls.value(&dest) * limit).round_ties_even() as usize;
                let (target, word) = MACRO_TARGETS[current];
                let mut label = format!("Macro {}", index + 1);
                let mut text = format!("→ {target}");
                if active[index] {
                    label.push_str(&format!(" · {word}"));
                } else {
                    text.push_str(" · off");
                }
                row(ui, |ui| {
                    controls.number(ui, &format!("{prefix}val"), &label);
                    ui.horizontal_wrapped(|ui| {
                        let button = ui
                            .button(text)
                            .on_hover_text("Click for next target, right-click for previous");
                        let mut next = cycle(&button, current, MACRO_TARGETS.len());
                        let menu = ui.menu_button("Target", |ui| {
                            for (i, (name, _)) in MACRO_TARGETS.iter().enumerate() {
                                if ui.selectable_value(&mut next, i, *name).clicked() {
                                    ui.close();
                                }
                            }
                        });
                        if let Some(param) = controls.parameter(&dest) {
                            super::super::parameters::instrument_control(
                                ui,
                                &menu.response,
                                controls.card,
                                controls.chain,
                                param.index,
                            );
                        }
                        if next != current {
                            controls.set(&dest, next as f64 / limit);
                        }
                    });
                    controls.scaled(ui, &format!("{prefix}amt"), "Amount", -100.0, 100.0, "%");
                });
            }
            let next = (page + 1) % pages.len();
            let usage = match used(macros(next)) {
                0 => "free".to_owned(),
                n => format!("{n} in use"),
            };
            let pager = ui
                .button(format!("M{} · {usage}", pages[next]))
                .on_hover_text("Click for next page, right-click for previous");
            page = cycle(&pager, page, pages.len());
            ui.data_mut(|data| data.insert_temp(page_id, page));
        });
}
