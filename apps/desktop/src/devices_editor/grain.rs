// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's GrainInstrumentCard.cs and GrainWaveViz.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Layout, Sense, Ui};
use ndms_instruments::{GRAIN_SCOPE_VALUES, SAMPLE_PLAYHEADS};
use ndms_session::{Command, SampleInstrumentKind};
use serde_json::Value;

use super::{
    Card, Chain,
    fields::{Fields, PERCENT, Unit, dimmed, parts::step, row, scrolled, tabs_with},
    parameters::{Parameter, instrument_control, record_touch},
};
use crate::{editor::note_name, mixer, playback::DeviceMeters, song::EXPORT_RATE, theme};

mod graph;
mod sample;
#[cfg(test)]
mod tests;

pub(super) const KIND: i32 = 10;

const MODES: &[&str] = &["Scan", "Freeze", "Key"];
const WINDOWS: &[&str] = &["Hann", "Gauss", "Tukey", "Tri"];
const FILTERS: &[&str] = &["LP", "HP", "BP"];
const SIZE: Unit = Unit::Seconds(0.004, 0.4);
const DENSITY: Unit = Unit::Range(1.0, 8.0, "×", 1);
const COARSE: Unit = Unit::Range(-24.0, 24.0, "st", 1);
const FINE: Unit = Unit::Range(-100.0, 100.0, "ct", 0);
const CUTOFF: Unit = Unit::Hertz(60.0, 18_000.0);

#[derive(Default)]
pub(super) struct Editor {
    sample: sample::Cache,
}

/// What a card plays and where its voices are.
struct Source<'a> {
    /// The object that names the sample and its root.
    sampler: &'a Value,
    scope: &'a [f32],
    heads: [f32; SAMPLE_PLAYHEADS],
    rate: f64,
    /// A rack keeps the sample and its root: the card shows them only.
    in_rack: bool,
}

struct ControlValue {
    index: usize,
    value: f64,
    default: f64,
}

impl Editor {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        params: &[Parameter],
        meters: Option<&DeviceMeters>,
        commands: &mut Vec<Command>,
    ) -> Option<PathBuf> {
        let mut scope = [0.0; GRAIN_SCOPE_VALUES];
        let readback =
            meters.and_then(|meters| meters.grain(chain.session, chain.track, &mut scope));
        let (scope, heads, rate) =
            readback.unwrap_or((&[], [-1.0; SAMPLE_PLAYHEADS], f64::from(EXPORT_RATE)));
        let source = Source {
            sampler: &card.value["sampler"],
            scope,
            heads,
            rate,
            in_rack: false,
        };
        self.card(ui, Fields::new(card, chain, params, commands)?, source)
    }

    /// The same card for a Grain that plays a rack's chain. `sample` is the rack's row for it.
    pub(super) fn show_in_rack(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        params: &[Parameter],
        (sample, scope): (&Value, &[f32]),
        commands: &mut Vec<Command>,
    ) {
        let source = Source {
            sampler: sample,
            scope,
            heads: [-1.0; SAMPLE_PLAYHEADS],
            rate: f64::from(EXPORT_RATE),
            in_rack: true,
        };
        if let Some(fields) = Fields::new(card, chain, params, commands) {
            self.card(ui, fields, source);
        }
    }

    fn card(&mut self, ui: &mut Ui, mut fields: Fields<'_>, source: Source<'_>) -> Option<PathBuf> {
        let stamp = fields.chain.session.stamp();
        let reference = source.sampler["sample"].as_str().unwrap_or_default();
        let name = ndms_session::preset::GrainSource::from_sampler(source.sampler)
            .map(|source| source.name())
            .or_else(|| source.sampler["ndmsPreparedSample"]["name"].as_str())
            .or_else(|| {
                Path::new(reference)
                    .file_name()
                    .and_then(|name| name.to_str())
            })
            .unwrap_or("Built-in pad");
        let waveform = self.sample.get(
            ui.ctx(),
            fields.chain.session.document(),
            stamp.generation,
            reference,
            source.rate,
        );
        let id = (stamp.generation, fields.card.id, "grain");
        ui.push_id(id, |ui| {
            let mut drop = None;
            let wave = waveform
                .as_ref()
                .and_then(|result| result.as_ref().ok().copied());
            if ui.available_width() >= 570.0 {
                ui.horizontal_top(|ui| {
                    let width = ui.available_width() - 176.0 - ui.spacing().item_spacing.x;
                    let size = egui::vec2(width, 0.0);
                    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
                        ui.set_max_width(width);
                        drop = sound(ui, &mut fields, &source, wave, name);
                    });
                    ui.vertical(|ui| {
                        ui.set_max_width(176.0);
                        rail(ui, &mut fields);
                    });
                });
            } else {
                drop = sound(ui, &mut fields, &source, wave, name);
                rail(ui, &mut fields);
            }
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
                        let text = egui::RichText::new("Waveform unavailable")
                            .color(theme::color(theme::WARNING));
                        ui.add(egui::Label::new(text).truncate())
                            .on_hover_text(*error);
                    }
                    None => {
                        ui.small("Loading waveform…");
                    }
                }
                let voices = source.scope.first().copied().unwrap_or_default() as usize;
                let grains = source.scope.len().saturating_sub(2) / 3;
                ui.small(format!("{voices} voices · {grains} grains"));
            });
            drop.filter(|_| !source.in_rack)
        })
        .inner
    }
}

