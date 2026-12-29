// SPDX-License-Identifier: AGPL-3.0-only
// Lens views follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Painter, Pos2, Rect, Stroke, Ui};

use super::{
    Panel,
    compact::{
        Controls, PERCENT,
        Scale::{Linear, Log},
    },
};
use crate::theme::{AMBER, INK, MUTED};

mod scope;
mod spectrum;
#[cfg(test)]
mod tests;

const CURVE: usize = 512;

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    show_at_height(ui, panel, 154.);
}

pub(super) fn show_at_height(ui: &mut Ui, panel: &mut Panel<'_>, height: f32) {
    let controls = Controls::new(panel);
    let mut mode = choice(panel, 0, 3);
    ui.horizontal_wrapped(|ui| {
        for (index, label) in ["Spectrum", "Scope", "Waterfall"].into_iter().enumerate() {
            if ui.selectable_value(&mut mode, index, label).changed() {
                panel.set(0, mode as f64 / 2.);
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        source(ui, panel, &controls);
        controls.toggle(ui, panel, 1, "Freeze");
        controls.toggle(ui, panel, 3, "Mid/Side");
    });
    let id = ui
        .id()
        .with(("lens", panel.stamp.generation, panel.card.id));
    if mode == 1 {
        scope::show(ui, panel, id, height, &controls);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        choices(ui, panel, &controls, 4, &["512", "2048", "4096", "16384"]);
        choices(
            ui,
            panel,
            &controls,
            5,
            &["Hann", "Blackman-Harris", "Flat top"],
        );
    });
    ui.horizontal_wrapped(|ui| {
        controls.toggle(ui, panel, 34, "Log frequency");
        controls.toggle(ui, panel, 35, "Note grid");
        if mode == 0 {
            controls.toggle(ui, panel, 11, "Peak hold");
            if on(panel, 11)
                && ui
                    .add_enabled(panel.observer.is_some(), egui::Button::new("Reset peak"))
                    .clicked()
            {
                panel.device_action(1, 0, 0.);
            }
        } else {
            choices(ui, panel, &controls, 29, &["4 s", "12 s", "60 s"]);
        }
    });
    if mode == 0 {
        spectrum::show(ui, panel, height);
        ui.horizontal_wrapped(|ui| {
            spectrum_controls(ui, panel, &controls);
            time_number(ui, panel, &controls, 12, "Peak", Log(0.5, 30.));
            controls.number(ui, panel, 6, ("Average", ""), Linear(15., 1.), 0);
            controls.number(ui, panel, 13, ("Top dB", "db"), Linear(-60., 24.), 0);
            controls.number(ui, panel, 14, ("Range dB", "db"), Linear(90., 30.), 0);
        });
    } else {
        spectrum::waterfall(ui, panel, id, height);
        ui.horizontal_wrapped(|ui| {
            controls.number(ui, panel, 30, ("Gain dB", "db"), Linear(48., -24.), 1);
            controls.number(ui, panel, 31, ("Floor dB", "db"), Linear(80., -120.), 0);
            controls.number(ui, panel, 32, ("Contrast %", "%"), PERCENT, 0);
            controls.choice(ui, panel, 33, "Overlap", &["0%", "50%", "75%", "87.5%"]);
            controls.number(ui, panel, 6, ("Average", ""), Linear(15., 1.), 0);
            controls.number(ui, panel, 36, ("Rate fps", "fps"), Linear(50., 10.), 0);
        });
    }
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    spectrum::show(ui, panel, 116.);
    ui.horizontal_wrapped(|ui| source(ui, panel, controls));
    ui.horizontal_wrapped(|ui| spectrum_controls(ui, panel, controls));
}

// LensDeviceBody.cs:112–113. Keep numeric edits in the original scale,
// including AccessKit and unit parsing. Only the readout changes units.
fn time_number(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    controls: &Controls,
    index: usize,
    label: &str,
    scale: super::compact::Scale,
) {
    let millis = matches!(index, 15 | 26 | 27);
    ui.scope(|ui| {
        ui.style_mut().number_formatter = egui::style::NumberFormatter::new(move |value, _| {
            if millis {
                if value >= 1000. {
                    format!("{:.2} s", value / 1000.)
                } else if value >= 1. {
                    format!("{value:.2} ms")
                } else {
                    format!("{:.0} µs", value * 1000.)
                }
            } else if value >= 1. {
                format!("{value:.1} s")
            } else {
                format!("{:.0} ms", value * 1000.)
            }
        });
        let (unit, decimals) = if millis { ("ms", 3) } else { ("s", 2) };
        controls.number(ui, panel, index, (label, unit), scale, decimals);
    });
}

fn spectrum_controls(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    controls.number(ui, panel, 7, ("Smooth %", "%"), PERCENT, 0);
    time_number(ui, panel, controls, 8, "Decay", Log(0.05, 8.));
    controls.number(ui, panel, 9, ("Tilt dB", "db"), Linear(9., 0.), 1);
    controls.number(ui, panel, 10, ("Floor dB", "db"), Linear(80., -120.), 0);
}

fn source(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let labels = if on(panel, 3) {
        ["Mid (L+R)", "Mid (L)", "Side"]
    } else {
        ["L+R", "L", "R"]
    };
    choices(ui, panel, controls, 2, &labels);
}

fn on(panel: &Panel<'_>, index: usize) -> bool {
    panel.value(index) >= 0.5
}

fn choice(panel: &Panel<'_>, index: usize, size: usize) -> usize {
    (panel.value(index) * (size - 1) as f64).round() as usize
}

fn choices(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, index: usize, labels: &[&str]) {
    let selected = choice(panel, index, labels.len());
    for (i, label) in labels.iter().enumerate() {
        let response = ui.selectable_label(selected == i, *label);
        controls.automation(ui, panel, index, &response, None);
        if response.clicked() {
            panel.set(index, i as f64 / (labels.len() - 1) as f64);
        }
    }
}

fn read(panel: &Panel<'_>, layer: i32, scratch: &mut [f32]) -> usize {
    panel
        .observer
        .map_or(0, |observer| observer.read_layer_wave(layer, scratch))
}

fn sample(values: &[f32], fraction: f32) -> f32 {
    let at = fraction.clamp(0.0, 1.0) * (values.len() - 1) as f32;
    let index = at as usize;
    egui::lerp(
        values[index]..=values[(index + 1).min(values.len() - 1)],
        at.fract(),
    )
}

fn x_at(rect: Rect, fraction: f32) -> f32 {
    egui::lerp(rect.x_range(), fraction)
}

fn x_fraction(rect: Rect, x: f32) -> f32 {
    ((x - rect.left()) / rect.width()).clamp(0.0, 1.0)
}

fn mark(painter: &Painter, rect: Rect, x: f32) {
    painter.vline(x, rect.y_range(), Stroke::new(1.0, AMBER));
}

fn text(painter: &Painter, position: Pos2, align: egui::Align2, label: impl ToString) {
    painter.text(position, align, label, egui::FontId::monospace(10.0), MUTED);
}

fn message(painter: &Painter, rect: Rect, label: &str) {
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.0),
        INK,
    );
}

fn note(hz: f32) -> String {
    if !hz.is_finite() || hz <= 16.0 {
        return "—".into();
    }
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let number = midi.round() as i32;
    let name = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ][number.rem_euclid(12) as usize];
    let cents = ((midi - number as f32) * 100.0).round() as i32;
    format!("{name}{}{cents:+}¢", number.div_euclid(12) - 1)
}
