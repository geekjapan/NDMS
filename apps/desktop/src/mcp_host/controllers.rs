// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::sync::{Arc, Weak};

use eframe::egui;
use ndms_mcp::{
    ControllerAction, ControllerGrants, HostAction, HostOutcome, HostRequest, HostRequestError,
};
use ndms_scripts::{MidiControllerAction, ScriptError, ScriptRun};
use ndms_session::{ProjectSession, Stamp};
use serde_json::{Value, json};

use crate::{
    Desktop, View,
    midi_monitor::{ControllerInputScope, McpScope, Monitor, ScriptControllerSnapshot},
};

mod inputs;

struct ScriptGrant {
    lease: Arc<()>,
    reload_profiles: bool,
    remove: bool,
}

pub(crate) struct ScriptControllerRun {
    lease: Weak<()>,
    reload_profiles: bool,
    remove: bool,
    mapping_count: Option<usize>,
    snapshot: ScriptControllerSnapshot,
    pub(crate) focus: Option<ndms_session::DeviceId>,
}

impl ScriptControllerRun {
    pub(crate) fn mapping_label(&self, index: i32) -> Option<&str> {
        self.snapshot.mapping_label(index)
    }

    pub(crate) fn attach(&self, run: ScriptRun, stamp: Stamp) -> Result<ScriptRun, ScriptError> {
        let run = run.with_midi_controller_controls(
            stamp,
            self.snapshot.scope.uid.clone(),
            self.remove,
            self.mapping_count,
            self.lease.clone(),
        )?;
        if self.reload_profiles {
            run.with_controller_profile_reload()
        } else {
            Ok(run)
        }
    }
}

#[derive(Default)]
pub(crate) struct Grants {
    pub(super) share: bool,
    port_names: bool,
    gamepad: bool,
    performance: inputs::Inputs,
    pub(super) scripts: bool,
    input: Option<ControllerInputScope>,
    script_controls: Option<ScriptGrant>,
    change: bool,
    remove: bool,
    simulate: bool,
    reload_profiles: bool,
    sharing: bool,
    #[cfg(test)]
    synthetic_test_mode: bool,
}

