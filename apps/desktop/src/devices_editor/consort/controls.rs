// SPDX-License-Identifier: AGPL-3.0-only
// Consort controls follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::devices_editor::{
    fields::dimmed,
    parameters::{focus::Scope, instrument_control, record_touch, units::Quantity},
};
use crate::settings::loc;

pub(super) struct Controls<'a, 'b> {
    pub card: Card<'a>,
    pub chain: Chain<'a>,
    pub commands: &'b mut Vec<Command>,
}

impl Controls<'_, '_> {
    pub(super) fn field(&mut self, ui: &mut Ui, p: &Parameter, label: &str) {
        if label.is_empty() {
            self.value(ui, p, None);
            return;
        }
        let caption = egui::WidgetText::from(theme::secondary(label)).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        );
        let width = caption.size().x + 83.;
        ui.allocate_ui_with_layout(
            egui::vec2(width, ui.spacing().interact_size.y),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 3.;
                let label = ui.label(caption);
                self.value(ui, p, Some(label.id));
            },
        );
    }

    fn value(&mut self, ui: &mut Ui, p: &Parameter, caption: Option<egui::Id>) {
        let Some((name, quantity, default)) = p.physical() else {
            return;
        };
        let stamp = self.chain.session.stamp();
        let scope = Scope::new(ui, self.card.id, stamp);
        let (edit, mut response, touch) =
            scope.field(ui, p.index, name, quantity, p.value(), default);
        if let Some(caption) = caption {
            response = response.labelled_by(caption);
        }
        record_touch(ui, self.card, self.chain, p.index, touch);
        instrument_control(ui, &response, self.card, self.chain, p.index);
        if let Some(value) = edit {
            self.set(p, value);
        }
    }

    pub(super) fn options(&mut self, ui: &mut Ui, p: &Parameter) {
        if let Some((_, Quantity::Choices(options), _)) = p.physical() {
            self.choices(ui, p, options);
        }
    }

    pub(super) fn slider(&mut self, ui: &mut Ui, p: &Parameter, label: &str) {
        let Some((name, scale, default)) = p.physical() else {
            return;
        };
        ui.allocate_ui_with_layout(
            egui::vec2(153., ui.spacing().interact_size.y),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().slider_width = 60.;
                ui.spacing_mut().item_spacing.x = 3.;
                let caption = ui.add_sized([40., 18.], egui::Label::new(theme::secondary(label)));
                let stamp = self.chain.session.stamp();
                let key = ui.id().with(("consort-slider", p.index));
                let preview = ui
                    .data(|data| data.get_temp::<(Stamp, f64)>(key))
                    .filter(|(start, _)| *start == stamp);
                let mut value = preview.map_or(p.value(), |(_, v)| v);
                let response = ui
                    .add(
                        egui::Slider::new(&mut value, 0.0..=1.0)
                            .show_value(false)
                            .trailing_fill(true),
                    )
                    .labelled_by(caption.id)
                    .on_hover_text(name);
                instrument_control(ui, &response, self.card, self.chain, p.index);
                let cancel = ui.input(|i| !i.focused || i.key_pressed(egui::Key::Escape))
                    || !response.enabled()
                    || ((response.dragged() || response.drag_stopped())
                        && !response.drag_started()
                        && preview.is_none());
                if !cancel {
                    record_touch(
                        ui,
                        self.card,
                        self.chain,
                        p.index,
                        crate::mixer::pointer_touch(ui, &response, value, p.value()),
                    );
                }
                if !cancel && response.dragged() {
                    ui.data_mut(|d| d.insert_temp(key, (stamp, value)));
                } else {
                    ui.data_mut(|d| d.remove::<(Stamp, f64)>(key));
                    if !cancel && response.double_clicked() {
                        self.set(p, default);
                    } else if !cancel && (response.changed() || response.drag_stopped()) {
                        self.set(p, value);
                    }
                }
                if response.dragged() && !cancel {
                    ui.label(scale.format(value));
                } else {
                    self.field(ui, p, "");
                }
            },
        );
    }

    pub(super) fn oscillators(&mut self, ui: &mut Ui, params: &[Parameter], patch: &Patch) {
        let Some(
            [
                oct1,
                wave1,
                oct2,
                freq2,
                wave2,
                sync2,
                oct3,
                freq3,
                wave3,
                oct4,
                freq4,
                wave4,
                sync4,
                pwm,
                mix1,
                mix2,
                mix3,
                mix4,
                noise,
                ext,
                color,
                drive,
            ],
        ) = params.get(17..39)
        else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            self.slider(ui, pwm, "PWM");
            self.toggle(ui, drive, "Mixer drive");
            self.options(ui, color);
        });
        for (i, (oct, freq, wave, sync)) in [
            (oct1, None, wave1, None),
            (oct2, Some(freq2), wave2, Some((sync2, "Sync → 1"))),
            (oct3, Some(freq3), wave3, None),
            (oct4, Some(freq4), wave4, Some((sync4, "Sync → 3"))),
        ]
        .into_iter()
        .enumerate()
        {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.;
                ui.strong(format!("Osc {}", i + 1));
                self.field(ui, oct, "");
                if let Some(freq) = freq {
                    self.field(ui, freq, "");
                } else {
                    ui.label(theme::secondary(loc("Master")));
                }
                self.options(ui, wave);
                patch.indicator(ui, &[I(5 + i), I(4)]);
                if let Some((param, label)) = sync {
                    self.toggle(ui, param, label);
                }
            });
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            for (param, label) in [
                (mix1, "Osc 1"),
                (mix3, "Osc 3"),
                (noise, "Noise"),
                (mix2, "Osc 2"),
                (mix4, "Osc 4"),
                (ext, "EXT"),
            ] {
                self.slider(ui, param, label);
            }
            let patched = patch.indicator(ui, &[I(19)]);
            ui.label(theme::secondary(if patched {
                "EXT · patched"
            } else {
                "EXT · VCA feedback"
            }));
        });
    }

    pub(super) fn filters(
        &mut self,
        ui: &mut Ui,
        params: &[Parameter],
        patch: &Patch,
        spectrum: Option<(f64, &[f32])>,
    ) {
        let Some(
            [
                mode,
                cutoff,
                resonance,
                spacing,
                amount,
                tracking,
                compensate,
            ],
        ) = params.get(39..46)
        else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.strong("Dual ladder · 24 dB/oct");
            self.options(ui, mode);
            patch.indicator(ui, &[I(10)]);
            patch.indicator(ui, &[I(11)]);
            // The two ladders, the second one `spacing` octaves off: ConsortViews.cs:188-243.
            let second = (cutoff.value() + (spacing.value() - 0.5) * 0.6).clamp(-0.5, 1.5);
            let [first, second] =
                [cutoff.value(), second].map(|raw| units::Scale::Cutoff.format(raw));
            let [low, high] = if mode.value() < 0.25 {
                ["HP", "LP"]
            } else {
                ["L", "R"]
            };
            ui.label(theme::secondary(format!("{low} {first} · {high} {second}")));
        });
        crate::devices_editor::filter_graph::show(
            ui,
            self.card,
            self.chain,
            params,
            self.commands,
            spectrum,
        );
        ui.horizontal_wrapped(|ui| {
            self.field(ui, cutoff, "Cutoff");
            self.field(ui, resonance, "Reso");
            self.field(ui, spacing, "Spacing");
            self.field(ui, amount, "Envelope");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary("Keytrack"));
            self.options(ui, tracking);
            self.toggle(ui, compensate, "Bass comp");
        });
    }

    pub(super) fn envelopes(&mut self, ui: &mut Ui, params: &[Parameter], scope: &[f32]) {
        for (title, start, curve) in [("Filter", 46, 145), ("Amplitude", 50, 148)] {
            let (Some(adsr), Some([decay, release, shape])) =
                (params.get(start..start + 4), params.get(curve..curve + 3))
            else {
                return;
            };
            ui.horizontal_wrapped(|ui| {
                ui.strong(title);
                self.options(ui, shape);
                for (label, p) in ["A", "D", "S", "R"].into_iter().zip(adsr) {
                    self.field(ui, p, label);
                }
            });
            ui.horizontal_wrapped(|ui| {
                self.field(ui, decay, "Decay curve");
                self.field(ui, release, "Release curve");
            });
        }
        crate::devices_editor::envelope::show(
            ui,
            self.card,
            self.chain,
            params,
            self.commands,
            scope,
        );
    }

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
                pitch,
                modulation,
                pressure,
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
        dimmed(ui, poly.value() > 0.5, |ui| {
            ui.horizontal_wrapped(|ui| {
                self.options(ui, mode);
                self.toggle(ui, multi, "Multi trig");
            });
        });
        ui.horizontal_wrapped(|ui| {
            self.slider(ui, glide, "Glide");
            self.options(ui, glide_type);
            self.toggle(ui, gated, "Gated");
            self.slider(ui, drift, "Drift");
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            self.field(ui, volume, "Volume");
            self.field(ui, tune, "Tune");
            self.field(ui, bend, "Bend ±");
        });
        ui.horizontal_wrapped(|ui| {
            self.toggle(ui, velocity, "Velocity → VCA");
            self.toggle(ui, aftertouch, "Aftertouch → cut");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Oversample");
            self.options(ui, oversample);
        });
        ui.horizontal_wrapped(|ui| {
            use crate::devices_editor::volt::wheel;
            if self
                .chain
                .session
                .device_id(self.chain.track, self.card.stage, self.card.slot)
                == Some(self.card.id)
            {
                ui.allocate_ui_with_layout(
                    egui::vec2(64., 0.),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        let response = wheel::show(
                            ui,
                            self.chain.session,
                            Some(wheel::Route::Track(self.chain.track, self.card.id)),
                            1. + (bend.value() * 11.).round(),
                            wheel::Pitch::Stored(pitch.value()),
                        );
                        instrument_control(ui, &response, self.card, self.chain, pitch.index);
                    },
                );
            }
            self.field(ui, pitch, "Bend");
            self.slider(ui, modulation, "Mod");
            self.field(ui, pressure, "Aftertouch");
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
