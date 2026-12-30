// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::borrow::Cow;

use eframe::egui::{self, ComboBox, DragValue, ScrollArea, Ui};
use ndms_effects::ParameterInfo;
use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationLaneKey, AutomationPoint, AutomationTarget, Command, DeviceId, DeviceKind, Stamp,
    TrackId,
};
use serde_json::Value;

use super::{Card, Chain, array, builtin_kind, effect_panel::preview::Audition, midi_kind, pentad};
use crate::{mixer, theme};

pub(super) mod focus;
pub(crate) mod graph_entry;
pub(super) mod numbers;
pub(super) mod patch;
pub(super) mod rack_child;
pub(super) mod units;
use focus::Scope;
use rack_child::RackChild;
use units::Quantity;

type CvControl = (usize, egui::Rect);

/// What the generic parameter rows edit, and so which menus they have.
#[derive(Clone, Copy)]
enum Host<'a> {
    Local,
    Card(Card<'a>, Chain<'a>, &'a [usize]),
    /// The child named by the enclosing [`RackChild`] scope.
    Rack(&'a ndms_session::ProjectSession),
}

pub(super) fn capture_cv_control(ui: &mut Ui, draw: impl FnOnce(&mut Ui)) -> Option<CvControl> {
    let key = egui::Id::new("modular-cv-control");
    ui.data_mut(|data| data.insert_temp(key, None::<CvControl>));
    draw(ui);
    ui.data_mut(|data| data.remove_temp::<Option<CvControl>>(key).flatten())
}

pub(super) fn cv_control(ui: &Ui, response: &egui::Response, index: usize) {
    cv_control_region(ui, response, index, response.rect);
}

pub(super) fn cv_control_region(
    ui: &Ui,
    response: &egui::Response,
    index: usize,
    region: egui::Rect,
) {
    let rect = region
        .intersect(response.interact_rect)
        .intersect(ui.clip_rect());
    if response.enabled() && response.contains_pointer() && ui.rect_contains_pointer(rect) {
        let key = egui::Id::new("modular-cv-control");
        ui.data_mut(|data| {
            if data.get_temp::<Option<CvControl>>(key).is_some() {
                data.insert_temp(key, Some((index, rect)));
            }
        });
    }
}

#[derive(Clone)]
pub(super) struct Parameter {
    pub(super) index: usize,
    name: Cow<'static, str>,
    value: f64,
    low: f64,
    high: f64,
    unit: &'static str,
    control: Control,
    snapshot: bool,
}

#[derive(Clone)]
enum Control {
    Pentad(pentad::Format, f64),
    Number { integral: bool },
    Physical(Quantity, f64),
    Toggle,
    Choice(&'static [&'static str]),
    Segments(&'static [&'static str]),
}

impl Parameter {
    /// Show what its lane says instead of the stored value.
    pub(super) fn follow(&mut self, value: f64) {
        self.value = value.clamp(self.low, self.high);
    }

    pub(super) fn set_crush_rate(&mut self, rate: f64) {
        if let Control::Physical(quantity, _) = &mut self.control
            && let Some(scale) = Quantity::effect(12, self.index, rate)
        {
            *quantity = scale;
        }
    }

    pub(super) fn value(&self) -> f64 {
        self.value
    }

    pub(super) fn physical(&self) -> Option<(&str, Quantity, f64)> {
        match self.control {
            Control::Physical(quantity, default) => Some((&self.name, quantity, default)),
            _ => None,
        }
    }

