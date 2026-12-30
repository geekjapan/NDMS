// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's GrainInstrumentCard.cs and GrainWaveViz.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Layout, Ui};
use ndms_instruments::{GRAIN_SCOPE_VALUES, REGISTRATIONS};
use ndms_session::{Command, SampleInstrumentKind};

use super::{
    Card, Chain,
    parameters::{Parameter, instrument_control, record_touch},
};
use crate::{mixer, playback::DeviceMeters, song::EXPORT_RATE, theme};

mod graph;
mod sample;
#[cfg(test)]
mod tests;

pub(super) const KIND: i32 = 10;

#[derive(Default)]
pub(super) struct Editor {
    sample: sample::Cache,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Grain,
    Pitch,
    Variation,
    Filter,
    Amp,
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Track(Option<&'a DeviceMeters>),
    /// The chain's own scope and the rate of its graph. Its sample cannot be changed here.
    Rack(&'a [f32], Option<f64>),
}

const MODES: &[&str] = &["Scan", "Freeze", "Key"];

impl Editor {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        params: &[Parameter],
        source: Source<'_>,
        commands: &mut Vec<Command>,
    ) -> Option<PathBuf> {
        let mut scope = [0.0; GRAIN_SCOPE_VALUES];
        let no_heads = [-1.0; ndms_instruments::SAMPLE_PLAYHEADS];
        let (on_track, readback) = match source {
            Source::Track(meters) => (
                true,
                meters.and_then(|meters| meters.grain(chain.session, chain.track, &mut scope)),
            ),
            Source::Rack(scope, rate) => (false, rate.map(|rate| (scope, no_heads, rate))),
        };
        let (live, heads, rate) = readback.unwrap_or((&[], no_heads, f64::from(EXPORT_RATE)));
        let stamp = chain.session.stamp();
        let sampler = &card.value["sampler"];
        let reference = sampler["sample"].as_str().unwrap_or_default();
        let name = ndms_session::preset::GrainSource::from_sampler(sampler)
            .map(|source| source.name())
            .or_else(|| sampler["ndmsPreparedSample"]["name"].as_str())
            .or_else(|| {
                Path::new(reference)
                    .file_name()
                    .and_then(|name| name.to_str())
            })
            .unwrap_or("Built-in pad");
        let waveform = self.sample.get(
            ui.ctx(),
            chain.session.document(),
            stamp.generation,
            reference,
            rate,
        );
        let root = sampler["rootNote"].as_i64().unwrap_or(60).clamp(0, 127) as u8;
        let mut controls = Controls {
            card,
            chain,
            params,
            commands,
        };
        let position = controls.parameter("position");
        let mode = choice(controls.parameter("scanmode").value, MODES);
        let size = Scale::SIZE.display(controls.parameter("grainsize").value);
        let density = Scale::DENSITY.display(controls.parameter("density").value);
        ui.push_id((stamp.generation, card.id, "grain"), |ui| {
            let tab_id = ui.id().with("tab");
            let mut tab = ui.data(|data| data.get_temp::<Tab>(tab_id).unwrap_or_default());
            let mut drop = None;
            let mut body = |ui: &mut Ui, controls: &mut Controls<'_>| {
                ui.horizontal_wrapped(|ui| {
                    for (item, label) in [
                        (Tab::Grain, "Grain"),
                        (Tab::Pitch, "Pitch"),
                        (Tab::Variation, "Variation"),
                        (Tab::Filter, "Filter"),
                        (Tab::Amp, "Amp"),
                    ] {
                        ui.selectable_value(&mut tab, item, label);
                    }
                });
                let display = graph::Display {
                    waveform: waveform
                        .as_ref()
                        .and_then(|result| result.as_ref().ok().copied()),
                    grains: live.get(2..).unwrap_or_default(),
                    heads: &heads,
                    band: (mode != 2).then_some(controls.parameter("spray").value as f32 * 0.25),
                    rate: density * 1000.0 / size,
                };
                let (edit, path) = graph::show(ui, card, chain, &position, display, on_track);
                if let Some(value) = edit {
                    controls.set(position.index, value);
                }
                drop = path;
                match tab {
                    Tab::Grain => controls.select(
                        ui,
                        "grainshape",
                        "Window",
                        &["Hann", "Gauss", "Tukey", "Tri"],
                    ),
                    Tab::Filter => controls.select(ui, "filtype", "Type", &["LP", "HP", "BP"]),
                    _ => {}
                }
                ui.horizontal_wrapped(|ui| match tab {
                    Tab::Grain => {
                        controls.number(ui, "grainsize", "Size", Scale::SIZE);
                        controls.number(ui, "density", "Density", Scale::DENSITY);
                        controls.number(ui, "spread", "Spread", Scale::PERCENT);
                    }
                    Tab::Pitch => {
                        let label = format!("Root · {}", crate::editor::note_name(root));
                        if on_track
                            && let Some(note) =
                                mixer::number(ui, root.into(), 0.0..=127.0, 0.25, 0, &label)
                        {
                            controls.commands.push(Command::SetSampleRoot {
                                track: chain.track,
                                kind: SampleInstrumentKind::Grain,
                                root: note.round() as u8,
                            });
                        }
                        ui.label(label);
                        controls.number(
                            ui,
                            "coarse",
                            "Coarse",
                            Scale::Linear(-24.0, 24.0, " st", 1),
                        );
                        controls.number(ui, "fine", "Fine", Scale::Linear(-100.0, 100.0, " ct", 0));
                    }
                    Tab::Variation => {
                        controls.number(ui, "posrand", "Position jitter", Scale::PERCENT);
                        controls.number(
                            ui,
                            "pitchrand",
                            "Pitch jitter",
                            Scale::Linear(0.0, 12.0, " st", 1),
                        );
                        controls.number(ui, "panrand", "Pan jitter", Scale::PERCENT);
                    }
                    Tab::Filter => {
                        controls.number(
                            ui,
                            "filfreq",
                            "Frequency",
                            Scale::Exponential(60.0, 18000.0, " Hz"),
                        );
                        controls.number(ui, "filreso", "Resonance", Scale::PERCENT);
                    }
                    Tab::Amp => {
                        controls.number(
                            ui,
                            "attack",
                            "Attack",
                            Scale::Exponential(1.0, 3000.0, " ms"),
                        );
                        controls.number(
                            ui,
                            "decay",
                            "Decay",
                            Scale::Exponential(2.0, 4000.0, " ms"),
                        );
                        controls.number(ui, "sustain", "Sustain", Scale::PERCENT);
                        controls.number(
                            ui,
                            "release",
                            "Release",
                            Scale::Exponential(3.0, 6000.0, " ms"),
                        );
                    }
                });
            };
            let rail = |ui: &mut Ui, controls: &mut Controls<'_>| {
                ui.label(theme::strong(loc("Read"), 12.0));
                controls.select(ui, "scanmode", "Mode", MODES);
                ui.horizontal_wrapped(|ui| {
                    controls.number(ui, "position", "Position", Scale::PERCENT);
                    controls.number(ui, "scan", "Scan speed", Scale::Linear(-4.0, 4.0, "×", 2));
                    controls.number(ui, "spray", "Spray", Scale::PERCENT);
                });
                ui.label(theme::strong(loc("Output"), 12.0));
                ui.horizontal_wrapped(|ui| {
                    controls.number(ui, "volume", "Volume", Scale::PERCENT);
                    controls.number(ui, "drywet", "Dry/Wet", Scale::PERCENT);
                    controls.number(ui, "pan", "Pan", Scale::Linear(-100.0, 100.0, "%", 0));
                });
            };
            if ui.available_width() >= 570.0 {
                ui.horizontal_top(|ui| {
                    let width = ui.available_width() - 176.0 - ui.spacing().item_spacing.x;
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_max_width(width);
                            body(ui, &mut controls);
                        },
                    );
                    ui.vertical(|ui| {
                        ui.set_max_width(176.0);
                        rail(ui, &mut controls);
                    });
                });
            } else {
                body(ui, &mut controls);
                rail(ui, &mut controls);
            }
            ui.data_mut(|data| data.insert_temp(tab_id, tab));
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Label::new(name).truncate())
                    .on_hover_text(name);
                match &waveform {
                    Some(Ok(wave)) => {
                        let length = wave.frames as f64 / f64::from(wave.sample_rate);
                        ui.small(format!(
                            "{length:.2} s · {:.1} kHz",
                            f64::from(wave.sample_rate) / 1000.0
                        ));
                    }
                    Some(Err(error)) => {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new("Waveform unavailable")
                                    .color(theme::role("Warning")),
                            )
                            .truncate(),
                        )
                        .on_hover_text(*error);
                    }
                    None => {
                        ui.small(loc("Loading waveform…"));
                    }
                }
                let voices = live.first().copied().unwrap_or_default() as usize;
                let grains = live.len().saturating_sub(2) / 3;
                ui.small(format!("{voices} voices · {grains} grains"));
            });
            drop
        })
        .inner
    }
}