impl Grants {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        scripting: bool,
        prefs: &crate::settings::Preferences,
    ) {
        ui.checkbox(
            &mut self.share,
            loc("Share this controller input, loaded profile information, and the Session and device selections"),
        );
        if self.share && self.input.is_none() {
            ui.label(loc(
                "For MIDI Learn, connect a uniquely named controller and turn sharing off and on.",
            ));
        }
        if self.share {
            ui.checkbox(
                &mut self.port_names,
                crate::settings::loc(
                    "Share the names of all MIDI controller ports, including ports connected later",
                ),
            );
            ui.checkbox(
                &mut self.gamepad,
                loc("Share local gamepad MIDI Learn mappings and allow gamepad MIDI Learn"),
            );
            self.performance.show(ui, prefs);
        } else {
            self.port_names = false;
            self.gamepad = false;
            self.performance = inputs::Inputs::default();
        }
        if self.share && scripting {
            ui.checkbox(&mut self.scripts, loc("Let approved local scripts read this project's shared MIDI input, recent activity, mappings, profiles and device focus"));
        } else {
            self.scripts = false;
        }
        if self.share && scripting && self.input.is_some() {
            let mut change = self.script_controls.is_some();
            let mut remove = self
                .script_controls
                .as_ref()
                .is_some_and(|grant| grant.remove);
            ui.checkbox(
                &mut change,
                loc("Let approved local scripts request changes to this MIDI input"),
            );
            let mut reload = self
                .script_controls
                .as_ref()
                .is_some_and(|grant| grant.reload_profiles);
            if change {
                if self
                    .input
                    .as_ref()
                    .is_some_and(|scope| scope.profile_scope.is_some())
                {
                    ui.checkbox(&mut reload, loc("Let approved local scripts request reloading the selected MIDI profiles for all connected controllers"));
                }
                ui.checkbox(
                    &mut remove,
                    loc("Let approved local scripts request removing one or all learned mappings"),
                );
            }
            self.set_script_controls(change, remove, reload);
        } else {
            self.script_controls = None;
        }
        if self.share {
            ui.checkbox(
                &mut self.change,
                loc("Allow MIDI Learn and controller changes"),
            );
            if self.change {
                ui.checkbox(&mut self.remove, loc("Allow removal of learned mappings"));
                ui.checkbox(
                    &mut self.reload_profiles,
                    loc("Allow reloading profile JSON files chosen in Audio and MIDI devices"),
                );
                if controller_test_enabled() {
                    ui.checkbox(&mut self.simulate, loc("Allow virtual controller tests"));
                }
            }
        }
        if !self.share {
            self.change = false;
        }
        if !self.change {
            self.remove = false;
            self.reload_profiles = false;
            self.simulate = false;
        }
    }

    fn set_script_controls(&mut self, change: bool, remove: bool, reload_profiles: bool) {
        let reload_profiles = reload_profiles
            && self
                .input
                .as_ref()
                .is_some_and(|scope| scope.profile_scope.is_some());
        if !change {
            self.script_controls = None;
        } else if self
            .script_controls
            .as_ref()
            .is_none_or(|grant| grant.remove != remove || grant.reload_profiles != reload_profiles)
        {
            self.script_controls = Some(ScriptGrant {
                lease: Arc::new(()),
                reload_profiles,
                remove,
            });
        }
    }

    fn sync_input(&mut self, scope: Option<ControllerInputScope>) {
        if !self.share || self.input != scope {
            self.script_controls = None;
        }
        self.input = scope;
    }

    #[cfg(test)]
    pub(crate) fn set_script_controls_fixture(
        &mut self,
        monitor: &Monitor,
        session: &ProjectSession,
        read: bool,
        change: bool,
        remove: bool,
    ) {
        self.share = true;
        self.scripts = read;
        self.sync_input(monitor.controller_input_scope(session));
        self.set_script_controls(change, remove, false);
    }

    #[cfg(test)]
    pub(crate) fn allow_script_simulation_for_test(&mut self, enabled: bool) {
        self.synthetic_test_mode = enabled;
        self.share = enabled;
        self.change = enabled;
        self.simulate = enabled;
    }

    #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
    pub(crate) fn allow_script_reload_for_test(&mut self) {
        self.set_script_controls(true, false, true);
    }

    pub(crate) fn controller_run(
        &self,
        monitor: &Monitor,
        session: &ProjectSession,
    ) -> Option<ScriptControllerRun> {
        let grant = self.script_controls.as_ref().filter(|_| self.share)?;
        let snapshot = monitor.script_controller_snapshot(session)?;
        if self.input.as_ref() != Some(&snapshot.scope) {
            return None;
        }
        Some(ScriptControllerRun {
            lease: Arc::downgrade(&grant.lease),
            remove: grant.remove,
            reload_profiles: grant.reload_profiles,
            mapping_count: self.scripts.then_some(snapshot.mapping_count()),
            snapshot,
            focus: None,
        })
    }

    pub(crate) fn confirm_script_controller(
        &self,
        monitor: &mut Monitor,
        session: &ProjectSession,
        run: &ScriptControllerRun,
        action: &MidiControllerAction,
    ) -> Result<Option<i8>, ScriptError> {
        let grant = self
            .script_controls
            .as_ref()
            .filter(|grant| {
                self.share
                    && self.input.as_ref() == Some(&run.snapshot.scope)
                    && Weak::ptr_eq(&run.lease, &Arc::downgrade(&grant.lease))
                    && (!action.removes_mappings() || grant.remove)
                    && (!matches!(action, MidiControllerAction::ReloadProfiles)
                        || grant.reload_profiles)
                    && (action.mapping_index().is_none()
                        || (run.mapping_count.is_some() && self.scripts))
            })
            .ok_or(ScriptError::Input("MIDI controller permission changed"))?;
        monitor
            .apply_script_controller(action, session, &run.snapshot, &grant.lease)
            .map_err(|_| ScriptError::Input("MIDI controller changed before confirmation"))
    }

    fn physical_uid(&self) -> Option<&str> {
        self.input.as_ref().map(|input| input.uid.as_str())
    }

    fn sync(
        &mut self,
        input: Option<ControllerInputScope>,
        idle: bool,
        test_enabled: bool,
        profile_scope: Option<u64>,
    ) -> ControllerGrants {
        let same_connection = self
            .input
            .as_ref()
            .zip(input.as_ref())
            .is_some_and(|(was, now)| was.uid == now.uid && was.connection == now.connection);
        self.port_names &= self.share;
        self.gamepad &= self.share;
        let approved = self.share && (!self.sharing || same_connection);
        if !self.share || (!approved && (self.input.is_some() || input.is_some())) {
            self.scripts = false;
        }
        self.sharing = self.share;
        let can_reload = input.is_none() || approved;
        self.sync_input(input.filter(|_| approved));
        ControllerGrants {
            share: self.share,
            change: self.change && idle,
            remove: self.remove,
            simulate: self.simulate && test_enabled,
            reload_scope: if self.reload_profiles && self.change && idle && can_reload {
                profile_scope
            } else {
                None
            },
        }
    }

    fn script_profiles(&self, monitor: &mut Monitor, session: &ProjectSession) -> Option<Value> {
        let mut profiles = monitor
            .mcp(&ControllerAction::Profiles, session, self.physical_uid())
            .ok()?;
        // Local profile filenames and load diagnostics stay on the host.
        for profile in profiles["profiles"].as_array_mut()? {
            profile["source"] = json!("");
        }
        profiles["warnings"] = json!([]);
        Some(profiles)
    }

    pub(crate) fn script_snapshot(
        &self,
        monitor: &mut crate::midi_monitor::Monitor,
        session: &ndms_session::ProjectSession,
        focus: impl FnOnce() -> serde_json::Value,
    ) -> Option<ndms_mcp::ControllerReadSnapshot> {
        if !self.share || !self.scripts || self.input != monitor.controller_input_scope(session) {
            return None;
        }
        let mappings = monitor.script_mappings(session, self.physical_uid())?;
        let profiles = self.script_profiles(monitor, session)?;
        let mut read = |action| monitor.mcp(&action, session, self.physical_uid()).ok();
        Some(ndms_mcp::ControllerReadSnapshot {
            devices: read(ControllerAction::Devices)?,
            controllers: read(ControllerAction::Controllers)?,
            profiles,
            mappings,
            activity: read(ControllerAction::Activity)?,
            focus: focus(),
        })
    }

    pub(crate) fn script_controller_result(
        &self,
        monitor: &mut Monitor,
        session: &ProjectSession,
        action: &MidiControllerAction,
        focus: Option<Value>,
    ) -> Value {
        if !self.share || !self.scripts || self.input != monitor.controller_input_scope(session) {
            return Value::Null;
        }
        match action {
            MidiControllerAction::StepDevice { .. } => focus.unwrap_or_default(),
            MidiControllerAction::SetController { port_uid, .. } => monitor
                .mcp(&ControllerAction::Controllers, session, self.physical_uid())
                .ok()
                .and_then(|rows| {
                    rows.as_array()?
                        .iter()
                        .find(|row| row["portUid"] == *port_uid)
                        .cloned()
                })
                .unwrap_or_default(),
            MidiControllerAction::ReloadProfiles => {
                self.script_profiles(monitor, session).unwrap_or_default()
            }
            _ => Value::Null,
        }
    }

    pub(crate) fn simulation_requested(&self) -> bool {
        self.share && self.change && self.simulate
    }
}