    pub(super) fn snapshot(&self) -> Option<(usize, f64)> {
        self.snapshot.then_some((self.index, self.value))
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(super) fn name(&self) -> &str {
        &self.name
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(super) fn normalized(&self) -> Option<f64> {
        (self.value.is_finite() && self.high > self.low)
            .then(|| ((self.value - self.low) / (self.high - self.low)).clamp(0.0, 1.0))
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(super) fn surface_knob(
        self,
        device: ndms_session::DeviceId,
    ) -> crate::midi_monitor::DeviceKnob {
        crate::midi_monitor::DeviceKnob::Local {
            device,
            index: self.index,
            levels: self.levels(),
            name: self.name.into_owned(),
            value: self.value,
            low: self.low,
            high: self.high,
        }
    }

    /// The knob for the same control on a device inside a rack.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(super) fn child_knob(
        self,
        child: super::RackChild,
        code: i32,
    ) -> crate::midi_monitor::DeviceKnob {
        crate::midi_monitor::DeviceKnob::Child {
            child,
            code,
            index: self.index,
            levels: self.levels(),
            name: self.name.into_owned(),
            value: self.value,
            low: self.low,
            high: self.high,
        }
    }

    /// Whether an instrument's control moves by itself, as its automation lanes require.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(super) fn automatable(&self, instrument: i32) -> bool {
        ndms_instruments::named_automation_parameter(instrument, self.index).is_some()
            && self.snapshot
            && self.high > self.low
            && self.value.is_finite()
    }

    /// How a stored value of this control reads.
    pub(super) fn text(&self, value: f64) -> String {
        match self.control {
            Control::Physical(quantity, _) => quantity.format(value),
            _ => format!("{value:.3}"),
        }
    }
    fn levels(&self) -> u16 {
        match self.control {
            Control::Pentad(format, _) => format.levels(),
            Control::Toggle => 2,
            Control::Choice(labels) | Control::Segments(labels) => labels.len() as u16,
            Control::Number { integral: true } => (self.high - self.low + 1.) as u16,
            _ => 0,
        }
    }

    fn show(
        &self,
        ui: &mut Ui,
        host: Host<'_>,
        audition: Option<Audition>,
        numbers: &Scope,
        changed: impl FnOnce(usize, f64),
    ) {
        let label = if self.unit.is_empty() {
            Cow::Borrowed(self.name.as_ref())
        } else {
            Cow::Owned(format!("{} · {}", self.name, self.unit))
        };
        ui.push_id(self.index, |ui| {
            ui.horizontal_wrapped(|ui| {
                let (value, response, touch, label_response) = match self.control {
                    Control::Pentad(format, default) => {
                        let (value, response, touch) =
                            format.edit(ui, &self.name, self.value, default);
                        let label =
                            ui.add(egui::Label::new(theme::secondary(label.as_ref())).wrap());
                        (value, response.labelled_by(label.id), touch, Some(label))
                    }
                    Control::Physical(quantity, default) => {
                        let (value, response, touch) = numbers
                            .field(ui, self.index, &self.name, quantity, self.value, default);
                        let label = ui
                            .add(egui::Label::new(theme::secondary(label.as_ref())).truncate())
                            .on_hover_text(label.as_ref());
                        (value, response.labelled_by(label.id), touch, Some(label))
                    }
                    Control::Number { integral } => {
                        let control = mixer::number_response_with_touch(
                            ui,
                            self.value,
                            self.low..=self.high,
                            if integral {
                                1.0
                            } else {
                                (self.high - self.low) / 250.0
                            },
                            if integral { 0 } else { 3 },
                            &self.name,
                        );
                        let label = ui
                            .add(egui::Label::new(theme::secondary(label.as_ref())).truncate())
                            .on_hover_text(label.as_ref());
                        (control.0, control.1, control.2, Some(label))
                    }
                    Control::Toggle => {
                        let mut checked = self.value >= 0.5;
                        let response = ui.checkbox(&mut checked, self.name.as_ref());
                        (
                            response.changed().then_some(f64::from(checked)),
                            response,
                            None,
                            None,
                        )
                    }
                    Control::Segments(options) => {
                        let current = self.value.round() as usize;
                        let mut selected = current;
                        let response = ui.horizontal_wrapped(|ui| {
                            ui.label(theme::secondary(self.name.as_ref()));
                            for (index, option) in options.iter().enumerate() {
                                ui.selectable_value(&mut selected, index, *option);
                            }
                        });
                        (
                            (selected != current).then_some(selected as f64),
                            response.response,
                            None,
                            None,
                        )
                    }
                    Control::Choice(options) => {
                        let current = (self.value.round() as usize).min(options.len() - 1);
                        let mut selected = current;
                        let response = ComboBox::from_id_salt("choice")
                            .width(ui.available_width().min(ui.spacing().combo_width))
                            .truncate()
                            .show_index(ui, &mut selected, options.len(), |index| options[index])
                            .on_hover_text(options[current]);
                        let label =
                            ui.add(egui::Label::new(theme::secondary(self.name.as_ref())).wrap());
                        (
                            (selected != current).then_some(selected as f64),
                            response.labelled_by(label.id),
                            None,
                            Some(label),
                        )
                    }
                };
                cv_control(ui, &response, self.index);
                if let Some(label) = &label_response {
                    cv_control(ui, label, self.index);
                }
                if audition.is_some_and(|held| !held.follow(&response, self.index, touch)) {
                    return;
                }
                let entry = matches!(self.control, Control::Physical(..)).then_some(response.id);
                #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
                if let Some(child) = audition.and_then(Audition::child) {
                    crate::midi_monitor::marks::rack_child(ui, &response, child, self.index);
                }
                match host {
                    Host::Card(card, chain, eligible) => {
                        if !(self.snapshot && eligible.contains(&self.index))
                            && let Some(control) =
                                effect_automation(chain.session, card, self.index)
                        {
                            control.show_modulation(ui, &response);
                        }
                        #[cfg(any(
                            target_os = "macos",
                            target_os = "linux",
                            target_os = "windows"
                        ))]
                        let mut marked = false;
                        if self.snapshot {
                            if card.stage != DeviceKind::Audio {
                                record_touch(ui, card, chain, self.index, touch);
                            }
                            match card.stage {
                                DeviceKind::Audio if eligible.contains(&self.index) => {
                                    show_effect_automation(
                                        ui,
                                        &response,
                                        chain.session,
                                        card,
                                        self.index,
                                        entry,
                                    );
                                    #[cfg(any(
                                        target_os = "macos",
                                        target_os = "linux",
                                        target_os = "windows"
                                    ))]
                                    {
                                        marked = true;
                                    }
                                }
                                DeviceKind::Instrument => {
                                    instrument_control(ui, &response, card, chain, self.index);
                                    #[cfg(any(
                                        target_os = "macos",
                                        target_os = "linux",
                                        target_os = "windows"
                                    ))]
                                    {
                                        marked = true;
                                    }
                                }
                                _ => {}
                            }
                        }
                        #[cfg(any(
                            target_os = "macos",
                            target_os = "linux",
                            target_os = "windows"
                        ))]
                        if !marked {
                            // ControllerFocusOverlay.cs:117 / EffectCardEditing.cs:74: draw knob
                            // numbers and pickup hints on every device control, even non-automatable.
                            crate::midi_monitor::marks::control(
                                ui,
                                &response,
                                AutomationTarget::Device {
                                    device: card.id,
                                    param: self.index,
                                },
                            );
                        }
                    }
                    Host::Rack(session) => {
                        if let Some(child) = RackChild::current(ui) {
                            child.show(ui, &response, session, self.index, entry);
                        }
                    }
                    Host::Local => {}
                }
                if let Some(value) = value {
                    changed(self.index, value);
                }
            });
        });
    }
}