struct Controls<'a> {
    card: Card<'a>,
    chain: Chain<'a>,
    params: &'a [Parameter],
    commands: &'a mut Vec<Command>,
}

struct ControlValue {
    index: usize,
    value: f64,
    default: f64,
}

impl Controls<'_> {
    fn parameter(&self, id: &str) -> ControlValue {
        let registry = REGISTRATIONS
            .iter()
            .find(|reg| reg.kind == KIND)
            .expect("Grain registration");
        let index = registry
            .parameters
            .iter()
            .position(|p| p.id == id)
            .expect("Grain parameter");
        let default = f64::from(registry.parameters[index].default);
        ControlValue {
            index,
            default,
            value: self.params.get(index).map_or(default, Parameter::value),
        }
    }

    fn set(&mut self, index: usize, value: f64) {
        self.commands.push(Command::SetDeviceParameter {
            device: self.card.id,
            index,
            value,
        });
    }

    fn select(&mut self, ui: &mut Ui, id: &str, label: &str, options: &[&str]) {
        let param = self.parameter(id);
        let selected = choice(param.value, options);
        ui.push_id(id, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(label);
                for (index, &name) in options.iter().enumerate() {
                    let response = ui.selectable_label(index == selected, name);
                    instrument_control(ui, &response, self.card, self.chain, param.index);
                    if response.clicked() && index != selected {
                        self.set(param.index, index as f64 / (options.len() - 1) as f64);
                    }
                }
            });
        });
    }

    fn number(&mut self, ui: &mut Ui, id: &str, label: &str, scale: Scale) {
        let param = self.parameter(id);
        let (min, max, unit, decimals) = scale.bounds();
        let current = scale.display(param.value);
        let size = egui::vec2(
            ui.available_width().min(125.0),
            ui.spacing().interact_size.y,
        );
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            let (value, response, touch) = mixer::number_response_with_touch(
                ui,
                current,
                min..=max,
                (max - min) / 250.0,
                decimals,
                label,
            );
            record_touch(
                ui,
                self.card,
                self.chain,
                param.index,
                touch.map(|(value, up)| (scale.normalized(value), up)),
            );
            instrument_control(ui, &response, self.card, self.chain, param.index);
            ui.add(egui::Label::new(format!("{label}{unit}")).truncate())
                .on_hover_text(label);
            if let Some(value) = value {
                self.set(param.index, scale.normalized(value));
            }
        });
    }
}

