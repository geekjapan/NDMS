// SPDX-License-Identifier: AGPL-3.0-only
// Device rows follow Nota MixerDeviceList.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{DeviceId, DeviceKind};

use super::*;
use crate::devices_editor::chain_rows;

pub(super) fn show(
    ui: &mut Ui,
    layout: StripLayout,
    track: &Track,
    route: &Value,
    session: &ProjectSession,
    input: &mut MixerInput,
) {
    let compact = layout == StripLayout::Compact;
    let width = layout.content_width() + if compact { 8.0 } else { 18.0 };
    let height = if compact { 16.0 } else { 18.0 };
    let add = |ui: &mut Ui, input: &mut MixerInput| {
        let label = format!("Add device to {}", track.title);
        let caption = if compact { "+ Device" } else { "+ Add device" };
        let response = ui
            .add_sized(
                [width, height],
                egui::Button::new(secondary(caption)).truncate(),
            )
            .on_hover_text(&label);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &label)
        });
        if project_focus(ui, response).clicked() {
            input.device = Some((track.id, None));
        }
    };
    let mut row = |ui: &mut Ui, (id, caption, bypassed): (DeviceId, String, bool)| {
        let label = format!("{} on {}", caption, track.title);
        let help = if bypassed {
            format!("{label} · Bypassed")
        } else {
            label
        };
        let row_id = ("mixer-device-row", ui.layer_id(), id);
        ui.scope_builder(egui::UiBuilder::new().id(row_id), |ui| {
            let text = secondary(caption).color(if bypassed { MUTED } else { INK });
            let response = ui
                .add_sized([width, height], egui::Button::new(text).truncate())
                .on_hover_text(&help);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &help)
            });
            if project_focus(ui, response).clicked() {
                input.device = Some((track.id, Some(id)));
            }
        });
    };
    if compact {
        if let Some(first) = chain_rows(session, track.id, route, DeviceKind::Audio).next() {
            row(ui, first);
        } else {
            add(ui, input);
        }
    } else {
        let stages: &[DeviceKind] = if track.kind == "MIDI" {
            &[DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio]
        } else {
            &[DeviceKind::Audio]
        };
        let mut rows = stages
            .iter()
            .flat_map(|&stage| chain_rows(session, track.id, route, stage))
            .peekable();
        if rows.peek().is_some() {
            egui::ScrollArea::vertical()
                .max_height(3.0 * height + 2.0 * ui.spacing().item_spacing.y)
                .id_salt("device-rows")
                .show(ui, |ui| {
                    for device in rows {
                        row(ui, device);
                    }
                });
        }
        add(ui, input);
    }
}
