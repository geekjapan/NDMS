// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_session::{Command, ProjectSession, TrackId};

pub(crate) mod cue_learn;
pub(crate) mod tool_learn;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod gamepad;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod hosted;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mapping;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod session_launch;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use controller::*;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod controller;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mcp;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod profiles;

#[derive(Default)]
pub(crate) struct GamepadActivity {
    pub buttons: std::collections::BTreeMap<(ndms_io::gamepad::PadId, i32), String>,
    pub axes: std::collections::BTreeMap<ndms_io::gamepad::PadId, String>,
}

#[derive(Default)]
pub struct Monitor {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller: Controller,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    simulated: std::collections::BTreeMap<String, Controller>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    profile_files: profiles::ProfileFiles,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    profiles: profiles::Catalog,
}

impl Monitor {
    pub(crate) fn end_automation_pass(&mut self) {
        // A delayed pre-stop CC must not become a second, manual edit after Stop.
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.controller.advance_cutoff();
    }

    pub fn load(_storage: Option<&dyn eframe::Storage>) -> Self {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return Self {
            controller: Controller::load(_storage),
            ..Self::default()
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Self::default()
    }

    pub fn save(&self, _storage: &mut dyn eframe::Storage) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.controller.save(_storage);
    }

    pub(crate) fn project_saved(&mut self, _session: &ProjectSession) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.controller.project_saved(_session);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn invalidate_device_locations(&mut self, session: &ProjectSession) {
        self.controller
            .preferences
            .invalidate_device_locations(session);
    }

