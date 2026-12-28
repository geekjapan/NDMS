// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::{BTreeMap, HashMap},
    sync::mpsc::{SyncSender, TrySendError},
    time::Instant,
};

use eframe::egui::{self, Ui};
use ndms_plugins::{ParameterInfo, PluginDescriptor, PluginId, PluginInfo};

use super::{HostCommand, POLL};
use crate::{midi_monitor::hosted, mixer, theme};
use hosted::ParameterReading;

const CELL_WIDTH: f32 = 104.0;
const ROWS: usize = 3;

#[derive(Clone, Default)]
pub(super) struct ViewState {
    pub(super) full: bool,
    filter: String,
    page: usize,
    scroll: f32,
}

impl ViewState {
    pub(super) fn load(ui: &Ui) -> Self {
        ui.data(|data| data.get_temp(ui.id().with("plugin-card")))
            .unwrap_or_default()
    }

    pub(super) fn store(&self, ui: &Ui) {
        ui.data_mut(|data| data.insert_temp(ui.id().with("plugin-card"), self.clone()));
    }
}

#[derive(Default)]
pub(super) struct ParameterCard {
    pub(super) info: Option<PluginInfo>,
    pub(super) values: HashMap<u32, Option<ParameterReading>>,
    held_midi: BTreeMap<u32, f32>,
    watched: Vec<u32>,
    last_read: Option<Instant>,
}

pub(super) fn info(
    ui: &mut Ui,
    plugin: PluginId,
    descriptor: Option<&PluginDescriptor>,
    info: Option<&PluginInfo>,
) {
    let vendor = descriptor
        .and_then(|descriptor| descriptor.vendor.as_deref())
        .filter(|vendor| !vendor.trim().is_empty())
        .unwrap_or("Unknown vendor");
    let format = match plugin {
        PluginId::AppleLowPass => "AU",
        PluginId::Vst2(_) => "VST2",
        PluginId::Vst3(_) => "VST3",
    };
    ui.label(theme::secondary(format!("{vendor} · {format}")));
    let summary = info.map_or_else(
        || String::from("Parameters — · Latency —"),
        |info| {
            format!(
                "{} parameters · {:.1} ms latency",
                info.parameters.len(),
                1000.0 * f64::from(info.latency_frames) / info.sample_rate
            )
        },
    );
    ui.label(theme::secondary(summary));
}

impl ParameterCard {
    pub(super) fn midi_surface(&self, device: hosted::Device) -> Option<hosted::Surface<'_>> {
        Some(hosted::Surface {
            device,
            info: self.info.as_ref()?,
            readings: &self.values,
        })
    }

    pub(super) fn stage_midi(&mut self, device: hosted::Device, edit: hosted::Edit) {
        let Some(surface) = self.midi_surface(device) else {
            return;
        };
        let Some(parameter) = surface.parameter(edit.address) else {
            return;
        };
        let min = f64::from(parameter.min);
        let max = f64::from(parameter.max);
        if (0.0..=1.0).contains(&edit.normalized) {
            self.held_midi
                .insert(parameter.id, (min + edit.normalized * (max - min)) as f32);
        }
    }

    pub(super) fn has_held_midi(&self) -> bool {
        !self.held_midi.is_empty()
    }

    pub(super) fn flush_midi(&mut self, request: &SyncSender<HostCommand>) -> bool {
        if !self.has_held_midi() {
            return true;
        }
        match request.try_send(HostCommand::SetMidiParameters(std::mem::take(
            &mut self.held_midi,
        ))) {
            Ok(()) => true,
            Err(
                TrySendError::Full(HostCommand::SetMidiParameters(values))
                | TrySendError::Disconnected(HostCommand::SetMidiParameters(values)),
            ) => {
                self.held_midi = values;
                false
            }
            Err(_) => unreachable!("sent only a MIDI parameter batch"),
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        view: &mut ViewState,
        request: &SyncSender<HostCommand>,
        learn: Option<hosted::Device>,
    ) -> Option<(u32, String, f64)> {
        let info = self.info.as_ref()?;
        let mut touched = None;
        if learn.is_some() {
            ui.label(theme::secondary("MIDI Learn changes the loaded editor. Save plug-in settings to apply them to the project."));
            hosted::card_status(ui);
        }
        let columns = ((ui.available_width() + ui.spacing().item_spacing.x)
            / (CELL_WIDTH + ui.spacing().item_spacing.x))
            .floor()
            .max(1.0) as usize;
        let per_page = columns * ROWS;
        let mut matches = Vec::new();
        ui.horizontal_wrapped(|ui| {
            let search = egui::TextEdit::singleline(&mut view.filter)
                .hint_text("Filter parameters")
                .desired_width(132.0);
            if ui.add(search).changed() {
                view.page = 0;
            }
            let filter = view.filter.trim().to_lowercase();
            matches.extend(info.parameters.iter().filter(|parameter| {
                filter.is_empty() || parameter.name.to_lowercase().contains(&filter)
            }));
            if !filter.is_empty() {
                ui.label(format!(
                    "{}/{} parameters",
                    matches.len(),
                    info.parameters.len()
                ));
            }

            let pages = matches.len().div_ceil(per_page).max(1);
            view.page = view.page.min(pages - 1);
            if ui
                .add_enabled(view.page > 0, egui::Button::new("Previous page"))
                .clicked()
            {
                view.page -= 1;
            }
            if ui
                .add_enabled(view.page + 1 < pages, egui::Button::new("Next page"))
                .clicked()
            {
                view.page += 1;
            }
            ui.label(format!("{}/{}", view.page + 1, pages));
        });

        let offset = view.page * per_page;
        let visible = &matches[offset..(offset + per_page).min(matches.len())];
        if visible.is_empty() {
            let message = if info.parameters.is_empty() {
                "This plug-in exposes no parameters."
            } else {
                "No matching parameters."
            };
            ui.label(theme::secondary(message));
            return None;
        }
        let body = ui.scope(|ui| {
            for row in visible.chunks(columns) {
                ui.horizontal(|ui| {
                    for parameter in row {
                        ui.push_id(parameter.id, |ui| {
                            let reading = self.values.get(&parameter.id);
                            let address = learn.map(|device| hosted::Address {
                                device,
                                parameter: parameter.id,
                            });
                            if let Some(value) = parameter_cell(ui, parameter, reading, address) {
                                if request
                                    .try_send(HostCommand::SetParameter {
                                        id: parameter.id,
                                        value,
                                    })
                                    .is_ok()
                                {
                                    self.held_midi.remove(&parameter.id);
                                    let low = f64::from(parameter.min);
                                    let high = f64::from(parameter.max);
                                    let normalized = (f64::from(value) - low) / (high - low);
                                    if normalized.is_finite() {
                                        touched = Some((
                                            parameter.id,
                                            parameter.name.clone(),
                                            normalized.clamp(0.0, 1.0),
                                        ));
                                    }
                                } else {
                                    ui.label(theme::secondary("Plug-in is busy. Try again."));
                                }
                            }
                        });
                    }
                });
            }
        });
        if body.response.contains_pointer() {
            let delta = ui.input_mut(|input| {
                let delta = input.smooth_scroll_delta.y;
                input.smooth_scroll_delta.y = 0.0;
                delta
            });
            view.scroll += delta;
            if view.scroll.abs() >= 40.0 {
                view.page = if view.scroll > 0.0 {
                    view.page.saturating_sub(1)
                } else {
                    (view.page + 1).min(matches.len().div_ceil(per_page) - 1)
                };
                view.scroll = 0.0;
                ui.ctx().request_repaint();
            }
        } else {
            view.scroll = 0.0;
        }

        let now = Instant::now();
        let ids: Vec<_> = visible.iter().map(|parameter| parameter.id).collect();
        if !self.has_held_midi()
            && (self.watched != ids || self.last_read.is_none_or(|last| now - last >= POLL))
            && request
                .try_send(HostCommand::ReadParameters(ids.clone()))
                .is_ok()
        {
            self.watched = ids;
            self.last_read = Some(now);
        }
        touched
    }
}

