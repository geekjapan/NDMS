// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::devices_editor::parameters::{cv_control, focus::Scope, record_touch};
use egui::{RichText, vec2};

pub(super) const PERCENT: Quantity = Quantity::Linear(0., 100., "%", 0);

#[derive(Clone, Copy, PartialEq)]
pub(in crate::devices_editor) enum Scale {
    Noise,
    Volume,
    Pan,
}

impl Scale {
    pub(in crate::devices_editor) fn format(self, raw: f64) -> String {
        match self {
            Self::Noise if raw as f32 <= 0.001 => "off".into(),
            Self::Noise => format!("{:.1} dB", -60. + 48. * raw.sqrt()),
            Self::Volume if raw as f32 <= 0.001 => "−∞ dB".into(),
            Self::Volume if raw >= 0.8 => format!("{:+.1} dB", (raw - 0.8) * 30.),
            Self::Volume => format!("{:.1} dB", 60. * (raw / 0.8).log10()),
            Self::Pan => {
                let pan = ((raw - 0.5) * 200.).round_ties_even() as i32;
                match pan {
                    0 => "C".into(),
                    ..0 => format!("{} L", -pan),
                    _ => format!("{pan} R"),
                }
            }
        }
    }

    pub(in crate::devices_editor) fn parse(self, text: &str) -> Option<f64> {
        let text = text.trim().to_ascii_lowercase().replace('−', "-");
        let raw = match self {
            Self::Pan => 0.5 + mixer::parse_parameter_quantity(&text, "balance")? / 200.,
            Self::Noise if text == "off" => 0.,
            Self::Noise => {
                let db = mixer::parse_parameter_quantity(&text, "db")?.clamp(-60., -12.);
                ((db + 60.) / 48.).powi(2)
            }
            Self::Volume if matches!(text.trim_end_matches("db").trim(), "-∞" | "-inf") => 0.,
            Self::Volume => {
                let db = mixer::parse_parameter_quantity(&text, "db")?.min(6.);
                if db < 0. {
                    0.8 * 10_f64.powf(db / 60.)
                } else {
                    0.8 + db / 30.
                }
            }
        };
        Some(raw)
    }
}

