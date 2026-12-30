// SPDX-License-Identifier: AGPL-3.0-only
// Strata layer display follows Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::sync::Arc;

use eframe::egui::{self, Button, Rect, RichText, Sense, Stroke, StrokeKind, Ui};
use ndms_effects::STRATA_LAYER_GAIN;
use ndms_media::Audio;
use ndms_session::Stamp;

use super::{
    Panel,
    compact::{Controls, Scale},
};
use crate::theme::role;

mod saved;
#[cfg(test)]
mod tests;
mod transport;

const LAYERS: usize = 8;
const BINS: usize = 96;
const FILENAMES: [&str; LAYERS] = [
    "Nota Strata Layer 1.wav",
    "Nota Strata Layer 2.wav",
    "Nota Strata Layer 3.wav",
    "Nota Strata Layer 4.wav",
    "Nota Strata Layer 5.wav",
    "Nota Strata Layer 6.wav",
    "Nota Strata Layer 7.wav",
    "Nota Strata Layer 8.wav",
];

#[derive(Clone, Copy)]
struct Layer {
    gain: f32,
    muted: bool,
    recording: bool,
    wave: [f32; BINS],
}

#[derive(Clone, PartialEq)]
struct Take {
    stamp: Stamp,
    instance: Option<f32>,
    version: Option<usize>,
    wave: [f32; BINS],
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Live(f32),
    Saved(Saved<'a>),
}

#[derive(Clone, Copy)]
enum Saved<'a> {
    /// A state file of the project bundle.
    Bundle(&'a str),
    /// The state inside a rack.
    Rack(&'a Arc<[u8]>),
}

/// What the project holds of this device's loop.
#[derive(Clone, Copy)]
struct Loop<'a> {
    saved: Option<Saved<'a>>,
    /// Whether a new take can be stored.
    kept: bool,
}

impl<'a> Loop<'a> {
    fn of_insert(panel: &Panel<'a>) -> Self {
        Self {
            saved: panel.card.value["state"].as_str().map(Saved::Bundle),
            kept: panel.session.audio_device_slot(panel.card.id).is_some(),
        }
    }
}

struct View<'a> {
    source: Source<'a>,
    phase: Option<f32>,
    progress: Option<f32>,
    shade: u8,
}

pub(super) fn small(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls) {
    let stored = Loop::of_insert(panel);
    show_small(ui, panel, stored, controls);
}

fn show_small(ui: &mut Ui, panel: &mut Panel<'_>, stored: Loop<'_>, controls: &Controls) {
    transport::show(ui, panel, stored, true);
    ui.horizontal_wrapped(|ui| {
        controls.number(ui, panel, 0, ("Feedback %", "%"), Scale::Native, 0);
        controls.number(ui, panel, 1, ("Input dB", "db"), Scale::Native, 1);
        controls.number(ui, panel, 2, ("Speed ×", "×"), Scale::Native, 2);
    });
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>) {
    let stored = Loop::of_insert(panel);
    show_layers(ui, panel, stored);
}

pub(super) fn rack(ui: &mut Ui, panel: &mut Panel<'_>, saved: Option<&Arc<[u8]>>, compact: bool) {
    let stored = Loop {
        saved: saved.map(Saved::Rack),
        kept: true,
    };
    if compact {
        ui.set_max_width(ui.available_width().min(260.0));
        let controls = Controls::new(panel);
        show_small(ui, panel, stored, &controls);
    } else {
        show_layers(ui, panel, stored);
    }
}

