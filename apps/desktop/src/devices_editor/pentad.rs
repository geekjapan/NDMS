// SPDX-License-Identifier: AGPL-3.0-only
// PentadInstrumentCard.cs and Pentad.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod fields;
mod meters;
pub(super) use fields::{Format, definition};

pub(super) const KIND: i32 = 14;

#[cfg(test)]
mod tests;

use super::{
    Card, Chain, envelope, filter_graph,
    parameters::{self, Parameter},
    volt::{Live, wheel},
};
use crate::settings::loc;
use crate::theme;
use eframe::egui::{self, Ui};
use ndms_session::Command;

#[derive(Clone, Copy, Default, PartialEq)]
enum Center {
    #[default]
    Oscillators,
    Filter,
    Env,
    PolyMod,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Right {
    #[default]
    Mixer,
    Output,
    Voices,
}

enum Wave {
    Saw,
    Triangle,
    Pulse,
    Square,
}

struct Panel<'a> {
    card: Card<'a>,
    chain: Chain<'a>,
    params: &'a [Parameter],
    registry: &'static [ndms_instruments::Parameter],
    commands: &'a mut Vec<Command>,
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
    else {
        return;
    };
    if params.len() != registration.parameters.len() {
        return;
    }
    let mut panel = Panel {
        card,
        chain,
        params,
        registry: registration.parameters,
        commands,
    };
    ui.push_id(
        ("pentad", card.id, chain.session.stamp().generation),
        |ui| {
            let width = ui.available_width().min(760.);
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::vec2(4., 3.);
            ui.spacing_mut().button_padding = egui::vec2(4., 2.);
            ui.spacing_mut().interact_size = egui::vec2(32., 18.);
            if !live.scope.is_empty() {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(32));
            }
            let key = ui.id().with("tabs");
            let (mut center, mut right) = ui
                .data(|d| d.get_temp::<(Center, Right)>(key))
                .unwrap_or_default();
            if width >= 680. {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(110.);
                        panel.wheels(ui, live.pitch_wheel);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(width - 328.);
                        panel.center(ui, &mut center, &live);
                    });
                    ui.vertical(|ui| {
                        ui.set_width(210.);
                        panel.right(ui, &mut right, live.scope);
                    });
                });
            } else {
                panel.wheels(ui, live.pitch_wheel);
                ui.separator();
                panel.center(ui, &mut center, &live);
                ui.separator();
                panel.right(ui, &mut right, live.scope);
            }
            ui.data_mut(|d| d.insert_temp(key, (center, right)));
        },
    );
}

