// SPDX-License-Identifier: AGPL-3.0-only
// Device graph interactions follow Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::sync::Arc;

use eframe::egui::{self, Pos2, Rect, Sense, Stroke, StrokeKind, Ui};
use ndms_effects::{EffectObserver, ParameterInfo};
use ndms_session::{Command, Stamp, TrackId};

use super::{Card, kind, parameters::Parameter};
use crate::theme::{LINE, WELL, color, role_color};

mod auto_filter;
mod auto_shift;
mod beat_repeat;
mod chamber;
mod color;
mod compact;
mod compressor;
mod crush;
mod delay;
mod eq3;
mod equalizer;
mod forge;
mod fusion;
mod lens;
mod levels;
mod modulation;
mod orbit;
mod physical;
pub(super) mod preview;
pub(crate) use preview::take_effect_previews;
mod prism;
mod reverb;
mod shifter;
pub(super) mod shutter;
mod space;
mod spectral;
mod strata;
#[cfg(test)]
pub(super) mod tests;
mod utility;
mod valve;
mod vintage;
mod vocoder;

pub(super) use compact::view as compact_view;
pub(super) use utility::master_gain_match;

pub(super) fn supports_compact(kind: i32) -> bool {
    matches!(kind, 0 | 13) || u32::try_from(kind).ok().and_then(compact::layout).is_some()
}

pub(super) fn is_compact(card: Card<'_>, modular_small: Option<bool>) -> bool {
    compact_view(card).is_some_and(|(_, small)| modular_small.unwrap_or(small))
}

pub(crate) type PrepareWave = Box<dyn FnOnce() -> Option<ndms_media::Audio> + Send>;