fn parameter_cell(
    ui: &mut Ui,
    parameter: &ParameterInfo,
    reading: Option<&Option<ParameterReading>>,
    address: Option<hosted::Address>,
) -> Option<f32> {
    ui.vertical(|ui| {
        ui.set_width(CELL_WIDTH.min(ui.available_width()));
        ui.add(egui::Label::new(&parameter.name).truncate())
            .on_hover_text(&parameter.name);
        if let Some(address) = address {
            let readable =
                reading.and_then(Option::as_ref).is_some() && hosted::writable(parameter);
            hosted::card_controls(ui, address, &parameter.name, readable);
        }
        let reading = match reading {
            Some(Some(reading)) => reading,
            None => {
                ui.label(theme::secondary("Reading…"));
                return None;
            }
            Some(None) => {
                ui.label(theme::secondary("Unavailable"));
                return None;
            }
        };
        let writable = parameter.min < parameter.max;
        let mut change = None;
        ui.add_enabled_ui(writable, |ui| {
            ui.horizontal(|ui| {
                change = knob(ui, parameter, reading.value);
                let numeric = mixer::number(
                    ui,
                    f64::from(reading.value),
                    f64::from(parameter.min)..=f64::from(parameter.max),
                    f64::from(parameter.max - parameter.min) / 250.0,
                    3,
                    &parameter.name,
                );
                change = change.or(numeric.map(|value| value as f32));
            });
        });
        if let Some(text) = &reading.text {
            ui.add(egui::Label::new(text).truncate())
                .on_hover_text(text);
        }
        change
    })
    .inner
}

fn knob(ui: &mut Ui, parameter: &ParameterInfo, original: f32) -> Option<f32> {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click_and_drag());
    let response = response.on_hover_text("Drag to change. Double-click to reset.");
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("Reset {} to default", parameter.name),
        )
    });
    let key = response.id.with("drag-value");
    let mut value = ui.data(|data| data.get_temp(key)).unwrap_or(original);
    let range = parameter.max - parameter.min;
    if response.dragged() {
        let delta = response.drag_delta();
        value = (value + range * (delta.x - delta.y) / 150.0).clamp(parameter.min, parameter.max);
        ui.data_mut(|data| data.insert_temp(key, value));
    } else {
        ui.data_mut(|data| data.remove::<f32>(key));
    }
    let fraction = if range > 0.0 {
        (value - parameter.min) / range
    } else {
        0.0
    };
    let angle = std::f32::consts::PI * (0.75 + 1.5 * fraction);
    let center = rect.center();
    let style = ui.style().interact(&response);
    let painter = ui.painter();
    painter.circle(center, 12.0, style.bg_fill, style.bg_stroke);
    let direction = egui::vec2(angle.cos(), angle.sin());
    painter.line_segment(
        [center + 5.0 * direction, center + 9.0 * direction],
        style.fg_stroke,
    );
    if response.double_clicked()
        || response.clicked() && !response.clicked_by(egui::PointerButton::Primary)
    {
        (parameter.default != original).then_some(parameter.default)
    } else {
        (response.drag_stopped() && value != original).then_some(value)
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
