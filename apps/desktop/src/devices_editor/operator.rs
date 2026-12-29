// SPDX-License-Identifier: AGPL-3.0-only
// Operator routing follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{self, Align2, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};
use ndms_session::{Command, Stamp};

use super::{Card, Chain, filter_graph, parameters::Parameter};
use crate::{mixer, theme};

#[cfg(test)]
mod tests;

const OUT: usize = 4;
const NAMES: [&str; OUT] = ["A", "B", "C", "D"];
const ALGORITHMS: [([usize; OUT], &str); 11] = [
    ([1, 2, 3, OUT], "A→B→C→D · single chain"),
    ([2, 2, 3, OUT], "A·B→C→D · dual stack"),
    ([1, 3, 3, OUT], "A→B→D, C→D · two mods"),
    ([1, 3, OUT, OUT], "A→B→D · bell"),
    ([3, 3, 3, OUT], "A·B·C→D · triple mod"),
    ([1, OUT, 3, OUT], "A→B, C→D · two voices"),
    ([3, OUT, OUT, OUT], "A→D · additive + mod"),
    ([1, 2, OUT, OUT], "A→B→C · bright"),
    ([OUT, 3, OUT, OUT], "B→D · stacked carriers"),
    ([2, OUT, OUT, OUT], "A→C · additive"),
    ([OUT, OUT, OUT, OUT], "all parallel · organ"),
];

#[derive(Clone, Copy)]
struct Drag {
    stamp: Stamp,
    algorithm: usize,
    source: usize,
    frame: u64,
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Option<(&[f32], f64, &[f32])>,
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS.iter().find(|r| r.kind == 9) else {
        return;
    };
    let parameter = |id: &str| {
        let index = registration.parameters.iter().position(|p| p.id == id)?;
        Some((index, params.get(index)?.value()))
    };
    let Some((index, value)) = parameter("algo") else {
        return;
    };
    let maximum = (ALGORITHMS.len() - 1) as f64;
    let algorithm = (value.clamp(0.0, 1.0) * maximum).round() as usize;
    let stamp = chain.session.stamp();
    let edit = |index, value| Command::SetDeviceParameter {
        device: card.id,
        index,
        value,
    };
    ui.push_id(("operator", card.id, stamp.generation), |ui| {
        let key = ui.id().with("filter-tab");
        let gesture = ui.id().with("routing-drag");
        let mut filter = ui.data(|data| data.get_temp::<bool>(key).unwrap_or_default());
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut filter, false, "Algorithm");
            ui.selectable_value(&mut filter, true, "Filter · Amp");
        });
        ui.data_mut(|data| data.insert_temp(key, filter));
        if filter {
            ui.data_mut(|data| data.remove::<Drag>(gesture));
            let spectrum = live.map(|(_, rate, audio)| (rate, audio));
            if spectrum.is_some_and(|(_, audio)| audio.len() >= filter_graph::SPECTRUM_SAMPLES) {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(32));
            }
            filter_graph::show(ui, card, chain, params, commands, spectrum);
            return;
        }

        let mut picked = None;
        let tile_width = ui.available_width().clamp(1.0, 34.0);
        ui.horizontal_wrapped(|ui| {
            for (choice, &(_, description)) in ALGORITHMS.iter().enumerate() {
                if algorithm_tile(ui, tile_width, choice, choice == algorithm, description) {
                    picked = Some(choice);
                }
            }
        });
        if let Some((feedback_index, feedback)) = parameter("feedback") {
            ui.horizontal_wrapped(|ui| {
                ui.label("Feedback");
                let (value, response, touch) = mixer::number_response_with_touch(
                    ui,
                    feedback,
                    0.0..=1.0,
                    0.004,
                    3,
                    "Feedback",
                );
                super::parameters::record_touch(ui, card, chain, feedback_index, touch);
                super::parameters::instrument_control(ui, &response, card, chain, feedback_index);
                if let Some(value) = value {
                    commands.push(edit(feedback_index, value));
                }
            });
        }
        ui.label("Routing")
            .on_hover_text("Drag an operator onto another operator or out");
        let rerouted = routing(ui, algorithm, stamp, gesture);
        if let Some(next) = picked.or(rerouted).filter(|&next| next != algorithm) {
            commands.push(edit(index, next as f64 / maximum));
        }
    });
}

