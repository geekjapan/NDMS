// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use eframe::egui::{self, Ui};
use ndms_mcp::builtin_device_name;
use ndms_session::{DeviceId, DeviceKind, ProjectSession, TrackId};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Device {
    pub id: DeviceId,
    chain: DeviceKind,
    index: usize,
}

impl Device {
    pub fn address(self, track: TrackId) -> Value {
        json!({"track":track,"chain":self.chain,"index":self.index})
    }
}

pub(super) fn choose(
    ui: &mut Ui,
    session: &ProjectSession,
    track: TrackId,
    node: &Value,
    selected: &mut Option<Device>,
) {
    let mut choices = Vec::new();
    let mut add = |chain, index, node: &Value| {
        if !node["pluginId"].is_null() {
            return;
        }
        let field = if chain == DeviceKind::Audio {
            "builtinKind"
        } else {
            "kind"
        };
        let Some(kind) = node[field].as_i64().and_then(|n| i32::try_from(n).ok()) else {
            return;
        };
        if matches!(
            (chain, kind),
            (DeviceKind::Audio, 5 | 28) | (DeviceKind::Midi, 6) | (DeviceKind::Instrument, 3)
        ) {
            return;
        }
        let Some(name) = builtin_device_name(chain, kind) else {
            return;
        };
        let Some(id) = session.device_id(track, chain, index) else {
            return;
        };
        let label = match chain {
            DeviceKind::Audio => format!("Audio {} · {name}", index + 1),
            DeviceKind::Midi => format!("MIDI {} · {name}", index + 1),
            DeviceKind::Instrument => format!("Instrument · {name}"),
        };
        choices.push((Device { id, chain, index }, label));
    };
    add(DeviceKind::Instrument, 0, &node["instrument"]);
    for (chain, key) in [
        (DeviceKind::Midi, "midiEffects"),
        (DeviceKind::Audio, "devices"),
    ] {
        if let Some(nodes) = node[key].as_array() {
            for (index, node) in nodes.iter().enumerate() {
                add(chain, index, node);
            }
        }
    }
    let current = choices
        .iter()
        .find(|(device, _)| Some(*device) == *selected);
    if current.is_none() {
        *selected = None;
    }
    if choices.is_empty() {
        return;
    }
    let label = current
        .map_or("Target device · None", |(_, label)| label.as_str())
        .to_owned();
    egui::ComboBox::from_id_salt("assistant-device")
        .selected_text(&label)
        .show_ui(ui, |ui| {
            ui.selectable_value(selected, None, loc("None"));
            for (device, name) in choices {
                ui.selectable_value(selected, Some(device), name);
            }
        })
        .response
        .widget_info(|| egui::WidgetInfo {
            current_text_value: Some(label.clone()),
            ..egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, true, loc("Target device"))
        });
}

pub(super) fn summary(before: &Value, after: &Value) -> Vec<String> {
    let mut summary = vec![
        after["identity"]["name"]
            .as_str()
            .unwrap_or("Device")
            .to_owned(),
    ];
    if let Some(parameters) = after["parameters"].as_array() {
        for (index, param) in parameters.iter().enumerate() {
            let old = &before["parameters"][index]["value"];
            let new = &param["value"];
            if old != new {
                let name = param["name"].as_str().unwrap_or("Parameter");
                summary.push(format!("{index} · {name} · {old} → {new}"));
            }
        }
    }
    if let Some(readouts) = after["readouts"].as_object() {
        for (key, value) in readouts {
            let old = &before["readouts"][key];
            if value == old || key == "summary" {
                continue;
            }
            if let Some(bands) = value.as_array() {
                for (i, band) in bands.iter().enumerate() {
                    if old[i] != *band {
                        summary.push(format!("{key} {} · {} → {band}", i + 1, old[i]));
                    }
                }
            } else {
                summary.push(format!("{key} · {old} → {value}"));
            }
        }
    }
    if summary.len() == 1 {
        summary.push("No change in the reported values.".into());
    }
    summary
}
