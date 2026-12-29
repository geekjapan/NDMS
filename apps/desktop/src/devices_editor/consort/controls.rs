// SPDX-License-Identifier: AGPL-3.0-only
// Consort voice, output and sequencer controls follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::devices_editor::parameters::instrument_control;

pub(super) struct Controls<'a, 'b> {
    pub card: Card<'a>,
    pub chain: Chain<'a>,
    pub commands: &'b mut Vec<Command>,
}

impl Controls<'_, '_> {
    pub(super) fn set(&mut self, p: &Parameter, value: f64) {
        if (p.value() - value).abs() > 1e-7 {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index: p.index,
                value,
            });
        }
    }

    pub(super) fn choices(&mut self, ui: &mut Ui, param: &Parameter, choices: &[&str]) {
        let last = (choices.len() - 1) as f64;
        let selected = (param.value() * last).round() as usize;
        for (i, &name) in choices.iter().enumerate() {
            let response = ui.selectable_label(selected == i, name);
            instrument_control(ui, &response, self.card, self.chain, param.index);
            if response.clicked() {
                self.set(param, i as f64 / last);
            }
        }
    }

    pub(super) fn toggle(&mut self, ui: &mut Ui, param: &Parameter, label: &str) {
        let mut on = param.value() > 0.5;
        let response = ui.toggle_value(&mut on, label);
        instrument_control(ui, &response, self.card, self.chain, param.index);
        if response.changed() {
            self.set(param, f64::from(on));
        }
    }

    pub(super) fn number(
        &mut self,
        ui: &mut Ui,
        p: &Parameter,
        name: &str,
        low: f64,
        high: f64,
        decimals: usize,
    ) {
        let span = high - low;
        let speed = if decimals == 0 {
            (span / 120.0).max(0.1)
        } else {
            span / 120.0
        };
        ui.allocate_ui_with_layout(
            egui::vec2(124.0, ui.spacing().interact_size.y),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(name);
                let (edit, response, touch) = crate::mixer::number_response_with_touch(
                    ui,
                    low + p.value() * span,
                    low..=high,
                    speed,
                    decimals,
                    name,
                );
                crate::devices_editor::parameters::record_touch(
                    ui,
                    self.card,
                    self.chain,
                    p.index,
                    touch.map(|(value, up)| (((value - low) / span).clamp(0., 1.), up)),
                );
                instrument_control(ui, &response, self.card, self.chain, p.index);
                if let Some(value) = edit {
                    self.set(p, (value - low) / span);
                }
            },
        );
    }

    pub(super) fn voicing(&mut self, ui: &mut Ui, params: &[Parameter], scope: &[f32]) {
        let Some(
            [
                tune,
                _,
                _,
                _,
                bend,
                volume,
                oversample,
                mode,
                poly,
                multi,
                unison,
                drift,
                glide,
                glide_type,
                gated,
                velocity,
                aftertouch,
            ],
        ) = params.get(..17)
        else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            self.toggle(ui, poly, "True poly · 16");
            self.toggle(ui, unison, "Unison detune");
        });
        ui.add_enabled_ui(poly.value() <= 0.5, |ui| {
            ui.horizontal_wrapped(|ui| {
                self.choices(ui, mode, &["Mono", "Duo", "Para"]);
                self.toggle(ui, multi, "Multi trig");
            });
        });
        ui.horizontal_wrapped(|ui| {
            self.number(ui, glide, "Glide %", 0., 100., 1);
            ui.label(theme::secondary(if glide.value() < 0.002 {
                "off".to_owned()
            } else {
                format!("{:.0} ms", 5.0 * 1000_f64.powf(glide.value()))
            }));
            self.choices(ui, glide_type, &["LCR", "LCT", "EXP"]);
            self.toggle(ui, gated, "Gated");
            self.number(ui, drift, "Drift %", 0., 100., 1);
        });
        ui.horizontal_wrapped(|ui| {
            self.number(ui, volume, "Volume %", 0., 100., 1);
            let gain = 2.0 * volume.value().powi(2);
            ui.label(theme::secondary(if gain <= 1e-4 {
                "−∞ dB".to_owned()
            } else {
                format!("{:.1} dB", 20.0 * gain.log10())
            }));
            self.number(ui, tune, "Tune (st)", -2., 2., 1);
            self.number(ui, bend, "Bend ±st", 1., 12., 0);
            self.toggle(ui, velocity, "Velocity → VCA");
            self.toggle(ui, aftertouch, "Aftertouch → cut");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Oversample");
            self.choices(ui, oversample, &["×1", "×2", "×4"]);
        });
        if let Some([a, b, l, r]) = scope.get(20..24) {
            ui.horizontal_wrapped(|ui| {
                if scope[1] > 0.0 {
                    ui.label(theme::secondary(format!("Cut {a:.0} / {b:.0} Hz")));
                }
                if *l > 0.0 {
                    ui.label(theme::secondary(format!("Delay L {l:.0} · R {r:.0} ms")));
                }
            });
        }
    }
}
