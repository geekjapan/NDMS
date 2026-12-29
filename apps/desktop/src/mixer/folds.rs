// SPDX-License-Identifier: AGPL-3.0-only
// Group folding follows Nota MixerView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

pub(crate) fn fold_button(ui: &mut Ui, track: &Track, folded: bool, suffix: &str) -> bool {
    let label = format!(
        "{} {}{suffix}",
        if folded { "Expand" } else { "Collapse" },
        track.title,
    );
    let response = ui
        .add_sized(
            [15.0, 18.0],
            egui::Button::new(if folded { "▸" } else { "▾" }).frame(false),
        )
        .on_hover_text(&label);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &label)
    });
    project_focus(ui, response).clicked()
}
