// SPDX-License-Identifier: AGPL-3.0-only
// Synth editor behavior follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, ComboBox, Sense, Shape, Stroke, Ui};
use ndms_session::{
    Command, DeviceKind,
    preset::{PresetTag, PresetTarget, factory_catalog},
};

use super::{
    Card, Chain, envelope,
    fields::dimmed,
    filter_graph,
    parameters::{Parameter, instrument_control},
};
use crate::theme;

#[cfg(test)]
mod tests;

const WAVES: &[&str] = &["Saw", "Square", "Triangle", "Sine"];
const FILTERS: &[&str] = &["Off", "LP", "HP", "BP"];
const OSCILLATORS: [usize; 4] = [1, 2, 4, 7];

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Osc,
    Env,
    Filter,
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Option<(&[f32], f64, &[f32])>,
    header: bool,
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS.iter().find(|r| r.kind == 0) else {
        return;
    };
    let parameter = |id: &str| {
        let index = registration.parameters.iter().position(|p| p.id == id)?;
        Some((index, params.get(index)?.value()))
    };
    let Some((view, value)) = parameter("view") else {
        return;
    };
    let small = value >= 0.5;
    let stamp = chain.session.stamp();
    let edit = |index, value| Command::SetDeviceParameter {
        device: card.id,
        index,
        value,
    };
    ui.scope(|ui| {
        ui.set_width(ui.available_width().min(if small { 260.0 } else { 700.0 }));
        if header {
            ui.horizontal_wrapped(|ui| {
                let preset = PresetTag::capture(card.value, params.len())
                    .map(|tag| {
                        tag.state(
                            DeviceKind::Instrument,
                            0,
                            params.iter().map(|p| p.value() as f32),
                        )
                    })
                    .unwrap_or_default()
                    .sanitized();
                let caption = if preset.name.is_empty() {
                    "Presets".into()
                } else if preset.modified {
                    format!("{} *", preset.name)
                } else {
                    preset.name
                };
                ComboBox::from_id_salt("synth-preset")
                    .width(ui.available_width().min(158.0))
                    .truncate()
                    .selected_text(caption)
                    .show_ui(ui, |ui| {
                        for factory in factory_catalog()
                            .iter()
                            .filter(|p| p.kind == DeviceKind::Instrument && p.builtin_kind == 0)
                        {
                            if ui
                                .selectable_label(preset.id == factory.id, factory.name())
                                .clicked()
                                && let Some(patch) = factory.patch(true)
                            {
                                commands.push(Command::ApplyDevicePreset {
                                    target: PresetTarget::InPlace {
                                        track: chain.track,
                                        index: card.slot,
                                    },
                                    patch,
                                    tag: Some((factory.id.clone(), factory.name().into())),
                                });
                                ui.close();
                            }
                        }
                    });
                for (label, compact) in [("S", true), ("L", false)] {
                    if ui
                        .selectable_label(small == compact, label)
                        .on_hover_text(if compact {
                            "Small Synth editor"
                        } else {
                            "Large Synth editor"
                        })
                        .clicked()
                        && small != compact
                    {
                        commands.push(edit(view, f64::from(u8::from(compact))));
                    }
                }
            });
        }

        let number = |ui: &mut Ui, id, label, commands: &mut Vec<Command>| {
            if let Some((index, _)) = parameter(id) {
                let size = egui::vec2(
                    ui.available_width().min(110.0),
                    ui.spacing().interact_size.y,
                );
                ui.allocate_ui_with_layout(
                    size,
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if let (Some(value), ..) = super::parameters::instrument_number(
                            ui,
                            card,
                            chain,
                            &params[index],
                            label,
                        ) {
                            commands.push(edit(index, value));
                        }
                        ui.add(egui::Label::new(label).truncate())
                            .on_hover_text(label);
                    },
                );
            }
        };
        let choice = |ui: &mut Ui, id, label, options: &[&str], commands: &mut Vec<Command>| {
            if let Some((index, value)) = parameter(id) {
                let last = options.len() - 1;
                let mut selected = (value * last as f64).round() as usize;
                let current = selected;
                let size = egui::vec2(
                    ui.available_width().min(132.0),
                    ui.spacing().interact_size.y,
                );
                ui.allocate_ui_with_layout(
                    size,
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        let title = ui.label(label);
                        ComboBox::from_id_salt(id)
                            .width(ui.available_width().min(82.0))
                            .truncate()
                            .show_index(ui, &mut selected, options.len(), |i| options[i])
                            .labelled_by(title.id);
                    },
                );
                if selected != current {
                    commands.push(edit(index, selected as f64 / last as f64));
                }
            }
        };
        let filter = |ui: &mut Ui, commands: &mut Vec<Command>| {
            filter_graph::show(
                ui,
                card,
                chain,
                params,
                commands,
                live.map(|(_, rate, audio)| (rate, audio)),
            );
        };

        if small {
            let wave = parameter("wave").map_or(0, |(_, value)| (value * 3.0).round() as usize);
            let mode = parameter("filtype").map_or(0, |(_, value)| (value * 3.0).round() as usize);
            ui.label(theme::secondary(format!(
                "{} · {}",
                FILTERS[mode], WAVES[wave]
            )));
            filter(ui, commands);
            ui.horizontal_wrapped(|ui| {
                dimmed(ui, mode == 0, |ui| {
                    number(ui, "cutoff", "Cutoff", commands);
                    number(ui, "resonance", "Resonance", commands);
                });
                number(ui, "attack", "Attack", commands);
                number(ui, "release", "Release", commands);
            });
            return;
        }

        let key = ui.id().with(("synth-tab", stamp.generation));
        let mut tab = ui
            .data(|data| data.get_temp::<Tab>(key))
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            for (page, label) in [
                (Tab::Osc, "Osc"),
                (Tab::Env, "Env"),
                (Tab::Filter, "Filter"),
            ] {
                ui.selectable_value(&mut tab, page, label);
            }
            ui.weak(match tab {
                Tab::Osc => "wave · pulse width · detune",
                Tab::Env => "attack · decay · sustain · release",
                Tab::Filter => "type · cutoff · resonance · envelope",
            });
        });
        ui.data_mut(|data| data.insert_temp(key, tab));

        let body = |ui: &mut Ui, commands: &mut Vec<Command>| match tab {
            Tab::Osc => {
                let get = |id| parameter(id).map_or(0.0, |(_, value)| value);
                let wave = (get("wave") * 3.0).round() as usize;
                let unison = OSCILLATORS[(get("unison") * 3.0).round() as usize];
                oscillator(
                    ui,
                    wave,
                    0.05 + get("pulsewidth") * 0.90,
                    unison,
                    (get("detune") - 0.5) * 100.0,
                );
                ui.horizontal_wrapped(|ui| {
                    choice(ui, "wave", "Wave", WAVES, commands);
                    // The width shapes the square alone. It stays editable.
                    dimmed(ui, wave != 1, |ui| {
                        number(ui, "pulsewidth", "Pulse width", commands);
                    });
                    number(ui, "detune", "Detune", commands);
                    choice(
                        ui,
                        "octave",
                        "Octave",
                        &["−2", "−1", "0", "+1", "+2"],
                        commands,
                    );
                    choice(ui, "unison", "Unison", &["1", "2", "4", "7"], commands);
                });
            }
            Tab::Env => {
                envelope::show(
                    ui,
                    card,
                    chain,
                    params,
                    commands,
                    live.map_or(&[], |(scope, _, _)| scope),
                );
                ui.horizontal_wrapped(|ui| {
                    for (id, label) in [
                        ("attack", "Attack"),
                        ("decay", "Decay"),
                        ("sustain", "Sustain"),
                        ("release", "Release"),
                    ] {
                        number(ui, id, label, commands);
                    }
                    if let Some((index, amount)) = parameter("velamp") {
                        velocity(ui, amount, |ui, response, value| {
                            instrument_control(ui, response, card, chain, index);
                            commands.extend(value.map(|value| edit(index, value)));
                        });
                    }
                });
            }
            Tab::Filter => {
                filter(ui, commands);
                ui.horizontal_wrapped(|ui| {
                    choice(ui, "filtype", "Type", FILTERS, commands);
                    let off = parameter("filtype").is_none_or(|(_, value)| value * 3.0 < 0.5);
                    dimmed(ui, off, |ui| {
                        for (id, label) in [
                            ("cutoff", "Cutoff"),
                            ("resonance", "Resonance"),
                            ("filenv", "Env → Cutoff"),
                        ] {
                            number(ui, id, label, commands);
                        }
                    });
                });
            }
        };
        let rail = |ui: &mut Ui, commands: &mut Vec<Command>| {
            ui.horizontal_wrapped(|ui| {
                choice(
                    ui,
                    "voicemode",
                    "Voices",
                    &["Poly 16", "Mono", "Legato"],
                    commands,
                );
                for (id, label) in [
                    ("pan", "Pan"),
                    ("glide", "Glide"),
                    ("gain", "Volume"),
                    ("spread", "Spread"),
                    ("velamp", "Vel → Vol"),
                ] {
                    number(ui, id, label, commands);
                }
            });
        };
        let width = ui.available_width();
        if width >= 540.0 {
            let spacing = ui.spacing().item_spacing.x;
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(width - 186.0 - spacing);
                    body(ui, commands);
                });
                ui.vertical(|ui| {
                    ui.set_width(186.0);
                    rail(ui, commands);
                });
            });
        } else {
            body(ui, commands);
            rail(ui, commands);
        }
    });
}

