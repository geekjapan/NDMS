// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{
    collections::{BTreeMap, HashMap},
    sync::mpsc::{SyncSender, TrySendError},
    time::Instant,
};

use eframe::egui::{self, Ui};
use ndms_plugins::{ParameterInfo, PluginDescriptor, PluginId, PluginInfo};

use super::{HostCommand, POLL, follow::Turn};
use crate::{
    control_automation::{self, Choice, Request},
    devices_editor::HostedFocus,
    midi_monitor::hosted,
    mixer, theme,
};
use hosted::ParameterReading;
use ndms_session::{Command, ProjectSession};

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
    pub(super) picture_consent: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub(super) info: Option<PluginInfo>,
    pub(super) values: HashMap<u32, Option<ParameterReading>>,
    held_midi: BTreeMap<u32, f32>,
    /// Changes on the card that the playing plug-in still has to follow.
    turns: Vec<Turn>,
    watched: Watch,
    phone: Watch,
}

/// Parameters a view shows, and when their values were last asked for.
#[derive(Default)]
struct Watch {
    ids: Vec<u32>,
    last_read: Option<Instant>,
}

impl Watch {
    fn read(&mut self, ids: Vec<u32>, request: &SyncSender<HostCommand>) {
        let now = Instant::now();
        if (self.ids != ids || self.last_read.is_none_or(|last| now - last >= POLL))
            && request
                .try_send(HostCommand::ReadParameters(ids.clone()))
                .is_ok()
        {
            self.ids = ids;
            self.last_read = Some(now);
        }
    }
}