pub(super) fn record_touch(
    ui: &Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    index: usize,
    touch: Option<(f64, bool)>,
) {
    if let Some((value, released)) = touch {
        crate::record::parameters::touch(
            ui.ctx(),
            chain.session.stamp(),
            Command::SetDeviceParameter {
                device: card.id,
                index,
                value,
            },
            released,
        );
    }
}

/// A graph that is heard while held. On a track, only its release reaches the recorder.
pub(super) fn child_touch(ui: &Ui, card: Card<'_>, chain: Chain<'_>, index: usize, value: f64) {
    if chain.session.device_id(chain.track, card.stage, card.slot) == Some(card.id) {
        let command = Command::SetDeviceParameter {
            device: card.id,
            index,
            value,
        };
        super::audition(ui.ctx(), chain.session.stamp(), command);
    } else {
        record_touch(ui, card, chain, index, Some((value, false)));
    }
}

/// Keep a slider's value to itself until the pointer lets go, so that one drag is one edit.
pub(super) fn held_slider(
    ui: &mut Ui,
    stamp: Stamp,
    original: f64,
    add: impl FnOnce(&mut Ui, &mut f64) -> egui::Response,
) -> (Option<f64>, egui::Response, Option<(f64, bool)>) {
    let key = ui.next_auto_id().with("held-slider");
    let drag = ui
        .data_mut(|data| data.remove_temp::<Option<(Stamp, f64)>>(key))
        .flatten()
        .filter(|(started, _)| *started == stamp);
    let mut value = drag.map_or(original, |(_, value)| value);
    let response = add(ui, &mut value);
    let stale = (response.dragged() || response.drag_stopped())
        && !response.drag_started()
        && drag.is_none();
    if stale || ui.input(|input| !input.focused || input.key_pressed(egui::Key::Escape)) {
        return (None, response, None);
    }
    let touch = mixer::pointer_touch(ui, &response, value, original);
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(key, Some((stamp, value))));
        return (None, response, touch);
    }
    let edited = response.changed() || response.drag_stopped();
    (
        (edited && value != original).then_some(value),
        response,
        touch,
    )
}

pub(super) fn parameter_groups(
    ui: &mut Ui,
    params: &[Parameter],
    automation: Option<(Card<'_>, Chain<'_>, &[usize])>,
    audition: Option<Audition>,
    changed: impl FnMut(usize, f64),
) {
    let (host, numbers) = match automation {
        Some((card, chain, eligible)) => (
            Host::Card(card, chain, eligible),
            Scope::new(ui, card.id, chain.session.stamp()),
        ),
        None => (Host::Local, Scope::local(ui)),
    };
    show_groups(ui, params, host, audition, &numbers, changed);
}

/// The same rows for the child of the enclosing [`RackChild`] scope.
pub(super) fn rack_parameter_groups(
    ui: &mut Ui,
    session: &ndms_session::ProjectSession,
    params: &[Parameter],
    audition: Audition,
    changed: impl FnMut(usize, f64),
) {
    let numbers = Scope::local(ui);
    show_groups(
        ui,
        params,
        Host::Rack(session),
        Some(audition),
        &numbers,
        changed,
    );
}

fn show_groups(
    ui: &mut Ui,
    params: &[Parameter],
    host: Host<'_>,
    audition: Option<Audition>,
    numbers: &Scope,
    mut changed: impl FnMut(usize, f64),
) {
    for (group, items) in params.chunks(12).enumerate() {
        let mut draw = |ui: &mut Ui| {
            for param in items {
                param.show(ui, host, audition, numbers, &mut changed);
            }
        };
        if group == 0 {
            draw(ui);
        } else {
            let first = group * 12 + 1;
            let last = first + items.len() - 1;
            ui.collapsing(format!("Parameters {first}–{last}"), draw);
        }
    }
}

/// A number in the control's own unit: the value to write, the field, and the drag so far.
pub(super) fn instrument_number(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    parameter: &Parameter,
    label: &str,
) -> (Option<f64>, egui::Response, Option<(f64, bool)>) {
    let index = parameter.index;
    let (changed, response, touch) = match parameter.control {
        Control::Physical(quantity, default) => {
            let numbers = Scope::new(ui, card.id, chain.session.stamp());
            numbers.field(ui, index, label, quantity, parameter.value, default)
        }
        _ => mixer::number_response_with_touch(ui, parameter.value, 0.0..=1.0, 0.004, 3, label),
    };
    record_touch(ui, card, chain, index, touch);
    instrument_control(ui, &response, card, chain, index);
    (changed, response, touch)
}

