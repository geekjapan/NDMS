// SPDX-License-Identifier: AGPL-3.0-only
// Device rows follow Nota MixerDeviceList.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{DeviceId, DeviceKind};

use super::*;
use crate::devices_editor::chain_rows;
use crate::workspace_ui::pointer_double_click;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum Visibility {
    #[default]
    Auto,
    Hidden,
    Pinned,
}

impl Visibility {
    pub(super) fn shown(self, layout: StripLayout, height: f32) -> bool {
        match self {
            Self::Auto => {
                height
                    >= match layout {
                        StripLayout::Full => 289.0,
                        StripLayout::Compact => 195.0,
                    }
            }
            Self::Hidden => false,
            Self::Pinned => true,
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    layout: StripLayout,
    track: &Track,
    route: &Value,
    session: &ProjectSession,
    input: &mut MixerInput,
) {
    let compact = layout == StripLayout::Compact;
    let width = layout.content_width();
    let height = if compact { 16.0 } else { 18.0 };
    ui.spacing_mut().interact_size.y = height;
    let add = |ui: &mut Ui, input: &mut MixerInput| {
        let label = format!("Add device to {}", track.title);
        let caption = if compact { "" } else { "+ Add device" };
        let response = ui
            .add_sized(
                [width, height],
                egui::Button::new(secondary(caption))
                    .frame(false)
                    .truncate(),
            )
            .on_hover_text(&label);
        let rect = response.rect.shrink(0.5);
        ui.painter().extend(egui::Shape::dashed_line(
            &[
                rect.left_top(),
                rect.right_top(),
                rect.right_bottom(),
                rect.left_bottom(),
                rect.left_top(),
            ],
            Stroke::new(1.0, if response.hovered() { SUBTLE } else { LINE }),
            3.0,
            2.5,
        ));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &label)
        });
        if project_focus(ui, response).clicked() {
            input.device = Some((track.id, None));
        }
    };
    let mut row = |ui: &mut Ui, stage, (id, caption, bypassed): (DeviceId, String, bool)| {
        let label = format!("{} on {}", caption, track.title);
        let help = if bypassed {
            format!("{label} · Bypassed")
        } else {
            label.clone()
        };
        let row_id = ("mixer-device-row", ui.layer_id(), id);
        ui.scope_builder(egui::UiBuilder::new().id(row_id), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let mut name_width = width;
                if stage != DeviceKind::Instrument {
                    let stamp = session.stamp();
                    ui.push_id((stamp.generation, stamp.revision), |ui| {
                        let enabled = !bypassed;
                        let caption = if enabled {
                            format!("Bypass {label}")
                        } else {
                            format!("Enable {label}")
                        };
                        let label = format!("Enable {label}");
                        let switch = ui
                            .add_sized([18.0, height], state_button("⏻", enabled, GREEN))
                            .on_hover_text(caption);
                        switch.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Checkbox,
                                switch.enabled(),
                                enabled,
                                &label,
                            )
                        });
                        if project_focus(ui, switch).clicked() {
                            input.commands.push(Command::SetDeviceBypass {
                                device: id,
                                bypassed: enabled,
                            });
                        }
                    });
                    name_width -= 20.0;
                }
                let text = secondary(caption).color(if bypassed { MUTED } else { INK });
                let response = ui
                    .add_sized([name_width, height], egui::Button::new(text).truncate())
                    .on_hover_text(format!("{help}\nDouble-click to open"));
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &help)
                });
                let response = project_focus(ui, response);
                if pointer_double_click(&response)
                    || (response.clicked() && !response.clicked_by(egui::PointerButton::Primary))
                {
                    input.device = Some((track.id, Some(id)));
                }
            });
        });
    };
    if compact {
        if let Some(first) = chain_rows(session, track.id, route, DeviceKind::Audio).next() {
            row(ui, DeviceKind::Audio, first);
        } else {
            add(ui, input);
        }
    } else {
        let stages: &[DeviceKind] = if track.kind == "MIDI" {
            &[DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio]
        } else {
            &[DeviceKind::Audio]
        };
        let rows = stages.iter().flat_map(|&stage| {
            chain_rows(session, track.id, route, stage).map(move |row| (stage, row))
        });
        let row_spacing = ui.spacing().item_spacing.y.min(2.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(3.0 * height + 2.0 * row_spacing)
            .id_salt("device-rows")
            .show(ui, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = row_spacing;
                for (stage, device) in rows {
                    row(ui, stage, device);
                }
            });
        add(ui, input);
    }
}
