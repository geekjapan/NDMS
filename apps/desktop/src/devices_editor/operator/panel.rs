// SPDX-License-Identifier: AGPL-3.0-only
// OperatorInstrumentCard, Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::{ALGORITHMS, Drag, NAMES, OUT, algorithm_tile, routing, units};
use crate::devices_editor::{
    Card, Chain, envelope, filter_graph,
    parameters::{
        Parameter, graph_entry, instrument_control, numbers::Numbers, record_touch, units::Quantity,
    },
    volt::wheel,
};
use crate::theme;
use eframe::egui::{self, Rect, Sense, Stroke, Ui};
use ndms_session::{Command, Stamp};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Operators,
    Algorithm,
    Env,
    Filter,
}

pub(in crate::devices_editor) fn envelope_target(ui: &Ui) -> usize {
    ui.data(|data| data.get_temp(ui.id().with("env-op")))
        .unwrap_or(3)
}

pub(in crate::devices_editor) struct Live<'a> {
    pub scope: &'a [f32],
    pub spectrum: Option<(f64, &'a [f32])>,
    pub pitch_wheel: Option<wheel::Route<'a>>,
    pub voices: Option<u32>,
    pub actions: Option<&'a ndms_effects::ActionSender>,
}

pub(in crate::devices_editor) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
) {
    let Some(reg) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == super::KIND)
    else {
        return;
    };
    if params.len() != reg.parameters.len() {
        return;
    }
    let Live {
        scope,
        spectrum,
        pitch_wheel: wheel,
        actions,
        voices,
    } = live;
    if !scope.is_empty() || spectrum.is_some_and(|(_, pcm)| !pcm.is_empty()) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(32));
    }
    let mut panel = Panel {
        card,
        chain,
        params,
        commands,
        definitions: reg.parameters,
        actions,
        voices,
        scope,
        algorithm: units::step(params[0].value(), ALGORITHMS.len() - 1),
        range: units::bend_range(params[44].value()),
    };
    ui.push_id(
        ("operator", card.id, chain.session.stamp().generation),
        |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4., 3.);
            ui.spacing_mut().interact_size = egui::vec2(24., 18.);
            ui.spacing_mut().button_padding.x = 3.;
            let width = ui.available_width().min(720.);
            if width >= 620. {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(116.);
                        panel.wheels(ui, wheel);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(width - 300.);
                        panel.tabs(ui, spectrum);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(176.);
                        panel.global(ui);
                    });
                });
            } else {
                panel.tabs(ui, spectrum);
                ui.separator();
                panel.wheels(ui, wheel);
                panel.global(ui);
            }
        },
    );
}

struct Panel<'a> {
    card: Card<'a>,
    chain: Chain<'a>,
    params: &'a [Parameter],
    definitions: &'a [ndms_instruments::Parameter],
    commands: &'a mut Vec<Command>,
    scope: &'a [f32],
    voices: Option<u32>,
    actions: Option<&'a ndms_effects::ActionSender>,
    algorithm: usize,
    range: f64,
}

