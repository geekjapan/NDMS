// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DevicePatchParams.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Ui};
use serde_json::{Value, json};

use super::{
    edit::{Side, array, update_wires},
    inspector::{field, number},
    project_focus,
};

pub(super) enum ParameterEdit {
    Voices(String),
    Add,
    Remove(usize),
    Set {
        index: usize,
        key: &'static str,
        text: String,
    },
}

pub(super) fn show(ui: &mut Ui, document: &Value) -> Option<ParameterEdit> {
    let mut edit = None;
    ui.horizontal_wrapped(|ui| {
        if document["kind"] == "instrument" {
            ui.label(loc("Voices"))
                .on_hover_text(loc("1 to 64. Leave blank for 8."));
            let voices = document["voices"]
                .as_i64()
                .map(|n| n.to_string())
                .unwrap_or_default();
            if let Some(text) = field(ui, "Patch voices", &voices, "8", 50.0) {
                edit = Some(ParameterEdit::Voices(text));
            }
            ui.separator();
        }
        ui.strong(loc("Parameters"));
        let add = ui.button(loc("Add parameter"));
        if project_focus(ui, add).clicked() {
            edit = Some(ParameterEdit::Add);
        }
    });
    for (index, parameter) in document["params"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let id = parameter["id"].as_str().unwrap();
        ui.push_id(("patch-param", index), |ui| {
            ui.horizontal_wrapped(|ui| {
                for (key, label, fallback) in [
                    ("id", "name", ""),
                    ("min", "min", "0"),
                    ("max", "max", "1"),
                    ("default", "default", "0"),
                    ("unit", "unit", ""),
                ] {
                    let original = match &parameter[key] {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => fallback.into(),
                    };
                    ui.vertical(|ui| {
                        ui.set_width(if key == "id" { 80.0 } else { 50.0 });
                        ui.small(label);
                        if let Some(text) = field(
                            ui,
                            &format!("{id} {label}"),
                            &original,
                            "",
                            if key == "id" { 80.0 } else { 50.0 },
                        ) {
                            edit = Some(ParameterEdit::Set { index, key, text });
                        }
                    });
                }
                let remove = ui
                    .small_button("×")
                    .on_hover_text(loc("Remove this parameter, its wires and its controls"));
                remove.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        format!("Remove parameter {id}"),
                    )
                });
                if project_focus(ui, remove).clicked() {
                    edit = Some(ParameterEdit::Remove(index));
                }
            });
        });
    }
    edit
}

impl ParameterEdit {
    pub(super) fn apply(self, doc: &mut Value) -> Result<(), String> {
        match self {
            Self::Voices(text) if text.is_empty() => {
                doc.as_object_mut().unwrap().remove("voices");
            }
            Self::Voices(text) => {
                let voices = text
                    .parse::<u8>()
                    .ok()
                    .filter(|n| (1..=64).contains(n))
                    .ok_or("Voices must be between 1 and 64, or blank for the default.")?;
                doc["voices"] = voices.into();
            }
            Self::Add => {
                let params = array(&mut doc["params"]);
                let id = (1..)
                    .map(|n| format!("p{n}"))
                    .find(|name| !params.iter().any(|p| p["id"] == *name))
                    .unwrap();
                params.push(json!({"id":id,"name":id,"min":0,"max":1,"default":0.5,"unit":"%"}));
            }
            Self::Set {
                index,
                key: "id",
                text,
            } => {
                let params = array(&mut doc["params"]);
                let old = params[index]["id"].as_str().unwrap().to_owned();
                if old == text {
                    return Ok(());
                }
                if text.is_empty() || text.contains('.') || params.iter().any(|p| p["id"] == text) {
                    return Err("Choose an unused parameter name without a dot.".into());
                }
                if params[index].get("name").is_none() || params[index]["name"] == old {
                    params[index]["name"] = text.clone().into();
                }
                params[index]["id"] = text.clone().into();
                references(doc, &old, Some(&text));
            }
            Self::Set { index, key, text } => {
                let params = array(&mut doc["params"]);
                params[index][key] = if key == "unit" {
                    text.into()
                } else {
                    number(&text)
                        .ok_or_else(|| {
                            format!("{}: {key} needs a finite number.", params[index]["id"])
                        })?
                        .into()
                };
            }
            Self::Remove(index) => {
                let params = array(&mut doc["params"]);
                let removed = params.remove(index);
                let old = removed["id"].as_str().unwrap();
                if !params.iter().any(|p| p["id"] == old) {
                    references(doc, old, None);
                }
            }
        }
        Ok(())
    }
}

fn references(doc: &mut Value, old: &str, next: Option<&str>) {
    let update = |slot: &mut Value| {
        if slot.as_str() != Some(old) {
            return true;
        }
        let Some(name) = next else {
            return false;
        };
        *slot = name.into();
        true
    };
    let mut outputs = Vec::new();
    for block in doc
        .get_mut("blocks")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if block["type"] == "param.out" {
            if let Some(ids) = block
                .get_mut("params")
                .and_then(|p| p.get_mut("ids"))
                .and_then(Value::as_array_mut)
            {
                ids.retain_mut(update);
            }
            outputs.push(block["id"].as_str().unwrap().to_owned());
        }
    }
    for id in outputs {
        update_wires(doc, Side::Output, &id, old, next);
    }
    if let Some(controls) = doc
        .get_mut("card")
        .and_then(|c| c.get_mut("controls"))
        .and_then(Value::as_array_mut)
    {
        controls.retain_mut(|control| control.get_mut("param").is_none_or(update));
    }
    for section in doc
        .get_mut("card")
        .and_then(|c| c.get_mut("sections"))
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(ids) = section.get_mut("params").and_then(Value::as_array_mut) {
            ids.retain_mut(update);
        }
    }
}
