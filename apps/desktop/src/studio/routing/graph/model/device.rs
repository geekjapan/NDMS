// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Ui};
use ndms_session::{Command, DeviceId, DeviceKind};
use serde_json::Value;

use crate::settings::Language;
use crate::studio::StudioInput;

pub(in crate::studio::routing::graph) struct Controls {
    bypassed: bool,
    hosted: bool,
    previous: Option<usize>,
    next: Option<usize>,
}

impl Controls {
    pub(super) fn read(kind: DeviceKind, node: &Value, slot: usize, count: usize) -> Self {
        let kind_field = if kind == DeviceKind::Audio {
            "builtinKind"
        } else {
            "kind"
        };
        Self {
            bypassed: node["bypassed"].as_bool().unwrap_or(false),
            hosted: !node["pluginId"].is_null() || node[kind_field].as_i64() == Some(-1),
            previous: slot.checked_sub(1),
            next: (slot + 1 < count).then_some(slot + 1),
        }
    }

    pub(in crate::studio::routing::graph) fn show(
        &self,
        ui: &mut Ui,
        device: DeviceId,
        (title, language): (&str, Language),
        input: &mut StudioInput,
    ) {
        let [bypass, order, previous, next, activation] = match language {
            Language::English => [
                "Bypass",
                "Order",
                "Move earlier",
                "Move later",
                "Activate plug-ins in the device chain.",
            ],
            Language::Japanese => [
                "バイパス",
                "順序",
                "前に移動",
                "後に移動",
                "プラグインの有効化はデバイスチェーンで行います。",
            ],
        };
        ui.horizontal(|ui| {
            let mut bypassed = self.bypassed;
            let response = ui
                .add_enabled(
                    !self.hosted || !bypassed,
                    egui::Checkbox::new(&mut bypassed, bypass),
                )
                .on_disabled_hover_text(activation);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::Checkbox,
                    response.enabled(),
                    bypassed,
                    format!("{bypass} {title}"),
                )
            });
            if response.changed() {
                input
                    .commands
                    .push(Command::SetDeviceBypass { device, bypassed });
            }
            if self.previous.is_some() || self.next.is_some() {
                let button = ui.small_button(order);
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        format!("{order} {title}"),
                    )
                });
                egui::Popup::menu(&button).show(|ui| {
                    for (label, index) in [(previous, self.previous), (next, self.next)] {
                        if ui
                            .add_enabled(index.is_some(), egui::Button::new(label))
                            .clicked()
                            && let Some(index) = index
                        {
                            input.commands.push(Command::MoveDevice { device, index });
                            ui.close();
                        }
                    }
                });
            }
        });
    }
}