impl Panel<'_> {
    pub(super) fn choices(&mut self, ui: &mut Ui, id: &str, labels: &[&str]) {
        let Some((index, value)) = self.parameter(id) else {
            return;
        };
        let limit = (labels.len() - 1) as f64;
        let current = (value * limit).round() as usize;
        for (i, label) in labels.iter().enumerate() {
            let response = ui.selectable_label(i == current, RichText::new(*label).small());
            instrument_control(ui, &response, self.card, self.chain, index);
            if response.clicked() {
                self.set(id, i as f64 / limit);
            }
        }
    }

    pub(super) fn toggle(&mut self, ui: &mut Ui, id: &str, title: RichText, lit: bool) -> bool {
        let Some((index, value)) = self.parameter(id) else {
            return false;
        };
        let on = value >= 0.5;
        let response = ui.selectable_label(lit || on, title);
        instrument_control(ui, &response, self.card, self.chain, index);
        if response.clicked() {
            self.set(id, f64::from(!on));
        }
        on
    }

    pub(super) fn slider(&mut self, ui: &mut Ui, id: &str, label: &str, scale: Quantity) {
        let Some((index, original)) = self.parameter(id) else {
            return;
        };
        ui.horizontal(|ui| {
            let title = ui.add_sized(
                vec2(40., 18.),
                egui::Label::new(RichText::new(label).small()),
            );
            let (rect, slider) = ui.allocate_exact_size(vec2(40., 18.), Sense::click_and_drag());
            let slider = slider
                .labelled_by(title.id)
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            let track = rect.shrink(3.);
            let raw = self.adjust(ui, &slider, index, original, |_, pos| {
                f64::from((pos.x - track.left()) / track.width())
            });
            let p = ui.painter();
            let y = track.center().y;
            let from = if id == "tune" {
                track.center().x
            } else {
                track.left()
            };
            let x = track.left() + track.width() * raw as f32;
            // NotaDepth.cs:22, SliderTrack.cs:35-38
            p.hline(track.x_range(), y, Stroke::new(2., theme::role("Groove")));
            p.hline(
                from.min(x)..=from.max(x),
                y,
                Stroke::new(2., theme::role("AccentSoft")),
            );
            p.circle_filled(egui::pos2(x, y), 3., theme::role("Accent"));
            let field = self.field(ui, index, raw, label, scale);
            crate::control_automation::typed_in(ui, slider.id, field.id);
            if graph_entry::option_clicked(ui, &slider) {
                field.request_focus();
            }
        });
    }

    fn adjust(
        &mut self,
        ui: &Ui,
        control: &egui::Response,
        index: usize,
        original: f64,
        position: impl FnOnce(f32, egui::Pos2) -> f64,
    ) -> f64 {
        instrument_control(ui, control, self.card, self.chain, index);
        let key = control.id.with("drag");
        let start = ui.data_mut(|d| d.remove_temp::<Option<(Stamp, f32)>>(key).flatten());
        let primary = PointerButton::Primary;
        let parameter = &self.definitions[index];
        if graph_entry::option_clicked(ui, control)
            || ui.input(|i| !i.focused || i.key_pressed(egui::Key::Escape))
        {
            return original;
        }
        if control.double_clicked_by(primary) {
            self.set(parameter.id, f64::from(parameter.default));
            return original;
        }
        let Some(pos) = control.interact_pointer_pos() else {
            return original;
        };
        let stamp = self.chain.session.stamp();
        let click = control.clicked_by(primary);
        let down = control.is_pointer_button_down_on();
        let y = if (down || click) && ui.input(|i| i.pointer.primary_pressed()) {
            pos.y
        } else if let Some((owner, y)) = start
            && owner == stamp
        {
            y
        } else {
            return original;
        };
        if down {
            ui.data_mut(|d| d.insert_temp(key, Some((stamp, y))));
        }
        if !click && !control.dragged_by(primary) && !control.drag_stopped_by(primary) {
            return original;
        }
        let raw = position(y, pos).clamp(0., 1.);
        let touch = mixer::pointer_touch(ui, control, raw, original);
        record_touch(ui, self.card, self.chain, index, touch);
        if click || touch.is_some_and(|(_, released)| released) {
            self.set(parameter.id, raw);
        }
        raw
    }

    pub(super) fn number(&mut self, ui: &mut Ui, id: &str, label: &str, scale: Quantity) {
        let Some((index, raw)) = self.parameter(id) else {
            return;
        };
        self.field(ui, index, raw, label, scale);
    }

    fn field(
        &mut self,
        ui: &mut Ui,
        index: usize,
        raw: f64,
        label: &str,
        scale: Quantity,
    ) -> egui::Response {
        let definition = &self.definitions[index];
        let numbers = Scope::new(ui, self.card.id, self.chain.session.stamp());
        let (commit, response, touch) =
            numbers.field(ui, index, label, scale, raw, f64::from(definition.default));
        instrument_control(ui, &response, self.card, self.chain, index);
        record_touch(ui, self.card, self.chain, index, touch);
        if let Some(value) = commit {
            self.set(definition.id, value);
        }
        response
    }

    pub(super) fn knob(&mut self, ui: &mut Ui, id: &str, label: &str, scale: Quantity) {
        let Some((index, original)) = self.parameter(id) else {
            return;
        };
        ui.push_id(id, |ui| {
            let title = ui.small(label);
            cv_control(ui, &title, index);
            if !self.dials {
                self.field(ui, index, original, label, scale);
                return;
            }
            let (rect, knob) = ui.allocate_exact_size(vec2(24., 24.), Sense::click_and_drag());
            let knob = knob
                .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                .on_hover_text(format!(
                    "{label} · Drag vertically · Alt-click to type · Double-click to reset"
                ));
            let pixels = if ui.input(|i| i.modifiers.shift) {
                1400.
            } else {
                140.
            };
            let raw = self.adjust(ui, &knob, index, original, |y, pos| {
                original + f64::from(y - pos.y) / pixels
            });
            draw_knob(ui, rect, raw as f32);
            let field = self.field(ui, index, raw, label, scale);
            crate::control_automation::typed_in(ui, knob.id, field.id);
            if graph_entry::option_clicked(ui, &knob) {
                field.request_focus();
            }
        });
    }
}

fn draw_knob(ui: &Ui, rect: Rect, raw: f32) {
    let p = ui.painter_at(rect);
    let center = rect.center();
    let dir = |t: f32| egui::Vec2::angled(std::f32::consts::PI * (0.75 + 1.5 * t));
    // Knob.cs:30-38
    for (end, color) in [(1., theme::role("KnobTrack")), (raw, theme::role("Accent"))] {
        let arc = (0..=24)
            .map(|i| center + dir(end * i as f32 / 24.) * 10.)
            .collect();
        p.add(Shape::line(arc, Stroke::new(2., color)));
    }
    p.line_segment(
        [center, center + dir(raw) * 7.],
        Stroke::new(1.7, theme::role("TextPrimary")),
    );
}