impl Panel<'_> {
    fn set(&mut self, index: usize, value: f64) {
        if value as f32 != self.params[index].value() as f32 {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            });
        }
    }

    fn field(
        &mut self,
        ui: &mut Ui,
        numbers: &Numbers,
        index: usize,
        value: f64,
    ) -> egui::Response {
        let (name, scale) = units::definition(index, self.range);
        let (next, response, touch) = numbers.field(
            ui,
            index,
            &name,
            Quantity::Operator(scale),
            value,
            f64::from(self.definitions[index].default),
        );
        instrument_control(ui, &response, self.card, self.chain, index);
        record_touch(ui, self.card, self.chain, index, touch);
        if let Some(next) = next {
            self.set(index, next);
        }
        response
    }

    fn control(
        &mut self,
        ui: &mut Ui,
        numbers: &Numbers,
        index: usize,
        original: f64,
        kind: Control,
    ) {
        let stamp = self.chain.session.stamp();
        let key = ui.id().with(("gesture", index));
        let active = ui
            .data(|data| data.get_temp::<(Stamp, f64)>(key))
            .filter(|(owner, _)| *owner == stamp);
        let mut value = active.map_or(original, |(_, v)| v);
        let (name, scale) = units::definition(index, self.range);
        let response = match kind {
            Control::Knob => {
                let (rect, response) =
                    ui.allocate_exact_size(egui::Vec2::splat(24.), Sense::click_and_drag());
                if response.dragged_by(egui::PointerButton::Primary) {
                    let fine =
                        ui.input(|i| i.modifiers.shift || i.modifiers.command || i.modifiers.ctrl);
                    let delta =
                        f64::from(response.drag_delta().y) / if fine { 1400. } else { 140. };
                    value = (value - delta).clamp(0., 1.);
                }
                let color = if matches!(scale, units::Scale::Fine) {
                    theme::SOLO
                } else {
                    theme::AMBER
                };
                draw_knob(ui, rect, scale.snap(value) as f32, color);
                response.on_hover_cursor(egui::CursorIcon::ResizeVertical)
            }
            Control::Slider | Control::Mod => {
                let slider = egui::Slider::new(&mut value, 0.0..=1.0).show_value(false);
                if matches!(kind, Control::Mod) {
                    ui.add(slider.vertical())
                } else {
                    ui.add(slider)
                }
            }
        };
        let response = response.on_hover_text(name.as_ref());
        response.widget_info(|| {
            egui::WidgetInfo::slider(response.enabled(), value, format!("{name} control"))
        });
        instrument_control(ui, &response, self.card, self.chain, index);
        let typing = graph_entry::option_clicked(ui, &response);
        let focused = ui.input(|i| i.focused && !i.key_pressed(egui::Key::Escape));
        let dragging = response.dragged_by(egui::PointerButton::Primary);
        let start = response.drag_started_by(egui::PointerButton::Primary);
        let held = focused && dragging && (start || active.is_some());
        if matches!(kind, Control::Mod)
            && (held || active.is_some())
            && let Some(sender) = self.actions
        {
            ndms_instruments::preview_operator_modulation(sender, held.then_some(value as f32));
            if held {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(32));
            }
        }
        if held {
            ui.data_mut(|d| d.insert_temp(key, (stamp, value)));
            value = scale.snap(value);
            record_touch(ui, self.card, self.chain, index, Some((value, false)));
        } else {
            ui.data_mut(|d| d.remove::<(Stamp, f64)>(key));
            let release =
                response.drag_stopped_by(egui::PointerButton::Primary) && active.is_some();
            if focused && !typing && response.double_clicked() {
                value = f64::from(self.definitions[index].default);
                self.set(index, value);
            } else if focused
                && !typing
                && (release || (response.changed() && !dragging && !response.drag_stopped()))
            {
                value = scale.snap(value);
                record_touch(ui, self.card, self.chain, index, Some((value, true)));
                self.set(index, value);
            } else {
                value = original;
            }
        }
        if matches!(kind, Control::Mod) {
            ui.label(theme::secondary("Mod"));
        }
        ui.spacing_mut().interact_size.y = 18.;
        let field = self.field(ui, numbers, index, value);
        if typing {
            field.request_focus();
        }
    }

    fn fields(&mut self, ui: &mut Ui, fields: &[(usize, &str)]) {
        let numbers = Numbers::new(
            ui,
            Some(self.chain.session.stamp()),
            fields.iter().map(|(i, _)| *i).collect(),
        );
        let columns = if fields.len() == 4 && ui.available_width() < 260. {
            2
        } else {
            fields.len()
        };
        let w = ((ui.available_width() + 4.) / columns as f32 - 4.).clamp(40., 96.);
        for row in fields.chunks(columns) {
            ui.horizontal_top(|ui| {
                for &(i, label) in row {
                    cell(ui, w, |ui| {
                        ui.label(theme::secondary(label));
                        if matches!(i, 6..=33 | 35..=37 | 39..=40) {
                            self.control(ui, &numbers, i, self.params[i].value(), Control::Knob);
                        } else {
                            self.field(ui, &numbers, i, self.params[i].value());
                        }
                    });
                }
            });
        }
    }

    fn chips(&mut self, ui: &mut Ui, index: usize, labels: &[&str]) {
        let steps = labels.len() - 1;
        let selected = units::step(self.params[index].value(), steps);
        for (i, label) in labels.iter().enumerate() {
            let response = ui.selectable_label(i == selected, *label);
            instrument_control(ui, &response, self.card, self.chain, index);
            if response.clicked() {
                self.set(index, i as f64 / steps as f64);
            }
        }
    }

    fn tabs(&mut self, ui: &mut Ui, spectrum: Option<(f64, &[f32])>) {
        let key = ui.id().with("tab");
        let mut tab = ui.data(|d| d.get_temp::<Tab>(key)).unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            for (value, name) in [
                (Tab::Operators, "Operators"),
                (Tab::Algorithm, "Algorithm"),
                (Tab::Env, "Env"),
                (Tab::Filter, "Filter · Amp"),
            ] {
                ui.selectable_value(&mut tab, value, name);
            }
        });
        ui.data_mut(|d| d.insert_temp(key, tab));
        ui.separator();
        let gesture = ui.id().with("routing-drag");
        if tab != Tab::Algorithm {
            ui.data_mut(|data| data.remove::<Drag>(gesture));
        }
        ui.push_id(tab as u8, |ui| match tab {
            Tab::Operators => self.operators(ui),
            Tab::Algorithm => self.algorithm(ui, gesture),
            Tab::Env => self.envelopes(ui),
            Tab::Filter => self.filter(ui, spectrum),
        });
    }

    fn algorithm(&mut self, ui: &mut Ui, gesture: egui::Id) {
        let mut picked = None;
        let width = ((ui.available_width() + 4.) / 11. - 4.).clamp(26., 34.);
        ui.horizontal_wrapped(|ui| {
            for (choice, &(_, description)) in ALGORITHMS.iter().enumerate() {
                let response =
                    algorithm_tile(ui, width, choice, choice == self.algorithm, description);
                instrument_control(ui, &response, self.card, self.chain, 0);
                if response.clicked() {
                    picked = Some(choice);
                }
            }
        });
        self.fields(ui, &[(1, "Feedback")]);
        ui.label("Routing")
            .on_hover_text("Drag an operator onto another operator or out");
        let rerouted = routing(ui, self.algorithm, self.chain.session.stamp(), gesture);
        if let Some(next) = picked.or(rerouted).filter(|&next| next != self.algorithm) {
            self.set(0, next as f64 / (ALGORITHMS.len() - 1) as f64);
        }
    }

    fn operators(&mut self, ui: &mut Ui) {
        let wide = ui.available_width() >= 314.;
        let space = ui.available_width() - if wide { 110. } else { 6. };
        let dial = ((space - 76.) / 3.).clamp(38., 58.);
        let widths = [dial, dial, dial, (space - 3. * dial - 12.).max(54.)];
        let headers = ["CRS", "Semi", "Fine", "Level"];
        if wide {
            ui.horizontal_top(|ui| {
                for (label, w) in [("OP", 54.), ("Wave", 44.)]
                    .into_iter()
                    .chain(headers.into_iter().zip(widths))
                {
                    ui.add_sized([w, 12.], egui::Label::new(theme::secondary(label)));
                }
            });
        }
        for (op, &target) in ALGORITHMS[self.algorithm].0.iter().enumerate() {
            if op != 0 {
                ui.separator();
            }
            let base = 2 + op * 8;
            let role = if target == OUT {
                format!("{} out", NAMES[op])
            } else {
                format!("{} → {}", NAMES[op], NAMES[target])
            };
            ui.push_id(op, |ui| {
                let values = |ui: &mut Ui, panel: &mut Self| {
                    let indices = [base, 60 + op, base + 1, base + 2];
                    let numbers =
                        Numbers::new(ui, Some(panel.chain.session.stamp()), indices.to_vec());
                    for ((index, width), label) in indices.into_iter().zip(widths).zip(headers) {
                        cell(ui, width, |ui| {
                            if !wide {
                                ui.label(theme::secondary(label));
                            }
                            let kind = if index == base + 2 {
                                Control::Slider
                            } else {
                                Control::Knob
                            };
                            ui.spacing_mut().slider_width = width - 2.;
                            ui.spacing_mut().interact_size.y = 24.;
                            panel.control(ui, &numbers, index, panel.params[index].value(), kind);
                        });
                    }
                };
                ui.horizontal_top(|ui| {
                    let color = if target == OUT {
                        theme::INK
                    } else {
                        theme::SOLO
                    };
                    ui.add_sized(
                        [54., 34.],
                        egui::Label::new(
                            egui::RichText::new(role)
                                .strong()
                                .color(theme::color(color)),
                        ),
                    );
                    self.waves(ui, base + 3);
                    if wide {
                        values(ui, self);
                    } else {
                        ui.label(units::WAVES[units::step(self.params[base + 3].value(), 3)]);
                    }
                });
                if !wide {
                    ui.horizontal_top(|ui| values(ui, self));
                }
            });
        }
    }

    fn waves(&mut self, ui: &mut Ui, index: usize) {
        let selected = units::step(self.params[index].value(), 3);
        let (area, _) = ui.allocate_exact_size(egui::vec2(44., 34.), Sense::hover());
        for (i, name) in units::WAVES.iter().enumerate() {
            let rect = Rect::from_min_size(
                area.min + egui::vec2((i % 2) as f32 * 22., (i / 2) as f32 * 17.),
                egui::vec2(21., 16.),
            );
            let response = ui
                .interact(rect, ui.id().with((index, i)), Sense::click())
                .on_hover_text(*name);
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::RadioButton,
                    ui.is_enabled(),
                    selected == i,
                    format!("{} {name}", NAMES[(index - 5) / 8]),
                )
            });
            instrument_control(ui, &response, self.card, self.chain, index);
            if response.clicked() {
                self.set(index, i as f64 / 3.);
            }
            let active = selected == i;
            let tint = if active {
                theme::AMBER
            } else if response.hovered() {
                theme::INK
            } else {
                theme::MUTED
            };
            ui.painter().rect_filled(
                rect,
                2,
                theme::color(if active { theme::SELECTED } else { theme::WELL }),
            );
            let points = (0..=24)
                .map(|n| {
                    let x = n as f32 / 24.;
                    let amplitude = match i {
                        0 => (std::f32::consts::TAU * x).sin(),
                        1 => 4. * (x - 0.5).abs() - 1.,
                        2 => 2. * x - 1.,
                        _ if x < 0.5 => 1.,
                        _ => -1.,
                    };
                    egui::pos2(rect.left() + 3. + 15. * x, rect.center().y - 4. * amplitude)
                })
                .collect();
            ui.painter().add(egui::Shape::line(
                points,
                Stroke::new(1.25, theme::color(tint)),
            ));
        }
    }

    fn envelopes(&mut self, ui: &mut Ui) {
        let mut op = envelope_target(ui);
        ui.horizontal_wrapped(|ui| {
            for (i, name) in NAMES.iter().enumerate() {
                ui.selectable_value(&mut op, i, *name);
            }
            self.chips(ui, 50 + 3 * op, units::SHAPES);
        });
        ui.data_mut(|data| data.insert_temp(ui.id().with("env-op"), op));
        let target = ALGORITHMS[self.algorithm].0[op];
        ui.label(if target == OUT {
            "carrier → out".into()
        } else {
            format!("mod → {}", NAMES[target])
        });
        envelope::show(
            ui,
            self.card,
            self.chain.session.stamp(),
            self.params,
            self.commands,
            self.scope,
        );
        let base = 6 + op * 8;
        self.fields(
            ui,
            &[
                (base, "Attack"),
                (base + 1, "Decay"),
                (base + 2, "Sustain"),
                (base + 3, "Release"),
            ],
        );
        self.fields(
            ui,
            &[(48 + op * 3, "Decay curve"), (49 + op * 3, "Release curve")],
        );
        self.fields(ui, &[(41, "Key → LVL"), (47, "Vel → LVL")]);
    }

    fn filter(&mut self, ui: &mut Ui, spectrum: Option<(f64, &[f32])>) {
        ui.horizontal_wrapped(|ui| {
            self.chips(ui, 34, units::FILTERS);
            ui.label(format!(
                "Q {:.1}",
                1. / (2. - 1.9 * self.params[36].value())
            ));
        });
        filter_graph::show(
            ui,
            self.card,
            self.chain,
            self.params,
            self.commands,
            spectrum,
        );
        if let Some(bars) = self.scope.get(..32) {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.), Sense::hover());
            response.on_hover_text("Harmonics 1–32 · pre-volume");
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 2, theme::color(theme::WELL));
            let w = rect.width() / 32.;
            for (i, &bar) in bars.iter().enumerate() {
                if bar > 0. {
                    let x = rect.left() + (i as f32 + 0.5) * w;
                    painter.vline(
                        x,
                        rect.bottom() - bar * rect.height()..=rect.bottom(),
                        Stroke::new((w - 1.).max(1.), theme::color(theme::SOLO)),
                    );
                }
            }
        }
        self.fields(
            ui,
            &[(35, "Freq"), (36, "Reso"), (37, "Volume"), (39, "Glide")],
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary("Key trk"));
            self.chips(ui, 46, &["0", "½", "1"]);
        });
        self.fields(ui, &[(46, "Filter key track")]);
    }

    fn global(&mut self, ui: &mut Ui) {
        ui.push_id("global", |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::strong("Global", 12.));
                if self.params[42].value() >= 0.5
                    && let Some(active) = self.voices
                {
                    ui.label(format!("{}/1", active.min(1)));
                }
            });
            let numbers = Numbers::new(ui, Some(self.chain.session.stamp()), vec![38, 1, 35, 39]);
            for (index, label) in [(38, "FM"), (1, "Feedback"), (35, "Tone"), (39, "Glide")] {
                ui.horizontal(|ui| {
                    ui.add_sized([52., 18.], egui::Label::new(theme::secondary(label)));
                    ui.spacing_mut().slider_width = 56.;
                    self.control(
                        ui,
                        &numbers,
                        index,
                        self.params[index].value(),
                        Control::Slider,
                    );
                });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::secondary("Bend"));
                for stop in [2, 5, 12] {
                    let response =
                        ui.selectable_label(self.range == f64::from(stop), format!("±{stop}"));
                    instrument_control(ui, &response, self.card, self.chain, 44);
                    if response.clicked() {
                        self.set(44, f64::from(stop - 1) / 11.);
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (index, label) in [(42, "Mono"), (40, "Vel → FM")] {
                    let mut on = self.params[index].value() >= 0.5;
                    let response = ui.checkbox(&mut on, label);
                    instrument_control(ui, &response, self.card, self.chain, index);
                    if response.changed() {
                        self.set(index, f64::from(on));
                    }
                }
            });
            self.fields(ui, &[(40, "Vel → FM"), (37, "Volume")]);
        });
    }

    fn wheels(&mut self, ui: &mut Ui, route: Option<wheel::Route<'_>>) {
        let position = |slot: usize, index: usize| {
            self.scope
                .get(slot)
                .map_or(self.params[index].value(), |v| f64::from(*v))
        };
        let bend = position(40, 43);
        let amount = position(41, 45);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(56.);
                let response = wheel::show(
                    ui,
                    self.chain.session,
                    route,
                    self.range,
                    wheel::Pitch::Bass(bend),
                );
                instrument_control(ui, &response, self.card, self.chain, 43);
            });
            ui.vertical(|ui| {
                ui.set_width(54.);
                ui.spacing_mut().slider_width = 54.;
                let numbers = Numbers::new(ui, Some(self.chain.session.stamp()), vec![45]);
                self.control(ui, &numbers, 45, amount, Control::Mod);
            });
        });
    }
}

#[derive(Clone, Copy)]
enum Control {
    Knob,
    Slider,
    Mod,
}

fn cell(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.spacing_mut().interact_size.x = (width - 2.).min(64.);
            add(ui);
        },
    );
}

fn draw_knob(ui: &Ui, rect: Rect, value: f32, color: egui::Color32) {
    let painter = ui.painter_at(rect);
    let center = rect.center();
    let dir = |t| egui::Vec2::angled(std::f32::consts::PI * (0.75 + 1.5 * t));
    for (end, color) in [(1., theme::GRID), (value, color)] {
        let arc = (0..=24)
            .map(|i| center + dir(i as f32 / 24. * end) * 10.)
            .collect();
        painter.add(egui::Shape::line(arc, Stroke::new(2., theme::color(color))));
    }
    painter.line_segment(
        [center, center + dir(value) * 7.],
        Stroke::new(1.7, theme::color(theme::INK)),
    );
}
