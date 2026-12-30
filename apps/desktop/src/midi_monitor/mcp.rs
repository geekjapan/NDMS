// SPDX-License-Identifier: AGPL-3.0-only
// Controller tool response shapes adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Weak};

use ndms_mcp::{ControllerAction, HostRequestError};
use ndms_scripts::MidiControllerAction;
use ndms_session::{Command, LaunchMapping, LaunchSource, ProjectSession};
use serde_json::{Value, json};

use super::{
    Controller, LearnOrigin, Monitor, ScriptLearn, TestPort,
    mapping::{Control, Kind, LearnTarget, MappingRange, Port},
    profiles::{MIXER_ID, MIXER_NAME},
};

pub(super) fn physical_uid(controller: &Controller, session: &ProjectSession) -> Option<String> {
    let source = controller.preferences.source.as_ref().filter(|port| {
        controller.input_connected() && controller.verified_profile_port.as_ref() == Some(*port)
    })?;
    Some(port_uid("controller", source, session))
}

fn port_uid(role: &str, port: &Port, session: &ProjectSession) -> String {
    let mut hash = DefaultHasher::new();
    (session.stamp().generation, port.id, &port.name).hash(&mut hash);
    format!("{role}-{:016x}", hash.finish())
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

pub(crate) struct InputActivity {
    reader: crate::midi_inputs::Subscription,
    controls: BTreeMap<Control, (u8, i32, u64)>,
}

impl InputActivity {
    pub(crate) fn open(id: i32) -> Option<Self> {
        #[cfg(not(test))]
        let reader = crate::midi_inputs::Subscription::open(id).ok()?;
        #[cfg(test)]
        let reader = {
            let _ = id;
            crate::midi_inputs::Subscription::synthetic_for_test()
        };
        Some(Self {
            reader,
            controls: BTreeMap::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn inject(&self, event: ndms_io::MidiInputPoll) {
        self.reader.queue_poll_for_test(event);
    }

    pub(crate) fn poll(&mut self) -> bool {
        use ndms_io::MidiInputPoll;
        for _ in 0..256 {
            match self.reader.poll() {
                MidiInputPoll::Empty => break,
                MidiInputPoll::Disconnected => return false,
                MidiInputPoll::Overrun => self.clear(),
                MidiInputPoll::Event(packet) => {
                    let Some(signal) = super::mapping::Signal::decode(packet) else {
                        continue;
                    };
                    // MidiLearnService.cs:277: discovery records CCs and note-on presses only.
                    if !signal.learnable() {
                        continue;
                    }
                    let seen = self.controls.entry(signal.control).or_default();
                    *seen = (
                        signal.feedback_value(),
                        seen.1.saturating_add(1),
                        packet.host_time,
                    );
                    if self.controls.len() > 256 {
                        self.clear();
                    }
                }
            }
        }
        true
    }

    pub(crate) fn clear(&mut self) {
        self.controls.clear();
    }

    fn merge_into(&self, merged: &mut BTreeMap<Control, (u8, i32, u64)>) {
        merge_activity_map(merged, &self.controls);
    }
}

fn merge_activity_map(
    merged: &mut BTreeMap<Control, (u8, i32, u64)>,
    source: &BTreeMap<Control, (u8, i32, u64)>,
) {
    for (&control, &(value, count, time)) in source {
        let aggregate = merged.entry(control).or_insert((value, 0, time));
        if time >= aggregate.2 {
            aggregate.0 = value;
            aggregate.2 = time;
        }
        aggregate.1 = aggregate.1.saturating_add(count);
    }
}

#[derive(Default)]
pub(crate) struct McpScope<'a> {
    pub(crate) approved_input: Option<&'a str>,
    pub(crate) allow_profile_changes: bool,
    pub(crate) extra_ports: &'a [&'a ndms_io::MidiPortInfo],
    pub(crate) extra_activity: &'a [&'a InputActivity],
    pub(crate) share_gamepad: bool,
    pub(crate) include_song: bool,
}

// Input sharing alone only covers the locally assigned surface on this port.
fn can_set_profile(
    controller: &Controller,
    profiles: &super::profiles::Catalog,
    choice: Option<&str>,
    changes_pickup: bool,
    allow_profile_changes: bool,
) -> bool {
    let current = controller.profile.active.as_ref();
    let next = match choice {
        None => current,
        Some("none" | MIXER_ID) => None,
        Some("auto") => {
            let matched = controller.preferences.source.as_ref().and_then(|source| {
                profiles.identified(&source.name, controller.profile.identity.as_ref())
            });
            if !allow_profile_changes
                && controller.test.is_none()
                && matched.is_some_and(|p| p.takes_over_device())
            {
                return false;
            }
            matched
        }
        Some(id) => {
            let Some(profile) = profiles.explicit(id) else {
                return false;
            };
            if !profile.available_on(controller.verified_profile_port.as_ref()) {
                return false;
            }
            Some(profile)
        }
    };
    if choice.is_none() && !changes_pickup {
        return true;
    }
    let switching = current.map(|p| &p.id) != next.map(|p| &p.id);
    [current, next].into_iter().flatten().all(|profile| {
        !profile.takes_over_device()
            || controller.approved_surface(&profile.id, switching, allow_profile_changes)
    })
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
        "enabled": !controller.listening_paused, "pickup": runtime.pickup_choice.unwrap_or_else(|| runtime.pickup_enabled()),
        "bankOrigin": runtime.bank_origin(session), "knobMode": runtime.mode_label(auto),
        "page": if controller.needs_device_knobs() { runtime.surface_page } else { 0 },
    })
}

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct ControllerInputScope {
    pub(crate) uid: String,
    pub(crate) connection: u64,
    pub(crate) profile_scope: Option<u64>,
}