fn show_layers(ui: &mut Ui, panel: &mut Panel<'_>, stored: Loop<'_>) {
    let status = ui.id().with(("strata-export-failure", panel.card.id));
    ui.push_id(panel.card.id, |ui| layers(ui, panel, stored, status));
    if let Some((stamp, message)) = ui.data(|d| d.get_temp::<(Stamp, &'static str)>(status))
        && stamp == panel.stamp
    {
        ui.colored_label(role("Danger"), message);
    }
}

fn controls(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    index: usize,
    layer: Layer,
    version: Option<usize>,
) {
    let id = ui.id().with("gain-drag");
    let drag = ui.data_mut(|d| {
        let drag = d.get_temp::<(Stamp, Option<usize>, f32)>(id);
        d.remove::<(Stamp, Option<usize>, f32)>(id);
        drag
    });
    let current = drag.filter(|(stamp, take, _)| *stamp == panel.stamp && *take == version);
    let mut value = current.map_or(layer.gain, |(_, _, value)| value);
    ui.horizontal_wrapped(|ui| {
        if ui
            .selectable_label(layer.muted, crate::settings::loc("Mute"))
            .clicked()
        {
            panel.device_action(6, index as i32, f32::from(!layer.muted));
        }
        ui.spacing_mut().slider_width = ui.available_width().clamp(40.0, 114.0);
        let response = ui.add(
            egui::Slider::new(&mut value, ndms_session::STRATA_LAYER_GAIN_DB)
                .show_value(false)
                .step_by(0.1),
        );
        response.widget_info(|| {
            egui::WidgetInfo::slider(true, value as f64, format!("Layer {} gain", index + 1))
        });
        let cancel = ui.input(|i| {
            i.key_pressed(egui::Key::Escape)
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::PointerGone))
        });
        let held = !cancel && (current.is_some() || response.drag_started());
        if held && (response.dragged() || response.drag_stopped()) {
            // The frame of the release still holds it, until the loop has the saved gain.
            panel.preview(STRATA_LAYER_GAIN as usize + index, value.into());
        }
        if held && response.dragged() {
            ui.data_mut(|d| d.insert_temp(id, (panel.stamp, version, value)));
        } else if !cancel
            && (response.double_clicked()
                || (response.drag_stopped() && current.is_some())
                || (!response.dragged() && !response.drag_stopped() && response.changed()))
        {
            let value = if response.double_clicked() {
                0.0
            } else {
                value
            };
            if value != layer.gain {
                panel.device_action(7, index as i32, value);
            }
        }
    });
}

fn layers(ui: &mut Ui, panel: &mut Panel<'_>, stored: Loop<'_>, status: egui::Id) {
    if panel.observer.is_none() {
        transport::show(ui, panel, stored, false);
        let Some(saved) = stored.saved else {
            ui.weak(crate::settings::loc("No recorded layers"));
            return;
        };
        match saved::preview(ui, panel, saved) {
            saved::Preview::Ready(loop_) => {
                if loop_.layers.is_empty() {
                    ui.weak(crate::settings::loc("No recorded layers"));
                    return;
                }
                if ui.button(crate::settings::loc("Clear")).clicked() {
                    panel.device_action(5, 0, 0.0);
                }
                if loop_.layers.len() > 1 || !loop_.layers[0].recording {
                    export_loop(ui, panel, Source::Saved(saved), status);
                }
                for (index, layer) in loop_.layers.iter().enumerate() {
                    draw_layer(
                        ui,
                        panel,
                        index,
                        *layer,
                        View {
                            source: Source::Saved(saved),
                            phase: None,
                            progress: None,
                            shade: layer_shade(index, loop_.layers.len()),
                        },
                        status,
                    );
                }
            }
            saved::Preview::Loading => {
                ui.weak(crate::settings::loc("Reading saved waveforms…"));
            }
            saved::Preview::Unavailable => {
                ui.weak(crate::settings::loc("Saved waveforms unavailable"));
            }
        }
        return;
    }

    let Some(scope) = panel.scope.get(..35) else {
        ui.weak(crate::settings::loc("Waiting for Strata"));
        return;
    };
    let count = (scope[3] as usize).min(LAYERS);
    transport::show(ui, panel, stored, false);
    if count == 0 {
        ui.weak(crate::settings::loc("No recorded layers"));
        return;
    }

    if matches!(scope[0], 2.0 | 3.0 | 4.0) {
        export_loop(ui, panel, Source::Live(scope[34]), status);
    }
    let first_pass = scope[0] == 1.0 && scope[31] <= 0.0;
    let counting = first_pass && scope[30] > 0.0;
    let phase = (!first_pass && matches!(scope[0], 2.0 | 3.0)).then_some(scope[2]);
    for (index, data) in scope[6..30].chunks_exact(3).take(count).enumerate() {
        let recording = data[0] == 2.0;
        let layer = Layer {
            gain: data[1],
            muted: data[2] > 0.5,
            recording,
            wave: [0.0; BINS],
        };
        let progress = recording.then_some(if counting {
            0.0
        } else if first_pass {
            1.0
        } else {
            scope[5]
        });
        draw_layer(
            ui,
            panel,
            index,
            layer,
            View {
                source: Source::Live(scope[34]),
                phase,
                progress,
                shade: layer_shade(index, count),
            },
            status,
        );
    }
}

