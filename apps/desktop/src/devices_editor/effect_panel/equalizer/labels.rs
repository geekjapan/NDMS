// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{Button, Key, TextEdit};
use ndms_effects::EqAnnotations;
use ndms_session::Command;

use super::*;

pub(super) type Labels = Result<[String; 8], String>;

pub(super) fn read(ui: &Ui, panel: &Panel<'_>) -> Labels {
    let id = ui.id().with("band-labels");
    if let Some((stamp, labels)) = ui.data(|d| d.get_temp::<(Stamp, Labels)>(id))
        && stamp == panel.stamp
    {
        return labels;
    }
    let labels = panel
        .session
        .eq_band_labels(panel.card.id)
        .map_err(|error| error.to_string());
    ui.data_mut(|d| d.insert_temp(id, (panel.stamp, labels.clone())));
    labels
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>, band: usize, labels: &Labels, rename: bool) {
    let Ok(labels) = labels else {
        if let Err(error) = labels {
            ui.label(loc("Band label unavailable")).on_hover_text(error);
        }
        return;
    };
    let id = ui.id().with(("eq-label", band));
    let original = &labels[band];
    let mut draft = ui
        .data(|d| d.get_temp::<(Stamp, String)>(id))
        .filter(|(stamp, _)| *stamp == panel.stamp)
        .map_or_else(|| original.clone(), |(_, value)| value);
    ui.push_id((band, panel.stamp.revision), |ui| {
        ui.horizontal_wrapped(|ui| {
            let width = (ui.available_width() - 74.0).clamp(28.0, 144.0);
            let mut field = TextEdit::singleline(&mut draft)
                .char_limit(EqAnnotations::LABEL_LIMIT)
                .desired_width(width)
                .hint_text(loc("Band label"))
                .show(ui);
            let label = field.response;
            if rename {
                label.request_focus();
                label.scroll_to_me(None);
                field
                    .state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::default(),
                        egui::text::CCursor::new(draft.chars().count()),
                    )));
                field.state.store(ui.ctx(), label.id);
            }
            let enter = label.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let changed = draft != *original;
            if (ui
                .add_enabled(changed, Button::new(loc("Save label")))
                .clicked()
                || enter)
                && changed
            {
                panel.commands.push(Command::SetEqBandLabel {
                    device: panel.card.id,
                    band,
                    expected: original.clone(),
                    label: draft.clone(),
                });
            }
        });
    });
    ui.data_mut(|d| {
        if draft == *original {
            d.remove::<(Stamp, String)>(id);
        } else {
            d.insert_temp(id, (panel.stamp, draft));
        }
    });
}
