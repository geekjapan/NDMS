// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota CardDesigner.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{
    Control, ControlKind, Curve, GRID, HEIGHT, Parameter, Rect, Sense, TYPES, Ui, Value, WIDTH,
    egui, json, pos2, project_focus, vec2,
};
use crate::settings::loc;

pub(super) fn show(
    ui: &mut Ui,
    query: &mut String,
    controls: &[Control],
    parameters: &[Parameter],
    board: &egui::Response,
) -> Option<Value> {
    let mut added = None;
    let placed = |p: &Parameter| controls.iter().any(|c| c.param.as_ref() == Some(&p.name));
    let missing = parameters
        .iter()
        .filter(|p| !placed(p))
        .map(|p| p.name.as_str())
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        let text = format!("Not placed: {}", missing.join(", "));
        ui.add(egui::Label::new(&text).truncate())
            .on_hover_text(text);
    }
    ui.collapsing(loc("Add control"), |ui| {
        ui.add(
            egui::TextEdit::singleline(query)
                .hint_text(loc("Find controls or parameters"))
                .desired_width(ui.available_width()),
        );
        let filter = query.trim().to_lowercase();
        let matches = |label: &str| label.to_lowercase().contains(&filter);
        let mut row =
            |ui: &mut Ui, label: &str, kind: ControlKind, parameter: Option<&Parameter>| {
                if !matches(label) {
                    return;
                }
                let response = ui.add_enabled(
                    !kind.uses_parameter() || parameter.is_some(),
                    egui::Button::new(label)
                        .sense(Sense::click_and_drag())
                        .truncate(),
                );
                let response = project_focus(ui, response)
                    .on_hover_cursor(egui::CursorIcon::Grab)
                    .on_hover_text(loc("Click to add or drag onto the card"));
                let drop = if response.clicked() {
                    None
                } else if response.drag_stopped_by(egui::PointerButton::Primary) {
                    let Some(pos) = super::release_position(ui.ctx())
                        .filter(|p| board.interact_rect.contains(*p))
                    else {
                        return;
                    };
                    Some(pos - board.rect.min)
                } else {
                    return;
                };
                let mut value = match kind {
                    ControlKind::Section => json!({"type":kind,"w":200,"h":160,"title":"Section"}),
                    ControlKind::Label => json!({"type":kind,"w":120,"h":16,"text":"Label"}),
                    ControlKind::Scope => json!({"type":kind,"w":200,"h":88}),
                    ControlKind::Meter => json!({"type":kind,"w":10,"h":96}),
                    ControlKind::Slider => json!({"type":kind,"w":168,"h":18}),
                    _ => json!({"type":kind}),
                };
                if let Some(p) = parameter {
                    value["param"] = p.name.clone().into();
                }
                let c: Control = serde_json::from_value(value.clone()).expect("palette control");
                let [x, y] = drop.map_or_else(|| free_spot(&c, controls), |p| c.snapped(p.x, p.y));
                value["x"] = x.into();
                value["y"] = y.into();
                added = Some(value);
            };
        ui.horizontal_wrapped(|ui| {
            for (kind, label) in TYPES {
                let fits = |p: &&Parameter| match kind {
                    ControlKind::Segments | ControlKind::Menu => !p.choices.is_empty(),
                    ControlKind::Switch => p.curve == Curve::Toggle,
                    _ => p.choices.is_empty() && p.curve != Curve::Toggle,
                };
                let parameter = if !kind.uses_parameter() {
                    None
                } else if kind == ControlKind::Slider {
                    parameters.first()
                } else {
                    parameters
                        .iter()
                        .filter(fits)
                        .find(|p| !placed(p))
                        .or_else(|| parameters.iter().find(fits))
                        .or_else(|| parameters.first())
                };
                row(ui, label, kind, parameter);
            }
        });
        if parameters.iter().any(|p| matches(&p.name)) {
            ui.label(loc("Parameters"));
            egui::ScrollArea::vertical()
                .max_height(100.0)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for p in parameters {
                            row(ui, &p.name, Control::for_parameter(p), Some(p));
                        }
                    });
                });
        }
    });
    added
}

fn free_spot(control: &Control, controls: &[Control]) -> [f32; 2] {
    let [w, h] = control.extent();
    let mut y = GRID * 3.0;
    while y + h <= HEIGHT {
        let mut x = GRID * 2.0;
        while x + w <= WIDTH {
            let rect = Rect::from_min_size(pos2(x, y), vec2(w, h));
            if controls
                .iter()
                .filter(|c| c.kind != ControlKind::Section)
                .all(|c| {
                    let [cw, ch] = c.extent();
                    !rect.intersects(Rect::from_min_size(pos2(c.x, c.y), vec2(cw, ch)).expand(4.0))
                })
            {
                return [x, y];
            }
            x += GRID * 2.0;
        }
        y += GRID * 2.0;
    }
    [GRID, GRID]
}
