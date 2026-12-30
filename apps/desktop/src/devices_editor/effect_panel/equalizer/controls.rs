// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::DragValue;

use super::*;

pub(super) const MODES: [&str; 3] = ["Static", "Duck", "Lift"];
const PHASES: [&str; 3] = ["Zero latency", "Natural phase", "Linear phase"];

pub(super) fn sidechain(ui: &mut Ui, panel: &mut Panel<'_>) {
    if let Some(track) = super::super::compact::Controls::new(panel).track {
        let label = ui.label(crate::theme::secondary(loc("Sidechain source")));
        panel
            .commands
            .extend(crate::devices_editor::sidechain::effect(
                ui,
                panel.session,
                track,
                panel.card.id,
                panel.card.slot,
                panel.card.value,
                (label.id, "Internal"),
            ));
    }
}

pub(super) fn header(ui: &mut Ui, panel: &mut Panel<'_>, layout: Layout, view: Option<usize>) {
    ui.horizontal_wrapped(|ui| {
        if let Some(view) = view {
            for (value, size) in [(VIEW_SMALL, "S"), (VIEW_LARGE, "L"), (VIEW_XL, "XL")] {
                if ui.selectable_label(view == value, size).clicked() {
                    panel.set(layout.view, value as f64);
                }
            }
        }
        menu(
            ui,
            panel,
            layout.graph_range,
            "Gain axis",
            &["±3 dB", "±6 dB", "±12 dB", "±18 dB", "±30 dB"],
        );
        ui.menu_button("Analyzer", |ui| {
            let [mode, range, peak, tilt, speed, freeze, collision] = layout.analyzer;
            menu(ui, panel, mode, "Analyze", &["Pre", "Post", "Off"]);
            menu(ui, panel, range, "Floor", &["−60 dB", "−90 dB", "−120 dB"]);
            menu(
                ui,
                panel,
                tilt,
                "Tilt",
                &[
                    "0 dB/oct",
                    "1.5 dB/oct",
                    "3 dB/oct",
                    "4.5 dB/oct",
                    "6 dB/oct",
                ],
            );
            menu(ui, panel, speed, "Speed", &["Slow", "Medium", "Fast"]);
            toggle(ui, panel, peak, "Peak");
            toggle(ui, panel, freeze, "Freeze");
            toggle(ui, panel, collision, "Sidechain collision");
            toggle(ui, panel, layout.piano, "Piano ruler");
            toggle(ui, panel, layout.labels, "Band labels");
            ui.separator();
            if ui
                .add_enabled(
                    panel.observer.is_some() && panel.card.value["bypassed"] != true,
                    egui::Button::new("Reset peaks"),
                )
                .clicked()
            {
                panel.device_action(0, 0, 0.0);
                ui.close();
            }
        });
    });
}

pub(super) fn routing(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    layout: Layout,
    selected: usize,
    labels: Option<&labels::Labels>,
    rename: bool,
) {
    let inline = ui.available_width() >= 388.;
    ui.horizontal_wrapped(|ui| {
        menu(ui, panel, layout.channel + selected, "Channel", &CHANNELS);
        if inline && let Some(labels) = labels {
            ui.scope(|ui| {
                ui.set_width((ui.available_width() - 70.).max(140.));
                labels::show(ui, panel, selected, labels, rename);
            });
        }
        let solo = choice(panel, layout.solo) == selected + 1;
        let response = ui.selectable_label(solo, loc("Listen"));
        panel.automation(ui, layout.solo, &response);
        if response.clicked() {
            panel.set(layout.solo, if solo { 0. } else { (selected + 1) as f64 });
        }
    });
    if !inline && let Some(labels) = labels {
        labels::show(ui, panel, selected, labels, rename);
    }
}

