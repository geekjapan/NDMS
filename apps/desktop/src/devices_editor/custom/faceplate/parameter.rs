// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota CardControls.cs and CustomDeviceService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{
    Control, ControlKind, Curve, Parameter, Ui, drag_displacement, egui, project_focus, vec2,
};

fn formatted(parameter: &Parameter, value: f64) -> String {
    if !parameter.choices.is_empty() {
        let index = (value.round_ties_even() as usize).min(parameter.choices.len() - 1);
        return parameter.choices[index].clone();
    }
    let mut unit = parameter.unit.as_str();
    let number = match unit {
        "%" => format!("{:.0}", value * 100.0),
        "Hz" if value >= 1000.0 => {
            unit = "kHz";
            format!("{:.1}", value / 1000.0)
        }
        "Hz" | "ms" if value >= 100.0 => format!("{value:.0}"),
        "Hz" | "ms" | "dB" => format!("{value:.1}"),
        "ct" => format!("{value:.0}"),
        _ if parameter.curve == Curve::Toggle => if value >= 0.5 { "On" } else { "Off" }.to_owned(),
        _ if parameter.curve == Curve::Stepped => format!("{value:.0}"),
        _ => format!("{value:.2}"),
    };
    let number = number.replace('-', "−");
    if unit.is_empty() {
        number
    } else {
        format!("{number}\u{2009}{unit}")
    }
}

fn choices(ui: &mut Ui, parameter: &Parameter, original: f64, menu: bool) -> (egui::Response, f64) {
    let count = if parameter.choices.is_empty() {
        ((parameter.maximum - parameter.minimum).round_ties_even() + 1.0).clamp(2.0, 12.0) as usize
    } else {
        parameter.choices.len()
    };
    let label = |i: usize| formatted(parameter, parameter.minimum + i as f64);
    let initial = (original * (count - 1) as f64).round_ties_even() as usize;
    let mut value = initial;
    let mut options = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let width = ((ui.available_width() + 2.0) / count as f32 - 2.0).max(1.0);
        for i in 0..count {
            let text = label(i);
            let response = if menu {
                ui.selectable_label(i == value, &text)
            } else {
                ui.add_sized(
                    vec2(width, 16.0),
                    egui::Button::selectable(i == value, &text).truncate(),
                )
            };
            if project_focus(ui, response).on_hover_text(text).clicked() {
                value = i;
                if menu {
                    ui.close();
                }
            }
        }
    };
    let mut response = if menu {
        egui::ComboBox::from_id_salt("choices")
            .selected_text(label(initial))
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, options)
            .response
    } else {
        ui.horizontal(&mut options).response
    };
    if value != initial {
        response.mark_changed();
    }
    (response, value as f64 / (count - 1) as f64)
}

pub(in crate::devices_editor::custom) fn slider<'a>(
    value: &'a mut f64,
    parameter: &'a Parameter,
) -> egui::Slider<'a> {
    let mut slider = egui::Slider::new(value, parameter.minimum..=parameter.maximum)
        .update_while_editing(false)
        .suffix(&parameter.unit);
    if parameter.unit == "%" {
        slider = slider
            .custom_formatter(|v, _| format!("{:.0}", v * 100.0))
            .custom_parser(|text| {
                text.trim()
                    .trim_end_matches('%')
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(|n| n / 100.0)
            });
    }
    if matches!(parameter.curve, Curve::Stepped | Curve::Toggle) {
        slider = slider.step_by(1.0);
    }
    slider
}

pub(super) fn show(
    ui: &mut Ui,
    kind: ControlKind,
    control: &Control,
    parameter: &Parameter,
    original: f64,
) -> (egui::Response, f64) {
    let label = control.caption();
    if kind == ControlKind::Switch {
        let mut on = original >= 0.5;
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let response = ui.checkbox(&mut on, label);
        return (project_focus(ui, response), f64::from(on));
    }
    if kind != ControlKind::Slider {
        ui.add(egui::Label::new(label).truncate());
    }
    if matches!(kind, ControlKind::Menu | ControlKind::Segments) {
        return choices(ui, parameter, original, kind == ControlKind::Menu);
    }

    // A playing lane can move while the pointer is down. Apply total drag
    // displacement to the value at gesture start throughout the drag.
    let key = ui.make_persistent_id(("faceplate-value", parameter.id));
    let (original, mut value) = ui
        .data(|data| data.get_temp(key))
        .unwrap_or_else(|| (original, parameter.display(original)));
    let response = match kind {
        ControlKind::Knob => {
            let (rect, mut response) = ui.allocate_exact_size(
                vec2(f32::from(control.size), f32::from(control.size)),
                egui::Sense::click_and_drag(),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Reset {label}"))
            });
            if let Some(delta) = drag_displacement(&response) {
                let normalized = (original + f64::from(delta.x - delta.y) / 150.0).clamp(0.0, 1.0);
                value = parameter.display(normalized);
                response.mark_changed();
            }
            if response.double_clicked()
                || (response.clicked() && !response.clicked_by(egui::PointerButton::Primary))
            {
                value = parameter.default;
                response.mark_changed();
            }
            let style = ui.style().interact(&response);
            let angle = std::f32::consts::PI * (0.75 + 1.5 * parameter.normalized(value) as f32);
            let center = rect.center();
            let radius = rect.width() * 0.45;
            ui.painter()
                .circle(center, radius, style.bg_fill, style.bg_stroke);
            ui.painter().line_segment(
                [
                    center,
                    center + vec2(angle.cos(), angle.sin()) * radius * 0.8,
                ],
                style.fg_stroke,
            );
            if control.show_value {
                ui.add(egui::Label::new(formatted(parameter, value)).truncate());
            }
            response
        }
        ControlKind::Slider => {
            let width = ui.available_width();
            let caption = (width * 0.3).min(56.0);
            let readout = control.show_value && width >= 112.0;
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.spacing_mut().slider_width =
                (width - caption - if readout { 54.0 } else { 4.0 }).max(8.0);
            ui.horizontal(|ui| {
                ui.add_sized(vec2(caption, 16.0), egui::Label::new(label).truncate())
                    .on_hover_text(label);
                ui.add(slider(&mut value, parameter).show_value(readout))
            })
            .inner
        }
        _ => {
            let scale = if parameter.unit == "%" { 100.0 } else { 1.0 };
            let mut shown = value * scale;
            let span = (parameter.maximum - parameter.minimum) * scale;
            let step = if span <= 10.0 {
                0.01
            } else if span <= 1000.0 {
                1.0
            } else {
                10.0
            };
            let response = ui.add(
                egui::DragValue::new(&mut shown)
                    .update_while_editing(false)
                    .range(parameter.minimum * scale..=parameter.maximum * scale)
                    .speed(step)
                    .suffix(&parameter.unit),
            );
            value = shown / scale;
            response
        }
    };
    let response = project_focus(ui, response);
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(key, (original, value)));
    } else {
        ui.data_mut(|data| data.remove::<(f64, f64)>(key));
    }
    (response, parameter.normalized(value))
}
