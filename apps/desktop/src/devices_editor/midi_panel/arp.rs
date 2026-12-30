// SPDX-License-Identifier: AGPL-3.0-only
// Arp pattern and Groove editor follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{self, Rect, Sense, Stroke, StrokeKind, Ui, pos2};
use ndms_engine::MidiEffectObserver;
use ndms_session::Stamp;

use super::{Panel, graphs, pitch};
use crate::devices_editor::parameters::{child_touch, cv_control, record_touch};

const LANES: &[&str] = &["Velocity", "Length", "Chance", "Ratchet", "Transpose"];
const RATES: &[&str] = &["1/1", "1/2", "1/4", "1/8", "1/8T", "1/16", "1/16T", "1/32"];

#[derive(Clone)]
struct GrooveDrag {
    stamp: Stamp,
    lane: usize,
    origin: (usize, f32),
    last: (usize, f32),
    values: [Option<f32>; 16],
}

pub(super) fn show(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    live: Option<&MidiEffectObserver>,
    stamp: Stamp,
) {
    panel.choice(
        ui,
        6,
        "Order",
        &[
            "Up",
            "Down",
            "Up · Down",
            "Converge",
            "As played",
            "Chord",
            "Random",
            "Down · Up",
            "Diverge",
        ],
    );
    let (mut groove, mut lane, mut step) = ui
        .data(|data| data.get_temp::<(bool, usize, usize)>(ui.id()))
        .unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut groove, false, loc("Pattern"));
        ui.selectable_value(&mut groove, true, "Groove");
    });
    if groove {
        ui.horizontal(|ui| {
            let label = ui.label(loc("Lane"));
            egui::ComboBox::from_id_salt("groove-lane")
                .width(ui.available_width().min(92.0))
                .truncate()
                .show_index(ui, &mut lane, LANES.len(), |i| LANES[i])
                .labelled_by(label.id);
        });
    }
    let steps = panel.i(11).clamp(1, 16) as usize;
    step = step.min(steps - 1);
    if groove {
        draw_groove(ui, panel, stamp, steps, lane, &mut step);
    } else {
        draw_pattern(ui, panel, steps);
    }
    ui.data_mut(|data| data.insert_temp(ui.id(), (groove, lane, step)));

    panel.choice(ui, 1, "Clock", &["Free", "Sync"]);
    if panel.on(1) {
        panel.choice(ui, 0, "Rate", RATES);
    } else {
        let original = (1000.0 / f64::from(panel.p(2).clamp(0.1, 50.0))).clamp(20.0, 1000.0);
        let rate = loc("Rate");
        ui.push_id(2, |ui| {
            ui.horizontal(|ui| {
                let (changed, response, touch) = crate::mixer::number_response_with_unit(
                    ui,
                    original,
                    20.0..=1000.0,
                    2.0,
                    0,
                    rate,
                    Some("ms"),
                );
                panel.automation(ui, &response, 2);
                let to_hz = |ms: f64| (1000.0 / ms.round().clamp(20.0, 1000.0)) as f32;
                record_touch(
                    ui,
                    panel.card,
                    panel.chain,
                    2,
                    touch.map(|(ms, released)| (f64::from(to_hz(ms)), released)),
                );
                let text = format!("{rate} · ms");
                let label = ui.add(egui::Label::new(text).truncate());
                cv_control(ui, &label, 2);
                if let Some(ms) = changed {
                    panel.set(2, to_hz(ms));
                }
            })
        });
    }
    panel.number(ui, 3, "Gate", 100.0, "%", 0);
    // At its end, the off-beat is late by half a step (ArpMidiBody.cs 289 and 337).
    panel.number(ui, 7, "Swing", 50.0, "%", 0);
    let octaves = panel.i(4);
    ui.horizontal(|ui| {
        for choice in 1..=4 {
            let response = ui.selectable_label(octaves == choice, choice.to_string());
            panel.automation(ui, &response, 4);
            if response.clicked() {
                panel.set(4, choice as f32);
            }
        }
        let label = ui.add(egui::Label::new(loc("Octaves")).truncate());
        cv_control(ui, &label, 4);
    });
    panel.toggle(ui, 8, "Hold");
    if ui
        .add_enabled(live.is_some(), egui::Button::new(loc("Restart")))
        .on_disabled_hover_text(loc(
            "Available when the device has a current playback graph",
        ))
        .clicked()
        && let Some(observer) = live
    {
        observer.command(1);
    }
    if !panel.mini {
        panel.choice(
            ui,
            5,
            "Octave order",
            &["Up", "Down", "Up · Down", "Random"],
        );
        panel.choice(ui, 9, "Retrigger", &["Off", "Note", "Beat"]);
        panel.choice(
            ui,
            12,
            "Loop direction",
            &["Forward", "Backward", "Ping-pong", "Random"],
        );
        panel.number(ui, 10, "Transpose", 1.0, " st", 0);
        panel.number(ui, 11, "Steps", 1.0, "", 0);
        panel.number(ui, 125, "Velocity amount", 100.0, "%", 0);
    }
}