pub(super) fn instrument_control(
    ui: &Ui,
    response: &egui::Response,
    card: Card<'_>,
    chain: Chain<'_>,
    index: usize,
) {
    if chain.session.device_id(chain.track, card.stage, card.slot) != Some(card.id) {
        if let Some(child) = RackChild::current(ui) {
            child.show(ui, response, chain.session, index, None);
        }
        return;
    }
    cv_control(ui, response, index);
    if let Some((control, name)) = instrument_automation(card, chain, index) {
        control.named(ui, response, name);
    } else {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        crate::midi_monitor::marks::control(
            ui,
            response,
            AutomationTarget::Device {
                device: card.id,
                param: index,
            },
        );
    }
}

fn instrument_automation<'a>(
    card: Card<'_>,
    chain: Chain<'a>,
    index: usize,
) -> Option<(crate::control_automation::Control<'a>, &'static str)> {
    let kind = super::instrument_control_kind(card.value)?;
    let name = ndms_instruments::named_automation_parameter(kind, index)?;
    let default = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == kind)
        .and_then(|entry| entry.parameters.get(index))
        .map(|parameter| f64::from(parameter.default))?;
    let control = crate::control_automation::Control {
        session: chain.session,
        track: Some(chain.track),
        key: AutomationLaneKey(2, -1, index as i64),
        target: AutomationTarget::Device {
            device: card.id,
            param: index,
        },
        reset: Command::SetDeviceParameter {
            device: card.id,
            index,
            value: default,
        },
    };
    Some((control, name))
}

/// The menu and marker of a built-in effect control on a track or in a rack.
pub(super) fn show_effect_automation(
    ui: &Ui,
    response: &egui::Response,
    session: &ndms_session::ProjectSession,
    card: Card<'_>,
    index: usize,
    entry: Option<egui::Id>,
) {
    if let Some(child) = RackChild::current(ui) {
        child.show(ui, response, session, index, entry);
    } else if let Some(control) = effect_automation(session, card, index) {
        if let Some(entry) = entry {
            control.show_with_entry(ui, response, entry);
        } else {
            control.show(ui, response);
        }
    } else {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        crate::midi_monitor::marks::control(
            ui,
            response,
            AutomationTarget::Device {
                device: card.id,
                param: index,
            },
        );
    }
}

/// The lane that [`show_effect_automation`] offers, for a menu that draws it itself.
pub(super) fn effect_lane<'a>(
    ui: &Ui,
    session: &'a ndms_session::ProjectSession,
    card: Card<'_>,
    index: usize,
) -> Option<crate::control_automation::Control<'a>> {
    match RackChild::current(ui) {
        Some(child) => child.control(session, index),
        None => effect_automation(session, card, index),
    }
}

fn effect_automation<'a>(
    session: &'a ndms_session::ProjectSession,
    card: Card<'_>,
    index: usize,
) -> Option<crate::control_automation::Control<'a>> {
    let (kind, default) = match card.stage {
        DeviceKind::Audio => {
            let kind = u32::try_from(builtin_kind(card.stage, card.value)?).ok()?;
            let info = ndms_effects::builtin_parameters(kind)?.get(index)?;
            (2, info.default)
        }
        DeviceKind::Midi => {
            let kind = midi_kind(builtin_kind(card.stage, card.value)?)?;
            (4, kind.param(index)?.default)
        }
        DeviceKind::Instrument => return None,
    };
    let owner = if session.master_audio_device_id(card.slot) == Some(card.id) {
        TrackId::MASTER
    } else {
        session.song_midi_device(card.id)?.0
    };
    if session.device_id(owner, card.stage, card.slot) != Some(card.id) {
        return None;
    }
    let (track, target) = lane_owner(owner, card, index);
    Some(crate::control_automation::Control {
        session,
        track,
        key: AutomationLaneKey(kind, card.slot as i64, index as i64),
        target,
        reset: Command::SetDeviceParameter {
            device: card.id,
            index,
            value: default.into(),
        },
    })
}

/// Where a device control keeps its lane. The Master has no track of its own.
pub(super) fn lane_owner(
    owner: TrackId,
    card: Card<'_>,
    param: usize,
) -> (Option<TrackId>, AutomationTarget) {
    if owner == TrackId::MASTER {
        let index = card.slot;
        return (None, AutomationTarget::MasterDevice { index, param });
    }
    let device = card.id;
    (Some(owner), AutomationTarget::Device { device, param })
}

pub(super) fn parameters(
    stage: DeviceKind,
    value: &Value,
    native: Option<&Result<Vec<f32>, String>>,
) -> Result<Vec<Parameter>, String> {
    let hidden = ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE;
    parameters_without(hidden, stage, value, native)
}

