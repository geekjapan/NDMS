// SPDX-License-Identifier: AGPL-3.0-only
// Partials view and gestures follow Nota at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{self, ComboBox, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use ndms_instruments::physical_partials;
use ndms_instruments::units::physical::{BANK_TYPES, DECAY, Partials, TUNE_SEMITONES, scope_bank};
use ndms_session::{Command, Stamp};

use crate::{mixer, theme};

use super::{
    Card, Chain,
    parameters::{Parameter, child_touch, record_touch},
};

#[cfg(test)]
mod tests;

const BANK_FIELDS: [&str; 8] = [
    "type", "decay", "material", "bright", "inharm", "ratio", "hit", "tune",
];
const RATIO: usize = 5;
const BRIGHT: usize = 3;
const HEIGHT: f32 = 100.0;

#[derive(Clone, Copy)]
struct Drag {
    stamp: Stamp,
    bank: usize,
    origin: Pos2,
    size: Vec2,
    start: [f64; 2],
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Option<(&[f32], f64, &[f32])>,
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS.iter().find(|r| r.kind == 2) else {
        return;
    };
    let parameter = |id: &str| {
        let index = registration.parameters.iter().position(|p| p.id == id)?;
        Some((index, params.get(index)?.value()))
    };
    let (Some(on), Some(structure), Some(mix)) = (
        parameter("r2on"),
        parameter("structure"),
        parameter("resmix"),
    ) else {
        return;
    };
    let stamp = chain.session.stamp();
    let mut edit = |(index, previous): (usize, f64), value| {
        if previous != value {
            commands.push(Command::SetDeviceParameter {
                device: card.id,
                index,
                value,
            });
        }
    };
    ui.push_id(("physical", stamp.generation, card.id), |ui| {
        let key = ui.id().with("bank");
        let mut bank = ui.data(|data| data.get_temp::<usize>(key).unwrap_or_default());
        let second_on = on.1 >= 0.5;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut bank, 0, "Resonator 1");
            ui.selectable_value(&mut bank, 1, "Resonator 2");
        });
        ui.horizontal_wrapped(|ui| {
            if bank == 1 {
                let mut enabled = second_on;
                if ui.checkbox(&mut enabled, "Resonator 2 on").changed() {
                    edit(on, f64::from(u8::from(enabled)));
                }
            }
            ui.label("Structure");
            for (value, label) in [(0.0, "1→2"), (1.0, "1+2")] {
                let selected = (structure.1 >= 0.5) == (value == 1.0);
                if ui.selectable_label(selected, label).clicked() && !selected {
                    edit(structure, value);
                }
            }
        });
        ui.data_mut(|data| data.insert_temp(key, bank));

        let fields =
            |bank: usize| BANK_FIELDS.map(|suffix| parameter(&format!("r{}{suffix}", bank + 1)));
        let fields_for_bank = fields(bank);
        let [
            Some(kind),
            Some(decay),
            Some(material),
            Some(bright),
            Some(inharm),
            Some(ratio),
            Some(hit),
            Some(tune),
        ] = fields_for_bank
        else {
            return;
        };
        let mut kind_index = ndms_instruments::units::selection(kind.1 as f32, BANK_TYPES.len());
        ui.horizontal_wrapped(|ui| {
            let title = ui.label("Material type");
            if ComboBox::from_id_salt(("type", bank))
                .width(95.0)
                .truncate()
                .show_index(ui, &mut kind_index, BANK_TYPES.len(), |index| {
                    BANK_TYPES[index]
                })
                .labelled_by(title.id)
                .changed()
            {
                edit(kind, kind_index as f64 / 5.0);
            }
        });
        let title = format!("Partials · {}", BANK_TYPES[kind_index].to_lowercase());
        ui.label(&title);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width().clamp(0.0, 700.0), HEIGHT),
            Sense::click_and_drag(),
        );
        let gesture_hint = "Drag right to spread the partials and up to brighten them";
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &title));
        let response = response
            .on_hover_cursor(egui::CursorIcon::Move)
            .on_hover_text(gesture_hint);
        let key = response.id.with("drag");
        let primary = egui::PointerButton::Primary;
        let graph_available = ui.is_rect_visible(rect) && response.enabled();
        let (cancel, pressed, released, down, origin) = ui.input(|input| {
            let pointer = &input.pointer;
            (
                !input.focused
                    || input.key_pressed(egui::Key::Escape)
                    || (!pointer.has_pointer() && !pointer.primary_released())
                    || !graph_available,
                pointer.primary_pressed(),
                pointer.primary_released(),
                pointer.primary_down(),
                pointer.press_origin(),
            )
        });
        let mut drag = ui
            .data(|data| data.get_temp::<Drag>(key))
            .filter(|drag| drag.stamp == stamp && drag.bank == bank && !cancel);
        if pressed && !cancel {
            drag = origin
                .filter(|pos| response.is_pointer_button_down_on() && rect.contains(*pos))
                .map(|origin| Drag {
                    stamp,
                    bank,
                    origin,
                    size: rect.size().max(Vec2::splat(40.0)),
                    start: [ratio.1, bright.1],
                });
        }
        let base = [kind, decay, material, bright, inharm, ratio, hit, tune].map(|(_, v)| v as f32);
        let mut preview = base;
        let mut preview_active = false;
        if let Some(drag) = drag
            && let Some(pos) = response.interact_pointer_pos()
            && (response.dragged_by(primary) || released && response.drag_stopped_by(primary))
        {
            let delta = (pos - drag.origin) / drag.size;
            let [ratio_value, bright_value] = [
                (drag.start[0] + f64::from(delta.x) * 0.6).clamp(0.0, 1.0),
                (drag.start[1] - f64::from(delta.y) * 0.6).clamp(0.0, 1.0),
            ];
            preview[RATIO] = ratio_value as f32;
            preview[BRIGHT] = bright_value as f32;
            preview_active = true;
            if released {
                edit(ratio, ratio_value);
                edit(bright, bright_value);
            } else {
                child_touch(ui, card, chain, ratio.0, ratio_value);
                child_touch(ui, card, chain, bright.0, bright_value);
            }
        }
        ui.data_mut(|data| {
            if let Some(drag) = drag.filter(|_| down && !released) {
                data.insert_temp(key, drag);
            } else {
                data.remove::<Drag>(key);
            }
        });

        let (scope, rate, _) = live.unwrap_or((&[], 48_000.0, &[]));
        let rate = if rate.is_finite() && rate > 0.0 {
            rate
        } else {
            48_000.0
        };
        let f0 = scope
            .get(2)
            .copied()
            .filter(|f0| f0.is_finite() && *f0 > 0.0)
            .unwrap_or(261.63);
        let mine = (!preview_active)
            .then(|| read_partials(scope, bank))
            .flatten()
            .unwrap_or_else(|| physical_partials(preview));
        let other = second_on.then(|| {
            read_partials(scope, 1 - bank).unwrap_or_else(|| {
                physical_partials(
                    fields(1 - bank).map(|field| field.map_or(0.0, |(_, v)| v as f32)),
                )
            })
        });
        let audible = draw(
            ui,
            rect,
            &mine,
            other.as_ref(),
            (rate * 0.49 / f64::from(f0)) as f32,
            bank == 1 && !second_on,
        );
        ui.label(theme::secondary(format!(
            "{audible} partials · inharm {:.0}%",
            inharm.1 * 100.0
        )));

        ui.push_id((bank, stamp.revision), |ui| {
            let available = ui.available_width();
            let gap = ui.spacing().item_spacing.x;
            let columns = if available >= 248.0 { 2 } else { 1 };
            let cell_width = ((available + gap) / columns as f32 - gap).min(154.0);
            let size = egui::vec2(cell_width, ui.spacing().interact_size.y);
            egui::Grid::new("bank-controls")
                .num_columns(columns)
                .show(ui, |ui| {
                    for (col, (name, param, min, max, unit, decimals)) in [
                        ("Decay", decay, DECAY.0, DECAY.1, "s", 2),
                        ("Material", material, 0.0, 100.0, "%", 0),
                        ("Brightness", bright, 0.0, 100.0, "%", 0),
                        ("Inharmonicity", inharm, 0.0, 100.0, "%", 0),
                        ("Ratio", ratio, 0.5, 1.5, "", 2),
                        ("Hit position", hit, 0.0, 100.0, "%", 0),
                        (
                            "Resonator tune",
                            tune,
                            -TUNE_SEMITONES,
                            TUNE_SEMITONES,
                            "st",
                            1,
                        ),
                        ("Mix 1+2", mix, 0.0, 100.0, "%", 0),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let label = if unit.is_empty() {
                            name.to_owned()
                        } else {
                            format!("{name} ({})", unit)
                        };
                        let normalized = if param == ratio {
                            f64::from(preview[RATIO])
                        } else if param == bright {
                            f64::from(preview[BRIGHT])
                        } else {
                            param.1
                        };
                        let range = max - min;
                        let display = if param == decay {
                            DECAY.display(normalized)
                        } else {
                            min + range * normalized
                        };
                        ui.allocate_ui_with_layout(
                            size,
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                let (changed, _, touch) = mixer::number_response_with_touch(
                                    ui,
                                    display,
                                    min..=max,
                                    0.004 * range,
                                    decimals,
                                    &label,
                                );
                                let normalize = |value: f64| {
                                    if param == decay {
                                        DECAY.normalize(value)
                                    } else {
                                        (value - min) / range
                                    }
                                };
                                let touch = touch.map(|(value, end)| (normalize(value), end));
                                record_touch(ui, card, chain, param.0, touch);
                                if let Some(value) = changed {
                                    edit(param, normalize(value));
                                }
                                ui.add(egui::Label::new(label).truncate());
                            },
                        );
                        if (col + 1) % columns == 0 {
                            ui.end_row();
                        }
                    }
                });
        });
    });
}