fn controller_test_enabled() -> bool {
    std::env::var("NOTA_CONTROLLER_TEST").as_deref() == Ok("1")
}

fn test_mode(_grants: &Grants) -> bool {
    #[cfg(test)]
    if _grants.synthetic_test_mode {
        return true;
    }
    controller_test_enabled()
}

#[cfg(test)]
mod profiles;
#[cfg(test)]
mod tests;

impl Desktop {
    pub(super) fn sync_mcp_controllers(&mut self) {
        let script_idle = self.script_controller_idle();
        let grants = &mut self.mcp.host.controllers;
        let (Some(server), Some(workspace)) = (&mut self.mcp.server, &self.workspace) else {
            grants.sync_input(None);
            grants.performance = inputs::Inputs::default();
            self.midi_monitor.sync_script_learn(None);
            return;
        };
        if !server.has_toolset("controllers") {
            grants.sync_input(None);
            grants.performance = inputs::Inputs::default();
            self.midi_monitor.sync_script_learn(None);
            return;
        }
        let idle = !self.recording.busy() && self.modal.is_none() && self.after_export.is_none();
        if grants.share {
            grants
                .performance
                .sync(workspace.session.stamp().generation, &self.settings.current);
        } else {
            grants.performance = inputs::Inputs::default();
        }
        if grants.share && !grants.sharing {
            self.midi_monitor.clear_shared_activity();
        }
        let state = grants.sync(
            self.midi_monitor.controller_input_scope(&workspace.session),
            idle,
            test_mode(grants),
            self.midi_monitor.profile_scope(),
        );
        if !server.has_toolset("scripting") {
            grants.script_controls = None;
        }
        self.midi_monitor.sync_script_learn(
            grants
                .script_controls
                .as_ref()
                .filter(|_| script_idle)
                .map(|grant| &grant.lease),
        );
        if !state.change || (grants.input.is_none() && !grants.gamepad) {
            self.midi_monitor.revoke_remote_learn();
        }
        if !state.share || !state.simulate {
            self.midi_monitor.clear_simulator();
        }
        server.set_controller_grants(state);
        server.share_controllers_with_scripts(
            grants
                .scripts
                .then_some(workspace.session.stamp().generation),
        );
    }