/// The parameters of a device, without the effect controls that carry a hidden flag.
fn parameters_without(
    hidden: u32,
    stage: DeviceKind,
    value: &Value,
    native: Option<&Result<Vec<f32>, String>>,
) -> Result<Vec<Parameter>, String> {
    let kind = match stage {
        DeviceKind::Instrument if native.is_some() => super::instrument_control_kind(value),
        _ => builtin_kind(stage, value),
    };
    let Some(kind) = kind else {
        return Ok(Vec::new());
    };
    let params = &value["params"];
    Ok(match stage {
        DeviceKind::Audio => u32::try_from(kind)
            .ok()
            .and_then(ndms_effects::builtin_parameters)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .filter(|(_, parameter)| {
                parameter.flags & hidden == 0 && parameter.minimum < parameter.maximum
            })
            .map(|(index, p)| Parameter {
                index,
                name: match (kind, index) {
                    (15, 1) => "Input gain".into(),
                    (15, 4) => "Count-in 1 bar".into(),
                    (15, 5) => "Set tempo from loop".into(),
                    _ => p.name.into(),
                },
                value: params[index].as_f64().unwrap_or_else(|| {
                    // Short pre-mode EQ Three arrays use the original Classic crossover.
                    if kind == 16 && index == 10 && array(params).len() <= 10 {
                        0.0
                    } else {
                        f64::from(p.default)
                    }
                }),
                low: f64::from(p.minimum),
                high: f64::from(p.maximum),
                unit: match (kind, index) {
                    (4, 0) | (14, 0 | 1) | (15, 1) => "dB",
                    (4, 2) | (14, 6) | (15, 0) => "%",
                    (15, 2) => "×",
                    (4, 4) | (14, 9) => "Hz",
                    (4, 16) => "dBTP",
                    (14, 2 | 5) => "ms",
                    (14, 10) => "LUFS",
                    _ => "",
                },
                control: match (kind, index) {
                    (8, 16) if params[18].as_f64().is_some_and(|v| v >= 0.5) => Control::Physical(
                        Quantity::Choices(&units::WOW_SYNC_NAMES),
                        f64::from(p.default),
                    ),
                    (4, 3) => Control::Choice(&["Stereo", "Left", "Right", "Swap"]),
                    (4, 5..=8 | 11 | 15)
                    | (10, 7 | 9 | 16..=29 | 31 | 32 | 35)
                    | (14, 3 | 7 | 8)
                    | (15, 4..=6) => Control::Toggle,
                    (4, 9) => Control::Choice(&["L/R", "M/S"]),
                    (4, 10) => Control::Choice(&["6 dB/oct", "12 dB/oct", "24 dB/oct"]),
                    (4, 12) => Control::Choice(&["Input", "Target"]),
                    (4, 14) => Control::Choice(&["LUFS-S", "Peak", "RMS"]),
                    (14, 4) => Control::Choice(&["Clean", "Punch", "Glue"]),
                    (15, 3) => Control::Segments(&["Off", "Bar", "1/4"]),
                    (12, 8 | 11 | 12) | (18, 2 | 7) | (30, 5 | 7 | 8 | 14 | 20 | 25 | 30 | 33) => {
                        Control::Toggle
                    }
                    _ => Quantity::effect(kind, index, units::CRUSH_DEFAULT_RATE)
                        .map_or(Control::Number { integral: false }, |unit| {
                            Control::Physical(unit, f64::from(p.default))
                        }),
                },
                snapshot: p.flags & ParameterInfo::NO_PRESET == 0,
            })
            .collect(),
        DeviceKind::Midi => {
            let Some(midi) = midi_kind(kind) else {
                return Ok(Vec::new());
            };
            let values =
                ndms_midi_effects::parameter_values(value).map_err(|error| error.to_string())?;
            (0..midi.param_count())
                .filter_map(|index| {
                    let p = midi.param(index)?;
                    if p.name == "View" {
                        return None;
                    }
                    Some(Parameter {
                        index,
                        snapshot: p.name != "Learn",
                        name: p.name,
                        value: f64::from(values[index]),
                        low: f64::from(p.min),
                        high: f64::from(p.max),
                        unit: match p.unit {
                            "ratio" | "choice" | "integer" => "",
                            other => other,
                        },
                        control: Control::Number {
                            integral: matches!(
                                p.unit,
                                "choice" | "integer" | "steps" | "bars" | "octaves"
                            ) && p.default.fract() == 0.0
                                && p.min.fract() == 0.0
                                && p.max.fract() == 0.0,
                        },
                    })
                })
                .collect()
        }
        DeviceKind::Instrument => {
            let Some(registration) = ndms_instruments::REGISTRATIONS
                .iter()
                .find(|registration| registration.kind == kind)
            else {
                return Ok(Vec::new());
            };

            let values = match (kind, native) {
                (1, Some(Ok(values))) => Cow::Borrowed(values.as_slice()),
                (1, Some(Err(error))) => return Err(error.clone()),
                (1, _) if value["state"].is_null() => Cow::Owned(
                    ndms_instruments::sampler_parameter_values(&value["sampler"])
                        .map_err(|error| error.to_string())?,
                ),
                (_, Some(Ok(values))) => Cow::Borrowed(values.as_slice()),
                (_, Some(Err(error))) => return Err(error.clone()),
                (_, None) => return Err("Instrument settings are loading.".into()),
            };

            let synced = kind == pentad::KIND
                && registration
                    .parameters
                    .iter()
                    .zip(values.iter())
                    .any(|(p, v)| p.id == "lfosync" && *v > 0.5);
            registration
                .parameters
                .iter()
                .zip(values.iter())
                .enumerate()
                .map(|(index, (p, value))| {
                    let (name, unit, control) = if kind == super::consort::KIND
                        && let Some((name, scale)) = super::consort::units::display(p.id, &values)
                    {
                        (name, "", Control::Physical(scale, f64::from(p.default)))
                    } else if kind == pentad::KIND {
                        let (name, format) = pentad::definition(p.id, synced);
                        (name, "", Control::Pentad(format, f64::from(p.default)))
                    } else if let Some(quantity) = patch::quantity(kind, p.id, &values) {
                        let name = ndms_instruments::parameter_name(kind, index).unwrap_or(p.id);
                        (name, "", Control::Physical(quantity, f64::from(p.default)))
                    } else {
                        (p.id, "normalized", Control::Number { integral: false })
                    };
                    let mut param = Parameter {
                        index,
                        name: name.into(),
                        value: f64::from(*value),
                        low: 0.0,
                        high: 1.0,
                        unit,
                        control,
                        snapshot: p.id != "view",
                    };
                    if kind == super::operator::KIND {
                        use super::operator::units::{bend_range, definition};
                        let range = values.get(44).map_or(2., |&v| bend_range(f64::from(v)));
                        let (name, scale) = definition(index, range);
                        param.name = name;
                        param.unit = "";
                        param.control =
                            Control::Physical(Quantity::Operator(scale), f64::from(p.default));
                    }
                    param
                })
                .collect()
        }
    })
}

