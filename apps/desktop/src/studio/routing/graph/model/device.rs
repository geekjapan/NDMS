// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Ui};
use ndms_session::{
    Command, DeviceClipboardDestination, DeviceClipboardSource, DeviceId, DeviceKind,
    ProjectSession, TrackId,
};
use serde_json::Value;

use crate::devices_editor::ModularCardSize;
use crate::settings::Language;
use crate::studio::StudioInput;

pub(in crate::studio::routing::graph) struct Controls {
    pub(in crate::studio::routing::graph) stage: DeviceKind,
    pub(in crate::studio::routing::graph) slot: usize,
    pub(in crate::studio::routing::graph) has_small: bool,
    pub(in crate::studio::routing::graph) bypassed: bool,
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
            stage: kind,
            slot,
            has_small: ModularCardSize::has_small(kind, node),
            bypassed: node["bypassed"].as_bool().unwrap_or(false),
            hosted: !node["pluginId"].is_null() || node[kind_field].as_i64() == Some(-1),
            previous: slot.checked_sub(1),
            next: (slot + 1 < count).then_some(slot + 1),
        }
    }

    pub(in crate::studio::routing::graph) fn toggle_bypass(
        &self,
        device: DeviceId,
    ) -> Option<Command> {
        (!self.hosted || !self.bypassed).then_some(Command::SetDeviceBypass {
            device,
            bypassed: !self.bypassed,
        })
    }

    pub(in crate::studio::routing::graph) fn show(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        (track, device): (TrackId, DeviceId),
        (title, language): (&str, Language),
        input: &mut StudioInput,
    ) -> bool {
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
        let mut remove_clicked = false;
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
                input.commands.extend(self.toggle_bypass(device));
            }
            if self.stage != DeviceKind::Instrument {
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
                            input.commands.push(if track == TrackId::MASTER {
                                Command::MoveMasterDeviceCard { device, index }
                            } else {
                                Command::MoveDevice { device, index }
                            });
                            ui.close();
                        }
                    }
                });
            }
            let actions = match language {
                Language::English => "Actions",
                Language::Japanese => "操作",
            };
            let menu = ui.small_button(actions);
            menu.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    menu.enabled(),
                    format!("{actions} {title}"),
                )
            });
            egui::Popup::menu(&menu).show(|ui| {
                let (duplicate, remove) = match language {
                    Language::English => ("Duplicate", "Remove"),
                    Language::Japanese => ("複製", "削除"),
                };
                let copies = self.stage != DeviceKind::Instrument
                    && (track != TrackId::MASTER
                        || session
                            .snapshot_device(DeviceClipboardSource::Track(device))
                            .is_ok());
                if copies && ui.button(duplicate).clicked() {
                    match session.snapshot_device(DeviceClipboardSource::Track(device)) {
                        Ok(snapshot) => {
                            input.commands.push(Command::PasteDeviceClipboard {
                                destination: DeviceClipboardDestination::Track {
                                    track,
                                    index: self.slot + 1,
                                },
                                snapshot,
                            });
                            ui.close();
                        }
                        Err(error) => ui.ctx().data_mut(|data| {
                            data.insert_temp(menu.id.with("duplicate-error"), error.to_string());
                        }),
                    }
                }
                if let Some(error) = ui
                    .ctx()
                    .data(|data| data.get_temp::<String>(menu.id.with("duplicate-error")))
                {
                    ui.label(error);
                }
                if ui.button(remove).clicked() {
                    remove_clicked = true;
                    ui.close();
                }
            });
        });
        remove_clicked
    }
}
