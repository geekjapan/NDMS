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

    fn read(param: &Parameter) -> Self {
        Self::BRUSHES[(param.value().clamp(0.0, 1.0) * 3.0).round() as usize]
    }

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
    let Some(pitches) = params.get(91..107) else {
        return;
    };
    let lane = Lane {
        steps,
        pitches,
        count,
        play,
        arp: (mode.value() * 2.0).round() == 2.0,
    };
    ui.label(theme::secondary(if lane.arp {
        "Pitch · Arp uses held notes"
    } else {
        "Pitch · ±24 st"
    }));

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
        let paint = &mut state.interaction.paint;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding.x = 0.0;
            for (column, param) in chunk.iter().enumerate() {
                let i = row * columns + column;
                let step = paint
                    .as_ref()
                    .and_then(|stroke| stroke[i])
                    .unwrap_or_else(|| Step::read(param));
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
        lane.draw(
            ui,
            card,
            chain,
            row * columns..(row + 1) * columns,
            &mut state.interaction,
            &mut set,
        );
    }
    if !down
        && let Some(stroke) = state.interaction.paint.take()
        && released
    {
        for (param, step) in steps.iter().zip(stroke) {
            if let Some(step) = step {
                set(param, step.normalized());
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct PitchDrag {
    step: usize,
    semitones: i32,
}

struct Lane<'a> {
    steps: &'a [Parameter],
    pitches: &'a [Parameter],
    count: usize,
    arp: bool,
    play: Option<f32>,
}

impl Lane<'_> {
    fn draw(
        &self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        row: std::ops::Range<usize>,
        interaction: &mut Interaction,
        set: &mut impl FnMut(&Parameter, f64),
    ) {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 112.0), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, theme::color(theme::WELL));
        let center = rect.center().y;
        for y in [center - 24.0, center, center + 24.0] {
            painter.hline(
                rect.x_range(),
                y,
                Stroke::new(1.0, theme::color(theme::LINE)),
            );
        }
        let width = (rect.width() + 2.0) / row.len() as f32;
        let (pressed, down, released, pointer) = ui.input(|input| {
            (
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.pointer.primary_released(),
                input.pointer.interact_pos(),
            )
        });
        for (col, i) in row.clone().enumerate() {
            let param = &self.pitches[i];
            let x = rect.left() + col as f32 * width;
            let cell = egui::Rect::from_min_size(
                egui::pos2(x, rect.top()),
                egui::vec2(width - 2.0, rect.height()),
            );
            let response = ui
                .interact(cell, ui.id().with(("pitch", i)), Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::ResizeVertical);
            instrument_control(ui, &response, card, chain, param.index);
            let mut pitch = ((param.value() - 0.5) * 48.0).round() as i32;
            if pressed && (response.is_pointer_button_down_on() || response.clicked()) {
                interaction.pitch = Some(PitchDrag {
                    step: i,
                    semitones: pitch,
                });
            }
            if let Some(drag) = &mut interaction.pitch
                && drag.step == i
            {
                // egui counts clicks across widgets. Two quick edits in different
                // columns must not reset the second pitch.
                let reset = response.clicked() && {
                    let id = ui.id().with("last-pitch-click");
                    let now = ui.input(|input| input.time);
                    let delay = ui
                        .ctx()
                        .options(|opts| opts.input_options.max_double_click_delay);
                    ui.data_mut(|data| {
                        if data
                            .remove_temp::<(usize, f64)>(id)
                            .is_some_and(|(step, time)| i == step && now - time < delay)
                        {
                            true
                        } else {
                            data.insert_temp(id, (i, now));
                            false
                        }
                    })
                };
                if reset {
                    drag.semitones = 0;
                } else if let Some(p) = pointer {
                    drag.semitones = ((center - p.y) * 0.5).round().clamp(-24.0, 24.0) as i32;
                }
                pitch = drag.semitones;
                if !down {
                    interaction.pitch = None;
                    if released {
                        set(param, 0.5 + f64::from(pitch) / 48.0);
                    }
                }
            }
            let label = format!("Step {} pitch · {pitch:+} st", i + 1);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Slider, ui.is_enabled(), &label)
            });
            response.on_hover_text(format!("{label} · Double-click to reset"));
            let step = interaction
                .paint
                .as_ref()
                .and_then(|stroke| stroke[i])
                .unwrap_or_else(|| Step::read(&self.steps[i]));
            if step != Step::Rest {
                let opacity = if self.arp {
                    0.38
                } else if i < self.count {
                    1.0
                } else {
                    0.28
                };
                let color = |tint| theme::color(tint).gamma_multiply(opacity);
                let y = center - pitch as f32 * 2.0;
                let bar = egui::Rect::from_center_size(
                    egui::pos2(cell.center().x, y),
                    egui::vec2(cell.width() - 4.0, 7.0),
                );
                painter.rect_filled(
                    bar,
                    2.5,
                    color(if step == Step::Tie {
                        theme::GREEN
                    } else {
                        theme::SOLO
                    }),
                );
                if step == Step::Ratchet {
                    painter.rect_filled(
                        bar.translate(egui::vec2(0.0, 7.0))
                            .shrink2(egui::vec2(0.0, 2.0)),
                        1.0,
                        color(theme::AMBER),
                    );
                }
            }
            if self.play == Some(i as f32) {
                painter.vline(
                    cell.center().x,
                    rect.y_range(),
                    Stroke::new(2.0, theme::color(theme::AMBER)),
                );
            }
        }
        if let Some(drag) = interaction.pitch
            && row.contains(&drag.step)
        {
            painter.text(
                rect.left_top() + egui::vec2(3.0, 2.0),
                egui::Align2::LEFT_TOP,
                format!("{} · {:+} st", drag.step + 1, drag.semitones),
                egui::FontId::monospace(11.0),
                theme::color(theme::AMBER),
            );
        }
    }
}