/// The small card of an instrument that keeps its size in a "view" control.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(super) fn compact_view(node: &Value, values: &[f32]) -> bool {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| Some(entry.kind) == super::instrument_control_kind(node))
        .and_then(|entry| entry.parameters.iter().position(|p| p.id == "view"))
        .is_some_and(|index| values.get(index).is_some_and(|&view| view >= 0.5))
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) fn learnable_parameters(
    document: &ProjectDocument,
    stage: DeviceKind,
    node: &Value,
) -> impl Iterator<Item = (usize, String, f64, f64, f64)> {
    let instrument = (stage == DeviceKind::Instrument && node["pluginId"].is_null())
        .then(|| {
            let values = ndms_instruments::read_parameter_values(document, node).ok()?;
            parameters(stage, node, Some(&Ok(values))).ok()
        })
        .flatten()
        .into_iter()
        .flatten()
        .filter(|p| p.snapshot && p.normalized().is_some())
        .map(|p| (p.index, p.name.into_owned(), p.value, p.low, p.high));
    learnable_effect_parameters(stage, node).chain(instrument)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) fn learnable_effect_parameters(
    stage: DeviceKind,
    node: &Value,
) -> impl Iterator<Item = (usize, String, f64, f64, f64)> {
    let sound = match stage {
        DeviceKind::Audio => builtin_kind(stage, node)
            .and_then(|kind| u32::try_from(kind).ok())
            .filter(|&kind| ndms_effects::builtin_is_supported(kind))
            .and_then(ndms_effects::builtin_parameters),
        _ => None,
    };
    let supported = node["pluginId"].is_null() && (sound.is_some() || stage == DeviceKind::Midi);
    let part_sidechain =
        node["builtinKind"].as_i64() == Some(19) && node["sidechainPart"].as_u64().is_some();
    if supported {
        parameters(stage, node, None).unwrap_or_default()
    } else {
        Vec::new()
    }
    .into_iter()
    .filter_map(move |p| {
        if !p.snapshot || p.normalized().is_none() {
            return None;
        }
        if let Some(metadata) = sound {
            if metadata.get(p.index)?.flags & ParameterInfo::CONFIG != 0 {
                return None;
            }
            // These controls can invalidate an existing part sidechain in MIDI trigger mode.
            if part_sidechain && matches!(p.index, 16 | 24) {
                return None;
            }
        }
        Some((p.index, p.name.into_owned(), p.value, p.low, p.high))
    })
}

/// What a controller's knobs move. Some settings, such as a lookahead, cannot hold a lane.
pub(super) fn surface_controls(
    document: &ProjectDocument,
    stage: DeviceKind,
    node: &Value,
) -> Vec<Parameter> {
    let mut controls: Vec<_> = automatable_controls(document, stage, node).collect();
    if controls.is_empty() {
        return controls;
    }
    let mut others: Vec<_> = learnable_effect_parameters(stage, node)
        .map(|(index, ..)| index)
        .collect();
    others.retain(|index| !controls.iter().any(|control| control.index == *index));
    let known = parameters(stage, node, None).unwrap_or_default();
    controls.extend(known.into_iter().filter(|p| others.contains(&p.index)));
    controls.sort_by_key(|control| control.index);
    controls
}

/// The names a controller page can use.
pub(crate) fn surface_parameters(
    document: &ProjectDocument,
    stage: DeviceKind,
    node: &Value,
) -> Vec<(usize, String)> {
    let controls = surface_controls(document, stage, node).into_iter();
    controls.map(|p| (p.index, p.name.into_owned())).collect()
}

/// The lane picker uses the same values and names as the device card.
pub(crate) fn automation_parameters(
    document: &ProjectDocument,
    stage: DeviceKind,
    node: &Value,
) -> impl Iterator<Item = (usize, String, f64, u16)> {
    let instrument = (stage == DeviceKind::Instrument)
        .then(|| super::instrument_control_kind(node))
        .flatten();
    automatable_controls(document, stage, node).map(move |p| {
        let levels = instrument
            .and_then(|kind| instrument_levels(kind, p.index))
            .unwrap_or_else(|| p.levels());
        (p.index, p.name.into_owned(), p.value, levels)
    })
}

/// The lane choices of a built-in effect in a rack chain.
pub(crate) fn rack_effect_parameters(
    child: &ndms_racks::Child,
) -> impl Iterator<Item = (usize, String, f64, u16)> + use<> {
    let node = serde_json::json!({"builtinKind": child.kind, "params": child.params});
    let support = if child.plugin_id.is_empty() {
        effect_automation_support(&node, None).unwrap_or_default()
    } else {
        Vec::new()
    };
    supported_controls(DeviceKind::Audio, &node, support, None)
        .map(|p| (p.index, p.name.to_string(), p.value, p.levels()))
}

