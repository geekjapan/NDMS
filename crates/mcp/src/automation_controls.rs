// SPDX-License-Identifier: AGPL-3.0-only
// Automation tools adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{
    AutomationTarget, DeviceKind, HostedEffect, PluginId, ProjectSession, Stamp, TrackId,
};
use serde_json::{Value, json};

use crate::tools::{index, session_error};

/// Parameter metadata obtained from a processing worker the owner already approved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovedHostedAutomation {
    effect: HostedEffect,
    plugin: PluginId,
    name: String,
    sample_rate: u32,
    sample_offsets: bool,
    parameters: std::sync::Arc<[(u32, String)]>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ScriptAutomation {
    stamp: Stamp,
    effects: Vec<ScriptEffect>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct ScriptEffect {
    effect: HostedEffect,
    track: u32,
    slot: usize,
    plugin: PluginId,
    name: String,
    parameters: std::sync::Arc<[(u32, String)]>,
}

impl ApprovedHostedAutomation {
    pub fn new(
        effect: HostedEffect,
        plugin: PluginId,
        name: String,
        sample_rate: u32,
        sample_offsets: bool,
        parameters: Vec<(u32, String)>,
    ) -> Option<Self> {
        let valid_label = |label: &str| {
            !label.is_empty() && label.len() <= 256 && !label.chars().any(char::is_control)
        };
        let unique: std::collections::BTreeSet<_> = parameters.iter().map(|(id, _)| id).collect();
        (valid_label(&name)
            && sample_rate > 0
            && (1..=65_536).contains(&parameters.len())
            && unique.len() == parameters.len()
            && parameters.iter().all(|(_, label)| valid_label(label)))
        .then_some(Self {
            effect,
            plugin,
            name,
            sample_rate,
            sample_offsets,
            parameters: parameters.into(),
        })
    }

    fn for_script(&self, session: &ProjectSession) -> Option<ScriptEffect> {
        let (track, slot, node) = session.hosted_effect(self.effect, self.plugin)?;
        let track = u32::try_from(track.map_or(0, u64::from)).ok()?;
        (node["bypassed"] != true
            && node["sidechainSource"]
                .as_i64()
                .is_none_or(|source| source < 0))
        .then(|| ScriptEffect {
            effect: self.effect,
            track,
            slot,
            plugin: self.plugin,
            name: self.name.clone(),
            parameters: self.parameters.clone(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn parameters(&self) -> &[(u32, String)] {
        &self.parameters
    }

    pub fn matches(&self, session: &ProjectSession, track: Option<TrackId>, slot: usize) -> bool {
        session
            .hosted_effect(self.effect, self.plugin)
            .is_some_and(|(owner, index, node)| {
                owner == track && index == slot && node["bypassed"] != true
            })
    }

    pub fn parameter_number(&self, parameter: &Value) -> Option<u32> {
        self.plugin.automation_parameter_number(parameter.as_str()?)
    }

    pub fn target(&self, parameter: u32) -> Option<AutomationTarget> {
        self.parameters
            .iter()
            .any(|(id, _)| *id == parameter)
            .then_some(AutomationTarget::HostedEffect {
                effect: self.effect,
                plugin: self.plugin,
                parameter,
            })
    }

    pub fn validate(
        &self,
        document: &ndms_session::EditPreview,
        track: Option<usize>,
        slot: usize,
    ) -> Result<(), String> {
        ndms_session::validate_hosted_automation(
            document.document(),
            track,
            slot,
            self.plugin,
            self.sample_rate,
            self.sample_offsets,
            |id| self.target(id).is_some(),
        )
        .map_err(session_error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AutomationPublication {
    pub stamp: Stamp,
    pub reenable: bool,
    pub hosted: Vec<ApprovedHostedAutomation>,
}

impl AutomationPublication {
    pub(crate) fn for_scripts(&self, session: &ProjectSession) -> Option<ScriptAutomation> {
        if self.stamp != session.stamp() {
            return None;
        }
        let effects: Vec<_> = self
            .hosted
            .iter()
            .filter_map(|entry| entry.for_script(session))
            .collect();
        (!effects.is_empty()).then_some(ScriptAutomation {
            stamp: self.stamp,
            effects,
        })
    }

    pub(crate) fn enabled(&self, name: &str) -> bool {
        match name {
            "reenable_automation" => self.reenable,
            "add_plugin_param_automation" => !self.hosted.is_empty(),
            _ => false,
        }
    }

    pub(crate) fn hosted(
        &self,
        session: &ProjectSession,
        track: Option<TrackId>,
        slot: usize,
    ) -> Option<&ApprovedHostedAutomation> {
        (self.stamp == session.stamp())
            .then(|| {
                self.hosted
                    .iter()
                    .find(|entry| entry.matches(session, track, slot))
            })
            .flatten()
    }

    pub(crate) fn run(
        &self,
        name: &str,
        args: &Value,
        session: &mut ProjectSession,
        stamp: Stamp,
    ) -> Result<Value, String> {
        if self.stamp != stamp || !self.enabled(name) {
            return Err(
                "The owner has not shared this automation operation for this project revision"
                    .into(),
            );
        }
        if args["trackId"].as_i64().is_some_and(|track| track < 0) {
            return Ok(json!(if name == "reenable_automation" { 0 } else { -1 }));
        }
        let track = parse_owner(args["trackId"].clone())?;
        if name == "reenable_automation" {
            let lane = if args["laneIndex"].is_null()
                || args["laneIndex"].as_i64().is_some_and(|lane| lane < 0)
            {
                None
            } else {
                Some(index(args, "laneIndex")?)
            };
            return session
                .reenable_automation(stamp, track, lane)
                .map(|count| json!(count))
                .map_err(session_error);
        }
        crate::tools::automation::add_hosted_lane(args, session, stamp, self, track)
    }

    pub(crate) fn describe(
        &self,
        args: &Value,
        session: &ProjectSession,
    ) -> Option<Result<Value, String>> {
        let device = &args["device"];
        if device
            .as_object()?
            .keys()
            .any(|key| !matches!(key.as_str(), "track" | "chain" | "index" | "rack"))
            || !device["rack"].is_null()
            || !device["chain"]
                .as_str()?
                .trim()
                .eq_ignore_ascii_case("audio")
        {
            return None;
        }
        let track = parse_owner(device["track"].clone()).ok()?;
        let slot = if device["index"].is_null() {
            0
        } else {
            index(device, "index").ok()?
        };
        let effect = match track {
            Some(track) => {
                HostedEffect::Track(session.device_id(track, DeviceKind::Audio, slot)?)
            }
            None => HostedEffect::Master(slot),
        };
        let grant = self
            .hosted(session, track, slot)
            .filter(|grant| grant.effect == effect)?;
        Some(grant.describe_params(args))
    }
}

impl ApprovedHostedAutomation {
    fn describe_params(&self, args: &Value) -> Result<Value, String> {
        if !args["group"].is_null() {
            return Err("The approved host did not publish parameter groups".into());
        }
        let optional_index = |key, default| {
            if args[key].is_null() {
                Ok(default)
            } else {
                index(args, key)
            }
        };
        let offset = optional_index("offset", 0)?;
        let limit = optional_index("limit", 64)?;
        if !(1..=256).contains(&limit) {
            return Err("limit must be between 1 and 256".into());
        }
        let parameters: Vec<_> = self.parameters.iter().enumerate().skip(offset).take(limit)
            .map(|(index, (id, name))| json!({"index":index,"id":self.plugin.automation_parameter_id(*id),"name":name,"min":0.0,"max":1.0}))
            .collect();
        Ok(json!({
            "identity":{"family":"audio","kind":null,"name":self.name,"profile":null,
                "profileVersion":null,"plugin":{"id":self.plugin,"name":self.name}},
            "profile":null,"parameterCount":self.parameters.len(),"parameters":parameters,
            "skill":null,"notes":["Stable parameter IDs from the approved audio worker"]
        }))
    }
}

fn parse_owner(track: Value) -> Result<Option<TrackId>, String> {
    if track == 0 {
        Ok(None)
    } else {
        serde_json::from_value(track)
            .map(Some)
            .map_err(|_| "Invalid trackId".into())
    }
}
