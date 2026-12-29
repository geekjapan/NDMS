// SPDX-License-Identifier: AGPL-3.0-only
// Typed controls for Nota's Crush and Shifter cards at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Pos2, Sense, Shape, Stroke, Ui};

use super::{Panel, Plot, compact::Controls, kind};
use crate::devices_editor::parameters::{
    cv_control,
    graph_entry::{self, Edit, Field},
    numbers::Numbers,
    units::Quantity,
};
use crate::theme::{AMBER, GRID, INK, MUTED, SOLO};

impl Panel<'_> {
    fn quantity(&self, index: usize) -> Quantity {
        Quantity::effect(kind(self.card).unwrap(), index, self.rate)
            .expect("physical control must have a unit")
    }

    pub(super) fn graph_fields<const N: usize>(
        &mut self,
        ui: &mut Ui,
        plot: &Plot,
        fields: [(usize, Pos2); N],
        hit: Option<usize>,
    ) {
        let descriptions = fields.map(|(index, center)| Field {
            label: self.info[index].name,
            center,
            initial: self.quantity(index).format(self.value(index)),
        });
        let stamp = self.stamp;
        let changed = graph_entry::show(
            ui,
            &plot.response,
            stamp,
            plot.rect,
            &descriptions,
            hit,
            |slot, edit| {
                let index = fields[slot].0;
                let value = match edit {
                    Edit::Type(text) => self.quantity(index).parse(text),
                    Edit::Reset => Some(f64::from(self.info[index].default)),
                };
                let before = self.commands.len();
                if let Some(value) = value {
                    self.set(index, value);
                }
                self.commands.len() != before
            },
        );
        if let Some(owner) = changed {
            plot.carry_new_press(ui, stamp, owner);
        }
    }
}

pub(super) struct Dial {
    index: usize,
    label: &'static str,
    active: bool,
    enabled: bool,
}

impl Dial {
    pub(super) fn new(index: usize, label: &'static str) -> Self {
        Self {
            index,
            label,
            active: false,
            enabled: true,
        }
    }

    pub(super) fn highlight(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub(super) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

impl Panel<'_> {
    pub(super) fn dials(&mut self, ui: &mut Ui, dials: &[Dial]) {
        let controls = Controls::new(self);
        let order = dials
            .iter()
            .filter(|d| d.enabled)
            .map(|d| d.index)
            .collect();
        ui.horizontal_wrapped(|ui| {
            let numbers = Numbers::new(ui, Some(self.stamp), order);
            let width = ui.max_rect().width();
            let columns = ((width + ui.spacing().item_spacing.x) / 98.)
                .floor()
                .clamp(1., dials.len() as f32);
            let cell = ((width + ui.spacing().item_spacing.x) / columns
                - ui.spacing().item_spacing.x)
                .min(106.);
            for dial in dials {
                ui.allocate_ui_with_layout(
                    egui::vec2(cell, 0.0),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(cell);
                        if !dial.enabled {
                            ui.disable();
                        }
                        self.dial(ui, &controls, &numbers, dial);
                    },
                );
            }
        });
    }

    fn dial(&mut self, ui: &mut Ui, controls: &Controls, numbers: &Numbers, dial: &Dial) {
        let index = dial.index;
        let unit = self.quantity(index);
        let label = self.info[index].name;
        let mut raw = self.value(index);
        let color = if !dial.enabled {
            MUTED
        } else if dial.active {
            AMBER
        } else {
            INK
        };
        let title = ui.colored_label(color, dial.label);
        cv_control(ui, &title, index);
        let (rect, knob) = ui.allocate_exact_size(egui::Vec2::splat(30.0), Sense::click_and_drag());
        let typing = graph_entry::option_clicked(ui, &knob);
        if let Some(g) = self.gesture(ui, &knob)
            && !typing
            && (g.reset || g.start.y != g.at.y)
        {
            let fine = ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command);
            let delta = f64::from(g.start.y - g.at.y) / if fine { 1400.0 } else { 140.0 };
            raw = self.edit(g, index, unit.snap((raw + delta).clamp(0.0, 1.0)));
        }
        let p = ui.painter_at(rect);
        let center = rect.center();
        let dir = |t: f32| egui::Vec2::angled(std::f32::consts::PI * (0.75 + t * 1.5));
        let arc = |to: f32| {
            (0..=28)
                .map(|i| center + dir(i as f32 / 28.0 * to) * 13.0)
                .collect()
        };
        p.add(Shape::line(arc(1.), Stroke::new(2.5, GRID)));
        p.add(Shape::line(
            arc(raw as f32),
            Stroke::new(2.5, if dial.active { SOLO } else { color }),
        ));
        p.line_segment(
            [center, center + dir(raw as f32) * 9.0],
            Stroke::new(1.8, color),
        );
        let knob = knob
            .on_hover_cursor(egui::CursorIcon::ResizeVertical)
            .on_hover_text(format!(
                "{label} · Drag vertically · Option-click to type · Double-click to reset"
            ));
        ui.visuals_mut().override_text_color = Some(color);
        let (commit, field, touch) = numbers.field(
            ui,
            index,
            label,
            unit,
            raw,
            f64::from(self.info[index].default),
        );
        if typing {
            field.request_focus();
        }
        controls.automation(ui, self, index, &knob, Some(field.id));
        controls.automation(ui, self, index, &field, Some(field.id));
        if let Some((value, released)) = touch {
            crate::record::parameters::touch(
                ui.ctx(),
                self.stamp,
                ndms_session::Command::SetDeviceParameter {
                    device: self.card.id,
                    index,
                    value,
                },
                released,
            );
        }
        if let Some(value) = commit {
            self.set(index, value);
        }
    }
}