fn read_partials(scope: &[f32], bank: usize) -> Option<Partials> {
    let partials = scope_bank(scope, bank)?;
    partials
        .iter()
        .all(|&[ratio, amplitude, ring]| {
            ratio.is_finite()
                && ratio > 0.0
                && amplitude.is_finite()
                && amplitude >= 0.0
                && ring.is_finite()
                && ring > 0.0
        })
        .then_some(partials)
}

fn draw(
    ui: &Ui,
    rect: Rect,
    mine: &Partials,
    other: Option<&Partials>,
    max_ratio: f32,
    dim: bool,
) -> usize {
    let in_band = |ratio| ratio > 0.0 && ratio < max_ratio;
    let peak = |partials: &Partials| partials.iter().map(|mode| mode[1]).fold(1e-9, f32::max);
    let all_peak = peak(mine);
    let audible = mine
        .iter()
        .filter(|&&[ratio, amplitude, _]| in_band(ratio) && amplitude >= 0.02 * all_peak)
        .count();
    let mine_peak = mine
        .iter()
        .filter(|mode| in_band(mode[0]))
        .map(|mode| mode[1])
        .fold(1e-9, f32::max);
    ui.painter().rect(
        rect,
        3,
        theme::WELL,
        Stroke::new(1.0, theme::LINE),
        StrokeKind::Inside,
    );
    let plot = rect.shrink2(egui::vec2(8.0, 12.0));
    if plot.width() <= 0.0 || !ui.is_rect_visible(rect) {
        return audible;
    }
    let painter = ui.painter().with_clip_rect(rect);
    for step in 1..=3 {
        painter.hline(
            rect.x_range(),
            egui::lerp(plot.y_range(), step as f32 * 0.25),
            Stroke::new(1.0, theme::GRID),
        );
    }
    let mut ratios = mine
        .iter()
        .chain(other.into_iter().flatten())
        .map(|mode| mode[0])
        .filter(|&ratio| in_band(ratio));
    let Some(first) = ratios.next() else {
        return audible;
    };
    let (low, high) = ratios.fold((first, first), |(low, high), ratio| {
        (low.min(ratio), high.max(ratio))
    });
    let octaves = (high.log2() - low.log2()).max(3.0);
    let x = |ratio: f32| egui::lerp(plot.x_range(), (ratio.log2() - low.log2()) / octaves);
    let y = |height: f32| plot.bottom() - height * plot.height();
    if let Some(other) = other {
        let max = peak(other);
        for &[ratio, amplitude, _] in other {
            if in_band(ratio) && amplitude >= 0.02 * max {
                let x = x(ratio);
                painter.vline(
                    x,
                    y(amplitude / max)..=plot.bottom(),
                    Stroke::new(1.0, theme::SUBTLE.gamma_multiply(0.4)),
                );
            }
        }
    }
    let ink = if dim { theme::SUBTLE } else { theme::INK };
    let ring0 = mine[0][2].max(1e-3);
    for (index, &[ratio, amplitude, ring]) in mine.iter().enumerate() {
        if in_band(ratio) && amplitude >= 0.02 * mine_peak {
            let x = x(ratio);
            let y = y(amplitude / mine_peak);
            painter.rect_filled(
                Rect::from_min_max(egui::pos2(x - 1.5, y), egui::pos2(x + 1.5, plot.bottom())),
                1,
                ink.gamma_multiply((90.0 + 165.0 * (ring / ring0).min(1.0)) / 255.0),
            );
            if index == 0 {
                painter.circle_filled(egui::pos2(x, y - 3.0), 1.8, ink);
            }
        }
    }
    audible
}