#[derive(PartialEq)]
pub(crate) struct ScriptControllerSnapshot {
    pub(crate) scope: ControllerInputScope,
    activity: BTreeMap<Control, (u8, i32, u64)>,
    bindings: Vec<(Value, String)>,
    listening_paused: bool,
    profile_revision: u64,
    script_learn: Option<Option<(super::rack_learn::Pick, u64)>>,
    learn: (Option<LearnOrigin>, bool, bool, Option<LearnTarget>, u64),
}

impl ScriptControllerSnapshot {
    pub(crate) fn mapping_label(&self, index: i32) -> Option<&str> {
        self.bindings
            .get(usize::try_from(index).ok()?)
            .map(|(_, label)| label.as_str())
    }

    pub(crate) fn mapping_count(&self) -> usize {
        self.bindings.len()
    }
}

impl Monitor {
    pub(crate) fn controller_input_scope(
        &self,
        session: &ProjectSession,
    ) -> Option<ControllerInputScope> {
        Some(ControllerInputScope {
            uid: self.mcp_input(session)?,
            connection: self.controller.connection_revision,
            profile_scope: self.profile_scope(),
        })
    }

    fn selected_bindings<'a>(
        &'a self,
        session: &'a ProjectSession,
    ) -> impl Iterator<Item = &'a super::mapping::Binding> {
        let prefs = &self.controller.preferences;
        prefs.bindings.iter().filter(move |binding| {
            prefs
                .source
                .as_ref()
                .is_some_and(|source| binding.belongs_to(source, Some(session)))
        })
    }

    pub(crate) fn script_mappings(
        &mut self,
        session: &ProjectSession,
        input: Option<&str>,
    ) -> Option<Value> {
        let mut rows = self.mcp(&ControllerAction::Mappings, session, input).ok()?;
        let selected = if input.is_some() {
            self.selected_bindings(session).count()
        } else {
            0
        };
        // MCP appends simulator rows after the selected input. Scripts can inspect both.
        for (i, row) in rows.as_array_mut()?.iter_mut().enumerate() {
            row["selectedInput"] = json!(i < selected);
        }
        Some(rows)
    }

    pub(crate) fn script_controller_snapshot(
        &self,
        session: &ProjectSession,
    ) -> Option<ScriptControllerSnapshot> {
        let scope = self.controller_input_scope(session)?;
        let controller = &self.controller;
        if controller.profile_learning() {
            return None;
        }
        Some(ScriptControllerSnapshot {
            scope,
            activity: controller.activity.clone(),
            bindings: self
                .selected_bindings(session)
                .map(|binding| {
                    let label = format!(
                        "{} → {}",
                        binding.source_label()?,
                        binding.label(Some(session))
                    );
                    Some((serde_json::to_value(binding).ok()?, label))
                })
                .collect::<Option<_>>()?,
            listening_paused: controller.listening_paused,
            profile_revision: controller.profile_revision,
            script_learn: controller.script_learn.as_ref().map(|learn| learn.pending),
            learn: (
                controller.learn_armed,
                controller.learn_session,
                controller.learn_rack,
                controller.pending.clone(),
                controller.learn_since,
            ),
        })
    }

    pub(crate) fn sync_script_learn(&mut self, active: Option<&Arc<()>>) {
        if self.controller.script_learn.as_ref().is_some_and(|learn| {
            active.is_none_or(|active| !Weak::ptr_eq(&learn.lease, &Arc::downgrade(active)))
        }) {
            self.controller.script_learn = None;
        }
    }

    pub(crate) fn apply_script_controller(
        &mut self,
        action: &MidiControllerAction,
        session: &ProjectSession,
        expected: &ScriptControllerSnapshot,
        lease: &Arc<()>,
    ) -> Result<Option<i8>, HostRequestError> {
        self.controller.sync_project(Some(session));
        if self.script_controller_snapshot(session).as_ref() != Some(expected) {
            return Err(HostRequestError::Unavailable);
        }
        let controller = &mut self.controller;
        match action {
            MidiControllerAction::RemoveMapping(index)
            | MidiControllerAction::SetMappingRange { index, .. } => {
                // Physical bindings come first. Never allow an index into a simulated port.
                if *index < 0 || *index as usize >= expected.mapping_count() {
                    return Err(HostRequestError::Unavailable);
                }
                let request =
                    if let MidiControllerAction::SetMappingRange {
                        min, max, invert, ..
                    } = action
                    {
                        if !(0.0..=1.0).contains(min) || !(0.0..=1.0).contains(max) {
                            return Err(HostRequestError::Unavailable);
                        }
                        ControllerAction::SetRange {
                            index: *index,
                            min: *min,
                            max: *max,
                            invert: *invert,
                        }
                    } else {
                        ControllerAction::RemoveMapping(*index)
                    };
                if self.mcp(&request, session, Some(&expected.scope.uid))? != true {
                    return Err(HostRequestError::Unavailable);
                }
            }
            MidiControllerAction::ClearActivity => controller.activity.clear(),
            MidiControllerAction::ReloadProfiles => {
                if expected.scope.profile_scope.is_none() {
                    return Err(HostRequestError::Unavailable);
                }
                self.reload_profiles(|| true)
                    .ok_or(HostRequestError::Unavailable)?;
            }
            MidiControllerAction::SetLearn(armed) => {
                if !armed {
                    controller.script_learn = None;
                } else if controller
                    .script_learn
                    .as_ref()
                    .is_none_or(|learn| !Weak::ptr_eq(&learn.lease, &Arc::downgrade(lease)))
                {
                    controller.script_learn = Some(ScriptLearn {
                        lease: Arc::downgrade(lease),
                        arm: Arc::new(()),
                        pending: None,
                    });
                }
            }
            MidiControllerAction::ClearMappings => {
                let source = controller
                    .preferences
                    .source
                    .as_ref()
                    .ok_or(HostRequestError::Unavailable)?;
                clear_mappings(&mut controller.preferences.bindings, source, session);
            }
            MidiControllerAction::SetController {
                port_uid,
                profile_id,
                enabled,
                pickup,
            } => {
                if port_uid != &expected.scope.uid {
                    return Err(HostRequestError::Unavailable);
                }
                self.mcp_controller(
                    &ControllerAction::SetController {
                        uid: port_uid.clone(),
                        profile: profile_id.clone(),
                        enabled: *enabled,
                        pickup: *pickup,
                    },
                    session,
                    Some(&expected.scope.uid),
                    true,
                )?;
            }
            MidiControllerAction::StepDevice {
                direction,
                port_uid,
            } => {
                if !matches!(direction, -1 | 1)
                    || port_uid
                        .as_ref()
                        .is_some_and(|uid| uid != &expected.scope.uid)
                {
                    return Err(HostRequestError::Unavailable);
                }
                return Ok(Some(*direction));
            }
            MidiControllerAction::SetDeviceEnabled { uid, enabled } => {
                if uid != &expected.scope.uid {
                    return Err(HostRequestError::Unavailable);
                }
                set_listening_state(controller, *enabled);
            }
        }
        Ok(None)
    }

    #[cfg(test)]
    pub(crate) fn select_script_controller_fixture(&mut self, session: &ProjectSession, id: i32) {
        let port = ndms_io::MidiPortInfo {
            id,
            name: format!("Synthetic input {id}"),
        };
        self.controller.preferences.source = Some(Port::from(&port));
        self.controller.disconnect();
        self.controller.queue_timed_for_test(session, [], true);
        self.refresh_controller_profile(&[port]);
    }

    #[cfg(test)]
    pub(crate) fn seed_script_controller_fixture(&mut self, session: &ProjectSession) {
        use super::mapping::Parameter;

        let controller = &mut self.controller;
        let control = Control {
            kind: Kind::Cc,
            channel: 0,
            number: 12,
        };
        controller.activity.insert(control, (42, 1, 1));
        for id in [1, 2] {
            let source = Port {
                id,
                name: format!("Synthetic input {id}"),
            };
            controller
                .preferences
                .bind(
                    source,
                    control,
                    LearnTarget::Selected(Parameter::Pan),
                    session,
                    None,
                )
                .unwrap();
        }
    }

    #[cfg(test)]
    pub(crate) fn script_controller_learn_armed(&self) -> bool {
        self.controller.script_learn_available()
    }

    #[cfg(test)]
    pub(crate) fn remote_learn_armed_for_test(&self) -> bool {
        self.controller.learn_armed == Some(LearnOrigin::Remote)
    }

    #[cfg(test)]
    pub(crate) fn seed_local_midi_binding_for_test(
        &mut self,
        session: &ProjectSession,
        port_id: i32,
        port_name: &str,
        cc: u8,
        track_index: usize,
    ) {
        use super::mapping::Parameter;
        self.controller.sync_project(Some(session));
        let track = session.track_id(track_index).unwrap();
        let source = Port {
            id: port_id,
            name: port_name.to_owned(),
        };
        let control = Control {
            kind: Kind::Cc,
            channel: 0,
            number: cc,
        };
        self.controller
            .preferences
            .bind(
                source,
                control,
                LearnTarget::Fixed(track, Parameter::Pan),
                session,
                None,
            )
            .unwrap();
    }

    #[cfg(test)]
    pub(crate) fn seed_local_gamepad_binding_for_test(
        &mut self,
        session: &ProjectSession,
        button: i32,
        track_index: usize,
    ) {
        use super::gamepad::PadControl;
        use super::mapping::Parameter;
        self.controller.sync_project(Some(session));
        let track = session.track_id(track_index).unwrap();
        self.controller
            .preferences
            .bind_gamepad(
                PadControl::Button(button),
                LearnTarget::Fixed(track, Parameter::Gain),
                session,
                None,
            )
            .unwrap();
    }

    #[cfg(test)]
    pub(crate) fn local_binding_count_for_test(&self) -> usize {
        self.controller.preferences.bindings.len()
    }

    #[cfg(test)]
    pub(crate) fn learn_simulated_pan(&mut self, port: &str) {
        use super::mapping::{LearnTarget, Parameter};
        let controller = self.simulated.get_mut(port).expect("current test port");
        assert!(controller.learn_armed.is_some());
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
        self.sync_script_learn(None);
        self.revoke_remote_learn();
        self.clear_simulator();
    }

    pub(crate) fn revoke_remote_learn(&mut self) {
        if self.controller.learn_armed == Some(LearnOrigin::Remote) {
            self.controller.arm(None);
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
        self.mcp_controller(action, session, approved_input, false)
    }

    /// Add what Nota lists for every connected port (McpAppServices.cs:240-249): its name, its
    /// output and the profile it would use. NDMS listens to one controller, so the other ports are
    /// listed as disabled. Call this only while the owner shares port names.
    pub(crate) fn name_ports(
        &self,
        action: &ControllerAction,
        session: &ProjectSession,
        approved_input: Option<&str>,
        devices: Option<&ndms_io::MidiInventory>,
        response: &mut Value,
    ) {
        let selected = &self.controller;
        let source = selected.preferences.source.as_ref();
        let output = selected
            .preferences
            .destination
            .as_ref()
            .filter(|_| selected.feedback_connected())
            .map(|port| port_uid("controller-output", port, session));
        let name = |row: &mut Value, uid: &str, name: &str| {
            if let Some(source) = source
                && approved_input.is_some_and(|approved| row[uid] == approved)
            {
                row[name] = json!(source.name);
                if name == "portName" {
                    row["outputUid"] = json!(output.as_deref().unwrap_or_default());
                }
            }
        };
        match (action, response) {
            (ControllerAction::SetController { .. }, row) => name(row, "portUid", "portName"),
            (ControllerAction::Devices, Value::Array(rows)) => {
                rows.iter_mut().for_each(|row| name(row, "uid", "name"));
            }
            (ControllerAction::Controllers, Value::Array(rows)) => {
                rows.iter_mut()
                    .for_each(|row| name(row, "portUid", "portName"));
                let others = devices
                    .into_iter()
                    .flat_map(|devices| &devices.inputs)
                    .map(Port::from)
                    .filter(|port| approved_input.is_none() || source != Some(port))
                    .map(|port| {
                        let uid = port_uid("controller", &port, session);
                        let idle = selected.unselected(port.clone(), &self.profiles);
                        controller_info(&uid, &port.name, &idle, session)
                    });
                rows.extend(others);
            }
            _ => {}
        }
    }

    pub(crate) fn mcp_controller(
        &mut self,
        action: &ControllerAction,
        session: &ProjectSession,
        approved_input: Option<&str>,
        allow_profile_changes: bool,
    ) -> Result<Value, HostRequestError> {
        self.mcp_with_scope(
            action,
            session,
            McpScope {
                approved_input,
                allow_profile_changes,
                ..Default::default()
            },
            |_| Err(HostRequestError::Unavailable),
        )
    }

    pub(crate) fn mcp_with_scope(
        &mut self,
        action: &ControllerAction,
        session: &ProjectSession,
        scope: McpScope<'_>,
        apply_song: impl FnOnce(Vec<Command>) -> Result<(), HostRequestError>,
    ) -> Result<Value, HostRequestError> {
        use ControllerAction::*;
        use HostRequestError::Unavailable;

        let approved_input = scope.approved_input;
        let allow_profile_changes = scope.allow_profile_changes;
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
        let gamepad_ready = scope.share_gamepad && self.controller.gamepad_connected();
        let selected_source = physical
            .as_ref()
            .and_then(|_| self.controller.preferences.source.clone());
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
                    merge_activity_map(&mut merged, &controller.activity);
                }
                for activity in scope.extra_activity {
                    activity.merge_into(&mut merged);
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
                if controller.profile_learning() || !can_set_profile(controller, profiles, profile.as_deref(), pickup.is_some(), allow_profile_changes) {
                    return Err(Unavailable);
                }
                if let Some(pickup) = pickup
                    && controller.profile.pickup_choice != Some(*pickup)
                {
                    controller.profile_configuration_changed();
                    controller.profile.pickup_choice = Some(*pickup);
                    controller.profile.reset_pickup();
                    controller.surface.reset_pickup();
                }
                if let Some(profile) = profile {
                    let before = controller.profile.auto_mixer(controller.preferences.auto_mixer);
                    let choice = (profile != "auto").then(|| profile.clone());
                    if controller.profile.choice != choice {
                        controller.profile_configuration_changed();
                    }
                    controller.profile.choice = choice;
                    controller.rematch_profile(profiles);
                    let after = controller.profile.auto_mixer(controller.preferences.auto_mixer);
                    if before != after {
                        controller.profile_configuration_changed();
                        controller.clear_profile_activity();
                    }
                }
                if let Some(enabled) = enabled
                    && controller.listening_paused == *enabled
                {
                    set_listening(controller, *enabled);
                } else if allow_profile_changes && (pickup.is_some() || profile.is_some()) {
                    controller.remember_profile();
                }
                controller_info(uid, name, controller, session)
            }
            ArmLearn(armed) => {
                if *armed && ports.is_empty() && !gamepad_ready {
                    return Err(Unavailable);
                }
                for (_, _, controller) in ports {
                    controller.arm(armed.then_some(LearnOrigin::Remote));
                }
                if physical.is_none() && (gamepad_ready || (!*armed && scope.share_gamepad)) {
                    self.controller.arm(armed.then_some(LearnOrigin::Remote));
                }
                Value::Null
            }
            Mappings | RemoveMapping(_) | SetRange { .. } | ClearMappings => {
                let mut extra_ports = Vec::new();
                for info in scope.extra_ports {
                    let port = Port::from(*info);
                    if selected_source.as_ref() != Some(&port) && !extra_ports.contains(&port) {
                        extra_ports.push(port);
                    }
                }
                if matches!(action, ClearMappings) {
                    if scope.include_song {
                        let commands = collect_clear_song_commands(session);
                        if !commands.is_empty() {
                            apply_song(commands)?;
                        }
                    }
                    for (_, _, controller) in ports {
                        let Some(source) = &controller.preferences.source else { continue };
                        clear_mappings(&mut controller.preferences.bindings, source, session);
                    }
                    for port in &extra_ports {
                        clear_mappings(&mut self.controller.preferences.bindings, port, session);
                    }
                    if scope.share_gamepad {
                        self.controller
                            .preferences
                            .bindings
                            .retain(|binding| binding.gamepad_control(Some(session)).is_none());
                    }
                    return Ok(Value::Null);
                }
                let mut rows = Vec::new();
                let mut edited = false;
                let mut index = 0i32;
                for (_, _, controller) in ports {
                    let Some(source) = &controller.preferences.source else { continue };
                    let bindings = &mut controller.preferences.bindings;
                    let mut remove = None;
                    for (position, binding) in bindings.iter_mut().enumerate() {
                        let Some(control) = binding
                            .midi_control()
                            .filter(|_| binding.belongs_to(source, Some(session)))
                        else {
                            continue;
                        };
                        match action {
                            Mappings => rows.push(mapping_row(
                                index,
                                binding.label(Some(session)),
                                kind_name(control.kind, false),
                                control.channel,
                                i32::from(control.number),
                                format!(
                                    "{} {} · ch{}",
                                    kind_name(control.kind, true),
                                    control.number,
                                    control.channel + 1,
                                ),
                                binding.range,
                            )),
                            RemoveMapping(target) if *target == index => remove = Some(position),
                            SetRange { index: target, min, max, invert } if *target == index => {
                                binding.range = MappingRange { min: *min, max: *max, invert: *invert };
                                edited = true;
                            }
                            _ => {}
                        }
                        index += 1;
                    }
                    if let Some(position) = remove {
                        bindings.remove(position);
                        edited = true;
                    }
                }
                // Extra shared performance MIDI inputs' local bindings.
                for port in &extra_ports {
                    let bindings = &mut self.controller.preferences.bindings;
                    let mut remove = None;
                    for (position, binding) in bindings.iter_mut().enumerate() {
                        let Some(control) = binding
                            .midi_control()
                            .filter(|_| binding.belongs_to(port, Some(session)))
                        else {
                            continue;
                        };
                        match action {
                            Mappings => rows.push(mapping_row(
                                index,
                                binding.label(Some(session)),
                                kind_name(control.kind, false),
                                control.channel,
                                i32::from(control.number),
                                format!(
                                    "{} {} · ch{}",
                                    kind_name(control.kind, true),
                                    control.number,
                                    control.channel + 1,
                                ),
                                binding.range,
                            )),
                            RemoveMapping(target) if *target == index => remove = Some(position),
                            SetRange { index: target, min, max, invert } if *target == index => {
                                binding.range = MappingRange { min: *min, max: *max, invert: *invert };
                                edited = true;
                            }
                            _ => {}
                        }
                        index += 1;
                    }
                    if let Some(position) = remove {
                        bindings.remove(position);
                        edited = true;
                    }
                }
                // Local gamepad bindings (only while explicitly shared by the owner).
                if scope.share_gamepad {
                    let bindings = &mut self.controller.preferences.bindings;
                    let mut remove = None;
                    for (position, binding) in bindings.iter_mut().enumerate() {
                        let Some(control) = binding.gamepad_control(Some(session)) else {
                            continue;
                        };
                        let source = control.launch_source();
                        let (source_kind, channel, number, source_text) =
                            launch_source_fields(source, session);
                        match action {
                            Mappings => rows.push(mapping_row(
                                index,
                                binding.label(Some(session)),
                                source_kind,
                                channel,
                                number,
                                source_text,
                                binding.range,
                            )),
                            RemoveMapping(target) if *target == index => remove = Some(position),
                            SetRange { index: target, min, max, invert } if *target == index => {
                                binding.range = MappingRange { min: *min, max: *max, invert: *invert };
                                edited = true;
                            }
                            _ => {}
                        }
                        index += 1;
                    }
                    if let Some(position) = remove {
                        bindings.remove(position);
                        edited = true;
                    }
                }
                // Song-saved mappings (mixer/device, Session launch, rack chain mute/solo).
                if scope.include_song {
                    let mut song_command = None;
                    for row in session.song_midi_mappings() {
                        let (source_kind, channel, number, source_text) =
                            launch_source_fields(row.mapping.source, session);
                        match action {
                            Mappings => rows.push(mapping_row(
                                index,
                                super::controller::song::mapping_label(row.target, &row.name, session),
                                source_kind,
                                channel,
                                number,
                                source_text,
                                MappingRange {
                                    min: row.mapping.min,
                                    max: row.mapping.max,
                                    invert: row.mapping.invert,
                                },
                            )),
                            RemoveMapping(target) if *target == index => {
                                song_command = Some(Command::SetSongMidiMapping {
                                    target: row.target,
                                    mapping: None,
                                    name: row.name,
                                });
                            }
                            SetRange { index: target, min, max, invert } if *target == index => {
                                song_command = Some(Command::SetSongMidiMapping {
                                    target: row.target,
                                    mapping: Some(LaunchMapping {
                                        source: row.mapping.source,
                                        min: *min,
                                        max: *max,
                                        invert: *invert,
                                    }),
                                    name: row.name,
                                });
                            }
                            _ => {}
                        }
                        index += 1;
                    }
                    for (target, mapping) in session.launch_mappings() {
                        let (source_kind, channel, number, source_text) =
                            launch_source_fields(mapping.source, session);
                        match action {
                            Mappings => rows.push(mapping_row(
                                index,
                                super::session_launch::label(session, target),
                                source_kind,
                                channel,
                                number,
                                source_text,
                                MappingRange {
                                    min: mapping.min,
                                    max: mapping.max,
                                    invert: mapping.invert,
                                },
                            )),
                            RemoveMapping(wanted) if *wanted == index => {
                                song_command = Some(Command::SetSessionLaunchMapping {
                                    target,
                                    mapping: None,
                                });
                            }
                            SetRange { index: wanted, min, max, invert } if *wanted == index => {
                                song_command = Some(Command::SetSessionLaunchMapping {
                                    target,
                                    mapping: Some(LaunchMapping {
                                        source: mapping.source,
                                        min: *min,
                                        max: *max,
                                        invert: *invert,
                                    }),
                                });
                            }
                            _ => {}
                        }
                        index += 1;
                    }
                    for (track, rack, chain, solo, binding) in session.rack_midi_mappings() {
                        let target = super::rack_learn::Target { rack, chain, solo };
                        let (source_kind, channel, number, source_text) =
                            launch_source_fields(binding.source, session);
                        match action {
                            Mappings => rows.push(mapping_row(
                                index,
                                target.label(session, track),
                                source_kind,
                                channel,
                                number,
                                source_text,
                                MappingRange {
                                    min: binding.min,
                                    max: binding.max,
                                    invert: binding.invert,
                                },
                            )),
                            RemoveMapping(wanted) if *wanted == index => {
                                song_command = Some(target.mapping(None));
                            }
                            SetRange { index: wanted, min, max, invert } if *wanted == index => {
                                song_command = Some(target.mapping(Some(LaunchMapping {
                                    source: binding.source,
                                    min: *min,
                                    max: *max,
                                    invert: *invert,
                                })));
                            }
                            _ => {}
                        }
                        index += 1;
                    }
                    if let Some(command) = song_command {
                        apply_song(vec![command])?;
                        edited = true;
                    }
                }
                match action {
                    Mappings => json!(rows),
                    _ => json!(edited),
                }
            }
            _ => return Err(Unavailable),
        };
        Ok(result)
    }
}

