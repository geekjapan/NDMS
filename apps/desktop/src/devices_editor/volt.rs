// SPDX-License-Identifier: AGPL-3.0-only
// Volt editor behavior follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{self, ComboBox, Grid, ScrollArea, Ui};
use ndms_session::{Command, Stamp};

use super::{
    Card, Chain, envelope, filter_graph,
    parameters::{Parameter, focus::Scope, instrument_control, record_touch},
};
use crate::{mixer, theme};

#[cfg(test)]
mod tests;
pub(crate) mod wheel;

pub(super) const KIND: i32 = 6;

const SOURCES: [&str; 7] = [
    "Amp Env", "Flt Env", "LFO 1", "LFO 2", "Velocity", "Key", "Mod Whl",
];
const DESTS: [&str; 6] = ["Pitch", "Osc 2", "Cutoff", "Reso", "Level", "Pan"];
const MACRO_DESTS: [&str; 12] = [
    "Pitch",
    "Osc 1 level",
    "Osc 2 pitch",
    "Osc 2 level",
    "Cutoff",
    "Noise level",
    "Filter 2",
    "Reso",
    "LFO 1 rate",
    "Level",
    "LFO 2 rate",
    "Pan",
];
const SYNC: &[&str] = &["Free", "1 bar", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];
const WAVES: &[&str] = &["Saw", "Square", "Triangle", "Sine"];
const PERCENT: Scale = Scale::Linear(0.0, 100.0, "%");
const BIPOLAR: Scale = Scale::Linear(-100.0, 100.0, "%");
const CUTOFF: Scale = Scale::Exponential(20.0, 18_000.0, "Hz");
const RESO: Scale = Scale::Linear(0.0, 1.0, "");
const ATTACK: Scale = Scale::Exponential(1.0, 2_000.0, "ms");
const DECAY: Scale = Scale::Exponential(2.0, 4_000.0, "ms");
const RELEASE: Scale = Scale::Exponential(2.0, 5_000.0, "ms");

#[derive(Clone, Copy)]
enum Scale {
    Linear(f64, f64, &'static str),
    Exponential(f64, f64, &'static str),
}

impl Scale {
    fn format(self, value: f64) -> String {
        match self {
            Self::Linear(lo, hi, unit) if unit.is_empty() && lo == 0.0 && hi == 1.0 => {
                format!("{value:.2}")
            }
            Self::Linear(lo, hi, unit) => format!("{:.0}{unit}", lo + value * (hi - lo)),
            Self::Exponential(lo, hi, unit) => {
                let physical = lo * (hi / lo).powf(value);
                if unit == "ms" && physical >= 1_000.0 {
                    format!("{:.2}s", physical / 1_000.0)
                } else if physical < 10.0 {
                    format!("{physical:.2}{unit}")
                } else {
                    format!("{physical:.0}{unit}")
                }
            }
        }
    }

    fn parse(self, text: &str) -> Option<f64> {
        let normalized = match self {
            Self::Linear(lo, hi, unit) => {
                (mixer::parse_parameter_quantity(text, unit)? - lo) / (hi - lo)
            }
            Self::Exponential(lo, hi, unit) => {
                let value = mixer::parse_parameter_quantity(text, &unit.to_ascii_lowercase())?;
                (value.max(lo) / lo).ln() / (hi / lo).ln()
            }
        };
        normalized.is_finite().then(|| normalized.clamp(0.0, 1.0))
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Osc,
    Filter,
    Env,
    Lfo,
    Mod,
    Macro,
}

pub(super) struct Live<'a> {
    pub scope: &'a [f32],
    pub spectrum: Option<(f64, &'a [f32])>,
    pub pitch_wheel: Option<wheel::Route<'a>>,
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
    view: Option<(usize, bool)>,
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
    else {
        return;
    };
    let small = view.is_some_and(|(_, small)| small);
    let mut controls = Controls {
        card,
        chain,
        params,
        definitions: registration.parameters,
        commands,
    };
    ui.scope(|ui| {
        let width = ui.available_width().min(if small { 260.0 } else { 700.0 });
        ui.set_width(width);
        ui.set_min_height(260.0);
        ui.spacing_mut().interact_size = egui::vec2(0.0, 18.0);
        if small {
            ui.label("Filter 1");
            filter_graph::show_volt(
                ui,
                card,
                chain,
                params,
                controls.commands,
                live.spectrum,
                (0, 164.0),
            );
            controls.row(
                ui,
                "",
                &[
                    ("fil1freq", "Cutoff", CUTOFF),
                    ("fil1reso", "Reso", RESO),
                    ("attack", "Attack", ATTACK),
                    ("release", "Release", RELEASE),
                ],
            );
        } else if width >= 622.0 {
            let gap = ui.spacing().item_spacing.x;
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(52.0);
                    controls.wheels(ui, false, live.pitch_wheel);
                });
                ui.vertical(|ui| {
                    ui.set_width(width - 52.0 - 170.0 - 2.0 * gap);
                    controls.tabs(ui, live);
                });
                ui.vertical(|ui| {
                    ui.set_width(170.0);
                    controls.rail(ui);
                });
            });
        } else {
            controls.wheels(ui, true, live.pitch_wheel);
            controls.tabs(ui, live);
            ui.separator();
            controls.rail(ui);
        }
    });
}

