// SPDX-License-Identifier: AGPL-3.0-only
// Lens views follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Painter, Pos2, Rect, Stroke, Ui};

use super::Panel;
use crate::theme::{AMBER, INK, MUTED};

mod scope;
mod spectrum;
#[cfg(test)]
mod tests;

const CURVE: usize = 512;

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let saved = panel.card.value["params"][0].as_f64().unwrap_or_default();
    let mut mode = (saved.clamp(0.0, 1.0) * 2.0).round() as usize;
    ui.horizontal_wrapped(|ui| {
        for (index, label) in ["Spectrum", "Scope", "Waterfall"].into_iter().enumerate() {
            if ui.selectable_label(mode == index, label).clicked() && mode != index {
                mode = index;
                panel
                    .commands
                    .push(ndms_session::Command::SetDeviceParameter {
                        device: panel.card.id,
                        index: 0,
                        value: mode as f64 / 2.0,
                    });
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        choices(
            ui,
            panel,
            2,
            if on(panel, 3) {
                &["Mid (L+R)", "Mid (L)", "Side"]
            } else {
                &["L+R", "L", "R"]
            },
        );
        toggle(ui, panel, 1, "Freeze");
        toggle(ui, panel, 3, "Mid/Side");
    });
    let id = ui
        .id()
        .with(("lens", panel.stamp.generation, panel.card.id));
    match mode {
        1 => scope::show(ui, panel, id),
        2 => spectrum::waterfall(ui, panel, id),
        _ => spectrum::show(ui, panel),
    }
}

fn on(panel: &Panel<'_>, index: usize) -> bool {
    panel.value(index) >= 0.5
}

fn toggle(ui: &mut Ui, panel: &mut Panel<'_>, index: usize, label: &str) {
    let mut selected = on(panel, index);
    if ui.checkbox(&mut selected, label).changed() {
        panel.set(index, f64::from(u8::from(selected)));
    }
}

fn choice(panel: &Panel<'_>, index: usize, size: usize) -> usize {
    (panel.value(index) * (size - 1) as f64).round() as usize
}

fn choices(ui: &mut Ui, panel: &mut Panel<'_>, index: usize, labels: &[&str]) {
    let selected = choice(panel, index, labels.len());
    for (i, label) in labels.iter().enumerate() {
        if ui.selectable_label(selected == i, *label).clicked() {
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