fn centers(area: Rect, targets: [usize; OUT]) -> [Pos2; OUT] {
    let mut levels = [0; OUT];
    for (source, &target) in targets.iter().enumerate().rev() {
        if target != OUT {
            levels[source] = levels[target] + 1;
        }
    }
    let depth = levels.into_iter().max().unwrap_or(0);
    std::array::from_fn(|source| {
        let level = levels[source];
        let count = levels.iter().filter(|&&other| other == level).count();
        let index = levels[..source]
            .iter()
            .filter(|&&other| other == level)
            .count();
        let x = if count == 1 {
            area.center().x
        } else {
            area.left() + area.width() * index as f32 / (count - 1) as f32
        };
        let y = area.bottom() - area.height() * level as f32 / depth.max(1) as f32;
        egui::pos2(x, y)
    })
}

fn connections(
    painter: &egui::Painter,
    centers: [Pos2; OUT],
    targets: [usize; OUT],
    out_y: Option<f32>,
) {
    let carrier = Stroke::new(1.2, theme::color(theme::INK));
    let modulator = Stroke::new(1.2, theme::color(theme::MUTED));
    for (source, target) in targets.into_iter().enumerate() {
        let from = centers[source];
        if target < OUT {
            painter.line_segment([from, centers[target]], modulator);
        } else if let Some(y) = out_y {
            painter.line_segment([from, egui::pos2(from.x, y)], carrier);
        }
    }
}

fn algorithm_tile(
    ui: &mut Ui,
    width: f32,
    index: usize,
    selected: bool,
    description: &str,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 43.0), Sense::click());
    let label = format!("Algorithm {} · {description}", index + 1);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::RadioButton,
            ui.is_enabled(),
            selected,
            &label,
        )
    });
    let painter = ui.painter().with_clip_rect(rect);
    let border = if selected {
        Stroke::new(1.0, theme::color(theme::AMBER))
    } else {
        ui.style().interact(&response).bg_stroke
    };
    painter.rect(
        rect,
        3,
        theme::color(if selected {
            theme::SELECTED
        } else {
            theme::WELL
        }),
        border,
        StrokeKind::Inside,
    );
    painter.text(
        rect.center_top() + egui::vec2(0.0, 2.0),
        Align2::CENTER_TOP,
        index + 1,
        theme::numeric(10.0),
        theme::color(theme::INK),
    );

    let targets = ALGORITHMS[index].0;
    let area = Rect::from_min_max(
        rect.min + egui::vec2(6.0, 17.0),
        rect.max - egui::vec2(6.0, 5.0),
    );
    let centers = centers(area, targets);
    connections(&painter, centers, targets, None);
    for (center, target) in centers.into_iter().zip(targets) {
        let tint = if target == OUT {
            theme::INK
        } else {
            theme::MUTED
        };
        painter.rect(
            Rect::from_center_size(center, egui::vec2(4.0, 4.0)),
            1,
            theme::color(theme::WELL),
            Stroke::new(1.0, theme::color(tint)),
            StrokeKind::Inside,
        );
    }
    response.on_hover_text(label).clicked()
}