    pub(super) fn route_mcp_controller(&mut self, ctx: &egui::Context, request: HostRequest) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let mut stamp = workspace.session.stamp();
        let HostAction::Controller(action) = request.action() else {
            return;
        };
        if request.is_cancelled() || request.expected_stamp() != stamp {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        let idle = !self.recording.busy() && self.modal.is_none() && self.after_export.is_none();
        let strata_busy = self.strata_busy();
        let grants = &mut self.mcp.host.controllers;
        if !grants.share {
            request.finish(Err(HostRequestError::Denied), stamp);
            return;
        }
        let mut song_changed = false;
        let result = if let ControllerAction::SetDevice { uid, enabled } = action
            && uid.starts_with("performance-")
        {
            if !grants.change || !idle {
                Err(HostRequestError::Denied)
            } else {
                grants
                    .performance
                    .set_enabled(uid, *enabled, &mut self.settings)
            }
        } else if (matches!(
            action,
            ControllerAction::RemoveMapping(_) | ControllerAction::ClearMappings
        ) && (!grants.change || !grants.remove || !idle))
            || (matches!(
                action,
                ControllerAction::SetDevice { .. }
                    | ControllerAction::SetController { .. }
                    | ControllerAction::ClearActivity
                    | ControllerAction::ArmLearn(_)
                    | ControllerAction::SetRange { .. }
                    | ControllerAction::Focus {
                        direction: Some(_),
                        ..
                    }
            ) && (!grants.change || !idle))
        {
            Err(HostRequestError::Denied)
        } else if matches!(action, ControllerAction::ReloadProfiles) {
            let input = self.midi_monitor.controller_input_scope(&workspace.session);
            if !grants.change
                || !grants.reload_profiles
                || !idle
                || self.midi_monitor.profile_scope().is_none()
                || (input.is_some() && grants.input != input)
            {
                Err(HostRequestError::Denied)
            } else {
                self.midi_monitor
                    .reload_profiles(|| !request.is_cancelled())
                    .ok_or(HostRequestError::Disconnected)
            }
        } else if matches!(action, ControllerAction::SessionSelection) {
            Ok(if self.view == View::Session {
                self.studio.mcp_selection(&workspace.session)
            } else {
                json!({"kind":"none","track":null,"scene":null})
            })
        } else if let ControllerAction::Focus { port, direction } = action {
            if port.as_deref().is_some_and(|port| {
                (grants.physical_uid() != Some(port)
                    || self.midi_monitor.mcp_input(&workspace.session).as_deref() != Some(port))
                    && !self.midi_monitor.has_test_port(port)
            }) {
                Err(HostRequestError::Unavailable)
            } else {
                let mut focus = self.device_editor.controller_focus(
                    &workspace.session,
                    workspace.selected_track(),
                    *direction,
                );
                self.midi_monitor.describe_focus(
                    port.as_deref(),
                    grants.physical_uid().is_some(),
                    &workspace.session,
                    &crate::midi_monitor::focused_knobs(&self.device_editor, workspace),
                    &mut focus,
                );
                Ok(focus)
            }
        } else {
            let extra_ports = grants.performance.shared_ports();
            let extra_activity = grants.performance.activities();
            let physical_uid = grants.physical_uid().map(str::to_owned);
            let allow_profile_changes = grants.change;
            let share_gamepad = grants.gamepad;
            let workspace = self.workspace.as_mut().unwrap();
            let session = &mut workspace.session;
            let mut pending_commands = None;
            let mut response = self.midi_monitor.mcp_with_scope(
                action,
                session,
                McpScope {
                    approved_input: physical_uid.as_deref(),
                    allow_profile_changes,
                    extra_ports: &extra_ports,
                    extra_activity: &extra_activity,
                    share_gamepad,
                    include_song: true,
                },
                |commands| {
                    if strata_busy {
                        return Err(HostRequestError::Unavailable);
                    }
                    pending_commands = Some(commands);
                    Ok(())
                },
            );
            if response.is_ok()
                && let Some(commands) = pending_commands
            {
                match session.apply(stamp, &commands) {
                    Ok(new_stamp) => {
                        stamp = new_stamp;
                        song_changed = true;
                    }
                    Err(_) => response = Err(HostRequestError::Failed),
                }
            }
            let grants = &mut self.mcp.host.controllers;
            response.map(|mut response| {
                if grants.port_names {
                    self.midi_monitor.name_ports(
                        action,
                        &self.workspace.as_ref().unwrap().session,
                        grants.physical_uid(),
                        self.settings.current.midi_devices(),
                        &mut response,
                    );
                }
                grants
                    .performance
                    .append(action, &mut response, &self.mcp.host.midi);
                response
            })
        };
        if song_changed {
            self.revision_changed(ctx);
            request.finish_at(result.map(HostOutcome::Controller), stamp);
        } else {
            request.finish(result.map(HostOutcome::Controller), stamp);
        }
    }
}