fn draw_groove(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    stamp: Stamp,
    steps: usize,
    lane: usize,
    step: &mut usize,
) {
    let base = 13 + lane * 16;
    let (lo, hi) = match lane {
        0 => (1.0 / 127.0, 1.0),
        1 => (0.05, 1.0),
        2 => (0.0, 1.0),
        3 => (1.0, 4.0),
        _ => (-12.0, 12.0),
    };
    let accent = panel.accent(ui);
    let (response, painter) = graphs::plot(
        ui,
        if panel.mini { 68.0 } else { 116.0 },
        Sense::click_and_drag(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Other,
            true,
            format!("Draw {} values across steps", LANES[lane]),
        )
    });
    let well = response.rect.shrink(2.0);
    let id = response.id.with("drag");
    let mut draft = ui
        .data_mut(|data| data.remove_temp::<Option<GrooveDrag>>(id).flatten())
        .filter(|draft| draft.lane == lane && draft.stamp == stamp);
    let at = |point: egui::Pos2| {
        let x = ((point.x - well.left()) / well.width().max(1.0)).clamp(0.0, 0.99999);
        let y = ((well.bottom() - point.y) / well.height().max(1.0)).clamp(0.0, 1.0);
        ((x * steps as f32) as usize, lo + (hi - lo) * y)
    };
    let quantize = |v: f32| match lane {
        0 => (v * 127.0).round() / 127.0,
        1 | 2 => (v * 100.0).round() / 100.0,
        _ => v.round(),
    };
    if response.drag_started()
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
    {
        let origin = at(origin);
        let mut values = [None; 16];
        values[origin.0] = Some(quantize(origin.1));
        draft = Some(GrooveDrag {
            stamp,
            lane,
            origin,
            last: origin,
            values,
        });
    }
    if let Some(pos) = response.interact_pointer_pos()
        && (response.dragged() || response.drag_stopped() || response.clicked())
    {
        let (current, value) = at(pos);
        *step = current;
        if let Some(edit) = &mut draft {
            let alt = ui.input(|input| input.modifiers.alt);
            let (from, previous) = if alt { edit.origin } else { edit.last };
            if alt {
                edit.values.fill(None);
            }
            for target in from.min(current)..=from.max(current) {
                let part = if current == from {
                    1.0
                } else {
                    (target as f32 - from as f32) / (current as f32 - from as f32)
                };
                edit.values[target] = Some(quantize(previous + (value - previous) * part));
            }
            edit.last = (current, value);
        } else if response.clicked() {
            panel.set(base + current, quantize(value));
        }
    }
    if response.drag_stopped()
        && let Some(edit) = draft.take()
    {
        for (step, value) in edit.values.into_iter().enumerate() {
            if let Some(value) = value {
                panel.set(base + step, value);
            }
        }
    }
    for (step, value) in draft.iter().flat_map(|edit| edit.values.iter().enumerate()) {
        if let Some(value) = *value {
            child_touch(ui, panel.card, panel.chain, base + step, value.into());
        }
    }
    let width = well.width() / steps as f32;
    let active = active_step(panel);
    let y =
        |value: f32| well.bottom() - (value - lo).clamp(0.0, hi - lo) / (hi - lo) * well.height();
    let baseline = if lane == 4 { y(0.0) } else { well.bottom() };
    for i in 0..steps {
        let x = well.left() + i as f32 * width;
        let value = draft
            .as_ref()
            .and_then(|drag| drag.values[i])
            .unwrap_or(panel.p(base + i));
        if Some(i) == active {
            painter.rect_filled(
                Rect::from_min_size(pos2(x, well.top()), egui::vec2(width, well.height())),
                0.0,
                accent.gamma_multiply(0.22),
            );
        }
        painter.rect_filled(
            Rect::from_two_pos(
                pos2(x + width * 0.12, y(value)),
                pos2(x + width * 0.88, baseline),
            ),
            1.0,
            if panel.on(93 + i) {
                accent
            } else {
                accent.gamma_multiply(0.27)
            },
        );
    }
    if let Some(edit) = draft
        && response.dragged()
    {
        ui.data_mut(|data| data.insert_temp(id, Some(edit)));
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(loc("Step"));
        for i in 0..steps {
            if ui
                .selectable_label(*step == i, (i + 1).to_string())
                .clicked()
            {
                *step = i;
            }
        }
    });
    let (scale, suffix) = match lane {
        0 => (127.0, ""),
        1 | 2 => (100.0, "%"),
        3 => (1.0, "×"),
        _ => (1.0, " st"),
    };
    panel.number(
        ui,
        base + *step,
        &format!("{} · step {}", LANES[lane], *step + 1),
        scale,
        suffix,
        0,
    );
    panel.toggle(ui, 93 + *step, &format!("Step {} enabled", *step + 1));
    if !panel.mini {
        panel.number(
            ui,
            109 + *step,
            &format!("CC · step {}", *step + 1),
            1.0,
            "",
            0,
        );
    }
}

