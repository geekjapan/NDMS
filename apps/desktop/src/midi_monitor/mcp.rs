// SPDX-License-Identifier: AGPL-3.0-only
// Controller tool response shapes adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use ndms_mcp::{ControllerAction, HostRequestError};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

use super::{
    Controller, Monitor, TestPort,
    mapping::{Kind, MappingRange, Port},
    profiles::{MIXER_ID, MIXER_NAME},
};

fn physical_uid(controller: &Controller, session: &ProjectSession) -> Option<String> {
    let source = controller
        .preferences
        .source
        .as_ref()
        .filter(|_| controller.input_connected())?;
    let mut hash = DefaultHasher::new();
    (session.stamp().generation, source.id, &source.name).hash(&mut hash);
    Some(format!("controller-{:016x}", hash.finish()))
}

fn kind_name(kind: Kind, uppercase_cc: bool) -> &'static str {
    match kind {
        Kind::Cc if uppercase_cc => "CC",
        Kind::Cc => "Cc",
        Kind::Note => "Note",
        Kind::PitchBend => "PitchBend",
        Kind::HuiSwitch => "HuiSwitch",
    }
}

fn controller_info(
    uid: &str,
    name: &str,
    controller: &Controller,
    session: &ProjectSession,
) -> Value {
    let runtime = &controller.profile;
    let auto = runtime.auto_mixer(controller.preferences.auto_mixer);
    let profile = runtime
        .active
        .as_ref()
        .map(|profile| (profile.id.as_str(), profile.name.as_str()))
        .or_else(|| auto.then_some((MIXER_ID, MIXER_NAME)));
    json!({
        "portUid": uid, "portName": name, "outputUid": "",
        "profileId": profile.map(|profile| profile.0), "profileName": profile.map(|profile| profile.1),
        "protocol": runtime.protocol().map_or(if profile.is_some() { "generic" } else { "none" }, super::surface::Protocol::id),
        "stage": match (profile.is_some(), controller.listening_paused) {
            (true, false) => "Active",
            (true, true) => "Matched",
            (false, _) => "Unmatched",
        },
        "enabled": !controller.listening_paused, "pickup": runtime.pickup_enabled(),
        "bankOrigin": runtime.bank_origin(session), "knobMode": runtime.mode_label(auto), "page": 0,
    })
}

impl Monitor {
    #[cfg(test)]
    pub(crate) fn learn_simulated_pan(&mut self, port: &str) {
        use super::mapping::{LearnTarget, Parameter};
        let controller = self.simulated.get_mut(port).expect("current test port");
        assert!(controller.learn_armed);
        controller.learn_target(LearnTarget::Selected(Parameter::Pan));
    }

    pub(crate) fn has_test_port(&self, uid: &str) -> bool {
        uid.strip_prefix("test:")
            .is_some_and(|name| self.simulated.contains_key(name))
    }

    pub(crate) fn mcp_input(&self, session: &ProjectSession) -> Option<String> {
        physical_uid(&self.controller, session)
    }

    pub(crate) fn reset_mcp(&mut self) {
        self.revoke_remote_learn();
        self.clear_simulator();
    }

    pub(crate) fn revoke_remote_learn(&mut self) {
        if self.controller.learn_armed {
            self.controller.arm(false);
        }
    }

    pub(crate) fn clear_shared_activity(&mut self) {
        self.controller.activity.clear();
    }

    pub(crate) fn clear_simulator(&mut self) {
        self.simulated.clear();
    }