fn choice(value: f64, options: &[&str]) -> usize {
    let last = options.len() - 1;
    ((value.clamp(0.0, 1.0) * last as f64).round() as usize).min(last)
}

#[derive(Clone, Copy)]
enum Scale {
    Linear(f64, f64, &'static str, usize),
    Exponential(f64, f64, &'static str),
}

impl Scale {
    const PERCENT: Self = Self::Linear(0.0, 100.0, " %", 0);
    const SIZE: Self = Self::Exponential(4.0, 400.0, " ms");
    const DENSITY: Self = Self::Linear(1.0, 8.0, " ×", 1);

    fn bounds(self) -> (f64, f64, &'static str, usize) {
        match self {
            Self::Linear(min, max, unit, decimals) => (min, max, unit, decimals),
            Self::Exponential(min, max, unit) => (min, max, unit, 1),
        }
    }

    fn display(self, value: f64) -> f64 {
        match self {
            Self::Linear(min, max, ..) => min + (max - min) * value,
            Self::Exponential(min, max, _) => min * (max / min).powf(value),
        }
    }

    fn normalized(self, value: f64) -> f64 {
        match self {
            Self::Linear(min, max, ..) => (value - min) / (max - min),
            Self::Exponential(min, max, _) => (value / min).ln() / (max / min).ln(),
        }
        .clamp(0.0, 1.0)
    }
}