/// How many levels a stepped control of a built-in instrument takes, 0 for a smooth one
/// (Nota RhythmMachine.h:164, TwinParams.cpp:280-286).
fn instrument_levels(kind: i32, index: usize) -> Option<u16> {
    match kind {
        12 => Some(match rhythm_control(index) {
            Some("bank") => 4,
            Some("bank_switch") => 2,
            _ => 0,
        }),
        18 => Some(ndms_instruments::twin_authoring::twin_parameter_steps(
            index,
        )),
        _ => None,
    }
}

fn rhythm_control(index: usize) -> Option<&'static str> {
    ndms_instruments::named_automation_parameter(12, index)
}

/// The name of a stepped control's level (Nota RhythmMachine.cpp:175-179,
/// TwinParams.cpp:288-309).
pub(crate) fn instrument_level_name(node: &Value, index: usize, level: u16) -> Option<String> {
    match super::instrument_control_kind(node)? {
        12 => match (rhythm_control(index)?, level) {
            ("bank", 0..=3) => Some(char::from(b'A' + level as u8).to_string()),
            ("bank_switch", 0) => Some("Step".into()),
            ("bank_switch", 1) => Some("Pattern".into()),
            _ => None,
        },
        18 => Some((level + 1).to_string()),
        _ => None,
    }
}