pub(crate) enum Request {
    ExportWave(&'static str, ndms_media::Audio),
    ExportWavePrepared(&'static str, PrepareWave),
    ExportMono(&'static str, u32, Vec<f32>),
    /// An export read from an effect inside the target rack or Rhythm.
    ExportChild(Box<Request>),
    DeviceAction(ndms_effects::DeviceAction),
    /// A loop command for a Strata inside the target rack.
    RackStrata {
        target: ndms_session::StrataTarget,
        rack: ndms_engine::RackAddress,
        bypassed: bool,
        action: ndms_effects::DeviceAction,
    },
    MasterUtilityGain(ndms_effects::UtilityGain),
    LoadIr(Option<std::path::PathBuf>),
    LoadRackIr(
        ndms_session::PreparedSampleTarget,
        Option<std::path::PathBuf>,
    ),
    LoadGrain(std::path::PathBuf),
}

pub(super) fn has_panel(kind: i32) -> bool {
    u32::try_from(kind).ok().and_then(renderer).is_some()
}

fn renderer(kind: u32) -> Option<fn(&mut Ui, &mut Panel<'_>)> {
    Some(match kind {
        0 | 13 => equalizer::show,
        1 => compressor::show,
        2 => reverb::show,
        3 => delay::show,
        4 => utility::show,
        6 => valve::show,
        7 => auto_filter::show,
        8 => vintage::show,
        9 => orbit::show,
        10 => auto_shift::show,
        11 => beat_repeat::show,
        12 => crush::show,
        14 => levels::ceiling,
        15 => strata::show,
        16 => eq3::show,
        17 => forge::show,
        18 => levels::level,
        19 => |ui, panel| shutter::show(ui, panel, None),
        20 => chamber::show,
        21 => prism::show,
        22 => lens::show,
        23..=25 => modulation::show,
        26 => vocoder::show,
        27 => color::show,
        29 => fusion::show,
        30 => shifter::show,
        _ => return None,
    })
}

pub(super) enum View<'a> {
    RackChamber(
        ndms_session::PreparedSampleTarget,
        Option<&'a ndms_effects::ChamberIrPreview>,
        preview::Audition,
    ),
    /// The loop stored in the rack, if there is one.
    RackStrata(Option<&'a Arc<[u8]>>, preview::Audition),
    Compact(bool),
    Xl(f32),
    /// A device inside another device, which has no track slot of its own.
    Child(preview::Audition),
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    session: &ndms_session::ProjectSession,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Option<(f64, &EffectObserver)>,
    view: Option<View<'_>>,
) -> Option<Request> {
    let kind = kind(card).and_then(|code| u32::try_from(code).ok())?;
    let draw = renderer(kind)?;
    let info = ndms_effects::builtin_parameters(kind)?;
    let mut samples = [0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
    let (rate, count) = live.map_or((48_000.0, 0), |(rate, observer)| {
        (rate, observer.read_desktop_scope(&mut samples))
    });
    let rate = if kind == 12 {
        super::parameters::units::crush_rate(live.map_or(0., |(rate, _)| rate))
    } else {
        rate
    };
    let stamp = session.stamp();
    let count = if matches!(kind, 2 | 3) {
        delay::graph::retain_history(
            ui,
            card,
            stamp.generation,
            live.map(|(_, o)| o),
            &mut samples,
            count,
        )
    } else {
        count
    };
    let audition = match view {
        Some(
            View::Child(audition)
            | View::RackChamber(_, _, audition)
            | View::RackStrata(_, audition),
        ) => audition,
        _ => preview::Audition::insert(session, card.id),
    };
    let mut panel = Panel {
        card,
        audition,
        ctx: ui.ctx().clone(),
        session,
        stamp,
        params,
        info,
        commands,
        request: None,
        rate,
        scope: &samples[..count],
        observer: live.map(|(_, observer)| observer),
        lfo: live.and_then(|(_, observer)| observer.lfo_readback()),
    };
    let modular_small = match view {
        Some(View::Compact(small)) => Some(small),
        Some(View::Xl(_)) => Some(false),
        Some(View::RackChamber(..) | View::RackStrata(..) | View::Child(_)) | None => None,
    };
    let compact = is_compact(card, modular_small);
    ui.push_id(("effect-panel", kind, stamp.generation, card.id), |ui| {
        let response = ui
            .scope(|ui| {
                if matches!(kind, 0 | 13) {
                    equalizer::show_as(ui, &mut panel, view.as_ref());
                } else if let (20, Some(View::RackChamber(destination, ir, _))) = (kind, &view) {
                    chamber::rack(ui, &mut panel, destination.clone(), *ir, compact);
                } else if let (15, Some(View::RackStrata(saved, _))) = (kind, &view) {
                    strata::rack(ui, &mut panel, *saved, compact);
                } else if kind == 19 {
                    shutter::show(ui, &mut panel, modular_small);
                } else if let (7, Some(View::Xl(height))) = (kind, view.as_ref()) {
                    auto_filter::show_at_height(ui, &mut panel, Some(*height));
                } else if let (22, Some(View::Xl(height))) = (kind, view.as_ref()) {
                    lens::show_at_height(ui, &mut panel, *height);
                } else if let Some(draw) = compact::layout(kind).filter(|_| compact) {
                    ui.push_id("compact", |ui| {
                        ui.set_max_width(ui.available_width().min(260.0));
                        let controls = compact::Controls::new(&panel);
                        draw(ui, &mut panel, &controls);
                    });
                } else {
                    draw(ui, &mut panel);
                }
                if kind != 2 {
                    live_actions(ui, kind, &mut panel, compact);
                }
            })
            .response;
        if live.is_some() && ui.is_rect_visible(response.rect) {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    });
    panel.request
}

fn live_actions(ui: &mut Ui, kind: u32, panel: &mut Panel<'_>, compact: bool) {
    let descriptions = ndms_effects::builtin_actions(kind);
    if panel.observer.is_none()
        || panel.card.value["bypassed"] == true
        || matches!(kind, 4 | 14 | 18)
        || descriptions.is_empty()
    {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for (id, description) in descriptions.iter().enumerate() {
            if description.is_empty() || (compact && (kind, id) == (11, 1)) {
                continue;
            }
            if (kind, id) == (10, 1) {
                auto_shift::learn(ui, panel);
                continue;
            }
            let label = match (kind, id) {
                (2, 0) => "Kill tail",
                (3, 0) => "Clear loop",
                (7, 1) => "Reset env",
                (7 | 9 | 23..=25, 0) => "Restart",
                (11, 1) => "Trigger",
                (23..=25, 1) => "Clear",
                (9, 1) | (23..=25, 2) => "Reset meters",
                _ => "Reset",
            };
            if ui.button(label).on_hover_text(*description).clicked() {
                panel.device_action(id as u32, 0, 0.0);
            }
        }
    });
}

struct Panel<'a> {
    card: Card<'a>,
    audition: preview::Audition,
    ctx: egui::Context,
    stamp: Stamp,
    session: &'a ndms_session::ProjectSession,
    params: &'a [Parameter],
    info: &'static [ParameterInfo],
    commands: &'a mut Vec<Command>,
    request: Option<Request>,
    rate: f64,
    scope: &'a [f32],
    observer: Option<&'a EffectObserver>,
    lfo: Option<ndms_effects::LfoReadback>,
}

struct Plot {
    rect: Rect,
    response: egui::Response,
    gesture: Option<Gesture>,
}

impl Plot {
    // A press outside a typed field can commit it and begin a drag in the same frame.
    fn carry_new_press(&self, ui: &Ui, before: Stamp, after: Stamp) {
        if self.response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            let capture = self.response.id.with("capture");
            ui.data_mut(|data| {
                if let Some((owner, at)) = data.get_temp::<(Stamp, Pos2)>(capture)
                    && owner == before
                {
                    data.insert_temp(capture, (after, at));
                }
            });
        }
    }
}

#[derive(Clone, Copy)]
struct Gesture {
    start: Pos2,
    at: Pos2,
    commit: bool,
    reset: bool,
    recording: Option<(egui::Id, bool)>,
}

impl Panel<'_> {
    /// The track or the Master that holds this card. A device inside another device has none.
    fn owner(&self) -> Option<TrackId> {
        let tracks = super::array(&self.session.document().manifest()["tracks"]).len();
        let Card {
            id, stage, slot, ..
        } = self.card;
        (0..tracks)
            .filter_map(|index| self.session.track_id(index))
            .chain([TrackId::MASTER])
            .find(|&track| self.session.device_id(track, stage, slot) == Some(id))
    }

    /// The track or the Master whose key sources this device can listen to.
    fn key_owner(&self) -> Option<TrackId> {
        self.audition.rack_track().or_else(|| self.owner())
    }

    /// The owning track/Master and rack-sidechain slot when this panel is inside a rack.
    fn nested_sidechain(&self) -> Option<(TrackId, super::sidechain::Nested)> {
        let kind = kind(self.card)?;
        let parts = kind == -1
            || ndms_session::DeviceKind::builtin_sidechain_part(kind, |index| {
                self.card.value["params"][index]
                    .as_f64()
                    .map(|value| value as f32)
            });
        self.audition.nested_sidechain(self.session, kind, parts)
    }

    /// The automation menu and marker of a control that is not one of the shared ones. A setting
    /// that only changes the view has none.
    fn automation(&self, ui: &Ui, index: usize, response: &egui::Response) {
        let view = ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE;
        if self.info[index].flags & view == 0 {
            compact::Controls::new(self).automation(ui, self, index, response, None);
        } else {
            super::parameters::cv_control(ui, response, index);
        }
    }

    fn export_wave(&mut self, name: &'static str, audio: ndms_media::Audio) {
        self.request = Some(Request::ExportWave(name, audio));
    }

    fn export_wave_prepared(&mut self, name: &'static str, prepare: PrepareWave) {
        self.request = Some(Request::ExportWavePrepared(name, prepare));
    }

    fn export_mono_wave(&mut self, name: &'static str, rate: u32, samples: Vec<f32>) {
        self.request = Some(Request::ExportMono(name, rate, samples));
    }

    fn device_action(&mut self, id: u32, index: i32, value: f32) {
        self.request = Some(Request::DeviceAction(ndms_effects::DeviceAction {
            id,
            index,
            value,
        }));
    }

    fn load_ir(&mut self, path: Option<std::path::PathBuf>) {
        self.request = Some(Request::LoadIr(path));
    }

    fn parameter(&self, index: usize) -> Option<&Parameter> {
        self.params
            .binary_search_by_key(&index, |p| p.index)
            .ok()
            .map(|i| &self.params[i])
    }

    fn value(&self, index: usize) -> f64 {
        let Some(info) = self.info.get(index) else {
            return 0.0;
        };
        self.parameter(index)
            .map(Parameter::value)
            .or_else(|| self.card.value["params"][index].as_f64())
            .filter(|x| x.is_finite())
            .unwrap_or_else(|| f64::from(info.default))
            .clamp(info.minimum.into(), info.maximum.into())
    }

    fn preview_bpm(&self) -> f64 {
        self.session
            .playback_tempo()
            .map_or(120.0, |tempo| tempo.bpm_at(0.0))
    }

    fn set(&mut self, index: usize, value: f64) {
        let Some(info) = self.info.get(index) else {
            return;
        };
        let current = self.value(index);
        if !current.is_finite() || !value.is_finite() || info.minimum >= info.maximum {
            return;
        }
        let value = value.clamp(info.minimum.into(), info.maximum.into());
        if value as f32 != current as f32 {
            self.commands.push(Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            });
        }
    }