fn export_loop(ui: &mut Ui, panel: &mut Panel<'_>, source: Source<'_>, status: egui::Id) {
    if ui
        .button(crate::settings::loc("Export loop as WAV"))
        .clicked()
    {
        if let Some(prepare) = saved::prepare_mix(panel, source) {
            ui.data_mut(|d| d.remove::<(Stamp, &'static str)>(status));
            panel.export_wave_prepared("Nota Strata loop.wav", prepare);
        } else {
            ui.data_mut(|d| d.insert_temp(status, (panel.stamp, "Could not read the loop.")));
        }
    }
}

fn layer_shade(index: usize, count: usize) -> u8 {
    // StrataDeviceBody.cs:548,565
    let step = (0x86 / (count - 1).max(1)).min(0x18);
    (0xE6 - (count - index - 1) * step) as u8
}

fn draw_layer(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    index: usize,
    mut layer: Layer,
    view: View<'_>,
    failure: egui::Id,
) {
    let mut export = None;
    ui.push_id(("strata-layer", index), |ui| {
        let heading = ui.horizontal_wrapped(|ui| {
            let label = ui.add(
                egui::Label::new(
                    RichText::new(crate::settings::loc_format(
                        "Layer {0}",
                        &[&(index + 1).to_string()],
                    ))
                    .strong(),
                )
                .sense(Sense::click()),
            );
            // StrataDeviceBody.cs:556
            let state = if layer.recording {
                RichText::new(crate::settings::loc("Recording")).color(role("Record"))
            } else if layer.muted {
                RichText::new(crate::settings::loc("Muted")).color(role("TextTertiary"))
            } else if matches!(view.source, Source::Live(_)) {
                RichText::new(if view.phase.is_some() {
                    "Play"
                } else {
                    "Stopped"
                })
                .color(role("TextSecondary"))
            } else {
                RichText::new(crate::settings::loc("Saved")).color(role("TextSecondary"))
            };
            let status = ui.add(egui::Label::new(state).sense(Sense::click()));
            let gain = ui.add(
                egui::Label::new(
                    RichText::new(format!("{:+.1} dB", layer.gain)).color(role("TextPrimary")),
                )
                .sense(Sense::click()),
            );
            label.union(status).union(gain)
        });
        let (rect, strip) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let state = panel.observer.and_then(|o| o.strata_status());
        let version = state.map(|s| s.take);
        if !layer.recording && !state.is_some_and(|s| s.recording) {
            controls(ui, panel, index, layer, version);
        }
        let has_wave = panel.observer.is_none_or(|observer| {
            let key = ui.id().with("layer-wave");
            let cache_key = (panel.scope[34].to_bits(), version);
            if !layer.recording
                && let Some((_, wave)) = ui
                    .data(|d| d.get_temp::<((u32, Option<usize>), [f32; BINS])>(key))
                    .filter(|(saved, _)| *saved == cache_key)
            {
                layer.wave = wave;
                return true;
            }
            if observer.read_layer_wave(index as i32, &mut layer.wave) != BINS {
                return false;
            }
            if !layer.recording
                && let Some(snapshot) = state
                && observer.strata_status() == Some(snapshot)
            {
                ui.data_mut(|d| d.insert_temp(key, (cache_key, layer.wave)));
            }
            true
        });
        let p = ui.painter_at(rect);
        // StrataDeviceBody.cs:561,567-568
        let edge = if layer.recording {
            role("Record")
        } else if layer.muted {
            role("GraphBorder")
        } else {
            let shade = u16::from(view.shade) * 0x73 / 0xFF;
            role("VizInk").gamma_multiply_u8(shade as u8)
        };
        p.rect(
            rect,
            3,
            if layer.recording {
                role("Record").gamma_multiply_u8(0x14)
            } else {
                role("BgSunken")
            },
            Stroke::new(1.0, edge),
            StrokeKind::Inside,
        );
        let rect = rect.shrink(3.0);
        if rect.is_positive() {
            if has_wave {
                paint_wave(&p, rect, &layer, &view);
            }
            if let Some(phase) = view.phase.filter(|p| p.is_finite()) {
                p.vline(
                    egui::lerp(rect.x_range(), phase.clamp(0.0, 1.0)),
                    rect.y_range(),
                    Stroke::new(1.0, role("Accent")),
                );
            }
        }

        let response = strip.union(heading.inner);
        let capture = ui.id().with("take");
        let take = Take {
            stamp: panel.stamp,
            version,
            instance: match view.source {
                Source::Live(instance) => Some(instance),
                Source::Saved(_) => None,
            },
            wave: layer.wave,
        };
        if response.secondary_clicked() {
            ui.data_mut(|d| d.insert_temp(capture, take.clone()));
        }
        response.context_menu(|ui| {
            let same_take = ui.data(|d| d.get_temp::<Take>(capture)).as_ref() == Some(&take);
            let label = format!("Export layer {} as WAV", index + 1);
            let unavailable = if !same_take {
                Some("Layer changed")
            } else if layer.recording {
                Some("Layer is still recording")
            } else if !has_wave {
                Some("Layer audio unavailable")
            } else {
                None
            };
            let button = ui.add_enabled(unavailable.is_none(), Button::new(label));
            if let Some(reason) = unavailable {
                button.on_disabled_hover_text(reason);
            } else if button.clicked() {
                let audio = match view.source {
                    Source::Live(_) => panel.observer.and_then(|observer| {
                        let (sample_rate, frames) = observer.read_strata_layer(index)?;
                        let mut input = frames.iter().copied();
                        let peaks = wave(frames.len(), || input.next())?;
                        (sample_rate > 0 && peaks == layer.wave).then_some(Audio {
                            sample_rate,
                            frames,
                        })
                    }),
                    Source::Saved(saved) => saved::export(panel, saved, index, &layer),
                };
                export = Some(audio);
                ui.close();
            }
        });
    });
    if let Some(audio) = export {
        if let Some(audio) = audio {
            ui.data_mut(|d| d.remove::<(Stamp, &'static str)>(failure));
            panel.export_wave(FILENAMES[index], audio);
        } else {
            ui.data_mut(|d| {
                d.insert_temp(failure, (panel.stamp, "Could not read the selected layer."))
            });
        }
    }
}

fn paint_wave(p: &egui::Painter, rect: Rect, layer: &Layer, view: &View<'_>) {
    // StrataWave.cs:34-36, StrataDeviceBody.cs:565-569
    let ink = if layer.recording && !layer.muted {
        role("Record")
    } else if layer.muted {
        role("BorderStrong")
    } else {
        role("VizInk").gamma_multiply_u8(view.shade)
    };
    let future = role("GraphBorder");
    let columns = (rect.width().floor() as usize).clamp(1, BINS);
    let width = rect.width() / columns as f32;
    let cutoff = view.progress.unwrap_or(1.0).clamp(0.0, 1.0);
    for i in 0..columns {
        let peaks = &layer.wave[BINS * i / columns..BINS * (i + 1) / columns];
        let t = i as f32 / columns as f32;
        let drawn = t < cutoff;
        let peak = if drawn {
            peaks.iter().copied().fold(0.0, f32::max).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let size = egui::vec2((width - 0.6).max(0.7), (peak * rect.height()).max(1.0));
        let center = egui::pos2(rect.left() + (i as f32 + 0.5) * width, rect.center().y);
        p.rect_filled(
            Rect::from_center_size(center, size),
            0,
            if drawn { ink } else { future },
        );
    }
}

fn wave(length: usize, mut read: impl FnMut() -> Option<[f32; 2]>) -> Option<[f32; BINS]> {
    if length == 0 {
        return None;
    }
    let mut wave = [0.0; BINS];
    let mut next = 0;
    let mut previous = 0.0;
    for (i, bin) in wave.iter_mut().enumerate() {
        let start = length * i / BINS;
        let end = (length * (i + 1) / BINS).max(start + 1);
        if next > start {
            *bin = previous;
        }
        while next < end {
            let [left, right] = read()?;
            if !left.is_finite() || !right.is_finite() {
                return None;
            }
            previous = 0.5 * (left.abs() + right.abs());
            *bin = bin.max(previous);
            next += 1;
        }
    }
    Some(wave)
}