impl Panel<'_> {
    fn index(&self, id: &str) -> usize {
        self.registry
            .iter()
            .position(|p| p.id == id)
            .expect("registered Pentad control")
    }

    fn value(&self, id: &str) -> f64 {
        self.params[self.index(id)].value()
    }

    fn on(&self, id: &str) -> bool {
        self.value(id) > 0.5
    }

    fn bind(
        &mut self,
        ui: &Ui,
        index: usize,
        response: &egui::Response,
        change: Option<f64>,
        touch: Option<(f64, bool)>,
    ) {
        parameters::instrument_control(ui, response, self.card, self.chain, index);
        if self
            .chain
            .session
            .device_id(self.chain.track, self.card.stage, self.card.slot)
            == Some(self.card.id)
        {
            parameters::record_touch(
                ui,
                self.card,
                self.chain,
                index,
                touch.or_else(|| change.map(|v| (v, true))),
            );
        }
        if let Some(value) = change
            && value as f32 != self.params[index].value() as f32
        {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            });
        }
    }

    fn field(&mut self, ui: &mut Ui, id: &'static str, label: &str) {
        let index = self.index(id);
        let (name, format) = definition(id, self.on("lfosync"));
        let width = match format {
            Format::Choice(_) | Format::NamedSwitch(_) | Format::Seed => 76.,
            _ => 58.,
        };
        let caption = egui::WidgetText::from(theme::secondary(label)).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        );
        if ui.layout().main_wrap()
            && ui.available_size_before_wrap().x
                < width + caption.size().x + ui.spacing().item_spacing.x
        {
            ui.end_row();
        }
        if !label.is_empty() {
            let title = ui.label(caption).on_hover_text(name);
            parameters::cv_control(ui, &title, index);
        }
        ui.push_id((id, self.chain.session.stamp().revision), |ui| {
            ui.spacing_mut().text_edit_width = width;
            let (next, response, touch) = format.edit(
                ui,
                name,
                self.params[index].value(),
                self.registry[index].default.into(),
            );
            self.bind(ui, index, &response, next, touch);
        });
    }

    fn button(&mut self, ui: &mut Ui, id: &'static str, label: &str, lit: bool, next: f64) {
        let response = ui
            .selectable_label(lit, label)
            .on_hover_text(definition(id, false).0);
        self.bind(
            ui,
            self.index(id),
            &response,
            response.clicked().then_some(next),
            None,
        );
    }

    fn toggle(&mut self, ui: &mut Ui, id: &'static str, label: &str) {
        let on = self.on(id);
        self.button(ui, id, label, on, f64::from(!on));
    }

    fn choices(&mut self, ui: &mut Ui, id: &'static str, label: &str) {
        let Some((options, active)) = definition(id, false).1.selection(self.value(id)) else {
            unreachable!()
        };
        let last = (options.len() - 1) as f64;
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary(label));
            for (i, option) in options.iter().enumerate() {
                self.button(ui, id, option, active == i, i as f64 / last);
            }
        });
    }

    fn wave(&mut self, ui: &mut Ui, id: &'static str, shape: Wave) {
        let on = self.on(id);
        let icon = ui.id().with(id);
        let (label, points): (&str, &[(f32, f32)]) = match shape {
            Wave::Saw => ("Saw", &[(0., 1.), (0.5, 0.), (0.5, 1.), (1., 0.), (1., 1.)]),
            Wave::Triangle => ("Triangle", &[(0., 0.5), (0.25, 0.), (0.75, 1.), (1., 0.5)]),
            Wave::Pulse => (
                "Pulse",
                &[
                    (0., 1.),
                    (0., 0.),
                    (0.32, 0.),
                    (0.32, 1.),
                    (1., 1.),
                    (1., 0.),
                ],
            ),
            Wave::Square => (
                "Square",
                &[(0., 1.), (0., 0.), (0.5, 0.), (0.5, 1.), (1., 1.), (1., 0.)],
            ),
        };
        let chip = egui::Button::new((egui::Atom::custom(icon, [14., 7.]), label))
            .selected(on)
            .atom_ui(ui);
        if let Some(rect) = chip.rect(icon) {
            let path = points
                .iter()
                .map(|&(x, y)| rect.lerp_inside(egui::vec2(x, y)))
                .collect();
            ui.painter().line(
                path,
                egui::Stroke::new(1.25, if on { theme::AMBER } else { theme::MUTED }),
            );
        }
        let response = chip.response.on_hover_text(definition(id, false).0);
        self.bind(
            ui,
            self.index(id),
            &response,
            response.clicked().then_some(f64::from(!on)),
            None,
        );
    }

    fn slider(&mut self, ui: &mut Ui, id: &'static str, active: bool) {
        let original = self.value(id);
        let index = self.index(id);
        let (name, format) = definition(id, false);
        if ui.layout().main_wrap() && ui.available_size_before_wrap().x < 122. {
            ui.end_row();
        }
        ui.push_id(("level", id, self.chain.session.stamp().revision), |ui| {
            if !active {
                ui.multiply_opacity(0.55);
            }
            let key = ui.id().with("drag");
            let mut value = ui.data(|d| d.get_temp::<f64>(key)).unwrap_or(original);
            let vertical = id == "modwheel";
            ui.spacing_mut().slider_width = if vertical { 54. } else { 62. };
            let slider = egui::Slider::new(&mut value, 0.0..=1.0)
                .show_value(false)
                .smart_aim(false);
            let response = ui
                .add(if vertical { slider.vertical() } else { slider })
                .on_hover_text(name);
            if vertical {
                ui.label(theme::secondary(loc("Mod")));
            }
            let focused = ui.input(|i| i.focused && !i.key_pressed(egui::Key::Escape));
            if focused {
                let touch = crate::mixer::pointer_touch(ui, &response, value, original);
                let change = crate::mixer::finish_gesture(ui, key, original, value, &response);
                self.bind(ui, index, &response, change, touch);
            } else {
                if response.dragged() {
                    ui.ctx().stop_dragging();
                }
                ui.data_mut(|d| d.remove::<f64>(key));
            }
            if response.dragged() {
                ui.label(format.text(value));
            } else {
                self.field(ui, id, "");
            }
        });
    }

    fn slider_row(&mut self, ui: &mut Ui, id: &'static str, label: &str) {
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary(label));
            self.slider(ui, id, true);
        });
    }

    fn wheels(&mut self, ui: &mut Ui, route: Option<wheel::Route<'_>>) {
        let range = 1. + (11. * self.value("bendrange")).round();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(50.);
                let response = wheel::show(
                    ui,
                    self.chain.session,
                    route,
                    range,
                    wheel::Pitch::Stored(self.value("bend")),
                );
                parameters::instrument_control(
                    ui,
                    &response,
                    self.card,
                    self.chain,
                    self.index("bend"),
                );
            });
            ui.vertical(|ui| {
                ui.set_width(54.);
                self.slider(ui, "modwheel", true);
            });
        });
    }

    fn center(&mut self, ui: &mut Ui, tab: &mut Center, live: &Live<'_>) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(tab, Center::Oscillators, "Oscillators");
            ui.selectable_value(tab, Center::Filter, loc("Filter"));
            ui.selectable_value(tab, Center::Env, loc("Env"));
            ui.selectable_value(tab, Center::PolyMod, "Poly Mod");
        });
        ui.separator();
        ui.push_id("center", |ui| match tab {
            Center::Oscillators => {
                self.oscillators(ui);
                meters::voices(ui, live.scope, self.value("polyphony"));
            }
            Center::Filter => {
                ui.label(theme::secondary("4-pole LP · 24 dB/oct"));
                filter_graph::show(
                    ui,
                    self.card,
                    self.chain,
                    self.params,
                    self.commands,
                    live.spectrum,
                );
                ui.horizontal_wrapped(|ui| {
                    self.field(ui, "cutoff", "Cutoff");
                    self.field(ui, "reso", "Reso");
                    self.field(ui, "fenvamt", "Envelope");
                });
                ui.horizontal_wrapped(|ui| {
                    self.field(ui, "keytrk", "Keytrack");
                    for (v, label) in [(0., "0"), (0.5, "½"), (1., "1")] {
                        self.button(ui, "keytrk", label, self.value("keytrk") == v, v);
                    }
                });
            }
            Center::Env => {
                self.toggle(ui, "releaseon", "Release");
                envelope::show(
                    ui,
                    self.card,
                    self.chain,
                    self.params,
                    self.commands,
                    live.scope,
                );
            }
            Center::PolyMod => self.modulation(ui),
        });
    }

    fn oscillators(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary("Vintage drift"));
            self.slider(ui, "drift", true);
            self.reroll(ui);
        });
        for (name, oct, semi, fine, pw) in [
            ("Osc A", "oaoct", "oasemi", "oafine", "oapw"),
            ("Osc B", "oboct", "obsemi", "obfine", "obpw"),
        ] {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(name, 12.));
                self.field(ui, oct, "");
                self.field(ui, semi, "Semi");
                self.field(ui, fine, "Fine");
            });
            ui.horizontal_wrapped(|ui| {
                if oct == "oaoct" {
                    self.wave(ui, "oasaw", Wave::Saw);
                    self.wave(ui, "oapulse", Wave::Pulse);
                    self.toggle(ui, "oasync", "Sync");
                } else {
                    self.wave(ui, "obsaw", Wave::Saw);
                    self.wave(ui, "obtri", Wave::Triangle);
                    self.wave(ui, "obpulse", Wave::Pulse);
                    self.toggle(ui, "oblofreq", "Lo freq");
                    self.toggle(ui, "obkbd", "Kbd");
                }
                ui.label(theme::secondary("PW"));
                self.slider(
                    ui,
                    pw,
                    self.on(if pw == "oapw" { "oapulse" } else { "obpulse" }),
                );
            });
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| self.field(ui, "glide", "Glide time"));
        self.choices(ui, "glidemode", "Glide");
        self.choices(ui, "voicemode", "Mode");
    }

    fn modulation(&mut self, ui: &mut Ui) {
        let dests = [
            ("pmfreqa", "Osc A freq"),
            ("pmpwa", "Osc A PW"),
            ("pmfilter", "Filter cutoff"),
        ];
        let active: Vec<_> = dests
            .iter()
            .filter(|(id, _)| self.on(id))
            .map(|(_, label)| *label)
            .collect();
        let sources = [("pmenv", "Filter env"), ("pmoscb", "Osc B")];
        let routes = active.len()
            * sources
                .iter()
                .filter(|(id, _)| self.value(id) > 0.001)
                .count();
        ui.label(theme::strong(
            format!("{routes} active routes per voice"),
            12.,
        ));
        let destination = if active.is_empty() {
            "No destination".into()
        } else {
            active.join(" + ")
        };
        for (id, label) in sources {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::secondary(label));
                self.slider(ui, id, !active.is_empty() && self.value(id) >= 0.001);
                let text = format!("→ {destination}");
                if active.is_empty() || self.value(id) < 0.001 {
                    ui.label(theme::secondary(text));
                } else {
                    ui.label(text);
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            for (id, name) in dests {
                self.toggle(ui, id, name);
            }
        });
        for (id, label) in [
            ("velamp", "Vel → amp"),
            ("velfilt", "Vel → filt"),
            ("atcutoff", "AT → cut"),
            ("atlfo", "AT → LFO"),
        ] {
            self.slider_row(ui, id, label);
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::strong(loc("LFO"), 12.));
            self.wave(ui, "lfotri", Wave::Triangle);
            self.wave(ui, "lfosaw", Wave::Saw);
            self.wave(ui, "lfosquare", Wave::Square);
        });
        self.choices(ui, "lfosync", "Tempo");
        ui.horizontal_wrapped(|ui| {
            self.field(ui, "lforate", "Rate");
            self.field(ui, "lfoamt", "Amount");
        });
        ui.separator();
        ui.label(theme::strong("Wheel Mod", 12.));
        ui.horizontal_wrapped(|ui| {
            for (id, label) in [
                ("wmfreqa", "Freq A"),
                ("wmfreqb", "Freq B"),
                ("wmfilter", "Wheel filter"),
                ("wmpwa", "PW A"),
                ("wmpwb", "PW B"),
            ] {
                self.toggle(ui, id, label);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary(loc("LFO")));
            self.slider(ui, "wmmix", true);
            ui.label(theme::secondary("Noise"));
        });
    }

    fn right(&mut self, ui: &mut Ui, tab: &mut Right, scope: &[f32]) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(tab, Right::Mixer, loc("Mixer"));
            ui.selectable_value(tab, Right::Output, loc("Output"));
            ui.selectable_value(tab, Right::Voices, loc("Voices"));
        });
        ui.separator();
        ui.push_id("right", |ui| match tab {
            Right::Mixer => {
                for (id, on, label) in [
                    ("mixa", "mixaon", "Osc A"),
                    ("mixb", "mixbon", "Osc B"),
                    ("mixnoise", "mixnoiseon", "Noise"),
                ] {
                    ui.horizontal_wrapped(|ui| {
                        self.toggle(ui, on, label);
                        self.slider(ui, id, self.on(on));
                    });
                }
                self.choices(ui, "noisecolor", "Color");
                ui.separator();
                self.choices(ui, "unison", "Unison");
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::secondary("Detune"));
                    self.slider(
                        ui,
                        "unidetune",
                        self.value("voicemode") >= 0.25 || self.value("unison") >= 0.25,
                    );
                });
                meters::sum(ui, scope);
            }
            Right::Output => {
                ui.horizontal_wrapped(|ui| self.field(ui, "volume", "Volume"));
                self.slider_row(ui, "spread", "Spread");
                ui.horizontal_wrapped(|ui| self.field(ui, "bend", "Pitch bend"));
                ui.horizontal_wrapped(|ui| self.field(ui, "bendrange", "Bend range"));
                ui.horizontal_wrapped(|ui| {
                    for (st, label) in [(2., "2 st"), (5., "5 st"), (7., "7 st"), (12., "12 st")] {
                        let active = (self.value("bendrange") * 11.).round() == st - 1.;
                        self.button(ui, "bendrange", label, active, (st - 1.) / 11.);
                    }
                });
                let enabled = self.value("velfilt") > 0.001;
                self.button(
                    ui,
                    "velfilt",
                    "Vel → filter",
                    enabled,
                    if enabled { 0. } else { 0.5 },
                );
            }
            Right::Voices => {
                self.choices(ui, "polyphony", "Voices");
                self.choices(ui, "alloc", "Allocation");
                self.choices(ui, "glidemode", "Glide");
                self.toggle(ui, "releaseon", "Release switch");
                self.choices(ui, "oversample", "Oversample");
                ui.horizontal_wrapped(|ui| {
                    self.toggle(ui, "lowcomp", "Bass comp");
                    self.toggle(ui, "noisefloor", "−100 dBFS hiss");
                });
                ui.horizontal_wrapped(|ui| {
                    self.field(ui, "seed", "Seed");
                    self.reroll(ui);
                });
                self.slider_row(ui, "tune", "Tune");
                self.slider_row(ui, "aftertouch", "Aftertouch");
            }
        });
    }

    fn reroll(&mut self, ui: &mut Ui) {
        use std::hash::{BuildHasher, RandomState};
        let response = ui
            .small_button("Re-roll")
            .on_hover_text(loc("Re-roll the vintage seed"));
        let change = response.clicked().then(|| {
            let old = fields::seed(self.value("seed"));
            let random = RandomState::new().hash_one(old) as u32 & fields::MAX_SEED;
            let next = if random == old { random ^ 1 } else { random };
            f64::from(next) / f64::from(fields::MAX_SEED)
        });
        self.bind(ui, self.index("seed"), &response, change, None);
    }
}