/// Turns velocity tracking off, and back on at the amount it had.
fn velocity(ui: &mut Ui, amount: f64, change: impl FnOnce(&mut Ui, &egui::Response, Option<f64>)) {
    let key = ui.id().with("velocity-amount");
    let mut on = amount > 1e-3;
    let text = if on {
        format!("Vel → Vol {:.0}%", amount * 100.0)
    } else {
        "Vel → Vol off".into()
    };
    let response = ui.checkbox(&mut on, text);
    let value = response.changed().then(|| {
        if on {
            ui.data(|data| data.get_temp(key)).unwrap_or(0.05)
        } else {
            0.0
        }
    });
    if amount > 1e-3 {
        ui.data_mut(|data| data.insert_temp(key, amount.max(0.05)));
    }
    change(ui, &response, value);
}

fn oscillator(ui: &mut Ui, wave: usize, pulse_width: f64, unison: usize, cents: f64) {
    let (bounds, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 104.0), Sense::hover());
    let painter = ui.painter_at(bounds);
    painter.rect_filled(
        bounds,
        theme::radius(theme::RadiusStep::Field, 3),
        theme::role("BgSunken"),
    );
    let plot = bounds.shrink(7.0);
    let grid = Stroke::new(1.0, theme::role("VizGrid"));
    painter.hline(plot.x_range(), plot.center().y, grid);
    for step in 1..4 {
        let x = egui::lerp(plot.x_range(), step as f32 / 4.0);
        painter.vline(x, plot.y_range(), grid);
    }
    let curve = |ratio: f64, stroke| {
        painter.add(Shape::line(
            (0..=480)
                .map(|step| {
                    let t = f64::from(step) / 480.0;
                    let phase = (t * 8.0 * ratio).fract();
                    let sample = match wave {
                        1 => {
                            if phase < pulse_width {
                                1.0
                            } else {
                                -1.0
                            }
                        }
                        2 => 4.0 * (phase - 0.5).abs() - 1.0,
                        3 => (std::f64::consts::TAU * phase).sin(),
                        _ => 2.0 * phase - 1.0,
                    };
                    egui::pos2(
                        egui::lerp(plot.x_range(), t as f32),
                        plot.center().y - sample as f32 * plot.height() / 2.0,
                    )
                })
                .collect(),
            stroke,
        ));
    };
    // SynthViz.cs:42-44,304
    if unison > 1 && cents != 0.0 {
        for voice in 0..unison {
            let offset = 2.0 * voice as f64 / (unison - 1) as f64 - 1.0;
            if offset != 0.0 {
                curve(
                    (cents * offset / 1200.0).exp2(),
                    Stroke::new(1.0, theme::role("VizInk").gamma_multiply_u8(0x40)),
                );
            }
        }
    }
    curve(1.0, Stroke::new(1.5, theme::role("VizInk")));
}
