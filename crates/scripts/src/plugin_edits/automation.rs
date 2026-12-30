// SPDX-License-Identifier: AGPL-3.0-only
// Hosted automation tool conventions adapted from Nota DAW Team and contributors (2026).

#[cfg(feature = "worker")]
use ndms_session::DeviceKind;
use ndms_session::{AutomationTarget, HostedEffect, PluginId, Stamp};
use serde::Deserialize;

use crate::{project_view::ProjectView, wire::Edit};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Publication {
    pub(super) stamp: Stamp,
    effects: Vec<Effect>,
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

    #[cfg(feature = "worker")]
    pub(crate) fn describe(
        &self,
        project: &ProjectView,
        device: crate::wire::DeviceAddress,
        offset: usize,
        limit: usize,
    ) -> Option<Result<serde_json::Value, &'static str>> {
        use serde_json::json;

        if device.chain != DeviceKind::Audio {
            return None;
        }
        let entry = self.effect(project, device.track, device.index)?;
        if !(1..=256).contains(&limit) {
            return Some(Err("limit must be between 1 and 256"));
        }
        let parameters: Vec<_> = entry
            .parameters
            .iter()
            .enumerate()
            .skip(offset)
            .take(limit)
            .map(|(index, (id, name))| {
                json!({
                    "index":index, "id":entry.plugin.automation_parameter_id(*id),
                    "name":name, "min":0.0, "max":1.0,
                })
            })
            .collect();
        Some(Ok(json!({
            "identity":{"family":"audio","kind":null,"name":entry.name,"profile":null,
                "profileVersion":null,"plugin":{"id":entry.plugin,"name":entry.name}},
            "profile":null,"parameterCount":entry.parameters.len(),"parameters":parameters,
            "skill":null,"notes":["Stable parameter IDs from the approved audio worker"],
        })))
    }

    pub(crate) fn stage(
        &self,
        project: &mut ProjectView,
        edit: &Edit,
    ) -> Result<Option<(usize, Option<AutomationTarget>)>, &'static str> {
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
        let Some(parameter) = effect
            .plugin
            .automation_parameter_number(param_id)
            .filter(|id| effect.parameters.iter().any(|(known, _)| id == known))
        else {
            return Ok(None);
        };
        let (index, added) = project.automation.stage_hosted(track, slot, parameter)?;
        let target = added.then_some(AutomationTarget::HostedEffect {
            effect: effect.effect,
            plugin: effect.plugin,
            parameter,
        });
        Ok(Some((index, target)))
    }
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