    pub(crate) fn show_mappings(
        &mut self,
        ui: &mut eframe::egui::Ui,
        session: &ProjectSession,
        selected: Option<TrackId>,
    ) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.controller.sync_project(Some(session));
            eframe::egui::ScrollArea::vertical()
                .id_salt("browser-midi-map")
                .show(ui, |ui| {
                    self.controller.mapping_ui(ui, Some(session), selected);
                    self.controller.session_mapping_ui(ui, Some(session));
                });
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = (session, selected);
            ui.label("MIDI Learn is unavailable on this platform.");
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn show(
        &mut self,
        ui: &mut eframe::egui::Ui,
        inventory: &ndms_io::MidiInventory,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
    ) {
        self.controller.show(ui, inventory, session, selected);
        self.controller.rematch_profile(&self.profiles);
        ui.collapsing("Controller profiles", |ui| {
            let mut picked = None;
            ui.horizontal_wrapped(|ui| {
                if ui.button("Choose profile JSON files…").clicked() {
                    picked = rfd::FileDialog::new()
                        .set_title("Choose controller profile files")
                        .add_filter("Controller profiles", &["json"])
                        .pick_files();
                }
                if self.profile_files.count() > 0 {
                    if ui.button("Reload profiles").clicked() {
                        self.reload_profiles(|| true);
                    }
                    if ui.button("Clear selected files").clicked() {
                        picked = Some(Vec::new());
                    }
                    ui.label(format!("{} selected", self.profile_files.count()));
                }
            });
            if let Some(paths) = picked {
                self.select_profile_files(paths);
            }
            if self.controller.input_connected() {
                self.profiles
                    .show_assignment(ui, &mut self.controller.profile);
                self.controller.rematch_profile(&self.profiles);
            }
            for warning in &self.profiles.warnings {
                ui.label(warning);
            }
        });
        for (name, controller) in &mut self.simulated {
            ui.collapsing(format!("Test controller · {name}"), |ui| {
                self.profiles.show_assignment(ui, &mut controller.profile);
                controller.rematch_profile(&self.profiles);
                controller.mapping_ui(ui, session, selected);
            });
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn select_profile_files(&mut self, files: Vec<std::path::PathBuf>) {
        self.profile_files.select(files);
        self.reload_profiles(|| true);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn profile_scope(&self) -> Option<u64> {
        self.profile_files.scope()
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn reload_profiles(
        &mut self,
        still_approved: impl FnOnce() -> bool,
    ) -> Option<serde_json::Value> {
        let profiles = profiles::Catalog::load(&self.profile_files);
        if !still_approved() {
            return None;
        }
        self.controller.rematch_profile(&profiles);
        for controller in self.simulated.values_mut() {
            controller.rematch_profile(&profiles);
        }
        let response = profiles.response();
        self.profiles = profiles;
        Some(response)
    }

    pub(crate) fn prepare_tool_learn(&self, ctx: &Context, target: Option<tool_learn::Pick>) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let target = target.filter(|_| self.controller.learn_input_available());
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        let target = target.filter(|_| false);
        tool_learn::prepare(ctx, target);
    }

    pub(crate) fn prepare_hosted_card(
        &mut self,
        _ctx: &Context,
        _session: Option<&ProjectSession>,
    ) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.controller.sync_project(_session);
            hosted::prepare_card(_ctx, self.controller.card_controls(_session));
            cue_learn::prepare(
                _ctx,
                _session
                    .filter(|_| self.controller.learn_input_available())
                    .map(ProjectSession::stamp),
            );
            session_launch::prepare(
                _ctx,
                self.controller.learn_session && self.controller.learn_input_available(),
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn map_gamepads(
        &mut self,
        ctx: &Context,
        poll: &ndms_io::gamepad::Poll,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
        (editing, writing_parameters, receiving, recording): (
            bool,
            bool,
            bool,
            &[ndms_session::LaunchTarget],
        ),
        editor: &mut crate::devices_editor::DeviceEditor,
    ) -> (
        GamepadActivity,
        Vec<Command>,
        Vec<session_launch::Edge>,
        Vec<tool_learn::Trigger>,
    ) {
        if poll.devices.is_empty() && poll.events.is_empty() && !self.controller.has_gamepad_state()
        {
            return (
                GamepadActivity::default(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            );
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        let surface = session
            .filter(|_| editing)
            .and_then(|session| editor.hosted_midi_surface(session));
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let surface: Option<hosted::Surface<'_>> = None;
        self.controller.drop_stale_tool_learn(ctx);
        let (activity, mut edits) = self.controller.gamepad_frame(
            poll,
            gamepad::Routing {
                session,
                selected,
                surface: surface.as_ref(),
                editing,
                writing_parameters,
                receiving,
            },
            recording,
        );
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if editing
            && !edits.hosted.is_empty()
            && let Some(session) = session
        {
            editor.stage_hosted_midi(
                ctx,
                session,
                std::mem::take(&mut edits.hosted).into_values().collect(),
            );
        }
        let launches = std::mem::take(&mut edits.launches);
        let tools = std::mem::take(&mut edits.tools);
        edits.read_latches(ctx, session);
        (activity, edits.commands_for(session), launches, tools)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn poll_hosted(
        &mut self,
        ctx: &Context,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
        (enabled, writing_parameters, recording): (bool, bool, &[ndms_session::LaunchTarget]),
        _editor: &mut crate::devices_editor::DeviceEditor,
        mut incoming: impl FnMut(bool, u8, u8, u8),
    ) -> (
        Vec<Command>,
        Vec<session_launch::Edge>,
        Vec<tool_learn::Trigger>,
    ) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        {
            let surface = session
                .filter(|_| enabled)
                .and_then(|session| _editor.hosted_midi_surface(session));
            let (mut commands, edits, launches, tools) = self.controller.poll_with_hosted(
                ctx,
                (session, selected),
                (enabled, writing_parameters),
                (surface.as_ref(), hosted::take_intent(ctx)),
                &mut incoming,
                Some(recording),
            );
            if let Some(session) = session.filter(|_| enabled) {
                _editor.stage_hosted_midi(ctx, session, edits);
            }
            for controller in self.simulated.values_mut() {
                commands.extend(
                    controller
                        .poll_with_hosted(
                            ctx,
                            (session, selected),
                            (enabled, writing_parameters),
                            (None, None),
                            &mut |_, _, _, _| {},
                            None,
                        )
                        .0,
                );
            }
            (commands, launches, tools)
        }
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        {
            let (commands, _, launches, tools) = self.controller.poll_with_hosted(
                ctx,
                (session, selected),
                (enabled, writing_parameters),
                (None, None),
                &mut incoming,
                Some(recording),
            );
            (commands, launches, tools)
        }
    }

    #[cfg(any(
        test,
        not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))
    ))]
    pub fn poll(
        &mut self,
        _ctx: &Context,
        _session: Option<&ProjectSession>,
        _selected: Option<TrackId>,
        _enabled: bool,
        mut _incoming: impl FnMut(bool, u8, u8, u8),
    ) -> Vec<Command> {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            let mut commands =
                self.controller
                    .poll(_ctx, _session, _selected, _enabled, &mut _incoming);
            // A remote simulation must not trigger a locally approved listener.
            for controller in self.simulated.values_mut() {
                commands.extend(controller.poll(
                    _ctx,
                    _session,
                    _selected,
                    _enabled,
                    &mut |_, _, _, _| {},
                ));
            }
            commands
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Vec::new()
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn listeners_receive_enabled_controller_input_and_ignore_simulators() {
    let ctx = Context::default();
    let session = ProjectSession::new(ndms_project::ProjectDocument::new());
    let mut monitor = Monitor::default();
    let packets = || {
        let mut test = TestPort::default();
        test.queued
            .extend([[0x9f, 60, 95], [0x8f, 60, 42], [0xb0, 7, 41]]);
        test
    };
    monitor.controller.test = Some(packets());
    monitor.poll(&ctx, Some(&session), None, false, |_, _, _, _| {
        panic!("disabled")
    });
    monitor.controller.test = Some(packets());
    let simulated = monitor.simulated.entry("example".into()).or_default();
    simulated.test = Some(packets());
    let mut messages = Vec::new();
    monitor.poll(&ctx, Some(&session), None, true, |n, c, k, v| {
        messages.push((n, c, k, v))
    });
    assert_eq!(
        messages,
        [(true, 15, 60, 95), (true, 15, 60, 0), (false, 0, 7, 41)]
    );
}