fn mapping_row(
    index: i32,
    control: String,
    source_kind: &str,
    channel: u8,
    number: i32,
    source: String,
    range: MappingRange,
) -> Value {
    json!({
        "index": index,
        "control": control,
        "sourceKind": source_kind,
        "channel": channel,
        "number": number,
        "source": source,
        "rangeMin": range.min,
        "rangeMax": range.max,
        "invert": range.invert,
    })
}

fn launch_source_fields(
    source: LaunchSource,
    session: &ProjectSession,
) -> (&'static str, u8, i32, String) {
    match source {
        LaunchSource::Cc { channel, number } => (
            "Cc",
            channel,
            i32::from(number),
            format!("CC {number} · ch{}", channel + 1),
        ),
        LaunchSource::Note { channel, number } => (
            "Note",
            channel,
            i32::from(number),
            format!("Note {number} · ch{}", channel + 1),
        ),
        LaunchSource::Gamepad(number) => {
            ("Gamepad", 0, number, super::gamepad::source_label(source))
        }
        LaunchSource::Phone { number, scope } => {
            let mut label = super::gamepad::source_label(source);
            if let Some(track) = scope
                && let Some(idx) = session.track_index(track)
            {
                label.push_str(&format!(" · Track {}", idx + 1));
            }
            ("Phone", 0, i32::from(number), label)
        }
    }
}