pub(super) fn band(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    layout: Layout,
    view: usize,
    selected: usize,
    band: Band,
) {
    ui.push_id(("band", selected), |ui| {
        let base = selected * layout.stride;
        let dynamic = layout.is_dynamic();
        let solo = choice(panel, layout.solo);
        ui.horizontal_wrapped(|ui| {
            toggle(ui, panel, base, "On");
            number(
                ui,
                panel,
                base + 2,
                "Freq",
                band.hz,
                (0, " Hz"),
                (band.hz * 0.007).max(0.1),
            );
            if band.has_gain() {
                number(ui, panel, base + 3, "Gain", band.gain, (1, " dB"), 0.15);
            }
            if band.has_q() {
                number(
                    ui,
                    panel,
                    base + 4,
                    "Q",
                    band.q,
                    (2, ""),
                    (band.q * 0.02).max(0.005),
                );
            }
            if view == VIEW_SMALL {
                let out = panel.value(layout.output);
                number(ui, panel, layout.output, "Output", out, (1, " dB"), 0.1);
            }
        });
        if view == VIEW_SMALL {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let mut shape = band.shape;
            let response = choice_box(ui, "Shape", &SHAPES, 0..SHAPES.len(), &mut shape);
            panel.automation(ui, base + 1, &response);
            if shape != band.shape {
                actions::Action::Shape(shape).apply(panel, layout, selected);
            }
            let slopes = band.slope_choices();
            if !slopes.is_empty() {
                let mut slope = band.slope;
                let response = choice_box(ui, "Slope", &SLOPES, slopes.iter().copied(), &mut slope);
                panel.automation(ui, layout.slope + selected, &response);
                if slope != band.slope {
                    panel.set(layout.slope + selected, slope as f64);
                }
            }
        });
        if dynamic && band.has_gain() {
            ui.horizontal_wrapped(|ui| {
                let mut mode = band.mode;
                let response = choice_box(ui, "Mode", &MODES, 0..MODES.len(), &mut mode);
                panel.automation(ui, base + 5, &response);
                if mode != band.mode {
                    actions::Action::Mode(mode).apply(panel, layout, selected);
                }
                let range = band.range;
                number(ui, panel, base + 7, "Range", range, (1, " dB"), 0.15);
                let thr = panel.value(base + 6);
                number(ui, panel, base + 6, "Thresh", thr, (1, " dB"), 0.15);
                toggle(ui, panel, 109 + selected, "Auto threshold");
                band_key_menu(ui, panel, selected);
            });
            if view == VIEW_XL {
                timing(ui, panel, selected);
            } else {
                ui.collapsing(loc("Band timing"), |ui| timing(ui, panel, selected));
            }
            if panel.value(83) >= 0.5
                && band.on
                && band.mode > 0
                && solo == 0
                && panel.scope.len() >= layout.scope.header
            {
                let delta = panel.scope[selected];
                let db = panel.scope[8 + selected];
                if delta.is_finite() && db.is_finite() {
                    ui.label(format!("Key {db:.1} dBFS · Gain {delta:+.1} dB"));
                }
            }
        }
    });
}

fn band_key_menu(ui: &mut Ui, panel: &mut Panel<'_>, selected: usize) {
    let global_ext = panel.value(81) >= 0.5;
    let old = usize::from(global_ext || panel.value(84 + selected) >= 0.5);
    let mut next = old;
    let response = choice_box(ui, "Band key", &["Self", "External"], 0..2, &mut next);
    panel.automation(ui, 84 + selected, &response);
    if next == old {
        return;
    }
    // DynamicEqDeviceBody.cs:331-343: selecting Self while global External key is active
    // moves all other bands to External and clears the global switch in one edit.
    if next == 0 {
        if global_ext {
            for other in 0..8 {
                if other != selected {
                    panel.set(84 + other, 1.0);
                }
            }
            panel.set(81, 0.0);
        }
        panel.set(84 + selected, 0.0);
    } else {
        panel.set(84 + selected, 1.0);
    }
}

fn timing(ui: &mut Ui, panel: &mut Panel<'_>, selected: usize) {
    ui.horizontal_wrapped(|ui| {
        for (index, name, speed, unit) in [
            (selected * 10 + 8, "Attack", 0.15, " ms"),
            (selected * 10 + 9, "Release", 2.0, " ms"),
            (117 + selected, "Knee", 0.15, " dB"),
        ] {
            number(ui, panel, index, name, panel.value(index), (1, unit), speed);
        }
    });
}

