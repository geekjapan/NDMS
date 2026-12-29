// SPDX-License-Identifier: AGPL-3.0-only
// Typed controls for Nota's effect cards at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Pos2, Sense, Shape, Stroke, Ui};

use super::{Panel, Plot, compact::Controls, kind};
use crate::devices_editor::parameters::{
    cv_control,
    focus::Scope,
    graph_entry::{self, Edit, Field},
    units::Quantity,
};
use crate::theme::{AMBER, GRID, INK, MUTED, SUBTLE, color as themed, role_color};

impl Plot {
    pub(super) fn drag(&self, ui: &Ui) -> Option<super::Gesture> {
        self.gesture
            .filter(|_| !graph_entry::option_clicked(ui, &self.response))
    }
}

impl Panel<'_> {
    pub(super) fn pad_fields<const N: usize>(
        &mut self,
        ui: &mut Ui,
        plot: &Plot,
        indices: [usize; N],
    ) {
        self.handle_fields(
            ui,
            plot,
            indices.map(|index| (index, plot.rect.center())),
            Some(0),
            N,
        );
    }

    pub(super) fn quantity(&self, index: usize) -> Quantity {
        let kind = kind(self.card).unwrap();
        if kind == 3 && index == 6 && self.value(11) >= 0.5 {
            return Quantity::DelayHold;
        }
        if kind == 20 {
            if matches!(index, 7 | 8)
                && let Some(seconds) = self.scope.get(9).filter(|v| v.is_finite() && **v > 0.)
            {
                return Quantity::Linear(0., f64::from(*seconds), "s", 3);
            }
            if matches!(index, 22 | 23) {
                let mid = 0.2 * 100_f64.powf(self.value(16));
                return Quantity::Log(mid * 0.25, mid * 4., "s", 2);
            }
        }
        if kind == 14 {
            return if index == 0 {
                Quantity::Native("dB", 1)
            } else {
                Quantity::Native("LUFS", 0)
            };
        }
        if kind == 1 {
            return match index {
                0 => Quantity::Native("dB", 1),
                1 => Quantity::Native("ratio", 2),
                13 | 14 => Quantity::Native("Hz", 0),
                _ => Quantity::Native("", 2),
            };
        }
        if kind == 8 && index == 16 && self.value(18) >= 0.5 {
            return Quantity::Choices(&crate::devices_editor::parameters::units::WOW_SYNC_NAMES);
        }
        Quantity::effect(kind, index, self.rate).expect("physical control must have a unit")
    }

    pub(super) fn graph_fields<const N: usize>(
        &mut self,
        ui: &mut Ui,
        plot: &Plot,
        fields: [(usize, Pos2); N],
        hit: Option<usize>,
    ) {
        self.handle_fields(ui, plot, fields, hit, 1);
    }

    // A single handle can have several axes. Separate handles can occupy the
    // same pixel, so use the declared grouping when resetting via the menu.
    pub(super) fn handle_fields<const N: usize>(
        &mut self,
        ui: &mut Ui,
        plot: &Plot,
        fields: [(usize, Pos2); N],
        hit: Option<usize>,
        axes: usize,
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
            (self.card.id, stamp),
            plot.rect,
            &descriptions,
            hit,
            |slot, edit| {
                let index = fields[slot].0;
                let before = self.commands.len();
                let value = match edit {
                    Edit::Type(text) => self.quantity(index).parse(text),
                    Edit::Reset => {
                        let start = slot - slot % axes;
                        for &(other, _) in &fields[start..start + axes] {
                            self.set(other, f64::from(self.info[other].default));
                        }
                        None
                    }
                };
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
    pub(super) fn columns(
        &mut self,
        ui: &mut Ui,
        graph: impl FnOnce(&mut Ui, &mut Self),
        controls: impl FnOnce(&mut Ui, &mut Self),
    ) {
        if ui.available_width() >= 560. {
            ui.columns(2, |columns| {
                graph(&mut columns[0], self);
                controls(&mut columns[1], self);
            });
        } else {
            graph(ui, self);
            controls(ui, self);
        }
    }

    pub(super) fn dials(&mut self, ui: &mut Ui, dials: &[Dial]) {
        let controls = Controls::new(self);
        let numbers = Scope::new(ui, self.card.id, self.stamp);
        let columns = ((ui.available_width() + ui.spacing().item_spacing.x) / 98.)
            .floor()
            .clamp(1., dials.len() as f32) as usize;
        for row in dials.chunks(columns) {
            ui.columns(columns, |cells| {
                for (cell, dial) in cells.iter_mut().zip(row) {
                    cell.vertical_centered(|ui| {
                        if !dial.enabled {
                            ui.disable();
                        }
                        self.dial(ui, &controls, &numbers, dial);
                    });
                }
            });
        }
    }

    fn dial(&mut self, ui: &mut Ui, controls: &Controls, numbers: &Scope, dial: &Dial) {
        let index = dial.index;
        let unit = if kind(self.card) == Some(1) {
            Quantity::Compressor(index)
        } else {
            self.quantity(index)
        };
        let label = self.info[index].name;
        let mut raw = unit.position(self.value(index));
        let color = themed(if !dial.enabled {
            MUTED
        } else if dial.active {
            AMBER
        } else {
            INK
        });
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
            let value = unit.parameter(unit.snap((raw + delta).clamp(0.0, 1.0)));
            raw = unit.position(self.edit(g, index, value));
        }
        let p = ui.painter_at(rect);
        let center = rect.center();
        let dir = |t: f32| egui::Vec2::angled(std::f32::consts::PI * (0.75 + t * 1.5));
        let arc = |to: f32| {
            (0..=28)
                .map(|i| center + dir(i as f32 / 28.0 * to) * 13.0)
                .collect()
        };
        let track = role_color("KnobTrack", themed(GRID));
        let value = if !dial.enabled {
            role_color("TextDisabled", themed(MUTED))
        } else if knob.hovered() || knob.dragged() {
            themed(AMBER)
        } else {
            themed(SUBTLE)
        };
        p.add(Shape::line(arc(1.), Stroke::new(2.5, track)));
        p.add(Shape::line(arc(raw as f32), Stroke::new(2.5, value)));
        p.line_segment(
            [center, center + dir(raw as f32) * 9.0],
            Stroke::new(1.8, if dial.enabled { themed(INK) } else { value }),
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
            unit.position(f64::from(self.info[index].default)),
        );
        if typing {
            field.request_focus();
        }
        controls.automation(ui, self, index, &knob, Some(field.id));
        controls.automation(ui, self, index, &field, Some(field.id));
        if let Some((value, released)) = touch {
            let value = unit.parameter(value);
            if !released {
                self.preview(index, value);
            }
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
        let value = commit.map(|v| unit.parameter(v));
        let value = if let Quantity::Compressor(index) = unit {
            super::compressor::accessible_value(ui, &field, &self.info[index], self.value(index))
                .or(value)
        } else {
            value
        };
        if let Some(value) = value {
            self.set(index, value);
        }
    }
}
