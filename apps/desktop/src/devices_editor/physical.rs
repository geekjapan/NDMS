// SPDX-License-Identifier: AGPL-3.0-only
// The card, partials view and gestures follow Nota at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use eframe::egui::{self, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use ndms_instruments::physical_partials;
use ndms_instruments::units::{
    physical::{BANK_TYPES, DECAY, NOISE_HZ, Partials, TUNE_SEMITONES, scope_bank},
    selection,
};
use ndms_session::{Command, Stamp};

use crate::theme;

use super::{
    Card, Chain, envelope,
    fields::{BIPOLAR, Fields, PERCENT, Unit, dimmed, row, tabs_with},
    parameters::{Parameter, graph_entry},
};

#[cfg(test)]
mod tests;

pub(super) const KIND: i32 = 2;

const OUTPUT: f32 = 170.0;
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
    (scope, rate): (&[f32], f64),
) {
    let Some(mut fields) = Fields::new(card, chain, params, commands) else {
        return;
    };
    let generation = chain.session.stamp().generation;
    ui.push_id(("physical", generation, card.id), |ui| {
        let width = ui.available_width().min(700.0);
        let sound = |ui: &mut Ui, fields: &mut Fields<'_>| {
            let bank = ui.id().with("bank");
            let bank = ui.data(|data| data.get_temp(bank).unwrap_or_default());
            let tab = tabs_with(ui, &["Exciter", "Resonator"], |ui, tab| {
                ui.label(theme::secondary(summary(fields, tab, bank)));
            });
            if tab == 0 {
                exciter(ui, fields, scope);
            } else {
                resonator(ui, fields, scope, rate);
            }
        };
        if width >= 600.0 {
            ui.horizontal_top(|ui| {
                let gap = ui.spacing().item_spacing.x;
                ui.vertical(|ui| {
                    ui.set_width(width - OUTPUT - gap);
                    sound(ui, &mut fields);
                });
                ui.vertical(|ui| {
                    ui.set_width(OUTPUT);
                    output(ui, &mut fields, scope);
                });
            });
        } else {
            sound(ui, &mut fields);
            ui.separator();
            output(ui, &mut fields, scope);
        }
    });
}

/// What the open tab holds, in a few words.
fn summary(fields: &Fields<'_>, tab: usize, bank: usize) -> String {
    let named = |bank: usize| {
        let kind = selection(
            fields.value(["r1type", "r2type"][bank]) as f32,
            BANK_TYPES.len(),
        );
        BANK_TYPES[kind].to_lowercase()
    };
    if tab == 0 {
        let mut parts = Vec::new();
        for (id, name) in [("malletvol", "mallet"), ("noisevol", "noise")] {
            let level = fields.value(id);
            if level > 0.001 {
                parts.push(format!("{name} {}", PERCENT.format(level)));
            }
        }
        if parts.is_empty() {
            parts.push("no exciter".into());
        }
        parts.push(named(0));
        return parts.join(" → ");
    }
    let structure = match (fields.on("r2on"), fields.on("structure")) {
        (false, _) => "res 1 only",
        (true, false) => "1→2",
        (true, true) => "1+2",
    };
    let decay = fields.value(["r1decay", "r2decay"][bank]);
    let decay = Unit::Seconds(DECAY.0, DECAY.1).format(decay);
    format!("{structure} · {} · decay {decay}", named(bank))
}

