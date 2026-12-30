// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// KeysInstrumentCard and KeysTremView at ea4778c2.

use super::*;
use crate::settings::loc;
use egui::{Align, Layout, RichText, pos2, vec2};
use ndms_instruments::keys_authoring::{CABINETS, DIVISIONS};

impl Panel<'_> {
    pub(super) fn fx(&mut self, ui: &mut Ui, phase: Option<f32>) {
        let cab = (self.value("cab") * 3.).round() as usize;
        let mut chain = Vec::new();
        for (id, name) in [
            ("preon", "preamp"),
            ("tremon", "trem"),
            ("phaseron", "phaser"),
            ("choruson", "chorus"),
        ] {
            chain.push(if self.value(id) >= 0.5 { name } else { "—" });
        }
        chain.push(CABINETS[cab]);
        ui.small(chain.join(" → "));
        let gap = 4.0;
        let width = ui.available_width();
        let widths = [80.0, 62.0, 62.0, 72.0, 92.0];
        let [preamp, phaser, chorus, cabinet, output] = widths;
        let fixed = widths.iter().sum::<f32>() + widths.len() as f32 * gap;
        let trem = if width >= fixed + 120.0 {
            width - fixed
        } else if width >= preamp + gap + 100.0 {
            width - preamp - gap
        } else {
            width
        };
        ui.with_layout(
            Layout::left_to_right(Align::Min).with_main_wrap(true),
            |ui| {
                self.section(ui, preamp, "Preamp", Some("preon"), |this, ui| {
                    this.knob(ui, "drive", "Drive", PERCENT);
                    this.knob(ui, "bass", "Bass", Quantity::Linear(-12., 12., "dB", 1));
                    this.knob(ui, "treble", "Treble", Quantity::Linear(-12., 12., "dB", 1));
                });
                self.section(ui, trem, "Tremolo", Some("tremon"), |this, ui| {
                    this.tremolo(ui, phase);
                });
                self.section(ui, phaser, "Phaser", Some("phaseron"), |this, ui| {
                    this.knob(ui, "phaserrate", "Rate", Quantity::Log(0.05, 5., "Hz", 2));
                    this.knob(ui, "phaserdepth", "Depth", PERCENT);
                });
                self.section(ui, chorus, "Chorus", Some("choruson"), |this, ui| {
                    this.knob(ui, "chorusmix", "Mix", PERCENT);
                    ui.small(loc("2× BBD"));
                });
                self.section(ui, cabinet, "Cabinet", None, |this, ui| {
                    this.choices(ui, "cab", &CABINETS);
                    ui.small(["bypass", "2×12″ wood", "Wurli speaker", "line"][cab]);
                });
                self.section(ui, output, "Output", None, |this, ui| {
                    this.knob(ui, "volume", "Volume", Quantity::Keys(Scale::Volume));
                    this.knob(ui, "pan", "Pan", Quantity::Keys(Scale::Pan));
                });
            },
        );
    }

    fn section(
        &mut self,
        ui: &mut Ui,
        width: f32,
        title: &str,
        power: Option<&str>,
        body: impl FnOnce(&mut Self, &mut Ui),
    ) {
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
            egui::Frame::group(ui.style())
                .inner_margin(3)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let title = RichText::new(title).small().strong();
                    if let Some(id) = power {
                        if !self.toggle(ui, id, title, false) {
                            ui.multiply_opacity(0.65);
                        }
                    } else {
                        ui.label(title);
                    }
                    ui.separator();
                    body(self, ui);
                });
        });
    }

    fn tremolo(&mut self, ui: &mut Ui, phase: Option<f32>) {
        let mut samples = [0.0; 128];
        let live = phase
            .filter(|v| v.is_finite())
            .map(|phase| ndms_instruments::LfoPlayback {
                phase,
                ..Default::default()
            });
        if let Ok((count, preview)) = ndms_instruments::instrument_lfo_preview(
            self.chain.session.document(),
            self.card.value,
            None,
            [0; 3],
            live,
            &mut samples,
        ) && count >= 2
        {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
            let painter = window(ui, rect);
            let on = self.value("tremon") >= 0.5;
            let stereo = self.value("tremmode") >= 0.5;
            let depth = self.value("tremdepth") as f32 * if on { 1.0 } else { 0.15 };
            let mut plot = rect.shrink(4.);
            plot.max.y -= 12.;
            // KeysViews.cs:280-310
            painter.hline(
                plot.x_range(),
                plot.center().y,
                Stroke::new(1., theme::role("VizGrid")),
            );
            let line = |sign, color: egui::Color32| {
                let points = samples[..count]
                    .iter()
                    .enumerate()
                    .map(|(i, sample)| {
                        pos2(
                            plot.left() + i as f32 * plot.width() / (count - 1) as f32,
                            plot.center().y - sign * sample * depth * (plot.height() * 0.5 - 4.),
                        )
                    })
                    .collect();
                painter.add(Shape::line(points, Stroke::new(1.3, color)));
            };
            if stereo {
                line(
                    -1.0,
                    theme::role(if on { "TextTertiary" } else { "BorderStrong" }),
                );
            }
            line(1.0, theme::role(if on { "VizInk" } else { "BorderStrong" }));
            painter.vline(
                plot.left() + preview.phase * plot.width(),
                plot.y_range(),
                Stroke::new(1.0, theme::role("TextAxis")),
            );
            painter.text(
                plot.min,
                Align2::LEFT_TOP,
                if stereo { "L R" } else { "mono" },
                FontId::proportional(9.),
                theme::role("TextAxis"),
            );
            let bar = Rect::from_center_size(
                pos2(rect.center().x, rect.bottom() - 8.),
                vec2(rect.width() - 16., 6.),
            );
            painter.rect_filled(bar, 3., theme::role("GraphBorder"));
            let pan = if stereo && on {
                preview.value * depth
            } else {
                0.
            };
            painter.circle_filled(
                bar.center() + vec2(pan * bar.width() * 0.5, 0.),
                3.,
                theme::role(if on { "VizInk" } else { "TextAxis" }),
            );
        }
        ui.horizontal_wrapped(|ui| {
            self.choices(ui, "tremmode", &["Mono", "Stereo"]);
            self.choices(ui, "tremsync", &["Free", "Tempo"]);
        });
        if self.value("tremsync") >= 0.5 {
            ui.horizontal_wrapped(|ui| self.choices(ui, "tremrate", &DIVISIONS));
        } else {
            self.knob(ui, "tremrate", "Rate", Quantity::Log(0.5, 15., "Hz", 1));
        }
        self.knob(ui, "tremdepth", "Depth", PERCENT);
    }
}