fn collect_clear_song_commands(session: &ProjectSession) -> Vec<Command> {
    let mut commands = Vec::new();
    for row in session.song_midi_mappings() {
        commands.push(Command::SetSongMidiMapping {
            target: row.target,
            mapping: None,
            name: row.name,
        });
    }
    for (target, _) in session.launch_mappings() {
        commands.push(Command::SetSessionLaunchMapping {
            target,
            mapping: None,
        });
    }
    for (_, rack, chain, solo, _) in session.rack_midi_mappings() {
        commands.push(super::rack_learn::Target { rack, chain, solo }.mapping(None));
    }
    commands
}

fn clear_mappings(
    bindings: &mut Vec<super::mapping::Binding>,
    source: &Port,
    session: &ProjectSession,
) {
    bindings.retain(|binding| !binding.belongs_to(source, Some(session)));
}

fn set_listening(controller: &mut Controller, enabled: bool) {
    if !enabled {
        controller.arm(None);
    }
    set_listening_state(controller, enabled);
}

fn set_listening_state(controller: &mut Controller, enabled: bool) {
    controller.listening_paused = !enabled;
    controller.remember_profile();
    if !enabled {
        controller.script_learn = None;
        controller.profile.reset_pickup();
        controller.clear_profile_activity();
    }
    controller.sync_surface_claim();
}