fn active_step(panel: &Panel<'_>) -> Option<usize> {
    (panel.scope.len() >= 4 && panel.scope[2] > 0.0 && panel.scope[0] >= 0.0)
        .then(|| panel.scope[0] as usize)
}

fn draw_pattern(ui: &mut Ui, panel: &Panel<'_>, steps: usize) {
    let live = panel.scope.len() > 4;
    let held = if live {
        panel.scope[4..].iter().map(|&p| p as i32).collect()
    } else {
        vec![48, 52, 55, 59]
    };
    let mut columns = vec![Vec::new(); steps];
    let active = active_step(panel);
    let current = active.map_or(0, |_| panel.scope[1] as i64);
    let start = current - current.rem_euclid(steps as i64);
    for k in start..start + steps as i64 {
        let slot = loop_slot(k, steps, panel.i(12));
        columns[slot] = pattern_notes(panel, &held, k, slot);
    }
    if let Some(slot) = active.filter(|&slot| slot < steps) {
        columns[slot] = pattern_notes(panel, &held, current, slot);
    }
    ui.label(if live {
        "Pattern · played notes"
    } else {
        "Pattern · preview chord"
    });
    let octs = panel.i(4).clamp(1, 8) as usize;
    let cycle = pattern_cycle_len(panel, held.len(), octs);
    if !panel.mini {
        let tr = crate::settings::Translation::shared(ui.ctx());
        ui.small(tr.format(
            "{0} notes · {1} oct · cycle {2} steps",
            &[
                &held.len().to_string(),
                &octs.to_string(),
                &cycle.to_string(),
            ],
        ));
    }
    let accent = panel.accent(ui);
    let line = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let (response, painter) =
        graphs::plot(ui, if panel.mini { 76.0 } else { 124.0 }, Sense::hover());
    let full = response.rect.shrink(3.0);
    let gutter = if panel.mini { 0.0 } else { 28.0 };
    let r = Rect::from_min_max(
        pos2((full.left() + gutter).min(full.right() - 1.0), full.top()),
        full.right_bottom(),
    );
    let root_pc = held.iter().copied().min().unwrap_or(48).rem_euclid(12);
    let mut rows: Vec<i32> = (0..octs)
        .flat_map(|o| held.iter().map(move |&p| p + 12 * o as i32))
        .chain(columns.iter().flatten().copied())
        .filter(|p| (0..128).contains(p))
        .collect();
    rows.sort_unstable();
    rows.dedup();
    rows.reverse();
    if rows.is_empty() {
        rows.push(60);
    }
    let height = r.height() / rows.len() as f32;
    let width = r.width() / steps as f32;
    let stripe = ui.visuals().faint_bg_color;
    for (row_index, &p) in rows.iter().enumerate() {
        let is_root = p.rem_euclid(12) == root_pc;
        let top = r.top() + row_index as f32 * height;
        if is_root {
            painter.rect_filled(
                Rect::from_min_size(pos2(r.left(), top), egui::vec2(r.width(), height)),
                0.0,
                stripe,
            );
        }
        if !panel.mini && (rows.len() <= 8 || is_root) {
            let ink = if is_root {
                ui.visuals().text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            painter.text(
                pos2(r.left() - 4.0, top + height * 0.5),
                egui::Align2::RIGHT_CENTER,
                pitch(p),
                egui::FontId::proportional(9.0),
                ink,
            );
        }
    }
    for (i, notes) in columns.iter().enumerate() {
        let left = r.left() + i as f32 * width;
        let swing = if i % 2 == 1 {
            panel.p(7) * width * 0.5
        } else {
            0.0
        };
        let now = Some(i) == active;
        painter.line_segment(
            [pos2(left, r.top()), pos2(left, r.bottom())],
            Stroke::new(1.0, line),
        );
        if now {
            painter.rect_filled(
                Rect::from_min_size(pos2(left, r.top()), egui::vec2(width, r.height())),
                0.0,
                accent.gamma_multiply(0.22),
            );
        }
        let ratchets = panel.i(61 + i).clamp(1, 8);
        let sub = width / ratchets as f32;
        let length = sub * panel.p(3) * panel.p(29 + i).max(0.05);
        for &p in notes {
            let Some(row_index) = rows.iter().position(|&row| row == p) else {
                continue;
            };
            let y = r.top() + (row_index as f32 + 0.1) * height;
            let color = if now {
                accent
            } else {
                accent.gamma_multiply(0.68)
            };
            for k in 0..ratchets {
                let start = left + swing + k as f32 * sub;
                let extent =
                    Rect::from_min_size(pos2(start, y), egui::vec2(length.max(1.0), height * 0.8));
                if panel.on(93 + i) && panel.p(45 + i) > 0.0 {
                    painter.rect_filled(extent, 1.0, color);
                } else {
                    painter.rect_stroke(extent, 1.0, Stroke::new(1.0, color), StrokeKind::Inside);
                }
            }
        }
    }
    if let Some(pointer) = response.hover_pos()
        && pointer.x >= r.left()
    {
        let slot = (((pointer.x - r.left()) / width) as usize).min(steps - 1);
        if !columns[slot].is_empty() {
            let title = columns[slot]
                .iter()
                .map(|&p| pitch(p))
                .collect::<Vec<_>>()
                .join(", ");
            response.on_hover_text(format!("Step {} · {title}", slot + 1));
        }
    }
}

fn pattern_cycle_len(panel: &Panel<'_>, held: usize, octaves: usize) -> usize {
    let mode = panel.i(5);
    let order = panel.i(6);
    let passes = match mode {
        2 if octaves >= 2 => 2 * octaves - 2,
        3 => 1,
        _ => octaves,
    };
    let range = (held * passes).min(256);
    if matches!(order, 2 | 7) {
        (2 * range).saturating_sub(2).clamp(1, 256)
    } else {
        range.max(1)
    }
}

fn loop_slot(k: i64, len: usize, mode: i32) -> usize {
    let k = k as usize;
    match mode {
        1 => len - 1 - k % len,
        2 => {
            let period = (2 * len - 2).max(1);
            let slot = k % period;
            slot.min(period - slot)
        }
        3 => (random(k as i64, 3) * len as f32) as usize,
        _ => k % len,
    }
}

fn pattern_notes(panel: &Panel<'_>, held: &[i32], k: i64, slot: usize) -> Vec<i32> {
    let order = panel.i(6);
    let mut keys = held.to_vec();
    if order != 4 {
        keys.sort_unstable();
    }
    let octaves = panel.i(4).clamp(1, 8) as usize;
    let mode = panel.i(5);
    let passes = match mode {
        2 if octaves >= 2 => 2 * octaves - 2,
        3 => 1,
        _ => octaves,
    };
    let range = (keys.len() * passes).min(256);
    let count = if matches!(order, 2 | 7) {
        (2 * range).saturating_sub(2).clamp(1, 256)
    } else {
        range
    };
    let octave_offset = if mode == 3 {
        12 * (random(k, 5) * octaves as f32) as i32
    } else {
        0
    };
    let index = if order == 6 {
        (random(k, 7) * count as f32) as usize
    } else {
        k as usize % count
    };
    let selected = if order == 5 {
        0..count
    } else {
        index..index + 1
    };
    let transpose = (panel.p(10) + panel.p(77 + slot)).round() as i32;
    selected
        .map(|i| {
            let i = match order {
                1 => range - 1 - i,
                2 if i >= range => 2 * range - 2 - i,
                7 if i < range => range - 1 - i,
                7 => i - range + 1,
                3 | 8 => {
                    let step = if order == 8 { range - 1 - i } else { i };
                    if step % 2 == 0 {
                        step / 2
                    } else {
                        range - 1 - step / 2
                    }
                }
                _ => i,
            };
            let octave = i / keys.len();
            let octave = match mode {
                1 => octaves - 1 - octave,
                2 if octave >= octaves => 2 * octaves - 2 - octave,
                _ => octave,
            };
            keys[i % keys.len()] + 12 * octave as i32 + octave_offset + transpose
        })
        .filter(|p| (0..128).contains(p))
        .collect()
}

pub(super) fn random(step: i64, salt: u32) -> f32 {
    let mut value = (step as u32)
        .wrapping_mul(2654435761)
        .wrapping_add(salt.wrapping_mul(40503));
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb352d);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846ca68b);
    value ^= value >> 16;
    (value & 0xffffff) as f32 / 16_777_216.0
}
