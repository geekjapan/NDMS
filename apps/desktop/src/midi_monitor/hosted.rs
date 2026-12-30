// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::HashMap;

use eframe::egui::{self, Context};
use ndms_plugins::{ParameterInfo, PluginId, PluginInfo};
use ndms_session::{DeviceId, TrackId};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Device {
    pub generation: u64,
    pub track: TrackId,
    pub id: DeviceId,
    pub plugin: PluginId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Address {
    pub device: Device,
    pub parameter: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Edit {
    pub address: Address,
    pub normalized: f64,
}

pub(crate) struct ParameterReading {
    pub value: f32,
    pub text: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct Surface<'a> {
    pub device: Device,
    pub info: &'a PluginInfo,
    pub readings: &'a HashMap<u32, Option<ParameterReading>>,
}

impl<'a> Surface<'a> {
    pub fn parameter(&self, address: Address) -> Option<&'a ParameterInfo> {
        if self.device != address.device || self.info.descriptor.id != self.device.plugin {
            return None;
        }
        let mut matches = self
            .info
            .parameters
            .iter()
            .filter(|p| p.id == address.parameter);
        let parameter = matches.next()?;
        (matches.next().is_none() && writable(parameter)).then_some(parameter)
    }

    pub fn mapped_parameter(&self, address: Address, name: &str) -> Option<&'a ParameterInfo> {
        let parameter = self.parameter(address)?;
        // VST2 indexes can be reused for different parameters.
        (!matches!(address.device.plugin, PluginId::Vst2(_)) || parameter.name == name)
            .then_some(parameter)
    }

    /// The plain value of a move on this device.
    pub fn value(&self, edit: &Edit) -> Option<(u32, f32)> {
        let parameter = self.parameter(edit.address)?;
        let min = f64::from(parameter.min);
        let max = f64::from(parameter.max);
        (0.0..=1.0)
            .contains(&edit.normalized)
            .then_some((parameter.id, (min + edit.normalized * (max - min)) as f32))
    }

    pub fn normalized(&self, parameter: &ParameterInfo) -> Option<f64> {
        normalized(self.readings.get(&parameter.id)?.as_ref()?.value, parameter)
    }
}

pub(crate) fn normalized(value: f32, parameter: &ParameterInfo) -> Option<f64> {
    value.is_finite().then(|| {
        let min = f64::from(parameter.min);
        ((f64::from(value) - min) / (f64::from(parameter.max) - min)).clamp(0.0, 1.0)
    })
}

/// Every plug-in that controls can reach, with an open editor before the playing devices.
pub(crate) struct Surfaces<'a>(Vec<Surface<'a>>);

impl<'a> Surfaces<'a> {
    pub fn new(surfaces: impl IntoIterator<Item = Surface<'a>>) -> Option<Self> {
        let surfaces: Vec<_> = surfaces.into_iter().collect();
        (!surfaces.is_empty()).then_some(Self(surfaces))
    }

    pub fn iter(&self) -> impl Iterator<Item = &Surface<'a>> {
        self.0.iter()
    }

    pub fn mapped_parameter(&self, address: Address, name: &str) -> Option<&'a ParameterInfo> {
        self.0
            .iter()
            .find_map(|surface| surface.mapped_parameter(address, name))
    }

    pub fn normalized(&self, address: Address, parameter: &ParameterInfo) -> Option<f64> {
        self.0
            .iter()
            .find(|surface| surface.device == address.device)?
            .normalized(parameter)
    }
}

pub(crate) fn writable(parameter: &ParameterInfo) -> bool {
    parameter.min.is_finite() && parameter.max.is_finite() && parameter.min < parameter.max
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Intent {
    Learn(Address, String),
    Cancel(Address),
}

#[derive(Clone, Copy, Default)]
pub(super) struct CardControls {
    pub available: bool,
    pub pending: Option<Address>,
    pub error: Option<&'static str>,
}

pub(super) fn prepare_card(ctx: &Context, controls: CardControls) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new("hosted-midi-card-controls"), controls));
}

pub(super) fn take_intent(ctx: &Context) -> Option<Intent> {
    let id = egui::Id::new("hosted-midi-card-intent");
    ctx.data_mut(|data| {
        let intent = data.get_temp(id);
        data.remove::<Intent>(id);
        intent
    })
}

/// A click on the outlined knob of a parameter.
pub(super) fn learn(ui: &egui::Ui, address: Address, name: &str) {
    let id = egui::Id::new("hosted-midi-card-intent");
    ui.data_mut(|data| data.insert_temp(id, Intent::Learn(address, name.to_owned())));
}

pub(crate) fn card_controls(ui: &mut egui::Ui, address: Address, name: &str, readable: bool) {
    let controls = ui.data(|data| {
        data.get_temp::<CardControls>(egui::Id::new("hosted-midi-card-controls"))
            .unwrap_or_default()
    });
    let intent = if controls.pending == Some(address) {
        ui.label(loc("Move a control or press a button."));
        ui.small_button(loc("Cancel learning"))
            .clicked()
            .then_some(Intent::Cancel(address))
    } else {
        let response = ui
            .add_enabled(
                controls.available && readable,
                egui::Button::new(loc("MIDI Learn")).small(),
            )
            .on_disabled_hover_text(loc(
                "Connect a MIDI controller or enable a gamepad, and wait for the parameter value.",
            ));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                response.enabled(),
                format!("MIDI Learn {name}"),
            )
        });
        response
            .clicked()
            .then(|| Intent::Learn(address, name.to_owned()))
    };
    if let Some(intent) = intent {
        ui.data_mut(|data| data.insert_temp(egui::Id::new("hosted-midi-card-intent"), intent));
    }
}

pub(crate) fn card_status(ui: &mut egui::Ui) {
    if let Some(error) = ui.data(|data| {
        data.get_temp::<CardControls>(egui::Id::new("hosted-midi-card-controls"))
            .and_then(|controls| controls.error)
    }) {
        ui.label(crate::theme::secondary(error));
    }
}