pub(super) fn info(
    ui: &mut Ui,
    plugin: PluginId,
    descriptor: Option<&PluginDescriptor>,
    facts: Option<super::hosted_loading::CardFacts>,
) {
    let vendor = descriptor
        .and_then(|descriptor| descriptor.vendor.as_deref())
        .filter(|vendor| !vendor.trim().is_empty())
        .unwrap_or("Unknown vendor");
    let format = match plugin {
        PluginId::AppleLowPass | PluginId::AuEffect(_) | PluginId::AuInstrument { .. } => "AU",
        PluginId::Vst2(_) => "VST2",
        PluginId::Vst3(_) => "VST3",
    };
    ui.label(theme::secondary(format!("{vendor} · {format}")));
    if let Some(facts) = facts {
        let noun = if facts.parameters == 1 {
            "parameter"
        } else {
            "parameters"
        };
        ui.label(theme::secondary(format!(
            "{} {noun} · {:.1} ms latency",
            facts.parameters, facts.latency_ms
        )));
    }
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
        if let Some((parameter, value)) = self
            .midi_surface(device)
            .and_then(|surface| surface.value(&edit))
        {
            self.held_midi.insert(parameter, value);
        }
    }

    /// A knob on the card moved, or the hand let it go.
    pub(super) fn turn(&mut self, parameter: u32, value: f32, released: bool) {
        self.held_midi.insert(parameter, value);
        self.read(parameter, value);
        self.turns.push(Turn {
            parameter,
            value,
            by_hand: true,
            released,
        });
    }

    pub(super) fn take_turns(&mut self) -> Vec<Turn> {
        std::mem::take(&mut self.turns)
    }

    /// The project's settings replace every change that still waits here.
    pub(super) fn forget_changes(&mut self) {
        self.held_midi.clear();
        self.turns.clear();
    }

    /// Show a new value before the plug-in has written its text.
    pub(super) fn read(&mut self, parameter: u32, value: f32) {
        self.values
            .insert(parameter, Some(ParameterReading { value, text: None }));
    }

    pub(super) fn receive(&mut self, values: Vec<(u32, Option<ParameterReading>)>) {
        // A knob that still moves is ahead of these answers.
        (self.values)
            .extend((values.into_iter()).filter(|(id, _)| !self.held_midi.contains_key(id)));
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

    pub(super) fn read_for_phone(&mut self, ids: Vec<u32>, request: &SyncSender<HostCommand>) {
        if ids.is_empty() {
            self.phone = Watch::default();
        } else if !self.has_held_midi() {
            self.phone.read(ids, request);
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        view: &mut ViewState,
        request: &SyncSender<HostCommand>,
        learn: Option<hosted::Device>,
        automation: Option<(&ProjectSession, hosted::Device)>,
    ) -> Option<HostedFocus> {
        let info = self.info.as_ref()?;
        let mut touched = None;
        let mut turns = Vec::new();
        if learn.is_some() {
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
                .hint_text(loc("Filter parameters"))
                .desired_width(132.0);
            if ui.add(search).changed() {
                view.page = 0;
            }
            let filter = view.filter.trim().to_lowercase();
            matches.extend(info.parameters.iter().enumerate().filter(|(_, parameter)| {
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
                .add_enabled(view.page > 0, egui::Button::new(loc("Previous page")))
                .clicked()
            {
                view.page -= 1;
            }
            if ui
                .add_enabled(view.page + 1 < pages, egui::Button::new(loc("Next page")))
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
                    for &(index, parameter) in row {
                        ui.push_id(parameter.id, |ui| {
                            let reading = self.values.get(&parameter.id);
                            let address = learn.map(|device| hosted::Address {
                                device,
                                parameter: parameter.id,
                            });
                            let automation = automation
                                .filter(|(_, device)| info.descriptor.id == device.plugin)
                                .filter(|_| {
                                    info.parameters
                                        .iter()
                                        .filter(|p| p.id == parameter.id)
                                        .count()
                                        == 1
                                });
                            let (value, mut focus) = parameter_cell(
                                ui,
                                (index, parameter),
                                reading,
                                address,
                                automation,
                            );
                            if let Some((value, released)) = value {
                                turns.push((parameter.id, value, released));
                                if let Some(focus) = &mut focus {
                                    focus.normalized = normalized(parameter, value);
                                }
                            }
                            if focus.is_some() {
                                touched = focus;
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

        let ids: Vec<_> = visible.iter().map(|(_, parameter)| parameter.id).collect();
        if !turns.is_empty() {
            ui.ctx().request_repaint();
        }
        for (parameter, value, released) in turns {
            self.turn(parameter, value, released);
        }
        if !self.has_held_midi() {
            self.watched.read(ids, request);
        }
        touched
    }
}

/// Returns a new value and whether the hand let it go.
fn parameter_cell(
    ui: &mut Ui,
    (index, parameter): (usize, &ParameterInfo),
    reading: Option<&Option<ParameterReading>>,
    address: Option<hosted::Address>,
    automation: Option<(&ProjectSession, hosted::Device)>,
) -> (Option<(f32, bool)>, Option<HostedFocus>) {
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
                ui.label(theme::secondary(loc("Reading…")));
                return (None, None);
            }
            Some(None) => {
                ui.label(theme::secondary(loc("Unavailable")));
                return (None, None);
            }
        };
        let writable = hosted::writable(parameter);
        let mut focus = None;
        let automation = automation.and_then(|(session, device)| {
            let (slot, _) = crate::devices_editor::parameter_device(
                session,
                device.track,
                device.id,
                device.plugin,
            )?;
            if !writable
                || !reading.value.is_finite()
                || device.generation != session.stamp().generation
            {
                return None;
            }
            let (lane, resume) = control_automation::lane_status(
                session,
                (device.track != ndms_session::TrackId::MASTER).then_some(device.track),
                |lane| {
                    control_automation::named_slot(lane, slot.map_or(-1, |slot| slot as i64))
                        && lane["pluginParamId"]
                            .as_str()
                            .and_then(|id| device.plugin.automation_parameter_number(id))
                            == Some(parameter.id)
                },
            )?;
            let address = HostedFocus {
                stamp: session.stamp(),
                track: device.track,
                device: device.id,
                plugin: device.plugin,
                parameter: parameter.id,
                name: parameter.name.clone(),
                normalized: normalized(parameter, reading.value),
            };
            Some((lane, resume, address))
        });
        let mut change = None;
        ui.add_enabled_ui(writable, |ui| {
            ui.horizontal(|ui| {
                let (knob, knob_response) = knob(ui, parameter, reading.value);
                let (typed, numeric_response, dragged) = mixer::number_response_with_touch(
                    ui,
                    f64::from(reading.value),
                    f64::from(parameter.min)..=f64::from(parameter.max),
                    f64::from(parameter.max - parameter.min) / 250.0,
                    3,
                    &parameter.name,
                );
                let numeric = dragged.or(typed.map(|value| (value, true)));
                change = knob.or(numeric.map(|(value, released)| (value as f32, released)));
                if let Some(address) = address {
                    crate::midi_monitor::marks::hosted(
                        ui,
                        &knob_response,
                        address,
                        &parameter.name,
                    );
                }
                if let Some((lane, resume, address)) = automation {
                    let track = address.owner();
                    let stamp = address.stamp;
                    let resettable = parameter.default.is_finite()
                        && (parameter.min..=parameter.max).contains(&parameter.default);
                    for response in [&knob_response, &numeric_response] {
                        if resume.is_none() {
                            let hosted = control_automation::Press::Hosted(address.clone());
                            control_automation::press(ui, response, stamp, hosted);
                        }
                        let choice = control_automation::menu(
                            ui,
                            response,
                            stamp,
                            (address.device, index),
                            resume.is_some(),
                            lane.is_some(),
                            resettable,
                        );
                        let request = match choice {
                            Some(Choice::Show) => Some(Request::ShowHosted(address.clone())),
                            Some(Choice::Resume) => {
                                resume.map(|index| Request::Resume(track, index))
                            }
                            Some(Choice::Reset) => {
                                if parameter.default != reading.value {
                                    change = Some((parameter.default, true));
                                }
                                None
                            }
                            Some(Choice::Delete) => lane.map(|index| {
                                Request::Delete(Command::RemoveAutomationLane { track, index })
                            }),
                            None => None,
                        };
                        if let Some(request) = request {
                            control_automation::post(ui.ctx(), stamp, request);
                        }
                    }
                    if change.is_some()
                        || [&knob_response, &numeric_response]
                            .iter()
                            .any(|response| control_automation::touched(ui, response))
                    {
                        focus = Some(address);
                    }
                }
            });
        });
        if let Some(text) = &reading.text {
            ui.add(egui::Label::new(text).truncate())
                .on_hover_text(text);
        }
        (change, focus)
    })
    .inner
}

fn normalized(parameter: &ParameterInfo, value: f32) -> f64 {
    let low = f64::from(parameter.min);
    let high = f64::from(parameter.max);
    ((f64::from(value) - low) / (high - low)).clamp(0.0, 1.0)
}

/// Returns a new value and whether the hand let it go.
fn knob(
    ui: &mut Ui,
    parameter: &ParameterInfo,
    original: f32,
) -> (Option<(f32, bool)>, egui::Response) {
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
    let before = value;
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
    let change = if response.double_clicked()
        || response.clicked() && !response.clicked_by(egui::PointerButton::Primary)
    {
        (parameter.default != original).then_some((parameter.default, true))
    } else if response.drag_stopped() {
        Some((value, true))
    } else {
        (response.drag_started() || response.dragged() && value != before).then_some((value, false))
    };
    (change, response)
}

#[test]
fn f1706_prepared_card_reports_real_zero_parameters_and_uses_the_native_rate() {
    let prepared = PluginInfo {
        descriptor: PluginDescriptor {
            sidechain: None,
            id: PluginId::Vst2(42),
            name: "Delay".into(),
            vendor: Some("Synthetic".into()),
            version: 1,
            category: None,
            instrument: false,
        },
        sample_rate: 44_100.,
        latency_frames: 441,
        parameter_timing: ndms_plugins::ParameterTiming::BlockStart,
        supports_offline_info: false,
        instrument: false,
        parameters: vec![],
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let frame = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            info(
                ui,
                prepared.descriptor.id,
                Some(&prepared.descriptor),
                Some((&prepared).into()),
            );
        });
    });
    let tree = frame.platform_output.accesskit_update.unwrap();
    for text in ["Synthetic · VST2", "0 parameters · 10.0 ms latency"] {
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.label().or(node.value()) == Some(text)),
            "{text}"
        );
    }
}

#[cfg(test)]
mod tests;
