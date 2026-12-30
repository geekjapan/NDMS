// SPDX-License-Identifier: AGPL-3.0-only
// Reverb and Chamber controls follow Nota's CardLayout at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Align, Layout, Sense, Shape, Stroke, Ui};

use super::{
    Panel,
    compact::{Controls, Scale},
    kind,
};
use crate::theme::role;

pub(super) fn layout(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    graph: impl FnOnce(&mut Ui, &mut Panel<'_>),
    side: impl FnOnce(&mut Ui, &mut Panel<'_>),
) {
    let width = ui.available_width();
    if width < 550.0 {
        graph(ui, panel);
        side(ui, panel);
        return;
    }
    ui.horizontal_top(|ui| {
        let left = width - 250.0 - ui.spacing().item_spacing.x;
        ui.allocate_ui_with_layout(egui::vec2(left, 0.), Layout::top_down(Align::Min), |ui| {
            ui.set_width(left);
            graph(ui, panel);
        });
        ui.vertical(|ui| {
            ui.set_width(250.0);
            side(ui, panel);
        });
    });
}

impl Controls {
    pub(super) fn switches(&self, ui: &mut Ui, panel: &mut Panel<'_>, switches: &[(usize, &str)]) {
        ui.horizontal_wrapped(|ui| {
            for &(index, label) in switches {
                let on = panel.value(index) >= 0.5;
                let response = ui.selectable_label(on, label);
                self.automation(ui, panel, index, &response, None);
                if response.clicked() {
                    panel.set(index, f64::from(!on));
                }
            }
        });
    }

    pub(super) fn dial(
        &self,
        ui: &mut Ui,
        panel: &mut Panel<'_>,
        index: usize,
        label: (&str, &str),
        scale: Scale,
        decimals: usize,
    ) {
        let width = ui.max_rect().width();
        let gap = ui.spacing().item_spacing.x;
        let columns = ((width + gap) / (55.0 + gap)).floor().max(1.0);
        let width = ((width + gap) / columns - gap).min(84.);
        ui.allocate_ui_with_layout(
            egui::vec2(width, 0.),
            Layout::top_down(Align::Center),
            |ui| {
                ui.set_width(width);
                ui.push_id(("space-knob", index), |ui| {
                    let (rect, response) =
                        ui.allocate_exact_size(egui::Vec2::splat(32.), Sense::click_and_drag());
                    let response = response
                        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                        .on_hover_text(format!(
                            "{} · Drag vertically · Double-click to reset",
                            label.0
                        ));
                    let mut raw = panel.value(index);
                    if let Some(g) = panel.gesture(ui, &response)
                        && (g.reset || g.start.y != g.at.y)
                    {
                        let fine = ui.input(|i| i.modifiers.shift || i.modifiers.command);
                        let distance = if fine { 1400.0 } else { 140.0 };
                        raw = panel.edit(g, index, raw + f64::from(g.start.y - g.at.y) / distance);
                    }
                    let painter = ui.painter_at(rect);
                    let point = |t| {
                        rect.center()
                            + egui::Vec2::angled(std::f32::consts::PI * (0.75 + 1.5 * t)) * 13.
                    };
                    // Knob.cs:30-39,287-289, ReverbDeviceBody.cs:236,322
                    let dim = kind(panel.card) == Some(2)
                        && matches!(index, 12 | 14)
                        && panel.value(19) >= 0.5;
                    let [arc, pointer] = if dim {
                        ["TextDisabled"; 2]
                    } else {
                        ["Accent", "TextPrimary"]
                    }
                    .map(role);
                    for (end, ink) in [(1., role("KnobTrack")), (raw as f32, arc)] {
                        let points = (0..=32).map(|i| point(end * i as f32 / 32.)).collect();
                        painter.add(Shape::line(points, Stroke::new(2.5, ink)));
                    }
                    painter.line_segment(
                        [rect.center(), point(raw as f32)],
                        Stroke::new(1.8, pointer),
                    );
                    let field = self.field(ui, panel, (index, raw), label, scale, decimals);
                    self.automation(ui, panel, index, &response, Some(field.id));
                });
            },
        );
    }
}