/// The waveform with the tab under it. Returns an audio file dropped on the waveform.
fn sound(
    ui: &mut Ui,
    fields: &mut Fields<'_>,
    source: &Source<'_>,
    waveform: Option<&crate::song::Waveform>,
    name: &str,
) -> Option<PathBuf> {
    let root = source.sampler["rootNote"]
        .as_i64()
        .unwrap_or(60)
        .clamp(0, 127) as u8;
    let titles = ["Grain", "Pitch", "Variation", "Filter", "Amp"];
    let tab = tabs_with(ui, &titles, |ui, tab| {
        ui.label(theme::secondary(summary(fields, tab, root)));
    });
    let (index, value) = fields.parameter("position")?;
    let position = ControlValue {
        index,
        value,
        default: fields.default_value(index),
    };
    let overlap = 1.0 + 7.0 * fields.value("density");
    let seconds = 0.004 * 100_f64.powf(fields.value("grainsize"));
    let display = graph::Display {
        waveform,
        grains: source.scope.get(2..).unwrap_or_default(),
        heads: &source.heads,
        band: (step(fields.value("scanmode"), MODES.len()) != 2)
            .then(|| fields.value("spray") as f32 * 0.25),
        rate: overlap / seconds,
        loads: !source.in_rack,
    };
    let (edit, drop) = graph::show(ui, fields.card, fields.chain, &position, display);
    if let Some(value) = edit {
        fields.commit("position", value);
    }
    row(ui, |ui| match tab {
        0 => {
            choices(ui, fields, "grainshape", "Window", WINDOWS);
            fields.number(ui, "grainsize", "Size", SIZE);
            fields.number(ui, "density", "Density", DENSITY);
            fields.number(ui, "spread", "Spread", PERCENT);
        }
        1 => {
            root_key(ui, fields, root, name, source.in_rack);
            fields.number(ui, "coarse", "Coarse", COARSE);
            fields.number(ui, "fine", "Fine", FINE);
        }
        2 => {
            fields.number(ui, "posrand", "Position", PERCENT);
            fields.number(ui, "pitchrand", "Pitch", Unit::Either(12.0, "st"));
            fields.number(ui, "panrand", "Pan", PERCENT);
        }
        3 => {
            choices(ui, fields, "filtype", "Type", FILTERS);
            fields.number(ui, "filfreq", "Freq", CUTOFF);
            fields.number(ui, "filreso", "Reso", PERCENT);
        }
        _ => {
            fields.number(ui, "attack", "Attack", Unit::Seconds(0.001, 3.0));
            fields.number(ui, "decay", "Decay", Unit::Seconds(0.002, 4.0));
            fields.number(ui, "sustain", "Sustain", PERCENT);
            fields.number(ui, "release", "Release", Unit::Seconds(0.003, 6.0));
        }
    });
    drop
}