fn exciter(ui: &mut Ui, fields: &mut Fields<'_>, scope: &[f32]) {
    ui.label(theme::strong("Mallet", 12.0))
        .on_hover_text("Stiffness sets the contact time; noise and color set the strike's grain");
    row(ui, |ui| {
        fields.number(ui, "malletvol", "Volume", PERCENT);
        fields.number(ui, "malletstiff", "Stiff", PERCENT);
        fields.number(ui, "malletnoise", "Noise", PERCENT);
        fields.number(ui, "malletcolor", "Color", PERCENT);
    });
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("Noise", 12.0));
        fields.chips(ui, "noisetype", "", &["LP", "BP", "HP"]);
        let octaves = (fields.value("noiseenv") - 0.5) * 6.0;
        ui.label(theme::secondary(if octaves.abs() < 0.05 {
            "env → freq off".to_owned()
        } else {
            format!("env → freq {octaves:+.1} oct").replace('-', "−")
        }));
    });
    envelope::show(
        ui,
        fields.card,
        fields.chain,
        fields.params,
        fields.commands,
        scope,
    );
    row(ui, |ui| {
        for (id, caption, unit) in [
            ("noisea", "A", Unit::Seconds(0.001, 2.0)),
            ("noised", "D", Unit::Seconds(0.002, 4.0)),
            ("noises", "S", PERCENT),
            ("noiser", "R", Unit::Seconds(0.002, 5.0)),
            ("noisedcurve", "D curve", BIPOLAR),
            ("noisercurve", "R curve", BIPOLAR),
        ] {
            fields.number(ui, id, caption, unit);
        }
    });
    row(ui, |ui| {
        fields.number(ui, "noisevol", "Volume", PERCENT);
        fields.number(ui, "noiseenv", "Env", BIPOLAR);
        fields.number(ui, "noisefreq", "Freq", Unit::Hertz(NOISE_HZ.0, NOISE_HZ.1));
        fields.number(ui, "noisereso", "Reso", PERCENT);
    });
}

fn output(ui: &mut Ui, fields: &mut Fields<'_>, scope: &[f32]) {
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong(loc("Output"), 12.0));
        fields.chips(ui, "mono", "", &["Poly", "Mono"]);
        if let Some(voices) = scope.first().filter(|_| !fields.on("mono")) {
            ui.label(theme::digits(format!("{voices:.0}/8"), 11.0))
                .on_hover_text(loc("Sounding voices"));
        }
    });
    row(ui, |ui| {
        fields.number(ui, "tune", "Tune", Unit::Range(-24.0, 24.0, "st", 0));
        fields.number(ui, "fine", "Fine", Unit::Range(-100.0, 100.0, "c", 0));
        fields.number(ui, "noteoff", "Note off", PERCENT);
    });
    row(ui, |ui| {
        fields.number(ui, "volume", "Volume", PERCENT);
        fields.number(ui, "pan", "Pan", Unit::Pan);
    });
}

fn resonator(ui: &mut Ui, fields: &mut Fields<'_>, scope: &[f32], rate: f64) {
    let key = ui.id().with("bank");
    let mut bank = ui.data(|data| data.get_temp::<usize>(key).unwrap_or_default());
    let second_on = fields.on("r2on");
    ui.horizontal_wrapped(|ui| {
        for (index, name) in ["Resonator 1", "Resonator 2"].into_iter().enumerate() {
            ui.selectable_value(&mut bank, index, name)
                .on_hover_text("Which resonator the controls below set");
        }
        if bank == 1 {
            fields.toggle(ui, "r2on", "Resonator 2 on");
        }
    });
    ui.data_mut(|data| data.insert_temp(key, bank));
    let ids = |bank: usize| BANK_FIELDS.map(|suffix| format!("r{}{suffix}", bank + 1));
    let own = ids(bank);
    row(ui, |ui| {
        dimmed(ui, bank == 1 && !second_on, |ui| {
            fields.menu(ui, &own[0], "Material type", &BANK_TYPES);
        });
        dimmed(ui, !second_on, |ui| {
            ui.label(theme::secondary("Structure"));
            fields.chips(ui, "structure", "", &["1→2", "1+2"]);
        });
    });

    let preview = partials(ui, fields, (scope, rate), bank, [0, 1].map(ids));
    let shown = |slot: usize| f64::from(preview[slot]);
    let percent = |slot| (slot, PERCENT);
    ui.push_id(bank, |ui| {
        row(ui, |ui| {
            dimmed(ui, bank == 1 && !second_on, |ui| {
                for (caption, (slot, unit)) in [
                    ("Decay", (1, Unit::Seconds(DECAY.0, DECAY.1))),
                    ("Material", percent(2)),
                    ("Bright", percent(BRIGHT)),
                    ("Inharm", percent(4)),
                    ("Ratio", (RATIO, Unit::Range(0.5, 1.5, "", 2))),
                    ("Hit", percent(6)),
                    (
                        "Tune",
                        (7, Unit::Range(-TUNE_SEMITONES, TUNE_SEMITONES, "st", 1)),
                    ),
                ] {
                    fields.number_showing(ui, &own[slot], caption, unit, shown(slot));
                }
            });
            dimmed(ui, !second_on, |ui| {
                fields.number(ui, "resmix", "Mix 1+2", Unit::Mix);
            });
        });
    });
}