pub(super) fn engine(ui: &mut Ui, panel: &mut Panel<'_>, layout: Layout, view: usize) {
    let engine = |ui: &mut Ui, panel: &mut Panel<'_>| {
        let dynamic = layout.is_dynamic();
        ui.push_id("engine", |ui| {
            ui.horizontal_wrapped(|ui| {
                menu(
                    ui,
                    panel,
                    layout.phase,
                    "Phase",
                    &PHASES[..if dynamic { 2 } else { 3 }],
                );
                if dynamic {
                    toggle(ui, panel, 83, "Dynamics");
                    toggle(ui, panel, 135, "3 ms lookahead");
                    toggle(ui, panel, 81, "External key for all bands");
                } else {
                    if choice(panel, layout.phase) == 2 {
                        menu(ui, panel, 65, "Quality", &["Low", "Medium", "High", "Max"]);
                    }
                    number(ui, panel, 56, "Scale", panel.value(56), (0, " %"), 1.0);
                    toggle(ui, panel, 58, "Auto gain");
                    toggle(ui, panel, 73, "Adaptive Q");
                    toggle(ui, panel, 74, "Warm");
                }
                let out = panel.value(layout.output);
                number(ui, panel, layout.output, "Output", out, (1, " dB"), 0.15);
            });
        });
        if panel.scope.len() >= layout.scope.header {
            let get = |index| panel.scope[index];
            let m = layout.scope;
            let (input, output, latency): (f32, f32, f32) =
                (get(m.input_db), get(m.output_db), get(m.latency));
            if input.is_finite() && output.is_finite() && latency.is_finite() {
                let mut text = format!("In {input:.1} / Out {output:.1} dBFS");
                if !layout.is_dynamic() && panel.value(58) >= 0.5 && panel.scope[2].is_finite() {
                    use std::fmt::Write;
                    let _ = write!(text, " · Auto {:+.1} dB", panel.scope[2]);
                }
                if latency > 0.0 {
                    use std::fmt::Write;
                    let _ = write!(text, " · {latency:.0} samples");
                }
                ui.label(text);
            }
        }
    };
    if view == VIEW_XL {
        engine(ui, panel);
    } else {
        ui.collapsing(loc("Engine"), |ui| engine(ui, panel));
    }
}

fn toggle(ui: &mut Ui, panel: &mut Panel<'_>, index: usize, label: &str) {
    let value = panel.value(index) >= 0.5;
    let response = ui.selectable_label(value, label);
    panel.automation(ui, index, &response);
    if response.clicked() {
        panel.set(index, f64::from(!value));
    }
}

fn menu(ui: &mut Ui, panel: &mut Panel<'_>, index: usize, label: &str, names: &[&str]) {
    let old = choice(panel, index).min(names.len() - 1);
    let mut next = old;
    let response = choice_box(ui, label, names, 0..names.len(), &mut next);
    panel.automation(ui, index, &response);
    if next != old {
        panel.set(index, next as f64);
    }
}

fn choice_box(
    ui: &mut Ui,
    purpose: &str,
    names: &[&str],
    indices: impl IntoIterator<Item = usize>,
    choice: &mut usize,
) -> egui::Response {
    ui.menu_button(format!("{} ▾", names[*choice]), |ui| {
        for index in indices {
            if ui.selectable_value(choice, index, names[index]).clicked() {
                ui.close();
            }
        }
    })
    .response
    .on_hover_text(purpose)
}

fn number(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    index: usize,
    name: &str,
    value: f64,
    format: (usize, &str),
    speed: f64,
) {
    let before = panel.commands.len();
    let scope =
        crate::devices_editor::parameters::focus::Scope::new(ui, panel.card.id, panel.stamp);
    let nav = scope.before_number(ui, ui.id().with(("eq-number", index)));
    let id = ui.id().with(("eq-number-preview", index));
    let info = &panel.info[index];
    let stored = ui.data(|data| data.get_temp::<(Stamp, f64)>(id));
    let stale = stored.is_some_and(|(stamp, _)| stamp != panel.stamp);
    let mut preview = stored
        .filter(|_| !stale)
        .map_or(value, |(_, preview)| preview);
    let drag = DragValue::new(&mut preview)
        .range(f64::from(info.minimum)..=f64::from(info.maximum))
        .speed(speed)
        .fixed_decimals(format.0)
        .prefix(format!("{name} "))
        .suffix(format.1)
        .custom_parser(|s| {
            (s != format!("{:.*}", format.0, value))
                .then(|| {
                    crate::mixer::parse_parameter_quantity(s, &format.1.trim().to_ascii_lowercase())
                })
                .flatten()
        })
        .update_while_editing(false);
    let response = ui.add(drag);
    panel.automation(ui, index, &response);
    let stale = stale || !super::super::preview::valid_number_drag(&response, panel.stamp);
    if !stale
        && let Some((value, released)) = crate::mixer::pointer_touch(ui, &response, preview, value)
    {
        panel.number_touch(index, value, released);
    }
    if stale {
        response.surrender_focus();
        if !response.is_pointer_button_down_on() {
            ui.data_mut(|data| data.remove::<(Stamp, f64)>(id));
        }
    } else if response.dragged()
        || response.is_pointer_button_down_on()
        || (response.has_focus() && !response.changed())
    {
        ui.data_mut(|data| data.insert_temp(id, (panel.stamp, preview)));
    } else {
        ui.data_mut(|data| data.remove::<(Stamp, f64)>(id));
        if response.changed() || response.drag_stopped() {
            panel.set(index, preview);
        }
    }
    scope.after_number(ui, nav, &response, panel.commands.len() != before, || {
        format!("{:.*}", format.0, value)
    });
}
