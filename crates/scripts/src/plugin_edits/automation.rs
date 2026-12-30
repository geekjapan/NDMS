// SPDX-License-Identifier: AGPL-3.0-only
// Hosted automation tool conventions adapted from Nota DAW Team and contributors (2026).

#[cfg(feature = "worker")]
use ndms_session::DeviceKind;
use ndms_session::{AutomationTarget, DeviceId, HostedEffect, PluginId, Stamp};
use serde::Deserialize;

use crate::{project_view::ProjectView, wire::Edit};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Publication {
    pub(super) stamp: Stamp,
    effects: Vec<Effect>,
    #[serde(default)]
    instruments: Vec<Instrument>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Instrument {
    device: DeviceId,
    track: u32,
    plugin: PluginId,
    #[cfg_attr(not(feature = "worker"), allow(dead_code))]
    name: String,
    parameters: Vec<(u32, String)>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Effect {
    effect: HostedEffect,
    track: u32,
    slot: usize,
    plugin: PluginId,
    #[cfg_attr(not(feature = "worker"), allow(dead_code))]
    name: String,
    parameters: Vec<(u32, String)>,
}

impl Publication {
    fn effect(&self, project: &ProjectView, track: u32, slot: usize) -> Option<&Effect> {
        self.effects
            .iter()
            .find(|entry| entry.track == track && entry.slot == slot && entry.matches(project))
    }

    fn instrument(&self, project: &ProjectView, track: u32) -> Option<&Instrument> {
        let row = project.tracks.iter().find(|row| row.id == track)?;
        self.instruments.iter().find(|entry| {
            entry.track == track
                && row.instrument_kind == -1
                && !row.instrument_off
                && row.hosted_instrument == Some(entry.device)
        })
    }

    #[cfg(feature = "worker")]
    pub(super) fn has_effects(&self) -> bool {
        !self.effects.is_empty()
    }

    /// Whether this edit adds a lane under this grant.
    pub(crate) fn covers(&self, project: &ProjectView, edit: &Edit) -> bool {
        match edit {
            Edit::AddPluginParamAutomation { .. } => true,
            Edit::AddInstrumentParamAutomation { track_id, .. } => {
                self.instrument(project, *track_id).is_some()
            }
            _ => false,
        }
    }

    #[cfg(feature = "worker")]
    pub(crate) fn describe(
        &self,
        project: &ProjectView,
        device: crate::wire::DeviceAddress,
        offset: usize,
        limit: usize,
    ) -> Option<Result<serde_json::Value, &'static str>> {
        use serde_json::json;

        let (family, plugin, name, shared) = match device.chain {
            DeviceKind::Audio => {
                let entry = self.effect(project, device.track, device.index)?;
                ("audio", entry.plugin, &entry.name, &entry.parameters)
            }
            DeviceKind::Instrument if device.index == 0 => {
                let entry = self.instrument(project, device.track)?;
                ("instrument", entry.plugin, &entry.name, &entry.parameters)
            }
            _ => return None,
        };
        if !(1..=256).contains(&limit) {
            return Some(Err("limit must be between 1 and 256"));
        }
        let parameters: Vec<_> = shared
            .iter()
            .enumerate()
            .skip(offset)
            .take(limit)
            .map(|(index, (id, name))| {
                json!({
                    "index":index, "id":plugin.automation_parameter_id(*id),
                    "name":name, "min":0.0, "max":1.0,
                })
            })
            .collect();
        Some(Ok(json!({
            "identity":{"family":family,"kind":null,"name":name,"profile":null,
                "profileVersion":null,"plugin":{"id":plugin,"name":name}},
            "profile":null,"parameterCount":shared.len(),"parameters":parameters,
            "skill":null,"notes":["Stable parameter IDs from the approved audio worker"],
        })))
    }

    pub(crate) fn stage(
        &self,
        project: &mut ProjectView,
        edit: &Edit,
    ) -> Result<Option<(usize, Option<AutomationTarget>)>, &'static str> {
        if let Edit::AddInstrumentParamAutomation { track_id, param_id } = edit {
            let instrument = self
                .instrument(project, *track_id)
                .ok_or("the owner has not shared this instrument's parameters")?;
            let parameter = shared_parameter(instrument.plugin, &instrument.parameters, param_id)
                .ok_or("unknown instrument parameter id")?;
            let (index, added) = project
                .automation
                .stage_hosted(*track_id, None, parameter)?;
            let target = added.then_some(AutomationTarget::HostedDevice {
                device: instrument.device,
                plugin: instrument.plugin,
                parameter,
            });
            return Ok(Some((index, target)));
        }
        let Edit::AddPluginParamAutomation {
            track_id,
            device_index,
            param_id,
        } = edit
        else {
            unreachable!("hosted automation edit");
        };
        let (Ok(track), Ok(slot)) = (u32::try_from(*track_id), usize::try_from(*device_index))
        else {
            return Ok(None);
        };
        let Some(effect) = self.effect(project, track, slot) else {
            return Ok(None);
        };
        let Some(parameter) = shared_parameter(effect.plugin, &effect.parameters, param_id) else {
            return Ok(None);
        };
        let (index, added) = project
            .automation
            .stage_hosted(track, Some(slot), parameter)?;
        let target = added.then_some(AutomationTarget::HostedEffect {
            effect: effect.effect,
            plugin: effect.plugin,
            parameter,
        });
        Ok(Some((index, target)))
    }
}

fn shared_parameter(plugin: PluginId, shared: &[(u32, String)], id: &str) -> Option<u32> {
    plugin
        .automation_parameter_number(id)
        .filter(|id| shared.iter().any(|(known, _)| id == known))
}

impl Effect {
    fn matches(&self, project: &ProjectView) -> bool {
        let chain = if self.track == 0 {
            &project.master_devices
        } else if let Some(track) = project.tracks.iter().find(|track| track.id == self.track) {
            &track.audio_devices
        } else {
            return false;
        };
        chain
            .0
            .as_ref()
            .and_then(|devices| devices.get(self.slot))
            .is_some_and(|device| {
                device.hosted
                    && !device.bypassed
                    && match self.effect {
                        HostedEffect::Track(id) => self.track != 0 && device.id == Some(id),
                        HostedEffect::Master(index) => {
                            self.track == 0 && !project.master_layout_changed && index == self.slot
                        }
                    }
            })
    }
}
