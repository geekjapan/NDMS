// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Plug-in pages follow DevicePageCatalog.PluginDefault at Nota ea4778c2.

use ndms_remote::{ControlBinding, ControlKnob};
use ndms_session::DeviceId;

/// The plug-in whose approved editor is loaded, as its worker last reported it.
#[derive(PartialEq)]
pub(crate) struct LoadedPlugin {
    pub(crate) device: DeviceId,
    pub(crate) parameters: Vec<LoadedParameter>,
}

#[derive(PartialEq)]
pub(crate) struct LoadedParameter {
    pub(crate) id: u32,
    pub(crate) name: String,
    /// The value from 0 to 1 and the plug-in's own text for it, once read.
    pub(crate) reading: Option<(f64, Option<String>)>,
}

/// A name or value that fits the phone's list.
pub(super) fn short(text: &str) -> String {
    text.chars().take(80).collect()
}

impl LoadedPlugin {
    pub(super) fn knobs(&self) -> Vec<ControlKnob> {
        self.parameters
            .iter()
            .map(|parameter| {
                let (normalized, text) = parameter.reading.clone().unwrap_or((f64::NAN, None));
                ControlKnob {
                    name: short(&parameter.name),
                    normalized,
                    text: text.map_or_else(
                        || format!("{:.0}%", normalized * 100.0),
                        |text| short(&text),
                    ),
                    automated: false,
                    binding: ControlBinding::HostedParameter {
                        device: self.device,
                        parameter: parameter.id,
                    },
                }
            })
            .collect()
    }
}