    fn edit(&mut self, gesture: Gesture, index: usize, next: f64) -> f64 {
        let Some(info) = self.info.get(index) else {
            return self.value(index);
        };
        let value = if gesture.reset {
            f64::from(info.default)
        } else if next.is_finite() {
            next.clamp(info.minimum.into(), info.maximum.into())
        } else {
            return self.value(index);
        };
        if let Some((id, released)) = gesture.recording {
            let command = Command::SetDeviceParameter {
                device: self.card.id,
                index,
                value,
            };
            let already_recorded = self.ctx.data(|data| {
                data.get_temp::<Vec<usize>>(id)
                    .is_some_and(|indices| indices.contains(&index))
            });
            if already_recorded {
                if !gesture.commit || released {
                    crate::record::parameters::touch(&self.ctx, self.stamp, command, released);
                }
                return value;
            }
            if !gesture.commit
                && value as f32 != self.value(index) as f32
                && crate::record::parameters::graph_recording(&self.ctx, self.stamp)
                && self.session.recordable_parameter(&command).is_some()
            {
                self.ctx
                    .data_mut(|data| data.get_temp_mut_or_default::<Vec<usize>>(id).push(index));
                crate::record::parameters::touch(&self.ctx, self.stamp, command, false);
                return value;
            }
        }
        if value as f32 != self.value(index) as f32 || gesture.start != gesture.at {
            self.audition.moved(&self.ctx, index, value);
            if !gesture.commit {
                self.preview(index, value);
            }
        }
        if gesture.commit {
            self.set(index, value);
        }
        value
    }

