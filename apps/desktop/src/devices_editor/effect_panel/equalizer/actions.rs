// SPDX-License-Identifier: AGPL-3.0-only
// Band actions follow Nota EqActions, Eq8Views and DynamicEqCurve at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::settings::loc;

pub(super) enum Action {
    Set(usize, f64),
    Shape(usize),
    Mode(usize),
    Split(usize, usize),
    Reset,
}

pub(super) fn signed_range(db: f64, mode: usize) -> f64 {
    let size = if db.abs() < 0.05 { 6. } else { db.abs() };
    if mode == 1 { -size } else { size }
}

impl Action {
    pub(super) fn apply(self, panel: &mut Panel<'_>, layout: Layout, b: usize) {
        let base = b * layout.stride;
        match self {
            Self::Set(index, value) => panel.set(index, value),
            Self::Shape(shape) => {
                let edited = Band {
                    shape,
                    ..Band::read(panel, layout, b)
                };
                panel.set(base + 1, shape as f64);
                if layout.is_dynamic() && !edited.has_gain() {
                    panel.set(base + 5, 0.);
                }
                let slopes = edited.slope_choices();
                if !slopes.is_empty() && !slopes.contains(&edited.slope) {
                    panel.set(layout.slope + b, 0.);
                }
            }
            Self::Mode(mode) => {
                let db = panel.value(base + 7);
                panel.set(base + 5, mode as f64);
                if mode != 0 {
                    panel.set(base + 7, signed_range(db, mode));
                }
            }
            Self::Split(dst, first) => {
                for field in 0..layout.stride {
                    panel.set(dst * layout.stride + field, panel.value(base + field));
                }
                panel.set(layout.slope + dst, panel.value(layout.slope + b));
                if layout.is_dynamic() {
                    for bank in [84, 109, 117] {
                        panel.set(bank + dst, panel.value(bank + b));
                    }
                }
                panel.set(layout.channel + b, first as f64);
                panel.set(layout.channel + dst, (first + 1) as f64);
            }
            Self::Reset => {
                let mut reset =
                    |index: usize| panel.set(index, f64::from(panel.info[index].default));
                for field in 3..layout.stride {
                    reset(base + field);
                }
                reset(layout.channel + b);
                reset(layout.slope + b);
                if layout.is_dynamic() {
                    for bank in [84, 109, 117] {
                        reset(bank + b);
                    }
                }
            }
        }
    }
}

fn submenu(
    ui: &mut Ui,
    title: &str,
    items: &[&str],
    choices: impl IntoIterator<Item = usize>,
    current: usize,
) -> Option<usize> {
    ui.menu_button(title, |ui| {
        for i in choices {
            if ui.selectable_label(current == i, items[i]).clicked() {
                ui.close();
                return Some(i);
            }
        }
        None
    })
    .inner
    .flatten()
}

pub(super) fn menu(
    ui: &mut Ui,
    layout: Layout,
    bands: &[Band; 8],
    b: usize,
    solo: usize,
) -> Option<Action> {
    let band = bands[b];
    let base = b * layout.stride;
    if let Some(shape) = submenu(ui, "Type", &SHAPES, 0..SHAPES.len(), band.shape) {
        return Some(Action::Shape(shape));
    }
    let slopes = band.slope_choices();
    if !slopes.is_empty()
        && let Some(slope) = submenu(ui, "Slope", &SLOPES, slopes.iter().copied(), band.slope)
    {
        return Some(Action::Set(layout.slope + b, slope as f64));
    }
    if let Some(channel) = submenu(ui, "Channel", &CHANNELS, 0..CHANNELS.len(), band.channel) {
        return Some(Action::Set(layout.channel + b, channel as f64));
    }
    let free = bands.iter().position(|band| !band.on).filter(|_| band.on);
    for (name, first) in [("Split mid / side", 1), ("Split L / R", 3)] {
        if ui
            .add_enabled(free.is_some(), egui::Button::new(name))
            .on_disabled_hover_text(loc("Select an active band and leave one band off to split"))
            .clicked()
            && let Some(dst) = free
        {
            return Some(Action::Split(dst, first));
        }
    }
    if layout.is_dynamic()
        && band.has_gain()
        && let Some(mode) = submenu(ui, "Dynamics", &controls::MODES, 0..3, band.mode)
    {
        return Some(Action::Mode(mode));
    }
    ui.separator();
    if ui
        .button(if band.on {
            "Bypass band"
        } else {
            "Enable band"
        })
        .clicked()
    {
        return Some(Action::Set(base, f64::from(!band.on)));
    }
    if ui
        .selectable_label(solo == b + 1, loc("Solo band"))
        .clicked()
    {
        return Some(Action::Set(
            layout.solo,
            if solo == b + 1 { 0. } else { (b + 1) as f64 },
        ));
    }
    if ui.button(loc("Reset band")).clicked() {
        return Some(Action::Reset);
    }
    if band.on && ui.button(loc("Delete band")).clicked() {
        return Some(Action::Set(base, 0.));
    }
    ui.separator();
    None
}
