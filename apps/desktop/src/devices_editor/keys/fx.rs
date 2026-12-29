// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// KeysInstrumentCard and KeysTremView at ea4778c2.

use super::*;
use crate::devices_editor::parameters::{instrument_control, record_touch};
use egui::{Align, Layout, RichText, pos2, vec2};

pub(super) struct Panel<'a> {
    pub card: Card<'a>,
    pub chain: Chain<'a>,
    pub parameter: &'a dyn Fn(&str) -> Option<(usize, f64)>,
    pub commands: &'a mut Vec<Command>,
}

impl Panel<'_> {
    pub fn show(&mut self, ui: &mut Ui, phase: Option<f32>) {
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
                ui.spacing_mut().item_spacing = vec2(gap, 2.0);
                ui.spacing_mut().interact_size.y = 18.0;
                ui.spacing_mut().button_padding.x = 3.0;
                self.section(ui, preamp, "Preamp", Some("preon"), |this, ui| {
                    this.number(ui, "drive", "Drive %", 0.0, 100.0);
                    this.number(ui, "bass", "Bass dB", -12.0, 12.0);
                    this.number(ui, "treble", "Treble dB", -12.0, 12.0);
                });
                self.section(ui, trem, "Tremolo", Some("tremon"), |this, ui| {
                    this.tremolo(ui, phase);
                });
                self.section(ui, phaser, "Phaser", Some("phaseron"), |this, ui| {
                    this.number(ui, "phaserrate", "Rate Hz", 0.05, 5.0);
                    this.number(ui, "phaserdepth", "Depth %", 0.0, 100.0);
                });
                self.section(ui, chorus, "Chorus", Some("choruson"), |this, ui| {
                    this.number(ui, "chorusmix", "Mix %", 0.0, 100.0);
                    ui.small("2× BBD");
                });
                self.section(ui, cabinet, "Cabinet", None, |this, ui| {
                    this.choices(ui, "cab", &["Off", "Suitcase", "Combo", "DI"]);
                });
                self.section(ui, output, "Output", None, |this, ui| {
                    this.number(ui, "volume", "Volume %", 0.0, 100.0);
                    let volume = this.value("volume");
                    if volume <= 0.001 {
                        ui.small("−∞ dB");
                    } else {
                        let db = if volume >= 0.8 {
                            (volume - 0.8) * 30.0
                        } else {
                            60.0 * (volume / 0.8).log10()
                        };
                        ui.small(format!("{db:+.1} dB"));
                    }
                    this.number(ui, "pan", "Pan %", -100.0, 100.0);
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
                        let on = self.value(id) >= 0.5;
                        let response = ui
                            .selectable_label(on, title)
                            .on_hover_text("Toggle effect");
                        if response.clicked() {
                            self.set(id, f64::from(!on));
                        }
                        if !on {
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

    fn value(&self, id: &str) -> f64 {
        (self.parameter)(id).map_or(0.0, |(_, value)| value)
    }

    fn set(&mut self, id: &str, value: f64) {
        if let Some((index, current)) = (self.parameter)(id)
            && (value - current).abs() > 1e-7
        {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            });
        }
    }

    fn number(&mut self, ui: &mut Ui, id: &str, label: &str, min: f64, max: f64) {
        let Some((index, value)) = (self.parameter)(id) else {
            return;
        };
        let exponential = min > 0.0;
        let scaled = if exponential {
            min * (max / min).powf(value)
        } else {
            min + (max - min) * value
        };
        let normalized = |v: f64| {
            if exponential {
                (v / min).ln() / (max / min).ln()
            } else {
                (v - min) / (max - min)
            }
        };
        let decimals = if exponential {
            2
        } else {
            usize::from(max == 12.0)
        };
        ui.push_id(id, |ui| {
            ui.small(label);
            let (edit, response, touch) = mixer::number_response_with_touch(
                ui,
                scaled,
                min..=max,
                (max - min) / 250.0,
                decimals,
                label,
            );
            instrument_control(ui, &response, self.card, self.chain, index);
            record_touch(
                ui,
                self.card,
                self.chain,
                index,
                touch.map(|(v, released)| (normalized(v), released)),
            );
            if let Some(edit) = edit {
                self.set(id, normalized(edit).clamp(0.0, 1.0));
            }
        });
    }

    fn choices(&mut self, ui: &mut Ui, id: &str, labels: &[&str]) {
        let limit = (labels.len() - 1) as f64;
        let current = (self.value(id) * limit).round() as usize;
        for (i, label) in labels.iter().enumerate() {
            if ui
                .selectable_label(i == current, RichText::new(*label).small())
                .clicked()
            {
                self.set(id, i as f64 / limit);
            }
        }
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
            let depth = self.value("tremdepth") as f32
                * if self.value("tremon") >= 0.5 {
                    1.0
                } else {
                    0.15
                };
            let plot = rect.shrink(4.0);
            let line = |sign, color| {
                let points = samples[..count]
                    .iter()
                    .enumerate()
                    .map(|(i, sample)| {
                        pos2(
                            plot.left() + i as f32 * plot.width() / (count - 1) as f32,
                            plot.center().y - sign * sample * depth * plot.height() * 0.5,
                        )
                    })
                    .collect();
                painter.add(Shape::line(points, Stroke::new(1.3, theme::color(color))));
            };
            if self.value("tremmode") >= 0.5 {
                line(-1.0, theme::MUTED);
            }
            line(1.0, theme::AMBER);
            painter.vline(
                plot.left() + preview.phase * plot.width(),
                plot.y_range(),
                Stroke::new(1.0, theme::color(theme::SUBTLE)),
            );
        }
        ui.horizontal_wrapped(|ui| {
            self.choices(ui, "tremmode", &["Mono", "Stereo"]);
            self.choices(ui, "tremsync", &["Free", "Tempo"]);
        });
        if self.value("tremsync") >= 0.5 {
            ui.horizontal_wrapped(|ui| {
                self.choices(
                    ui,
                    "tremrate",
                    &["1/1", "1/2", "1/4", "1/8", "1/8T", "1/16", "1/16T", "1/32"],
                )
            });
        } else {
            self.number(ui, "tremrate", "Rate Hz", 0.5, 15.0);
        }
        self.number(ui, "tremdepth", "Depth %", 0.0, 100.0);
    }
}