pub(super) fn automatable_controls(
    document: &ProjectDocument,
    stage: DeviceKind,
    node: &Value,
) -> impl Iterator<Item = Parameter> {
    let support = match stage {
        DeviceKind::Audio => audio_automation_support(document, node).unwrap_or_default(),
        DeviceKind::Midi => builtin_kind(stage, node)
            .and_then(midi_kind)
            .map(|kind| {
                (0..kind.param_count())
                    .filter(|&index| kind.automation_parameter_supported(index))
                    .collect()
            })
            .unwrap_or_default(),
        DeviceKind::Instrument => super::instrument_control_kind(node)
            .and_then(|kind| {
                ndms_instruments::REGISTRATIONS
                    .iter()
                    .find(|entry| entry.kind == kind)
            })
            .map(|entry| {
                (0..entry.parameters.len())
                    .filter(|&index| {
                        ndms_instruments::named_automation_parameter(entry.kind, index).is_some()
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    let native = (stage == DeviceKind::Instrument && !support.is_empty()).then(|| {
        ndms_instruments::read_parameter_values(document, node).map_err(|error| error.to_string())
    });
    supported_controls(stage, node, support, native)
}

fn supported_controls(
    stage: DeviceKind,
    node: &Value,
    support: Vec<usize>,
    native: Option<Result<Vec<f32>, String>>,
) -> impl Iterator<Item = Parameter> + use<> {
    let params = if support.is_empty() {
        Vec::new()
    } else {
        // A lane can also move a display control, such as the solo of a band.
        parameters_without(ParameterInfo::EDITOR_VIEW, stage, node, native.as_ref())
            .unwrap_or_default()
    };
    params.into_iter().filter(move |p| {
        support.contains(&p.index)
            && p.high > p.low
            && (stage != DeviceKind::Instrument || p.snapshot)
            && p.value.is_finite()
    })
}

pub(super) fn automation_support(
    document: &ProjectDocument,
    card: Card<'_>,
) -> Result<Vec<usize>, String> {
    audio_automation_support(document, card.value)
}

fn audio_automation_support(
    document: &ProjectDocument,
    node: &Value,
) -> Result<Vec<usize>, String> {
    let bytes = if node["state"].is_null() {
        None
    } else if matches!(builtin_kind(DeviceKind::Audio, node), Some(0 | 13)) {
        ndms_session::read_eq_annotation_state(document, node).map_err(|error| error.to_string())?
    } else if supported_effect(node).is_some_and(ndms_effects::builtin_reads_state) {
        return Err("Automation editing is unavailable for this saved effect state.".into());
    } else {
        None
    };
    effect_automation_support(node, bytes.as_deref())
}

fn supported_effect(node: &Value) -> Option<u32> {
    builtin_kind(DeviceKind::Audio, node)
        .and_then(|kind| u32::try_from(kind).ok())
        .filter(|&kind| ndms_effects::builtin_is_supported(kind))
}

fn effect_automation_support(node: &Value, bytes: Option<&[u8]>) -> Result<Vec<usize>, String> {
    let Some(kind) = supported_effect(node) else {
        return Ok(Vec::new());
    };
    let mut device = node.clone();
    device["bypassed"] = false.into();
    let prepared = ndms_effects::Effect::prepare_with_state(&device, bytes, 48_000, 128)
        .map_err(|error| error.to_string())?;
    let hidden = ParameterInfo::EDITOR_VIEW | ParameterInfo::CONFIG;
    Ok(ndms_effects::builtin_parameters(kind)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter(|(index, parameter)| {
            // Shutter writes Pattern Out itself, and Complexity only steers its dice.
            parameter.flags & hidden == 0
                && !(kind == 19 && matches!(parameter.name, "Pattern Out" | "Pattern Complexity"))
                && prepared.supports_parameter(*index as u32)
        })
        .map(|(index, _)| index)
        .collect())
}

#[derive(Default)]
pub(super) struct AutomationEditor {
    selection: Option<(DeviceId, usize)>,
    beat: f64,
    value: f64,
    curve: f64,
}

impl AutomationEditor {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        params: &[Parameter],
        support: &[usize],
        commands: &mut Vec<Command>,
    ) {
        let mut eligible = params
            .iter()
            .filter(|parameter| support.contains(&parameter.index));
        let Some(first) = eligible.next() else {
            return;
        };
        let lanes = &chain.node["automation"];
        ui.collapsing(crate::settings::loc("Automation"), |ui| {
            let selected = self
                .selection
                .filter(|(device, _)| *device == card.id)
                .and_then(|(_, index)| {
                    params
                        .iter()
                        .find(|parameter| index == parameter.index && support.contains(&index))
                });
            let parameter = selected.unwrap_or(first);
            if selected.is_none() {
                self.select(card.id, parameter);
            }
            ComboBox::from_id_salt("automation-parameter")
                .selected_text(parameter.name.as_ref())
                .width(ui.available_width().min(180.0))
                .height(210.0)
                .show_ui(ui, |ui| {
                    let mut choices: Vec<_> = std::iter::once(first).chain(eligible).collect();
                    choices.sort_by_key(|choice| {
                        automation_points(lanes, card.slot, choice.index).is_empty()
                    });
                    for choice in choices {
                        let automated =
                            !automation_points(lanes, card.slot, choice.index).is_empty();
                        let name = if automated {
                            format!("• {}", choice.name)
                        } else {
                            choice.name.to_string()
                        };
                        let response = ui
                            .push_id(choice.index, |ui| {
                                ui.selectable_label(choice.index == parameter.index, name)
                            })
                            .inner;
                        if automated {
                            ui.ctx().accesskit_node_builder(response.id, |node| {
                                node.set_label(format!("{}, automated", choice.name));
                            });
                        }
                        if response.clicked() {
                            self.select(card.id, choice);
                            ui.close();
                        }
                    }
                });

            let current = self
                .selection
                .map(|(_, index)| index)
                .unwrap_or(parameter.index);
            let Some(parameter) = params.iter().find(|parameter| parameter.index == current) else {
                return;
            };
            let (_, target) = lane_owner(chain.track, card, parameter.index);
            let points = automation_points(lanes, card.slot, parameter.index);
            if !points.is_empty() {
                ScrollArea::vertical()
                    .id_salt("automation-points")
                    .max_height(145.0)
                    .show(ui, |ui| {
                        for (index, point) in points.iter().enumerate() {
                            let Some(beat) = point["beat"].as_f64() else {
                                continue;
                            };
                            ui.push_id(index, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let value = point["value"].as_f64().unwrap_or(parameter.value);
                                    if ui
                                        .button(format!("Beat {beat:.3} · {value:.3}"))
                                        .on_hover_text(loc("Edit point"))
                                        .clicked()
                                    {
                                        self.beat = beat;
                                        self.value = value;
                                        self.curve = point["curve"].as_f64().unwrap_or(0.0);
                                    }
                                    if ui
                                        .button("Delete")
                                        .on_hover_text(format!("Delete point at beat {beat:.3}"))
                                        .clicked()
                                    {
                                        commands.push(Command::SetAutomationPoint {
                                            target,
                                            beat,
                                            point: None,
                                        });
                                    }
                                });
                            });
                        }
                    });
            }

            ui.horizontal_wrapped(|ui| {
                let label = ui.label(loc("Beat"));
                ui.add(
                    DragValue::new(&mut self.beat)
                        .range(0.0..=f64::MAX)
                        .speed(0.25),
                )
                .labelled_by(label.id);
            });
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(loc("Value"));
                ui.add(
                    DragValue::new(&mut self.value)
                        .range(parameter.low..=parameter.high)
                        .clamp_existing_to_range(false)
                        .speed((parameter.high - parameter.low) / 250.0),
                )
                .labelled_by(label.id);
            });
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(loc("Curve"));
                ui.add(
                    DragValue::new(&mut self.curve)
                        .range(-1.0..=1.0)
                        .speed(0.02),
                )
                .labelled_by(label.id)
                .on_hover_text(loc("Segment shape toward the next point. Zero is linear."));
            });

            let valid = self.beat.is_finite()
                && self.beat >= 0.0
                && (parameter.low..=parameter.high).contains(&self.value)
                && (-1.0..=1.0).contains(&self.curve);
            if ui
                .add_enabled(valid, egui::Button::new(loc("Set point")))
                .clicked()
            {
                commands.push(Command::SetAutomationPoint {
                    target,
                    beat: self.beat,
                    point: Some(AutomationPoint {
                        value: self.value,
                        curve: self.curve,
                    }),
                });
            }
        });
    }

    fn select(&mut self, device: DeviceId, parameter: &Parameter) {
        self.selection = Some((device, parameter.index));
        self.value = parameter.value;
        self.curve = 0.0;
    }
}

fn automation_points(lanes: &Value, slot: usize, parameter: usize) -> &[Value] {
    array(lanes)
        .iter()
        .find(|lane| {
            lane["target"].as_u64() == Some(2)
                && lane["deviceIndex"].as_u64() == Some(slot as u64)
                && lane["paramIndex"].as_u64() == Some(parameter as u64)
                && lane["chain"].is_null()
                && lane["slot"].is_null()
        })
        .map_or(&[], |lane| array(&lane["points"]))
}