    fn plot(&self, ui: &mut Ui, height: f32, label: &str) -> Option<Plot> {
        let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), height));
        let response = ui.interact(rect, ui.id().with(label), Sense::click_and_drag());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Other, ui.is_enabled(), label)
        });
        let gesture = self.gesture(ui, &response);
        if !ui.is_rect_visible(rect) || rect.width() < 16.0 {
            return None;
        }
        let response = response
            .on_hover_cursor(egui::CursorIcon::Crosshair)
            .on_hover_text(label);
        ui.painter().rect(
            rect,
            3,
            color(WELL),
            Stroke::new(1.0, role_color("GraphBorder", color(LINE))),
            StrokeKind::Inside,
        );
        Some(Plot {
            rect,
            response,
            gesture,
        })
    }

    fn gesture(&self, ui: &Ui, response: &egui::Response) -> Option<Gesture> {
        let rect = response.rect;
        let capture = response.id.with("capture");
        let recorded = response.id.with("recorded");
        let primary = egui::PointerButton::Primary;
        if (response.is_pointer_button_down_on() || response.clicked_by(primary))
            && let Some(at) = ui.input(|i| {
                i.events.iter().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed: true,
                        ..
                    } if *button == primary && rect.contains(*pos) => Some(*pos),
                    _ => None,
                })
            })
        {
            ui.data_mut(|d| {
                d.insert_temp(capture, (self.stamp, at));
                d.remove::<Vec<usize>>(recorded);
            });
        }
        if ui.input(|input| {
            !input.focused
                || input.key_pressed(egui::Key::Escape)
                || input.pointer.button_pressed(egui::PointerButton::Secondary)
        }) {
            ui.data_mut(|data| data.remove::<(Stamp, Pos2)>(capture));
        }
        let dragged = response.dragged_by(primary);
        let released =
            response.drag_stopped_by(primary) && ui.input(|i| i.pointer.primary_released());
        let commit = released || response.clicked_by(primary);
        let gesture = ui
            .data(|d| d.get_temp::<(Stamp, Pos2)>(capture))
            .filter(|(stamp, _)| *stamp == self.stamp && (dragged || commit))
            .and_then(|(_, start)| {
                Some(Gesture {
                    start,
                    at: response.interact_pointer_pos()?,
                    commit,
                    recording: (dragged || released).then_some((recorded, released)),
                    reset: response.double_clicked_by(primary)
                        || (response.clicked_by(primary) && ui.input(|i| i.modifiers.alt)),
                })
            });
        if response.drag_stopped() || response.clicked() {
            ui.data_mut(|d| d.remove::<(Stamp, Pos2)>(capture));
        }
        gesture
    }
}

fn frequency(fraction: f64) -> f64 {
    20.0 * 1000.0_f64.powf(fraction.clamp(0.0, 1.0))
}

fn fraction(hz: f64) -> f64 {
    (hz.clamp(20.0, 20_000.0) / 20.0).log10() / 3.0
}

fn tabs(ui: &mut Ui, labels: &[&str]) -> usize {
    tabs_with_default(ui, labels, 0)
}

fn tabs_with_default(ui: &mut Ui, labels: &[&str], default: usize) -> usize {
    let id = ui.id().with("graph-tabs");
    let mut active = ui
        .data(|data| data.get_temp::<usize>(id))
        .unwrap_or(default);
    ui.horizontal_wrapped(|ui| {
        for (i, label) in labels.iter().enumerate() {
            ui.selectable_value(&mut active, i, *label);
        }
    });
    ui.data_mut(|data| data.insert_temp(id, active));
    active
}

fn oversampling(ui: &mut Ui, panel: &mut Panel<'_>, index: usize, title: &str) -> usize {
    let labels = ["Off", "2×", "4×", "8×"];
    let last = labels.len() - 1;
    let mut selected = (panel.value(index) as f32 * last as f32).round() as usize;
    ui.horizontal_wrapped(|ui| {
        ui.label(title);
        for (step, label) in labels.into_iter().enumerate() {
            if ui
                .selectable_value(&mut selected, step, label)
                .on_hover_text(loc("Oversampling reduces aliasing during saturation"))
                .changed()
            {
                panel.set(index, step as f64 / last as f64);
            }
        }
    });
    selected
}
