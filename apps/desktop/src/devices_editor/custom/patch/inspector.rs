// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PatchInspector.cs and DevicePatchCatalog.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Ui};
use ndms_session::device_patch::{Block, BlockPorts, Definition, DevicePatch, Signal};
use serde_json::Value;

use super::{
    Editor,
    edit::{Edit, PortChange, Side},
    project_focus, theme,
};

pub(super) fn field(
    ui: &mut Ui,
    label: &str,
    original: &str,
    hint: &str,
    width: f32,
) -> Option<String> {
    let id = ui.make_persistent_id(label);
    let mut text = ui
        .data(|d| d.get_temp::<String>(id))
        .unwrap_or_else(|| original.into());
    let response = theme::text_edit(
        ui,
        egui::TextEdit::singleline(&mut text)
            .id(id)
            .desired_width(width)
            .hint_text(hint),
    );
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::text_edit(true, original, &text, hint);
        info.label = Some(label.to_owned());
        info
    });
    if response.lost_focus() {
        ui.data_mut(|d| d.remove::<String>(id));
        if text != original && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            return Some(text.trim().into());
        }
    } else if response.changed() {
        ui.data_mut(|d| d.insert_temp(id, text));
    }
    None
}

impl Editor {
    fn input_value(
        &mut self,
        ui: &mut Ui,
        index: usize,
        block: &Block,
        name: &str,
        default: Option<f64>,
    ) -> Option<Edit> {
        let value = block
            .params
            .get(name)
            .map(Value::to_string)
            .unwrap_or_default();
        let hint = default.map_or_else(|| "Value".into(), |n| n.to_string());
        let label = format!("{}.{name} value", block.id);
        let text = field(ui, &label, &value, &hint, 86.0)?;
        let value = if text.is_empty() {
            None
        } else if let Some(n) = number(&text) {
            Some(n)
        } else {
            self.error = Some(format!("{}: {name} needs a finite number.", block.id));
            return None;
        };
        Some(Edit::Value {
            index,
            name: name.into(),
            value,
        })
    }

    pub(super) fn inspect(
        &mut self,
        ui: &mut Ui,
        patch: &DevicePatch,
        ports: &[BlockPorts<'_>],
        definitions: &[Definition],
        document: &Value,
    ) -> Option<Edit> {
        let index = patch
            .blocks
            .iter()
            .position(|b| self.selected.as_ref() == Some(&b.id))?;
        let block = &patch.blocks[index];
        let definition = definitions.iter().find(|def| def.key == block.block_type)?;
        let ports = &ports[index];
        let mut edit = None;
        ui.push_id(("inspect-patch-box", &block.id), |ui| {
            ui.label(theme::secondary(definition.description));
            let formula = block.block_type == "formula";
            if formula || block.block_type == "script" {
                let (key, label) = if formula {
                    ("formula", "Formula")
                } else {
                    ("source", "Script source")
                };
                let mut code = document["blocks"][index][key]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                ui.label(label);
                let response = theme::text_edit(
                    ui,
                    egui::TextEdit::multiline(&mut code)
                        .id(ui.make_persistent_id(key))
                        .desired_width(f32::INFINITY)
                        .desired_rows(3)
                        .code_editor(),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::TextEdit,
                        true,
                        format!("{} {label}", block.id),
                    )
                });
                if response.changed() {
                    edit = Some(Edit::Text {
                        index,
                        key,
                        code,
                        field: response.id,
                    });
                }
            }
            if block.block_type == "value.number" {
                ui.horizontal(|ui| {
                    ui.label(loc("Value"));
                    edit = self.input_value(ui, index, block, "value", Some(0.0));
                });
            }
            for (side, items) in [(Side::Input, &ports.inputs), (Side::Output, &ports.outputs)] {
                let input = side == Side::Input;
                let title = if input { "input" } else { "output" };
                if !items.is_empty() || formula {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(if input { "Inputs" } else { "Outputs" });
                        if formula {
                            let add = ui.button(format!("Add {title}"));
                            if project_focus(ui, add).clicked() {
                                edit = Some(Edit::Port {
                                    index,
                                    side,
                                    change: PortChange::Add,
                                });
                            }
                        }
                    });
                }
                for (row, &(name, signal)) in items.iter().enumerate() {
                    let endpoint = format!("{}.{name}", block.id);
                    ui.push_id((input, row), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if formula {
                                let label = format!("{endpoint} {title} name");
                                if let Some(text) = field(ui, &label, name, "Name", 80.0) {
                                    edit = Some(Edit::Port {
                                        index,
                                        side,
                                        change: PortChange::Rename(row, text),
                                    });
                                }
                                let remove = ui
                                    .small_button("×")
                                    .on_hover_text(format!("Remove {title} and its wires"));
                                remove.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        format!("Remove {endpoint} {title}"),
                                    )
                                });
                                if project_focus(ui, remove).clicked() {
                                    edit = Some(Edit::Port {
                                        index,
                                        side,
                                        change: PortChange::Remove(row),
                                    });
                                }
                            } else {
                                ui.label(name);
                            }
                            ui.colored_label(super::ink(signal), signal.name());
                            let mut connected = false;
                            for (wire_index, wire) in patch.wires.iter().enumerate() {
                                let (here, other) = if input {
                                    (&wire.to, &wire.from)
                                } else {
                                    (&wire.from, &wire.to)
                                };
                                if *here != endpoint {
                                    continue;
                                }
                                connected = true;
                                let link = ui.link(other);
                                if project_focus(ui, link).clicked()
                                    && let Some((id, _)) = other.rsplit_once('.')
                                {
                                    self.reveal = Some(id.into());
                                }
                                let disconnect = ui.small_button(loc("Disconnect"));
                                if project_focus(ui, disconnect).clicked() {
                                    edit = Some(Edit::Disconnect(wire_index));
                                }
                            }
                            if !connected {
                                if input && signal != Signal::Midi {
                                    let default =
                                        definition.inputs.get(row).and_then(|p| p.default);
                                    if let Some(value) =
                                        self.input_value(ui, index, block, name, default)
                                    {
                                        edit = Some(value);
                                    }
                                } else {
                                    ui.label(theme::secondary(loc("Not wired")));
                                }
                            }
                        })
                    });
                }
            }
        });
        edit
    }
}

pub(super) fn number(text: &str) -> Option<f64> {
    text.replace('−', "-")
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
}