    fn shared_ports<'a>(
        controller: &'a mut Controller,
        simulated: &'a mut BTreeMap<String, Controller>,
        physical: Option<&str>,
    ) -> Vec<(String, String, &'a mut Controller)> {
        let mut ports = Vec::new();
        if let Some(uid) = physical {
            ports.push((
                uid.to_owned(),
                "Selected MIDI controller".to_owned(),
                controller,
            ));
        }
        ports.extend(
            simulated
                .iter_mut()
                .map(|(name, controller)| (format!("test:{name}"), name.clone(), controller)),
        );
        ports
    }

    pub(crate) fn mcp(
        &mut self,
        action: &ControllerAction,
        session: &ProjectSession,
        approved_input: Option<&str>,
    ) -> Result<Value, HostRequestError> {
        use ControllerAction::*;
        use HostRequestError::Unavailable;

        self.controller.sync_project(Some(session));
        let physical = physical_uid(&self.controller, session)
            .filter(|uid| Some(uid.as_str()) == approved_input);
        match action {
            Profiles => return Ok(self.profiles.response()),
            Inject { port, packets } => {
                if self.simulated.len() >= 16 && !self.simulated.contains_key(port) {
                    return Err(Unavailable);
                }
                let controller = self.simulated.entry(port.clone()).or_insert_with(|| {
                    let mut controller = Controller::default();
                    controller.preferences.source = Some(Port {
                        id: 0,
                        name: port.clone(),
                    });
                    controller.preferences.auto_mixer = true;
                    controller.test = Some(TestPort::default());
                    controller
                });
                controller.sync_project(Some(session));
                controller.rematch_profile(&self.profiles);
                let test = controller.test.as_mut().ok_or(Unavailable)?;
                if controller.listening_paused || test.queued.len() + packets.len() > 128 {
                    return Err(Unavailable);
                }
                test.queued.extend(packets);
                return Ok(json!(format!("test:{port}")));
            }
            Sent { port } => {
                let test = self
                    .simulated
                    .get_mut(port)
                    .and_then(|controller| controller.test.as_mut())
                    .ok_or(Unavailable)?;
                let reply = std::mem::take(&mut test.reply)
                    .iter()
                    .map(|value| format!("{value:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                return Ok(json!(reply));
            }
            SessionSelection => return Err(Unavailable),
            _ => {}
        }
        let profiles = &self.profiles;
        let mut ports = Self::shared_ports(
            &mut self.controller,
            &mut self.simulated,
            physical.as_deref(),
        );
        let result = match action {
            Activity => {
                let mut merged = BTreeMap::new();
                for (_, _, controller) in &ports {
                    for (&control, &(value, count, time)) in &controller.activity {
                        let aggregate = merged.entry(control).or_insert((value, 0i32, time));
                        if time > aggregate.2 {
                            aggregate.0 = value;
                            aggregate.2 = time;
                        }
                        aggregate.1 = aggregate.1.saturating_add(count);
                    }
                }
                let entries = merged.into_iter().map(|(control, (value, count, _))| json!({
                    "kind": kind_name(control.kind, true), "channel": control.channel,
                    "number": control.number, "lastValue": value, "count": count,
                })).collect::<Vec<_>>();
                json!(entries)
            }
            ClearActivity => {
                for (_, _, controller) in ports {
                    controller.activity.clear();
                }
                Value::Null
            }
            Devices => json!(ports.iter().map(|(uid, name, controller)| json!({
                "uid": uid, "name": name, "enabled": !controller.listening_paused, "overLimit": false,
            })).collect::<Vec<_>>()),
            Controllers => json!(ports.iter().map(|(uid, name, controller)| controller_info(uid, name, controller, session)).collect::<Vec<_>>()),
            SetDevice { uid, enabled } => {
                let (_, _, controller) = ports.iter_mut().find(|port| port.0 == *uid).ok_or(Unavailable)?;
                set_listening(controller, *enabled);
                Value::Null
            }
            SetController { uid, profile, enabled, pickup } => {
                let (uid, name, controller) = ports.iter_mut().find(|port| port.0 == *uid).ok_or(Unavailable)?;
                if let Some(profile) = profile
                    && !matches!(profile.as_str(), "auto" | "none" | MIXER_ID)
                    && profiles.explicit(profile).is_none_or(|profile| {
                        profile.protocol.is_some() || !profile.available_on(controller.verified_profile_port.as_ref())
                    })
                {
                    return Err(Unavailable);
                }
                let activates_hardware = profile.as_deref() == Some("auto")
                    && controller.preferences.source.as_ref()
                        .and_then(|source| profiles.matched(&source.name))
                        .is_some_and(|profile| profile.protocol.is_some());
                if activates_hardware
                    || controller.profile.protocol().is_some() && (profile.is_some() || pickup.is_some())
                {
                    return Err(Unavailable);
                }
                if let Some(pickup) = pickup {
                    controller.profile.pickup_choice = Some(*pickup);
                    controller.profile.reset_pickup();
                }
                if let Some(profile) = profile {
                    let before = controller.profile.auto_mixer(controller.preferences.auto_mixer);
                    controller.profile.choice = (profile != "auto").then(|| profile.clone());
                    match profile.as_str() {
                        "auto" | MIXER_ID => controller.preferences.auto_mixer = true,
                        "none" => controller.preferences.auto_mixer = false,
                        _ => {}
                    }
                    controller.rematch_profile(profiles);
                    let after = controller.profile.auto_mixer(controller.preferences.auto_mixer);
                    if before != after {
                        controller.clear_profile_activity();
                    }
                }
                if let Some(enabled) = enabled {
                    set_listening(controller, *enabled);
                }
                controller_info(uid, name, controller, session)
            }
            ArmLearn(armed) => {
                if ports.is_empty() && *armed {
                    return Err(Unavailable);
                }
                for (_, _, controller) in ports {
                    controller.arm(*armed);
                }
                Value::Null
            }
            Mappings | RemoveMapping(_) | SetRange { .. } | ClearMappings => {
                let mut rows = Vec::new();
                let mut removed = false;
                let mut index = 0;
                for (_, _, controller) in ports {
                    let Some(source) = &controller.preferences.source else { continue };
                    let bindings = &mut controller.preferences.bindings;
                    if matches!(action, ClearMappings) {
                        bindings.retain(|binding| !binding.belongs_to(source, Some(session)));
                        continue;
                    }
                    let mut remove = None;
                    for (position, binding) in bindings.iter_mut().enumerate() {
                        let Some(control) = binding
                            .midi_control()
                            .filter(|_| binding.belongs_to(source, Some(session)))
                        else {
                            continue;
                        };
                        match action {
                            Mappings => rows.push(json!({
                                "index": index, "control": binding.label(Some(session)),
                                "sourceKind": kind_name(control.kind, false), "channel": control.channel,
                                "number": control.number, "source": format!(
                                    "{} {} · ch{}", kind_name(control.kind, true),
                                    control.number, control.channel + 1,
                                ), "rangeMin": binding.range.min, "rangeMax": binding.range.max, "invert": binding.range.invert,
                            })),
                            RemoveMapping(target) if *target == index => remove = Some(position),
                            SetRange { index: target, min, max, invert } if *target == index => {
                                binding.range = MappingRange { min: *min, max: *max, invert: *invert };
                                removed = true;
                            }
                            _ => {}
                        }
                        index += 1;
                    }
                    if let Some(position) = remove {
                        bindings.remove(position);
                        removed = true;
                    }
                }
                match action {
                    Mappings => json!(rows),
                    ClearMappings => Value::Null,
                    _ => json!(removed),
                }
            }
            _ => return Err(Unavailable),
        };
        Ok(result)
    }
}

fn set_listening(controller: &mut Controller, enabled: bool) {
    controller.listening_paused = !enabled;
    if !enabled {
        controller.arm(false);
        controller.profile.reset_pickup();
        controller.clear_profile_activity();
    }
    controller.sync_surface_claim();
}
