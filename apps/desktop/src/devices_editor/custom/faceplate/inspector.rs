// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota CardInspector.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Change, Control, ControlKind, KNOB_SIZES, Parameter, Ui, Value, egui, project_focus};
use crate::settings::loc;
use ndms_custom::intrinsics::MAX_TAPS;

pub(super) fn show(
    ui: &mut Ui,
    i: usize,
    control: &Control,
    value: &Value,
    parameters: &[Parameter],
) -> Option<Change> {
    let mut edit = None;
    if control.kind.uses_parameter() {
        ui.horizontal(|ui| {
            ui.label(loc("Parameter"));
            egui::ComboBox::from_id_salt("binding")
                .width(ui.available_width())
                .selected_text(control.param.as_deref().unwrap_or_default())
                .show_ui(ui, |ui| {
                    for parameter in parameters {
                        let bound = control.param.as_ref() == Some(&parameter.name);
                        let response = ui.selectable_label(bound, &parameter.name);
                        if project_focus(ui, response).clicked() && !bound {
                            edit =
                                Some(Change::Property(i, "param", parameter.name.clone().into()));
                        }
                    }
                });
        });
    }
    if matches!(control.kind, ControlKind::Meter | ControlKind::Scope) {
        ui.horizontal(|ui| {
            if let Some(tap) = field(ui, "Tap", &control.tap.to_string(), 60.0)
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                edit = Some(Change::Property(
                    i,
                    "tap",
                    tap.clamp(0, MAX_TAPS - 1).into(),
                ));
            }
            ui.label(format!("0–{}", MAX_TAPS - 1));
        });
    } else {
        let (label, default) = match control.kind {
            ControlKind::Section => ("Title", "title"),
            ControlKind::Label => ("Text", "text"),
            _ => ("Label", "label"),
        };
        let key = ["title", "text", "label"]
            .into_iter()
            .find(|key| value[*key].is_string())
            .unwrap_or(default);
        ui.horizontal(|ui| {
            if let Some(text) = field(ui, label, value[key].as_str().unwrap_or_default(), 142.0) {
                edit = Some(Change::Property(
                    i,
                    key,
                    if text.is_empty() {
                        Value::Null
                    } else {
                        text.into()
                    },
                ));
            }
        });
    }
    if control.kind == ControlKind::Knob {
        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Size"));
            for size in KNOB_SIZES {
                let button = ui.selectable_label(control.size == size, size.to_string());
                if project_focus(ui, button).clicked() {
                    let mut next = control.clone();
                    next.size = size;
                    next.place(next.x, next.y);
                    edit = Some(Change::Update(i, next));
                }
            }
            let mut visible = control.show_value;
            let response = ui.checkbox(&mut visible, loc("Show value"));
            if project_focus(ui, response).changed() {
                let mut next = control.clone();
                next.show_value = visible;
                next.place(next.x, next.y);
                edit = Some(Change::Update(i, next));
            }
        });
    }
    ui.horizontal(|ui| {
        let x = number(ui, "X", control.x);
        let y = number(ui, "Y", control.y);
        if x.is_some() || y.is_some() {
            let mut next = control.clone();
            next.place(x.unwrap_or(control.x), y.unwrap_or(control.y));
            edit = Some(Change::Update(i, next));
        }
    });
    if control.kind != ControlKind::Knob {
        let [w, h] = control.extent();
        ui.horizontal(|ui| {
            let width = number(ui, "W", w);
            let height = if control.kind.resizable_height() {
                number(ui, "H", h)
            } else {
                None
            };
            if width.is_some() || height.is_some() {
                let mut next = control.clone();
                next.size_to(width.unwrap_or(w), height.unwrap_or(h));
                edit = Some(Change::Update(i, next));
            }
        });
    }
    edit
}

fn number(ui: &mut Ui, label: &str, value: f32) -> Option<f32> {
    field(ui, label, &value.to_string(), 56.0)?
        .trim()
        .replace("−", "-")
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}

fn field(ui: &mut Ui, label: &str, original: &str, width: f32) -> Option<String> {
    let id = ui.make_persistent_id(label);
    let mut text = ui
        .data(|data| data.get_temp::<String>(id))
        .unwrap_or_else(|| original.to_owned());
    let name = ui.label(label);
    let response = ui
        .add(
            egui::TextEdit::singleline(&mut text)
                .id(id)
                .desired_width(width),
        )
        .labelled_by(name.id);
    if response.lost_focus() {
        ui.data_mut(|data| data.remove::<String>(id));
        if text != original && !ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            return Some(text);
        }
    } else if response.changed() {
        ui.data_mut(|data| data.insert_temp(id, text));
    }
    None
}
