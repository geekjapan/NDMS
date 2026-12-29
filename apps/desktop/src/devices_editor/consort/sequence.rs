// SPDX-License-Identifier: AGPL-3.0-only
// Consort step brushes follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::devices_editor::parameters::instrument_control;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Step {
    #[default]
    Note,
    Ratchet,
    Tie,
    Rest,
}

impl Step {
    const BRUSHES: [Self; 4] = [Self::Note, Self::Ratchet, Self::Tie, Self::Rest];

    fn normalized(self) -> f64 {
        f64::from(self as u8) / 3.0
    }

    fn appearance(self) -> (&'static str, Color32) {
        match self {
            Self::Note => ("Note", theme::SOLO),
            Self::Ratchet => ("Ratchet", theme::AMBER),
            Self::Tie => ("Tie", theme::GREEN),
            Self::Rest => ("Rest", theme::SUBTLE),
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    state: &mut State,
    play: Option<f32>,
    commands: &mut Vec<Command>,
) {
    // Consort.h keeps the eight sequence controls directly before st1..st16.
    let Some([mode, _, _, _, _, length, ratchet, _, steps @ ..]) = params.get(67..91) else {
        return;
    };
    let mut set = |p: &Parameter, value: f64| {
        if (p.value() - value).abs() > 1e-7 {
            commands.push(Command::SetDeviceParameter {
                device: card.id,
                index: p.index,
                value,
            });
        }
    };
    let mut count = 1 + (length.value() * 15.0).round() as usize;
    let repeats = 2 + (ratchet.value() * 2.0).round() as usize;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (param, choices) in [(mode, ["Off", "Seq", "Arp"]), (ratchet, ["×2", "×3", "×4"])] {
            for (i, name) in choices.iter().enumerate() {
                let response =
                    ui.selectable_label((param.value() * 2.0).round() as usize == i, *name);
                instrument_control(ui, &response, card, chain, param.index);
                if response.clicked() {
                    set(param, i as f64 / 2.0);
                }
            }
        }
        ui.label("Steps");
        let response = ui.add(egui::DragValue::new(&mut count).range(1..=16).speed(0.12));
        instrument_control(ui, &response, card, chain, length.index);
        if response.changed() {
            set(length, (count - 1) as f64 / 15.0);
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for brush in Step::BRUSHES {
            let (name, color) = brush.appearance();
            ui.selectable_value(
                &mut state.brush,
                brush,
                RichText::new(name).color(theme::color(color)),
            )
            .on_hover_text("Drag across steps to paint · Alt erases");
        }
    });
    let columns = if ui.available_width() >= 368.0 {
        16
    } else if ui.available_width() >= 184.0 {
        8
    } else {
        4
    };
    let width = (ui.available_width() + 2.0) / columns as f32 - 2.0;
    let paint = &mut state.interaction.paint;
    let (pressed, down, released, alt, pointer) = ui.input(|input| {
        (
            input.pointer.primary_pressed(),
            input.pointer.primary_down(),
            input.pointer.primary_released(),
            input.modifiers.alt,
            input.pointer.interact_pos(),
        )
    });
    let brush = if alt { Step::Rest } else { state.brush };
    for (row, chunk) in steps.chunks(columns).enumerate() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding.x = 0.0;
            for (column, param) in chunk.iter().enumerate() {
                let i = row * columns + column;
                let step = paint
                    .as_ref()
                    .and_then(|stroke| stroke[i])
                    .unwrap_or_else(|| {
                        Step::BRUSHES[(param.value().clamp(0.0, 1.0) * 3.0).round() as usize]
                    });
                let (name, tint) = step.appearance();
                let label = match step {
                    Step::Note => (i + 1).to_string(),
                    Step::Ratchet => format!("×{repeats}"),
                    Step::Tie => "~".to_owned(),
                    Step::Rest => "·".to_owned(),
                };
                let ink = if i < count {
                    theme::color(tint)
                } else {
                    theme::color(theme::SUBTLE)
                };
                let border = if play == Some(i as f32) {
                    Stroke::new(2.0, theme::color(theme::AMBER))
                } else {
                    Stroke::new(1.0, ink.gamma_multiply(if i < count { 0.75 } else { 0.35 }))
                };
                let response = ui
                    .add_sized(
                        [width, 22.0],
                        Button::new(RichText::new(label).small().color(ink))
                            .fill(theme::color(theme::WELL))
                            .stroke(border)
                            .sense(Sense::click_and_drag()),
                    )
                    .on_hover_text(format!("Step {} · {name}", i + 1));
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        ui.is_enabled(),
                        format!("Step {} · {name}", i + 1),
                    )
                });
                instrument_control(ui, &response, card, chain, param.index);
                if pressed && response.is_pointer_button_down_on() {
                    *paint = Some([None; 16]);
                }
                if let Some(stroke) = paint {
                    if pointer.is_some_and(|p| response.interact_rect.contains(p)) {
                        stroke[i] = Some(brush);
                    }
                } else if response.clicked() {
                    set(param, brush.normalized());
                }
            }
        });
    }
    if !down
        && let Some(stroke) = paint.take()
        && released
    {
        for (param, step) in steps.iter().zip(stroke) {
            if let Some(step) = step {
                set(param, step.normalized());
            }
        }
    }
}