/// Draws the partials and returns the bank's values, moved by a drag in progress.
fn partials(
    ui: &mut Ui,
    fields: &mut Fields<'_>,
    (scope, rate): (&[f32], f64),
    bank: usize,
    ids: [[String; 8]; 2],
) -> [f32; 8] {
    let stamp = fields.chain.session.stamp();
    let second_on = fields.on("r2on");
    let [first, second] = &ids;
    let (own, behind) = if bank == 0 {
        (first, second)
    } else {
        (second, first)
    };
    let values = |ids: &[String; 8]| std::array::from_fn(|i| fields.value(&ids[i]) as f32);
    let mut preview: [f32; 8] = values(own);
    let kind = selection(preview[0], BANK_TYPES.len());
    let title = format!("Partials · {}", BANK_TYPES[kind].to_lowercase());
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
    let axes = [RATIO, BRIGHT].map(|slot| fields.parameter(&own[slot]));
    if pressed && !cancel {
        drag = origin
            .filter(|pos| response.is_pointer_button_down_on() && rect.contains(*pos))
            .map(|origin| Drag {
                stamp,
                bank,
                origin,
                size: rect.size().max(Vec2::splat(40.0)),
                start: axes.map(|axis| axis.map_or(0.0, |(_, value)| value)),
            });
    }
    let mut preview_active = false;
    if let Some(drag) = drag
        && let [Some(ratio), Some(bright)] = axes
        && let Some(pos) = response.interact_pointer_pos()
        && (response.dragged_by(primary) || released && response.drag_stopped_by(primary))
    {
        let delta = (pos - drag.origin) / drag.size;
        let moved = [
            (drag.start[0] + f64::from(delta.x) * 0.6).clamp(0.0, 1.0),
            (drag.start[1] - f64::from(delta.y) * 0.6).clamp(0.0, 1.0),
        ];
        let owner = (fields.card, fields.chain);
        let edits = graph_entry::pad_drag(ui, &response, owner, [ratio, bright], moved, released);
        for ((slot, value), edit) in [RATIO, BRIGHT].into_iter().zip(moved).zip(edits) {
            preview[slot] = value as f32;
            if let Some(value) = edit {
                fields.commit(&own[slot], value);
            }
        }
        preview_active = true;
    }
    ui.data_mut(|data| {
        if let Some(drag) = drag.filter(|_| down && !released) {
            data.insert_temp(key, drag);
        } else {
            data.remove::<Drag>(key);
        }
    });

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
            physical_partials(std::array::from_fn(|i| fields.value(&behind[i]) as f32))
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
        preview[4] * 100.0
    )));
    preview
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
        theme::color(theme::WELL),
        Stroke::new(1.0, theme::role("GraphBorder")),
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
            Stroke::new(1.0, theme::role("VizGrid")),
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
                    Stroke::new(1.0, theme::color(theme::SUBTLE).gamma_multiply(0.4)),
                );
            }
        }
    }
    // PhysicalViews.cs:84
    let ink = theme::role(if dim { "TextDisabled" } else { "VizInk" });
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