fn choices(ui: &mut Ui, fields: &mut Fields<'_>, id: &str, title: &str, options: &[&str]) {
    ui.vertical(|ui| {
        ui.label(theme::secondary(title));
        ui.horizontal(|ui| fields.chips(ui, id, "", options));
    });
}

/// The key that plays the sample at its own pitch. It belongs to the sample, so no lane or CV
/// reaches it. A double-click takes the note that the file's name gives, or C4.
fn root_key(ui: &mut Ui, fields: &mut Fields<'_>, root: u8, name: &str, in_rack: bool) {
    let mut next = None;
    ui.vertical(|ui| {
        ui.label(theme::secondary("Root"));
        if in_rack {
            ui.label(note_name(root))
                .on_hover_text("The rack keeps this sample's root");
            return;
        }
        ui.horizontal(|ui| {
            for (sign, help, by) in [
                ("−", "Root a semitone down", -1),
                ("+", "Root a semitone up", 1),
            ] {
                if ui.small_button(sign).on_hover_text(help).clicked() {
                    next = Some(root.saturating_add_signed(by));
                }
            }
            let label = format!("Root · {}", note_name(root));
            let key = ui
                .add(egui::Label::new(note_name(root)).sense(Sense::click()))
                .on_hover_text("Scroll to change it · Double-click: the note in the file's name");
            let steps = scrolled(ui, &key);
            if steps != 0 {
                next = Some(root.saturating_add_signed(steps.clamp(-127, 127) as i8));
            }
            if key.double_clicked() {
                next = Some(crate::analysis::detect_root(name).unwrap_or(60));
            }
            if let Some(note) = mixer::number(ui, root.into(), 0.0..=127.0, 0.25, 0, &label) {
                next = Some(note.round() as u8);
            }
        });
    });
    if let Some(next) = next.map(|note| note.min(127)).filter(|&note| note != root) {
        fields.commands.push(Command::SetSampleRoot {
            track: fields.chain.track,
            kind: SampleInstrumentKind::Grain,
            root: next,
        });
    }
}

fn rail(ui: &mut Ui, fields: &mut Fields<'_>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("Read", 12.0));
        fields.chips(ui, "scanmode", "", MODES);
    })
    .response
    .on_hover_text("Scan moves through the file, Freeze holds, Key plays a place for each key");
    row(ui, |ui| {
        fields.number(ui, "position", "Position", PERCENT);
        // The scan speed only moves the read position in Scan mode.
        let still = step(fields.value("scanmode"), MODES.len()) != 0;
        dimmed(ui, still, |ui| {
            fields.number(ui, "scan", "Scan", Unit::Range(-4.0, 4.0, "×", 1));
        });
        fields.number(ui, "spray", "Spray", PERCENT);
    });
    ui.label(theme::strong("Output", 12.0));
    row(ui, |ui| {
        fields.number(ui, "volume", "Volume", PERCENT);
        fields.number(ui, "drywet", "Dry/Wet", PERCENT);
        fields.number(ui, "pan", "Pan", Unit::Pan);
    });
}

/// What the open tab holds, in a few words.
fn summary(fields: &Fields<'_>, tab: usize, root: u8) -> String {
    let named = |id: &str, names: &[&'static str]| names[step(fields.value(id), names.len())];
    let read = |id: &str, unit: Unit| unit.format(fields.value(id));
    let mode = named("scanmode", MODES).to_lowercase();
    match tab {
        0 => format!(
            "{mode} · {} · {} · {}",
            named("grainshape", WINDOWS).to_lowercase(),
            read("grainsize", SIZE),
            read("density", DENSITY)
        ),
        1 => format!(
            "{mode} · root {} · {} · {}",
            note_name(root),
            read("coarse", COARSE),
            read("fine", FINE)
        ),
        2 => format!("{mode} · position · pitch · pan"),
        3 => format!(
            "{mode} · {} · {}",
            named("filtype", FILTERS),
            read("filfreq", CUTOFF)
        ),
        _ => format!("{mode} · a · d · s · r"),
    }
}