fn cell<R>(ui: &mut Ui, width: f32, content: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        content,
    )
    .inner
}

struct Controls<'a> {
    card: Card<'a>,
    chain: Chain<'a>,
    params: &'a [Parameter],
    definitions: &'a [ndms_instruments::Parameter],
    commands: &'a mut Vec<Command>,
}

impl Controls<'_> {
    fn parameter(&self, id: &str) -> Option<(usize, f64)> {
        let index = self
            .definitions
            .iter()
            .position(|parameter| parameter.id == id)?;
        let parameter = self.params.get(index)?;
        Some((parameter.index, parameter.value().clamp(0.0, 1.0)))
    }

    fn value(&self, id: &str) -> f64 {
        self.parameter(id).map_or(0.0, |(_, value)| value)
    }

    fn set(&mut self, id: &str, value: f64) {
        if let Some((index, current)) = self.parameter(id)
            && (value - current).abs() > 1e-7
        {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            });
        }
    }

    fn field(&mut self, ui: &mut Ui, id: &str, caption: &str, name: &str, scale: Scale) {
        let Some((index, original)) = self.parameter(id) else {
            return;
        };
        let width = match scale {
            Scale::Exponential(_, _, "Hz") => 70.,
            _ if caption.is_empty() => 38.,
            _ => 46.,
        };
        cell(ui, width, |ui| {
            ui.push_id(id, |ui| {
                let key = ui.id().with("value");
                let stamp = self.chain.session.stamp();
                let scope = Scope::new(ui, self.card.id, stamp);
                let nav = scope.before_number(ui, ui.next_auto_id().with("volt-number"));
                let label = (!caption.is_empty()).then(|| {
                    ui.add(egui::Label::new(theme::secondary(caption)).truncate())
                        .on_hover_text(name)
                });
                let preview = ui
                    .data(|data| data.get_temp::<(Stamp, f64)>(key))
                    .filter(|(started, _)| *started == stamp);
                let mut value = preview.map_or(original, |(_, value)| value);
                let mut response = ui
                    .add_sized(
                        egui::vec2(width, ui.spacing().interact_size.y),
                        egui::DragValue::new(&mut value)
                            .range(0.0..=1.0)
                            .speed(1.0 / 140.0)
                            .update_while_editing(false)
                            .custom_formatter(move |value, _| scale.format(value))
                            .custom_parser(move |s| {
                                (s != scale.format(original))
                                    .then(|| scale.parse(s))
                                    .flatten()
                            }),
                    )
                    .on_hover_text(name);
                if let Some(label) = label {
                    super::parameters::cv_control(ui, &label, index);
                    response = response.labelled_by(label.id);
                }
                response.widget_info(|| {
                    let mut info = egui::WidgetInfo::drag_value(true, value);
                    info.label = Some(name.into());
                    info.current_text_value = Some(scale.format(value));
                    info
                });
                instrument_control(ui, &response, self.card, self.chain, index);
                let before = self.commands.len();
                let focused =
                    ui.input(|input| input.focused && !input.key_pressed(egui::Key::Escape));
                if focused {
                    record_touch(
                        ui,
                        self.card,
                        self.chain,
                        index,
                        mixer::pointer_touch(ui, &response, value, original),
                    );
                }
                if focused && response.dragged() && (response.drag_started() || preview.is_some()) {
                    ui.data_mut(|data| data.insert_temp(key, (stamp, value)));
                } else {
                    ui.data_mut(|data| data.remove::<(Stamp, f64)>(key));
                    if focused
                        && if response.drag_stopped() {
                            preview.is_some()
                        } else {
                            !response.dragged() && response.changed()
                        }
                    {
                        self.set(id, value);
                    }
                }
                scope.after_number(ui, nav, &response, self.commands.len() != before, || {
                    scale.format(original)
                });
            });
        });
    }

    fn row(&mut self, ui: &mut Ui, title: &str, fields: &[(&str, &str, Scale)]) {
        ui.horizontal_wrapped(|ui| {
            if !title.is_empty() {
                ui.label(theme::strong(title, 12.0));
            }
            for &(id, label, scale) in fields {
                let definition = if title.is_empty() {
                    label.to_owned()
                } else {
                    format!("{title} {label}")
                };
                self.field(ui, id, label, &definition, scale);
            }
        });
    }

    fn choice(&mut self, ui: &mut Ui, id: &str, caption: &str, options: &[&str]) {
        let last = (options.len() - 1) as f64;
        self.stops(
            ui,
            id,
            caption,
            options
                .iter()
                .enumerate()
                .map(|(i, &label)| (i as f64 / last, label)),
        );
    }

    fn stops<'a>(
        &mut self,
        ui: &mut Ui,
        id: &str,
        caption: &str,
        options: impl Iterator<Item = (f64, &'a str)> + Clone,
    ) {
        let Some((index, value)) = self.parameter(id) else {
            return;
        };
        let nearest = options
            .clone()
            .min_by(|a, b| (a.0 - value).abs().total_cmp(&(b.0 - value).abs()));
        let response = cell(ui, 60.0, |ui| {
            let title = ui.label(theme::secondary(caption));
            ComboBox::from_id_salt(id)
                .width(ui.available_width().min(52.0))
                .selected_text(nearest.map_or("", |(_, title)| title))
                .truncate()
                .show_ui(ui, |ui| {
                    for (stop, label) in options {
                        if ui
                            .selectable_label(
                                nearest.is_some_and(|(current, _)| current == stop),
                                label,
                            )
                            .clicked()
                        {
                            self.set(id, stop);
                            ui.close();
                        }
                    }
                })
                .response
                .labelled_by(title.id)
        });
        instrument_control(ui, &response, self.card, self.chain, index);
    }

    fn toggle(&mut self, ui: &mut Ui, id: &str, caption: &str) {
        if let Some((index, value)) = self.parameter(id) {
            let mut enabled = value >= 0.5;
            let response = ui.checkbox(&mut enabled, caption);
            if response.changed() {
                self.set(id, f64::from(enabled));
            }
            instrument_control(ui, &response, self.card, self.chain, index);
        }
    }

    fn tabs(&mut self, ui: &mut Ui, live: Live<'_>) {
        let key = ui.id().with("volt-tab");
        let mut tab = ui
            .data(|data| data.get_temp::<Tab>(key))
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            for (value, title) in [
                (Tab::Osc, "Osc"),
                (Tab::Filter, "Filter"),
                (Tab::Env, "Env"),
                (Tab::Lfo, "LFO"),
                (Tab::Mod, "Mod"),
                (Tab::Macro, "Macro"),
            ] {
                ui.selectable_value(&mut tab, value, title);
            }
        });
        ui.data_mut(|data| data.insert_temp(key, tab));
        ui.separator();
        match tab {
            Tab::Osc => self.oscillators(ui),
            Tab::Filter => self.filters(ui, live.spectrum),
            Tab::Env => self.envelopes(ui, live.scope),
            Tab::Lfo => self.lfos(ui),
            Tab::Mod => self.matrix(ui),
            Tab::Macro => self.macros(ui),
        }
    }

    fn oscillators(&mut self, ui: &mut Ui) {
        for (prefix, title) in [("osc1", "Osc 1"), ("osc2", "Osc 2")] {
            ui.label(theme::strong(title, 12.0));
            ui.horizontal_wrapped(|ui| {
                self.choice(ui, &format!("{prefix}wave"), "Wave", WAVES);
                for (suffix, caption, scale) in [
                    ("octave", "Oct", Scale::Linear(-3.0, 3.0, "")),
                    ("semi", "Semi", Scale::Linear(-12.0, 12.0, "")),
                    ("detune", "Fine", Scale::Linear(-50.0, 50.0, "c")),
                    ("shape", "Shape", PERCENT),
                    ("pw", "PW", Scale::Linear(5.0, 95.0, "%")),
                    ("phase", "Phase", Scale::Linear(0.0, 360.0, "°")),
                    ("level", "Level", PERCENT),
                    ("route", "Route", PERCENT),
                ] {
                    let id = format!("{prefix}{suffix}");
                    if suffix == "route" {
                        self.choice(ui, &id, caption, &["F1", "F2"]);
                    } else {
                        self.field(ui, &id, caption, &format!("{title} {caption}"), scale);
                    }
                }
            });
        }
        ui.label(theme::strong("Noise", 12.0));
        ui.horizontal_wrapped(|ui| {
            self.choice(ui, "noisecolor", "Color", &["Dark", "Pink", "White"]);
            self.field(ui, "noise", "Level", "Noise level", PERCENT);
            self.choice(ui, "noiseroute", "Route", &["F1", "F2"]);
            let sum = self.value("osc1level") + self.value("osc2level") + self.value("noise");
            ui.label(theme::secondary(if sum > 0.001 {
                format!("Mix {:.1} dB", 20.0 * sum.min(1.0).log10())
            } else {
                "Mix silent".to_owned()
            }));
        });
    }

    fn filters(&mut self, ui: &mut Ui, spectrum: Option<(f64, &[f32])>) {
        let key = ui.id().with("volt-filter");
        let mut selected = ui
            .data(|data| data.get_temp::<usize>(key))
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut selected, 0, "Filter 1");
            ui.selectable_value(&mut selected, 1, "Filter 2");
        });
        ui.data_mut(|data| data.insert_temp(key, selected));
        filter_graph::show_volt(
            ui,
            self.card,
            self.chain,
            self.params,
            self.commands,
            spectrum,
            (selected, 104.0),
        );
        let prefix = ["fil1", "fil2"][selected];
        ui.horizontal_wrapped(|ui| {
            self.choice(
                ui,
                &format!("{prefix}type"),
                "Type",
                &["LP", "HP", "BP", "Notch"],
            );
            self.choice(ui, &format!("{prefix}slope"), "Slope", &["12 dB", "24 dB"]);
            for (suffix, caption, scale) in [
                ("freq", "Cutoff", CUTOFF),
                ("reso", "Reso", RESO),
                ("env", "Env", BIPOLAR),
                ("key", "Key", PERCENT),
                ("lfo", "LFO", BIPOLAR),
            ] {
                self.field(ui, &format!("{prefix}{suffix}"), caption, caption, scale);
            }
            if selected == 0 {
                self.field(ui, "fil1tof2", "To F2", "Filter 1 → Filter 2", PERCENT);
            }
            self.field(ui, "fildrive", "Drive", "Filter drive", PERCENT);
            self.field(ui, "wheellfo", "Wheel", "Wheel → LFO", PERCENT);
        });
    }

    fn envelopes(&mut self, ui: &mut Ui, scope: &[f32]) {
        envelope::show(
            ui,
            self.card,
            self.chain.session.stamp(),
            self.params,
            self.commands,
            scope,
        );
        for (prefix, title) in [("", "Amp"), ("f", "Filter")] {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(title, 12.0));
                for (stage, label, scale) in [
                    ("attack", "A", ATTACK),
                    ("decay", "D", DECAY),
                    ("sustain", "S", PERCENT),
                    ("release", "R", RELEASE),
                    ("dcurve", "D curve", BIPOLAR),
                    ("rcurve", "R curve", BIPOLAR),
                ] {
                    self.field(
                        ui,
                        &format!("{prefix}{stage}"),
                        label,
                        &format!("{title} {stage}"),
                        scale,
                    );
                }
                self.choice(ui, &format!("{prefix}envexp"), "Curve", &["Lin", "Exp"]);
            });
        }
    }

    fn lfos(&mut self, ui: &mut Ui) {
        for (i, title) in ["LFO 1", "LFO 2"].into_iter().enumerate() {
            let prefix = format!("lfo{}", i + 1);
            let sync = format!("{prefix}sync");
            let fixed = self.value(&format!("fil{}lfo", i + 1));
            let mut strongest = (
                (fixed - 0.5).abs().max(0.01),
                if i == 0 { "Filter 1" } else { "Filter 2" },
            );
            let mut routed = (fixed - 0.5).abs() > 0.01;
            for (dest, name) in DESTS.into_iter().enumerate() {
                let amount = (self.value(&format!("mtx{}_{dest}", i + 2)) - 0.5).abs();
                if amount > strongest.0 {
                    strongest = (amount, name);
                    routed = true;
                }
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(title, 12.0));
                self.choice(
                    ui,
                    &format!("{prefix}shape"),
                    "Shape",
                    &["Sin", "Tri", "Sqr", "S&H"],
                );
                let scale = Scale::Exponential(0.05, 20.0, "Hz");
                self.field(
                    ui,
                    &format!("{prefix}rate"),
                    "Rate",
                    &format!("{title} rate"),
                    scale,
                );
                self.field(
                    ui,
                    &format!("{prefix}depth"),
                    "Depth",
                    &format!("{title} depth"),
                    PERCENT,
                );
                self.choice(ui, &sync, "Sync", SYNC);
                self.field(
                    ui,
                    &format!("{prefix}fade"),
                    "Fade",
                    &format!("{title} fade"),
                    Scale::Exponential(10.0, 5_000.0, "ms"),
                );
                ui.label(theme::secondary(if routed {
                    format!("→ {}", strongest.1)
                } else {
                    "Unrouted".to_owned()
                }));
            });
        }
        self.row(
            ui,
            "Vibrato",
            &[
                ("vibrate", "Rate", Scale::Exponential(0.1, 12.0, "Hz")),
                ("vibamt", "Depth", Scale::Linear(0.0, 50.0, "c")),
            ],
        );
        self.toggle(ui, "vibwheel", "By wheel");
    }

    fn matrix(&mut self, ui: &mut Ui) {
        if ui
            .button("Clear all")
            .on_hover_text("Zero every modulation route")
            .clicked()
        {
            for source in 0..SOURCES.len() {
                for dest in 0..DESTS.len() {
                    self.set(&format!("mtx{source}_{dest}"), 0.5);
                }
            }
        }
        ScrollArea::horizontal()
            .id_salt("volt-matrix-scroll")
            .show(ui, |ui| {
                Grid::new("volt-matrix").striped(true).show(ui, |ui| {
                    ui.label("");
                    for dest in DESTS {
                        ui.label(theme::secondary(dest));
                    }
                    ui.end_row();
                    for (source, name) in SOURCES.into_iter().enumerate() {
                        ui.label(theme::secondary(name));
                        for (dest, target) in DESTS.into_iter().enumerate() {
                            self.field(
                                ui,
                                &format!("mtx{source}_{dest}"),
                                "",
                                &format!("{name} → {target}"),
                                BIPOLAR,
                            );
                        }
                        ui.end_row();
                    }
                });
            });
    }

    fn macros(&mut self, ui: &mut Ui) {
        let rows = if ui.available_width() >= 420.0 { 4 } else { 2 };
        for first in (0..8).step_by(rows) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for i in first..first + rows {
                    cell(ui, 100.0, |ui| {
                        ui.label(theme::strong(format!("Macro {}", i + 1), 12.0));
                        self.choice(ui, &format!("mac{i}dest"), "Target", &MACRO_DESTS);
                        ui.horizontal_wrapped(|ui| {
                            self.field(
                                ui,
                                &format!("mac{i}val"),
                                "Value",
                                &format!("Macro {} value", i + 1),
                                PERCENT,
                            );
                            self.field(
                                ui,
                                &format!("mac{i}amt"),
                                "Amount",
                                &format!("Macro {} amount", i + 1),
                                BIPOLAR,
                            );
                        });
                    });
                }
            });
        }
    }

    fn wheels(&mut self, ui: &mut Ui, inline: bool, route: Option<wheel::Route<'_>>) {
        let mut inputs = |ui: &mut Ui| {
            let range = (1.0 + 11.0 * self.value("bendrange")).round();
            ui.vertical(|ui| {
                wheel::show(
                    ui,
                    self.chain.session,
                    route,
                    range,
                    wheel::Pitch::Volt { inline },
                );
            });
            self.field(ui, "modwheel", "Mod wheel", "Mod wheel", PERCENT);
        };
        if inline {
            ui.horizontal_wrapped(inputs);
        } else {
            inputs(ui);
        }
    }

    fn rail(&mut self, ui: &mut Ui) {
        let key = ui.id().with("volt-voice-rail");
        let mut voice = ui
            .data(|data| data.get_temp::<bool>(key))
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut voice, false, "Global");
            ui.selectable_value(&mut voice, true, "Voice");
        });
        ui.data_mut(|data| data.insert_temp(key, voice));
        if voice {
            for (i, title) in [(1, "Amp 1"), (2, "Amp 2")] {
                self.row(
                    ui,
                    title,
                    &[
                        (&format!("amp{i}level"), "Level", PERCENT),
                        (&format!("amp{i}pan"), "Pan", BIPOLAR),
                    ],
                );
            }
            self.choice(ui, "univoices", "Unison", &["1", "2", "4", "7"]);
            self.row(
                ui,
                "",
                &[
                    ("unison", "Detune", PERCENT),
                    ("unispread", "Spread", PERCENT),
                    ("velamp", "Vel Amp", PERCENT),
                    ("velfilter", "Vel Fil", PERCENT),
                ],
            );
        } else {
            let mode = if self.value("mono") < 0.5 {
                0
            } else {
                1 + usize::from(self.value("legato") >= 0.5)
            };
            let mut selected = mode;
            ui.horizontal_wrapped(|ui| {
                for (index, label) in ["Poly", "Mono", "Legato"].into_iter().enumerate() {
                    ui.selectable_value(&mut selected, index, label);
                }
            });
            if selected != mode {
                self.set("mono", f64::from(selected != 0));
                if selected != 0 {
                    self.set("legato", f64::from(selected == 2));
                }
            }
            self.stops(
                ui,
                "bendrange",
                "Bend",
                [(1.0 / 11.0, "±2"), (4.0 / 11.0, "±5"), (1.0, "±12")].into_iter(),
            );
            self.row(
                ui,
                "",
                &[
                    ("fil1freq", "Cutoff", CUTOFF),
                    ("fil1reso", "Reso", RESO),
                    ("glide", "Glide", Scale::Exponential(5.0, 600.0, "ms")),
                    ("bend", "Pitch offset", BIPOLAR),
                    ("volume", "Volume", PERCENT),
                    ("drive", "Drive", PERCENT),
                    ("outpan", "Pan", BIPOLAR),
                ],
            );
        }
    }
}
