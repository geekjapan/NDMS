// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use egui::{Align, Layout, RichText, vec2};

const VOICES: [&str; 4] = ["8", "16", "32", "64"];

impl Panel<'_> {
    pub(super) fn sound(&mut self, ui: &mut Ui, model: usize, compact: bool, scope: &[f32]) {
        let width = ui.available_width();
        if compact {
            self.pickup(ui, model, true);
            let cell = ((width - 12.) / 4.).max(40.);
            ui.horizontal_wrapped(|ui| {
                for (id, name) in [
                    ("hard", "Hard"),
                    ("dist", "Pickup"),
                    ("drive", "Drive"),
                    ("tremdepth", "Trem"),
                ] {
                    column(ui, cell, |ui| self.knob(ui, id, name, PERCENT));
                }
            });
            return;
        }

        let [hammer, resonator, damper, play] = [68., 104., 68., 128.];
        let pickup = width - hammer - resonator - damper - play - 16.;
        if !self.dials {
            self.pickup(ui, model, false);
        }
        ui.with_layout(
            Layout::left_to_right(Align::Min).with_main_wrap(true),
            |ui| {
                column(ui, hammer, |ui| {
                    heading(ui, "Hammer");
                    self.knob(ui, "hard", "Hard", PERCENT);
                    self.knob(ui, "velhard", "Vel→H", PERCENT);
                    self.knob(ui, "noise", "Noise", Quantity::Keys(Scale::Noise));
                });
                column(ui, resonator, |ui| {
                    heading(ui, "Resonator");
                    for row in [
                        [
                            ("decay", "Decay", Quantity::Log(25., 400., "%", 0)),
                            ("body", "Body", PERCENT),
                        ],
                        [
                            ("bright", "Bright", PERCENT),
                            ("keybright", "Key→Br", Quantity::Linear(-100., 100., "%", 0)),
                        ],
                    ] {
                        ui.horizontal_top(|ui| {
                            for (id, label, scale) in row {
                                column(ui, 50., |ui| self.knob(ui, id, label, scale));
                            }
                        });
                    }
                });
                if self.dials {
                    column(ui, pickup, |ui| self.pickup(ui, model, false));
                }
                column(ui, damper, |ui| {
                    heading(ui, "Damper");
                    self.knob(ui, "damper", "Amount", PERCENT);
                    self.knob(ui, "relnoise", "Rel N", Quantity::Keys(Scale::Noise));
                });
                column(ui, play, |ui| self.play(ui, scope));
            },
        );
    }

    fn play(&mut self, ui: &mut Ui, scope: &[f32]) {
        heading(ui, "Play");
        for (id, label, scale) in [
            ("tune", "Tune", Quantity::Linear(-50., 50., "ct", 0)),
            ("age", "Age", PERCENT),
            ("stretch", "Stretch", PERCENT),
        ] {
            self.slider(ui, id, label, scale);
        }
        let count = |i: usize| scope.get(i).copied().unwrap_or_default().round() as usize;
        let (active, held, sustained) = (count(0), count(2), count(3));
        let down = count(4) > 0 || self.value("pedal") >= 0.5;
        ui.horizontal(|ui| {
            ui.small(if down { "Pedal ↓" } else { "Pedal" });
            self.toggle(ui, "pedal", RichText::new("CC64").small(), down);
        });
        ui.horizontal(|ui| self.choices(ui, "voices", &VOICES));
        let limit = 8 << (self.value("voices") * 3.).round() as usize;
        ui.small(format!("Voices {active}/{limit}"));
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 23.), Sense::hover());
        let stride = rect.width() / 16.;
        // KeysViews.cs:336
        let [barred, sounding, tail, free] =
            ["BgSunken", "Accent", "TextTertiary", "BorderDefault"].map(theme::role);
        for i in 0..64 {
            let color = if i >= limit {
                barred
            } else if i < held {
                sounding
            } else if i < active {
                tail
            } else {
                free
            };
            let pos = rect.min + vec2((i % 16) as f32 * stride, (i / 16) as f32 * 6.);
            ui.painter()
                .rect_filled(Rect::from_min_size(pos, vec2(stride - 1., 5.)), 1., color);
        }
        if sustained > 0 {
            ui.small(format!("{sustained} held by pedal"));
        } else if active > held {
            ui.small(crate::settings::loc_format(
                "{0} ringing out",
                &[&(active - held).to_string()],
            ));
        }
    }
}

fn column(ui: &mut Ui, width: f32, draw: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(width, 0.), Layout::top_down(Align::Center), |ui| {
        ui.set_width(width);
        draw(ui);
    });
}

fn heading(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).small().strong());
    ui.separator();
}