fn routing(ui: &mut Ui, algorithm: usize, stamp: Stamp, gesture: egui::Id) -> Option<usize> {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(1.0), 110.0),
        Sense::click_and_drag(),
    );
    if !ui.is_rect_visible(rect) || rect.width() < 24.0 {
        ui.data_mut(|data| data.remove::<Drag>(gesture));
        return None;
    }
    let (targets, description) = ALGORITHMS[algorithm];
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Other,
            ui.is_enabled(),
            format!("Routing · {description}"),
        )
    });
    let size = egui::vec2(((rect.width() - 12.0) / 4.5).clamp(1.0, 38.0), 15.0);
    let area = Rect::from_min_max(
        rect.min + egui::vec2(6.0 + size.x / 2.0, 11.0),
        rect.max - egui::vec2(6.0 + size.x / 2.0, 31.0),
    );
    let mut centers = centers(area, targets);
    let boxes = centers.map(|center| Rect::from_center_size(center, size));
    let drop_area = rect.intersect(ui.clip_rect());
    let out = rect.bottom() - 6.0;
    let primary = egui::PointerButton::Primary;
    let frame = ui.ctx().cumulative_frame_nr();
    let (press, cancelled, pointer_present) = ui.input(|input| {
        (
            input
                .pointer
                .primary_pressed()
                .then(|| input.pointer.press_origin())
                .flatten(),
            input.key_pressed(egui::Key::Escape) || !input.focused,
            input.pointer.latest_pos().is_some(),
        )
    });
    let mut drag = ui
        .data(|data| data.get_temp::<Drag>(gesture))
        .filter(|drag| {
            drag.stamp == stamp && drag.algorithm == algorithm && frame <= drag.frame + 1
        });
    let mut picked = None;
    if cancelled || !pointer_present {
        drag = None;
    } else {
        let pointer = response.interact_pointer_pos();
        if let Some(origin) = press.filter(|_| response.is_pointer_button_down_on()) {
            drag = drop_area
                .contains(origin)
                .then(|| boxes.iter().position(|rect| rect.contains(origin)))
                .flatten()
                .map(|source| Drag {
                    stamp,
                    algorithm,
                    source,
                    frame,
                });
        }
        if let Some(active) = &mut drag {
            active.frame = frame;
            if response.drag_stopped_by(primary) {
                if let Some(pos) = pointer.filter(|pos| drop_area.contains(*pos)) {
                    let destination = boxes
                        .iter()
                        .position(|rect| rect.contains(pos))
                        .or_else(|| (pos.y > rect.top() + rect.height() * 0.78).then_some(OUT));
                    if let Some(destination) = destination {
                        picked = reroute(algorithm, active.source, destination);
                    }
                }
            } else if response.dragged_by(primary)
                && let Some(pos) = pointer
            {
                centers[active.source] = pos.clamp(rect.min, rect.max);
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if !response.is_pointer_button_down_on() {
                drag = None;
            }
        }
    }
    ui.data_mut(|data| {
        if let Some(active) = drag {
            data.insert_temp(gesture, active);
        } else {
            data.remove::<Drag>(gesture);
        }
    });

    let painter = ui.painter().with_clip_rect(rect);
    let ink = theme::color(theme::INK);
    let muted = theme::color(theme::MUTED);
    let well = theme::color(theme::WELL);
    painter.rect(
        rect,
        3,
        well,
        Stroke::new(1.0, theme::color(theme::LINE)),
        StrokeKind::Inside,
    );
    connections(&painter, centers, targets, Some(out));
    painter.hline(
        rect.left() + 6.0..=rect.right() - 6.0,
        out,
        Stroke::new(1.2, ink),
    );
    painter.text(
        egui::pos2(rect.right() - 8.0, out - 1.0),
        Align2::RIGHT_BOTTOM,
        "out",
        theme::numeric(10.0),
        muted,
    );
    for (source, center) in centers.into_iter().enumerate() {
        let color = if targets[source] == OUT { ink } else { muted };
        let border = if drag.is_some_and(|active| active.source == source) {
            theme::color(theme::AMBER)
        } else {
            color
        };
        painter.rect(
            Rect::from_center_size(center, size),
            2,
            well,
            Stroke::new(1.2, border),
            StrokeKind::Inside,
        );
        painter.text(
            center,
            Align2::CENTER_CENTER,
            NAMES[source],
            theme::readable(11.0),
            color,
        );
    }
    picked
}

fn reroute(algorithm: usize, source: usize, target: usize) -> Option<usize> {
    if target <= source {
        return None;
    }
    let mut requested = ALGORITHMS[algorithm].0;
    requested[source] = target;
    let score = |targets: [usize; OUT]| {
        requested
            .iter()
            .zip(targets)
            .filter(|&(wanted, actual)| *wanted == actual)
            .count()
    };
    // Nota breaks ties by the first matching algorithm in the picker.
    let (index, matches) = ALGORITHMS
        .iter()
        .enumerate()
        .map(|(index, &(targets, _))| (index, score(targets)))
        .max_by_key(|&(index, matches)| (matches, std::cmp::Reverse(index)))?;
    (index != algorithm && matches >= 3).then_some(index)
}
