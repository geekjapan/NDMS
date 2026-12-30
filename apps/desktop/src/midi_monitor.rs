// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use eframe::egui::{Context, Key, Modifiers, Popup, Response, SetOpenCommand, Ui};
use ndms_session::{Command, ControllerTarget, ProjectSession, TrackId};

pub(crate) mod card_learn;
pub(crate) mod cue_learn;
pub(crate) mod ports;
pub(crate) mod tool_learn;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod gamepad;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod hosted;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mapping;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod marks;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod session_launch;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use controller::*;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod controller;

/// One parameter of a built-in device type, for its place on the controller's knob pages.
pub(crate) struct PageParameter<'a> {
    pub session: &'a ProjectSession,
    /// The device whose pages the knobs may show now. Rack children have none.
    pub device: Option<ndms_session::DeviceId>,
    pub stage: ndms_session::DeviceKind,
    pub node: &'a serde_json::Value,
    pub index: usize,
}

pub(crate) fn has_knob_menu(_ui: &eframe::egui::Ui, _parameter: &PageParameter<'_>) -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    return controller::has_knob_menu(_ui, _parameter);
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    false
}

pub(crate) fn knob_menu(_ui: &mut eframe::egui::Ui, _parameter: &PageParameter<'_>) {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller::knob_menu(_ui, _parameter);
}

pub(crate) fn controller_menu(
    _ui: &mut eframe::egui::Ui,
    _control: &crate::control_automation::Control<'_>,
) {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller::controller_menu(_ui, _control);
}

/// The Controller submenu of a control that already has a menu.
pub(crate) fn target_item(_ui: &mut Ui, _target: ControllerTarget) {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller::target_item(_ui, _target);
}

/// The Controller menu of a control without one (ControllerContextMenu.cs 43-68).
pub(crate) fn target_menu(_response: &Response, _target: ControllerTarget) {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller::target_menu(_response, _target);
}

/// A menu that opens on a right-click, or on Shift+F10 while the control has the focus.
fn context_menu(response: &Response, contents: impl FnOnce(&mut Ui)) {
    let mut popup = Popup::context_menu(response);
    if response.enabled()
        && response.has_focus()
        && response
            .ctx
            .input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::F10))
    {
        popup = popup.open_memory(SetOpenCommand::Bool(true));
    }
    popup.show(contents);
}
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mcp;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) use mcp::{ControllerInputScope, InputActivity, McpScope, ScriptControllerSnapshot};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod minilab;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod profiles;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) mod rack_learn;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod remote_focus;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod surface;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) use controller::{EditedPages, page_menu};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) use surface::DeviceKnob;

/// The name and the parameter of each knob on a page that the musician arranged.
pub(crate) type EditedPage = (Option<String>, Vec<Option<usize>>);

/// Without controllers nobody arranges device pages.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
#[derive(Clone, Default, PartialEq)]
pub(crate) struct EditedPages;

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
impl EditedPages {
    pub(crate) fn of(
        &self,
        _session: &ProjectSession,
        _device: ndms_session::DeviceId,
        _params: &[(usize, String)],
    ) -> Option<Vec<EditedPage>> {
        None
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const COMPANION_STORAGE: (&str, &str) = (
    "midi-minilab-companion-mappings",
    "midi-minilab-companion-profile",
);

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn inventory_without_output(
    inventory: &ndms_io::MidiInventory,
    reserved: Option<i32>,
) -> std::borrow::Cow<'_, ndms_io::MidiInventory> {
    let Some(reserved) = reserved else {
        return std::borrow::Cow::Borrowed(inventory);
    };
    let mut available = inventory.clone();
    available.outputs.retain(|port| port.id != reserved);
    std::borrow::Cow::Owned(available)
}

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
    companion: Controller,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pending_other_port: bool,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    paired_main: Option<mapping::Port>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    simulated: std::collections::BTreeMap<String, Controller>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    profile_files: profiles::ProfileFiles,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    profiles: profiles::Catalog,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    profile_folder: Option<std::path::PathBuf>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    profile_overrides: profiles::Overrides,
}

impl Monitor {
    /// The device pages arranged on this computer. A phone shows the same ones.
    pub(crate) fn edited_pages(&self) -> EditedPages {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return self.controller.edited_pages();
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        EditedPages
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) const PACKET_LIMIT: usize = controller::PACKET_LIMIT;

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn hardware_surface_meters(&self) -> bool {
        self.controller.surface_feedback_enabled() || self.companion.surface_feedback_enabled()
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn take_profile_action(&mut self) -> Option<(profiles::ProfileAction, u64, bool)> {
        self.controller
            .profile_action
            .take()
            .map(|(action, timestamp)| (action, timestamp, false))
            .or_else(|| {
                self.companion
                    .profile_action
                    .take()
                    .map(|(action, timestamp)| (action, timestamp, true))
            })
    }

    pub(crate) fn take_reveal_mappings(&mut self) -> bool {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return std::mem::take(&mut self.controller.reveal_mappings);
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        false
    }

    pub(crate) fn end_automation_pass(&mut self) {
        // A delayed pre-stop CC must not become a second, manual edit after Stop.
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.controller.advance_cutoff();
            self.companion.advance_cutoff();
        }
    }

    pub fn load(
        _storage: Option<&dyn eframe::Storage>,
        _state_root: Option<&std::path::Path>,
    ) -> Self {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            let mut monitor = Self {
                controller: Controller::load(_storage),
                companion: Controller::load_at(_storage, COMPANION_STORAGE.0, COMPANION_STORAGE.1),
                profile_folder: _state_root.map(|root| root.join("controllers")),
                profile_overrides: profiles::Overrides::load(_storage),
                profile_files: profiles::ProfileFiles::load_learned(_storage),
                ..Self::default()
            };
            monitor.reload_local_profiles();
            monitor
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Self::default()
    }

    pub(crate) fn save_pending_profile(&mut self, _storage: &mut dyn eframe::Storage) -> bool {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        if std::mem::take(&mut self.controller.profile_save_pending)
            | std::mem::take(&mut self.companion.profile_save_pending)
        {
            self.save(_storage);
            return true;
        }
        false
    }

    pub fn save(&self, _storage: &mut dyn eframe::Storage) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.controller.save(_storage);
            self.profile_overrides.save(_storage);
            self.profile_files.save_learned(_storage);
            self.companion
                .save_at(_storage, COMPANION_STORAGE.0, COMPANION_STORAGE.1);
        }
    }

    pub(crate) fn cancel_profile_setup(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.controller.cancel_profile_setup();
    }

    pub(crate) fn project_saved(&mut self, _session: &ProjectSession) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            self.controller.project_saved(_session);
            self.companion.project_saved(_session);
        }
    }

    pub(crate) fn invalidate_device_locations(&mut self, session: &ProjectSession) {
        self.controller
            .preferences
            .invalidate_device_locations(session);
        self.companion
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
            ui.label(loc("MIDI Learn is unavailable on this platform."));
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub fn show(
        &mut self,
        ui: &mut eframe::egui::Ui,
        inventory: &ndms_io::MidiInventory,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
        capture_active: bool,
    ) {
        let reserved = self.companion.refresh_feedback_destination(inventory);
        let primary_inventory = inventory_without_output(inventory, reserved);
        self.controller
            .show(ui, primary_inventory.as_ref(), session, selected);
        self.refresh_controller_profile(&primary_inventory.as_ref().inputs);
        ui.collapsing(loc("Controller profiles"), |ui| {
            self.show_profiles(ui, capture_active);
        });
        self.controller.refresh_minilab_pair(inventory);
        self.show_minilab_companion(ui, inventory, session, selected);
        for (name, controller) in &mut self.simulated {
            ui.collapsing(format!("Test controller · {name}"), |ui| {
                self.profiles
                    .show_assignment(ui, &mut controller.profile, None);
                controller.rematch_profile(&self.profiles);
                controller.mapping_ui(ui, session, selected);
            });
        }
    }

    /// The controllers on the MIDI page of Settings (PreferencesWindow.Controllers.cs 24-141).
    /// NDMS drives one controller, and only after the user connects it.
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn show_settings(
        &mut self,
        ui: &mut eframe::egui::Ui,
        inventory: &ndms_io::MidiInventory,
        session: Option<&ProjectSession>,
        capture_active: bool,
    ) {
        let reserved = self.companion.refresh_feedback_destination(inventory);
        let primary_inventory = inventory_without_output(inventory, reserved);
        self.controller
            .show_connection(ui, primary_inventory.as_ref(), session);
        self.refresh_controller_profile(&primary_inventory.as_ref().inputs);
        self.show_profiles(ui, capture_active);
        self.controller.refresh_minilab_pair(inventory);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn show_profiles(&mut self, ui: &mut eframe::egui::Ui, capture_active: bool) {
        let mut picked = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button(loc("Choose profile JSON files…")).clicked() {
                picked = crate::chooser::FileDialog::new()
                    .set_title("Choose controller profile files")
                    .add_filter("Controller profiles", &["json"])
                    .pick_files();
            }
            if (self.profile_folder.is_some() || self.profile_files.count() > 0)
                && ui.button(loc("Reload profiles")).clicked()
            {
                self.reload_local_profiles();
            }
            if let Some(folder) = &self.profile_folder
                && ui.button(loc("Open profiles folder")).clicked()
            {
                self.controller.error = std::fs::create_dir_all(folder)
                    .map_err(|error| error.to_string())
                    .and_then(|()| crate::file_reveal::reveal_folder(folder))
                    .err();
            }
            if self.profile_files.count() > 0 {
                if ui.button(loc("Clear selected files")).clicked() {
                    picked = Some(Vec::new());
                }
                ui.label(format!("{} selected", self.profile_files.count()));
            }
        });
        if let Some(paths) = picked {
            self.select_profile_files(paths);
        }
        if let Some(folder) = &self.profile_folder {
            ui.label(format!("User profiles folder: {}", folder.display()));
        }
        if self.controller.input_connected() {
            self.controller.show_profile(ui, &self.profiles);
            self.show_profile_editor(ui, capture_active, |port| {
                ndms_io::inventory()
                    .is_ok_and(|inventory| controller::unique_profile_port(port, &inventory.inputs))
            });
        }
        for warning in &self.profiles.warnings {
            ui.label(warning);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn refresh_controller_profile(&mut self, inputs: &[ndms_io::MidiPortInfo]) {
        let verified = self.controller.verified_profile_port.is_some();
        self.controller.verify_profile_port(inputs);
        if verified && self.controller.verified_profile_port.is_none() {
            self.controller.connection_revision += 1;
            self.sync_script_learn(None);
            self.revoke_remote_learn();
        }
        self.controller.rematch_profile(&self.profiles);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn show_profile_editor(
        &mut self,
        ui: &mut eframe::egui::Ui,
        capture_active: bool,
        verify_port: impl FnOnce(&mapping::Port) -> bool,
    ) {
        if self.controller.show_profile_editor(
            ui,
            &self.profiles,
            &mut self.profile_files,
            &mut self.profile_overrides,
            capture_active,
            verify_port,
        ) {
            self.controller.profile_save_pending = true;
            self.reload_profiles(|| true);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn show_minilab_companion(
        &mut self,
        ui: &mut eframe::egui::Ui,
        inventory: &ndms_io::MidiInventory,
        session: Option<&ProjectSession>,
        selected: Option<TrackId>,
    ) {
        self.companion.companion_input = true;
        let candidate = self
            .controller
            .preferences
            .source
            .as_ref()
            .and_then(|main| {
                let matching = self.controller.profile.active.as_ref()?;
                (matching.id == profiles::MINILAB_MAIN)
                    .then(|| profiles::paired_minilab(main, &inventory.inputs))
                    .flatten()
            });
        if self.companion.input_connected() && self.companion.preferences.source != candidate {
            self.companion.disconnect();
        }
        let Some(candidate) = candidate else {
            self.paired_main = None;
            return;
        };
        self.paired_main
            .clone_from(&self.controller.preferences.source);
        let primary_destination = self
            .controller
            .preferences
            .destination
            .as_ref()
            .map(|port| port.id);
        let mut available = inventory_without_output(inventory, primary_destination).into_owned();
        available.inputs = vec![ndms_io::MidiPortInfo {
            id: candidate.id,
            name: candidate.name,
        }];
        ui.collapsing(loc("MiniLab 3 transport port"), |ui| {
            ui.push_id("minilab-companion", |ui| {
                self.companion.show(ui, &available, session, selected);
                self.companion.rematch_profile(&self.profiles);
            });
        });
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn update_minilab_pair(&mut self) {
        self.companion.suppress_mirrored_faders = self.companion.input_connected()
            && self
                .companion
                .profile
                .active
                .as_ref()
                .is_some_and(|profile| profile.id == profiles::MINILAB_MCU)
            && self.controller.input_connected()
            && !self.controller.listening_paused
            && self.controller.preferences.source == self.paired_main
            && self
                .controller
                .profile
                .active
                .as_ref()
                .is_some_and(|profile| profile.id == profiles::MINILAB_MAIN);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn select_profile_files(&mut self, files: Vec<std::path::PathBuf>) {
        self.profile_files.select(files);
        self.reload_profiles(|| true);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn profile_scope(&self) -> Option<u64> {
        if self.controller.input_connected() && self.controller.verified_profile_port.is_none() {
            return None;
        }
        self.profile_files.scope()
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn reload_local_profiles(&mut self) {
        if let Some(folder) = &self.profile_folder {
            self.profile_files.reload_managed(folder);
        }
        self.reload_profiles(|| true);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn reload_profiles(
        &mut self,
        still_approved: impl FnOnce() -> bool,
    ) -> Option<serde_json::Value> {
        let mut profiles = profiles::Catalog::load(&self.profile_files);
        profiles.apply_assignments(&self.profile_overrides);
        if !still_approved() {
            return None;
        }
        self.controller.profile_configuration_changed();
        self.controller.rematch_profile(&profiles);
        self.companion.rematch_profile(&profiles);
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
            self.controller.prepare_midi_cards(_ctx, _session);
            hosted::prepare_card(_ctx, self.controller.card_controls(_session));
            rack_learn::prepare(
                _ctx,
                _session.and_then(|_| self.controller.rack_learn_mode()),
            );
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
        let surfaces = session
            .filter(|_| editing || writing_parameters)
            .and_then(|session| editor.hosted_midi_surfaces(session));
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let surfaces: Option<hosted::Surfaces<'_>> = None;
        self.controller.drop_stale_tool_learn(ctx);
        let (activity, mut edits) = self.controller.gamepad_frame(
            poll,
            gamepad::Routing {
                session,
                selected,
                surface: surfaces.as_ref(),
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
        if (editing || writing_parameters)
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
    pub(crate) fn set_tools_enabled(&mut self, enabled: bool) {
        self.controller.tools_enabled = enabled;
        self.companion.tools_enabled = enabled;
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn poll_hosted(
        &mut self,
        ctx: &Context,
        (session, selected): (Option<&ProjectSession>, Option<TrackId>),
        (enabled, writing_parameters, recording, budget): (
            bool,
            bool,
            &[ndms_session::LaunchTarget],
            &mut usize,
        ),
        profile_actions_enabled: bool,
        _editor: &mut crate::devices_editor::DeviceEditor,
        mut incoming: impl FnMut(bool, u8, u8, u8),
    ) -> (
        Vec<mapping::ControlEdit>,
        Vec<session_launch::Edge>,
        Vec<tool_learn::Trigger>,
    ) {
        self.controller.profile_actions_enabled = profile_actions_enabled;
        self.companion.profile_actions_enabled = profile_actions_enabled;
        self.companion.companion_input = true;
        self.companion.share_pages(&self.controller);
        for controller in self.simulated.values_mut() {
            controller.share_pages(&self.controller);
        }
        self.update_minilab_pair();
        use ndms_io::MidiInputPoll::{Empty, Event};

        let (primary, companion) = if *budget == 0 {
            (Empty, Empty)
        } else {
            (self.controller.input_head(), self.companion.input_head())
        };
        // Keep FIFO order inside a port. A status at the head has no timestamp.
        let companion_first = match (primary, companion) {
            (_, Empty) => false,
            (Empty, _) => true,
            (Event(primary), Event(companion)) => companion.host_time < primary.host_time,
            (Event(_), _) => true,
            _ => false,
        };
        let other = if companion_first { primary } else { companion };
        self.pending_other_port = other != Empty;
        let peer = match other {
            Event(packet) => Some(PeerPacket {
                timestamp: packet.host_time,
                companion: !companion_first,
            }),
            _ => None,
        };

        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        let (editor_surface, surfaces) = session
            .filter(|_| enabled || writing_parameters)
            .map_or_else(Default::default, |session| {
                (
                    _editor.hosted_midi_surface(session),
                    _editor.hosted_midi_surfaces(session),
                )
            });
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let surfaces: Option<hosted::Surfaces<'_>> = None;

        let (mut commands, mut edits, mut launches, mut tools) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (owner, selected_port, head) in [
            (&mut self.controller, !companion_first, primary),
            (&mut self.companion, companion_first, companion),
        ] {
            if !selected_port && head != Empty {
                continue;
            }
            let mut idle_budget = 0;
            let budget = if selected_port {
                &mut *budget
            } else {
                &mut idle_budget
            };
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            owner.set_device_knobs(
                session
                    .zip(selected)
                    .filter(|_| owner.needs_device_knobs())
                    .map_or_else(Vec::new, |(session, track)| {
                        _editor.hardware_knobs(session, track, editor_surface.as_ref())
                    }),
            );
            let intent = (!owner.companion_input)
                .then(|| hosted::take_intent(ctx))
                .flatten();
            let (next_commands, next_edits, next_launches, next_tools) = owner.poll_edits(
                ctx,
                (session, selected),
                (enabled, writing_parameters),
                (surfaces.as_ref(), intent),
                &mut |note, channel, number, value| {
                    if !companion_first {
                        incoming(note, channel, number, value);
                    }
                },
                Some((recording, budget, peer.filter(|_| selected_port))),
            );
            if owner.take_identity_change() {
                owner.rematch_profile(&self.profiles);
            }
            commands.extend(next_commands);
            edits.extend(next_edits);
            launches.extend(next_launches);
            tools.extend(next_tools);
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        {
            if let Some(session) = session.filter(|_| enabled || writing_parameters) {
                _editor.stage_hosted_midi(ctx, session, edits);
            }
            if (!self.pending_other_port || *budget == 0)
                && self.controller.profile_action.is_none()
                && self.companion.profile_action.is_none()
            {
                for controller in self.simulated.values_mut() {
                    let knobs = session
                        .zip(selected)
                        .filter(|_| controller.needs_device_knobs())
                        .map_or_else(Vec::new, |(session, track)| {
                            _editor.hardware_knobs(session, track, None)
                        });
                    controller.set_device_knobs(knobs);
                    commands.extend(
                        controller
                            .poll_edits(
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
            }
        }
        (commands, launches, tools)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn finish_profile_ui(&mut self, ctx: &Context) {
        self.controller.finish_profile_ui(ctx);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn show_page_editor(
        &mut self,
        ctx: &Context,
        session: Option<&ProjectSession>,
        language: &crate::settings::Translation,
    ) {
        self.controller.show_page_editor(ctx, session, language);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn pending_other_port(&self) -> bool {
        self.pending_other_port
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

/// Every control that the knobs could reach on the selected track's focused device.
pub(crate) fn focused_knobs(
    editor: &crate::devices_editor::DeviceEditor,
    workspace: &crate::Workspace,
) -> Vec<DeviceKnob> {
    let Some(track) = workspace.selected_track() else {
        return Vec::new();
    };
    #[cfg(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))]
    let hosted = editor.hosted_midi_surface(&workspace.session);
    #[cfg(not(any(
        target_os = "macos",
        all(
            any(windows, target_os = "linux"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )))]
    let hosted = None;
    editor.hardware_knobs(&workspace.session, track, hosted.as_ref())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
impl crate::Desktop {
    pub(crate) fn dispatch_hardware_controller_commands(
        &mut self,
        commands: Vec<mapping::ControlEdit>,
        ctx: &Context,
    ) {
        let mut ordinary = Vec::new();
        let mut latest = [[None; 9]; 2];
        for mapping::ControlEdit {
            command,
            gesture,
            companion,
        } in commands
        {
            let Some(gesture) = gesture else {
                ordinary.push(command);
                continue;
            };
            let movement = &mut latest[usize::from(companion)][gesture.strip];
            let previous = movement
                .and_then(|(touch, stamp)| (touch == gesture.touch).then_some(stamp))
                .or(gesture.previous);
            if !ordinary.is_empty() {
                self.dispatch(
                    crate::Action::ControllerCommands(std::mem::take(&mut ordinary)),
                    ctx,
                );
            }
            let Some(stamp) = self
                .workspace
                .as_ref()
                .map(|workspace| workspace.session.stamp())
            else {
                return;
            };
            self.follow_controller(std::slice::from_ref(&command), ctx);
            if self.sample_hardware_fader(stamp, &command) {
                continue;
            }

            let mut committed = None;
            self.edit(ctx, |session| {
                let after = session.apply_manual_fader(stamp, &command, previous)?;
                committed = (after != stamp).then_some(after);
                Ok(after)
            });
            if let Some(stamp) = committed {
                *movement = Some((gesture.touch, stamp));
                let owner = if companion {
                    &mut self.midi_monitor.companion
                } else {
                    &mut self.midi_monitor.controller
                };
                owner.surface.committed(gesture, stamp);
            }
        }
        if !ordinary.is_empty() {
            self.dispatch(crate::Action::ControllerCommands(ordinary), ctx);
        }
    }

    pub(crate) fn release_inactive_hardware_faders(&mut self, ctx: &Context) {
        let inactive = self
            .hardware_fader_targets()
            .into_iter()
            .filter(|&target| {
                // A knob of a plug-in ends its own touch.
                !matches!(target, ndms_session::AutomationTarget::HostedDevice { .. })
                    && !self.midi_monitor.controller.surface.active_touch(target)
                    && !self.midi_monitor.companion.surface.active_touch(target)
            })
            .collect::<Vec<_>>();
        for target in inactive {
            self.release_hardware_fader(target, ctx);
        }
        if let Some(workspace) = &mut self.workspace {
            let monitor = &self.midi_monitor;
            workspace.session.finish_manual_faders(|target, stamp| {
                monitor.controller.surface.holds_movement(target, stamp)
                    || monitor.companion.surface.holds_movement(target, stamp)
            });
        }
    }

    pub(crate) fn sync_hardware_surface_tracks(&mut self) {
        let transport = profiles::Transport {
            playing: self.playback.playing,
            recording: self.record_button_active(),
        };
        for controller in [
            &mut self.midi_monitor.controller,
            &mut self.midi_monitor.companion,
        ]
        .into_iter()
        .chain(self.midi_monitor.simulated.values_mut())
        {
            controller.transport = transport;
            if controller.profile.protocol().is_some()
                && (controller.input_connected() || controller.test.is_some())
            {
                controller.surface_track_order =
                    self.workspace.as_ref().map_or_else(Vec::new, |workspace| {
                        crate::arrangement::Arrangement::hardware_surface_track_order(
                            &workspace.session,
                            &workspace.song,
                        )
                    });
            }
        }
    }

    pub(crate) fn update_hardware_surface(&mut self, ctx: &Context) {
        let recording = self.record_button_active();
        self.update_minilab_output(ctx, recording);
        for controller in [
            &mut self.midi_monitor.controller,
            &mut self.midi_monitor.companion,
        ]
        .into_iter()
        .chain(
            self.midi_monitor
                .simulated
                .values_mut()
                .filter(|controller| controller.profile.protocol().is_some()),
        ) {
            let knobs = self
                .workspace
                .as_ref()
                .filter(|_| controller.surface_device_mode())
                .map_or_else(Vec::new, |workspace| {
                    focused_knobs(&self.device_editor, workspace)
                });
            let page = controller.device_knob_page(&knobs);
            let readback = self
                .workspace
                .as_ref()
                .filter(|_| controller.surface_feedback_enabled() && !self.exit_approved)
                .map(|workspace| {
                    let meter = &workspace.song.bars;
                    let beat = self.playback.beat.max(0.0);
                    let bar = meter.bar_at_beat(beat);
                    surface::Readback {
                        session: &workspace.session,
                        selected: workspace.selected_track(),
                        playing: self.playback.playing,
                        recording,
                        looping: workspace.session.document().manifest()["transport"]["loopOn"]
                            == true,
                        position: (u64::from(bar), beat - meter.beat_at_bar(bar)),
                        levels: self.playback.mixer_meters(&workspace.session).0,
                        knobs: &page,
                        master_volume: self
                            .playback
                            .mixer_master_controls(&workspace.session)
                            .map(|controls| f64::from(controls[0])),
                    }
                });
            controller.surface_feedback(readback);
        }
        self.midi_monitor.publish_marks(ctx, self);
    }

    fn update_minilab_output(&mut self, ctx: &Context, recording: bool) {
        let readback = self.workspace.as_ref().filter(|_| {
            self.midi_monitor.controller.minilab_feedback_enabled() && !self.exit_approved
        });
        if let Some(workspace) = readback {
            let session = &workspace.session;
            let track = workspace.selected_track();
            let device =
                track.and_then(|track| self.device_editor.hardware_focus_name(session, track));
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            let (editor_surface, hosted) = (
                self.device_editor.hosted_midi_surface(session),
                self.device_editor.hosted_midi_surfaces(session),
            );
            #[cfg(not(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            )))]
            let (editor_surface, hosted) = (None, None);
            let knobs = track.map_or_else(Vec::new, |track| {
                self.device_editor
                    .hardware_knobs(session, track, editor_surface.as_ref())
            });
            self.publish_parameter_latches(ctx);
            let latches = crate::record::parameters::read_latches(ctx, session.stamp());
            self.midi_monitor
                .controller
                .minilab_feedback(Some(minilab::Readback {
                    session,
                    track,
                    device: device.as_ref().map(|(_, name)| name.as_str()),
                    device_id: device.as_ref().map(|(id, _)| *id),
                    knobs: &knobs,
                    hosted: hosted.as_ref(),
                    latches: &latches,
                    playing: self.playback.playing,
                    recording,
                    looping: session.document().manifest()["transport"]["loopOn"] == true,
                }));
        } else {
            self.midi_monitor.controller.minilab_feedback(None);
        }
    }

    pub(crate) fn dispatch_ordered_profile_action(
        &mut self,
        ctx: &Context,
        action: profiles::ProfileAction,
        timestamp: u64,
        companion: bool,
    ) {
        if let profiles::ProfileAction::TouchFader(target, strip) = action {
            let monitor = &mut self.midi_monitor;
            let (owner, peer) = if companion {
                (&mut monitor.companion, &monitor.controller)
            } else {
                (&mut monitor.controller, &monitor.companion)
            };
            if peer.surface.active_touch(target) {
                owner.surface.reject_touch(strip);
                return;
            }
        }
        self.midi_monitor.controller.applying_profile_at = Some(timestamp);
        self.midi_monitor.companion.applying_profile_at = Some(timestamp);
        self.dispatch_profile_action(ctx, action, companion);
        self.midi_monitor.controller.applying_profile_at = None;
        self.midi_monitor.companion.applying_profile_at = None;
    }

    pub(crate) fn step_device(&mut self, ctx: &Context, direction: i8) {
        if let Some(workspace) = &self.workspace {
            self.device_editor.controller_focus(
                &workspace.session,
                workspace.selected_track(),
                Some(direction),
            );
            self.midi_monitor.controller.profile.surface_page = 0;
            self.midi_monitor.controller.profile.reset_pickup();
            ctx.request_repaint();
        }
    }

    pub(crate) fn dispatch_profile_action(
        &mut self,
        ctx: &Context,
        action: profiles::ProfileAction,
        companion: bool,
    ) {
        use crate::{
            Action, View,
            record::RecordingAction,
            studio::{self, SessionSelection},
        };
        use profiles::ProfileAction::*;

        if let Steps(pair, steps) = action {
            if let Some(action) = pair.action(steps) {
                for _ in 0..steps.unsigned_abs() {
                    self.dispatch_profile_action(ctx, action, companion);
                }
            }
            return;
        }
        if let TouchFader(target, _) = action {
            let ndms_session::AutomationTarget::Volume { track } = target else {
                return;
            };
            let Some(workspace) = &self.workspace else {
                return;
            };
            if !self.controller_launch_available()
                || self.hardware_fader_targets().contains(&target)
            {
                return;
            }
            let Some(index) = workspace.session.track_index(track) else {
                return;
            };
            let value = workspace.session.document().manifest()["tracks"][index]["volume"]
                .as_f64()
                .unwrap_or(1.0);
            let stamp = workspace.session.stamp();
            let touched = Command::SetVolume { track, value };
            self.follow_controller(std::slice::from_ref(&touched), ctx);
            if !self.sample_hardware_fader(stamp, &touched) && !self.recording.busy() {
                self.edit(ctx, |session| session.touch_track_volume(stamp, track));
            }
            return;
        }
        if let ReleaseFader(target) = action {
            if !self.midi_monitor.controller.surface.active_touch(target)
                && !self.midi_monitor.companion.surface.active_touch(target)
            {
                self.release_hardware_fader(target, ctx);
            }
            return;
        }

        if !self.controller_launch_available()
            || self.recording.busy() && !action.available_while_recording()
        {
            return;
        }
        let Some(workspace) = &self.workspace else {
            return;
        };
        if let Palette(command) = action {
            self.run_palette_command(command, workspace.session.stamp(), self.palette_host, ctx);
            return;
        }
        if self.view == View::Session {
            self.studio.follow_clip_revision(&workspace.session);
        }
        let position = self.playback.beat;
        let action = match action {
            Play if !self.playback.playing => Action::PlayStop,
            Stop => Action::Stop,
            Record => Action::Recording(RecordingAction::Toggle),
            Loop => Action::PanelCommands(
                workspace.session.stamp(),
                vec![
                    workspace
                        .arrangement
                        .keyboard_loop(&workspace.session, &workspace.song),
                ],
            ),
            Bar(direction) => {
                let meter = &workspace.song.bars;
                let bar = meter.bar_at_beat(position);
                let target = if direction > 0 {
                    bar.saturating_add(1)
                } else if position - meter.beat_at_bar(bar) > 1e-6 {
                    bar
                } else {
                    bar.saturating_sub(1)
                };
                Action::Seek(meter.beat_at_bar(target))
            }
            SelectStrip(track) => Action::SelectTrack(track),
            ArmStrip(track) => {
                let Some(index) = workspace.session.track_index(track) else {
                    return;
                };
                let value =
                    workspace.session.document().manifest()["tracks"][index]["armed"] != true;
                Action::ControllerCommands(vec![Command::SetArmed { track, value }])
            }
            MuteStrip(track) | SoloStrip(track) => {
                let Some(index) = workspace.session.track_index(track) else {
                    return;
                };
                let row = &workspace.session.document().manifest()["tracks"][index];
                let command = if matches!(action, MuteStrip(_)) {
                    Command::SetMute {
                        track,
                        value: row["mute"] != true,
                    }
                } else {
                    Command::SetSolo {
                        track,
                        value: row["solo"] != true,
                    }
                };
                Action::ControllerCommands(vec![command])
            }
            Device(direction) => {
                self.step_device(ctx, direction);
                return;
            }
            Page(direction) => {
                let monitor = &mut self.midi_monitor;
                let sender = if companion {
                    &mut monitor.companion
                } else {
                    &mut monitor.controller
                };
                sender.step_knob_page(direction);
                ctx.request_repaint();
                return;
            }
            SessionTrack(_) | Scene(_) | SurfaceChannel(_) if self.view != View::Session => return,
            SessionTrack(direction) => {
                Action::MoveSession(crate::palette::SessionStep::Track(direction))
            }
            Track(direction) | SurfaceChannel(direction) => {
                let (order, selection) = if self.view == View::Session {
                    (
                        self.studio.controller_track_order(ctx, &workspace.session),
                        self.studio.session_selection(&workspace.session),
                    )
                } else {
                    (
                        workspace
                            .arrangement
                            .controller_track_order(&workspace.session, &workspace.song),
                        None,
                    )
                };
                let (scene, selected) = match selection {
                    Some(SessionSelection::Slot { track, scene }) => (scene, Some(track)),
                    Some(SessionSelection::Scene(_)) if direction < 0 => return,
                    Some(SessionSelection::Scene(scene)) => (scene, None),
                    None => (0, workspace.selected_track()),
                };
                let current = selected
                    .and_then(|track| order.iter().position(|&candidate| candidate == track));
                if self.view == View::Session && current == Some(0) && direction < 0 {
                    self.studio
                        .set_session_selection(&workspace.session, SessionSelection::Scene(scene));
                    ctx.request_repaint();
                    return;
                }
                let target =
                    current.map_or(Some(0), |index| index.checked_add_signed(direction.into()));
                let Some(&track) = target.and_then(|index| order.get(index)) else {
                    return;
                };
                let Some(index) = workspace.session.track_index(track) else {
                    return;
                };
                if matches!(action, Track(_)) {
                    self.midi_monitor.controller.profile.follow_track(index);
                }
                self.dispatch(Action::SelectTrack(track), ctx);
                if let Some(workspace) = self.workspace.as_mut() {
                    workspace.arrangement.reveal_track(track);
                    if self.view == View::Session {
                        self.studio.set_session_selection(
                            &workspace.session,
                            SessionSelection::Slot { track, scene },
                        );
                    }
                }
                ctx.request_repaint();
                return;
            }
            Scene(direction) => {
                Action::MoveSession(crate::palette::SessionStep::Scene(direction.into()))
            }
            Jog(steps) if self.view == View::Session => {
                Action::MoveSession(crate::palette::SessionStep::Scene(steps.clamp(-8, 8)))
            }
            ToggleSlot if self.view == View::Session => {
                self.toggle_profile_session_selection(ctx);
                return;
            }
            Jog(steps) if !self.playback.playing => {
                Action::Seek((position + f64::from(steps) * 0.25).max(0.0))
            }
            LaunchScene if self.view == View::Session => {
                let Some(SessionSelection::Slot { scene, .. } | SessionSelection::Scene(scene)) =
                    self.studio.session_selection(&workspace.session)
                else {
                    return;
                };
                Action::Studio(studio::StudioPlayback::LaunchScene(scene))
            }
            StopTrack if self.view == View::Session => {
                let Some(SessionSelection::Slot { track, .. }) =
                    self.studio.session_selection(&workspace.session)
                else {
                    return;
                };
                Action::Studio(studio::StudioPlayback::StopSlot(track))
            }
            StopAll => Action::Studio(studio::StudioPlayback::StopAll),
            Tempo(direction) => {
                let stamp = workspace.session.stamp();
                let bpm = self
                    .stepped_tempo_bpm(direction)
                    .unwrap_or(workspace.song.base_bpm);
                Action::TempoGesture(stamp, Some(crate::record::tempo::Gesture::Set(bpm)))
            }
            Save => Action::Save,
            Undo => Action::Undo,
            Redo => Action::Redo,
            Metronome => Action::ToggleMetronome,
            TapTempo => Action::TapTempo(ctx.input(|input| input.time)),
            _ => return,
        };
        self.dispatch(action, ctx);
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_open_companion_output_is_excluded_from_primary_choices() {
    let port = |id, name: &str| ndms_io::MidiPortInfo {
        id,
        name: name.into(),
    };
    let inventory = ndms_io::MidiInventory {
        backend: None,
        inputs: vec![port(7, "Main input")],
        outputs: vec![port(7, "Companion out"), port(8, "Main out")],
        error: None,
    };
    let mut monitor = Monitor::default();
    monitor.companion.preferences.destination = Some(mapping::Port::from(&inventory.outputs[0]));

    let reserved = monitor.companion.refresh_feedback_destination(&inventory);
    let available = inventory_without_output(&inventory, reserved);
    assert_eq!(available.outputs.len(), 2);

    let available = inventory_without_output(&inventory, Some(7));
    assert_eq!(available.inputs[0].id, 7);
    assert_eq!(available.outputs.len(), 1);
    assert_eq!(available.outputs[0].id, 8);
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

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_bundled_profiles_map_synthetic_faders_and_release_launchkey() {
    use ndms_mcp::ControllerAction;
    use serde_json::{Value, json};

    let ctx = Context::default();
    let mut monitor = Monitor::default();
    let mut session = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "transport": {"masterVolume": 0.0},
                "tracks": [{"type": 0, "volume": 0.0}]
            }))
            .unwrap(),
    );
    let catalog = monitor
        .mcp(&ControllerAction::Profiles, &session, None)
        .unwrap();
    assert_eq!(catalog["warnings"], json!([]));

    for (port, id, packets, key, expected) in [
        (
            "MiniLab 3 MIDI",
            "arturia.minilab-3",
            vec![[0xb0, 14, 0], [0xb0, 14, 41]],
            "/tracks/0/volume",
            41,
        ),
        (
            "KL Essential 61 mk3 MIDI",
            "arturia.keylab-essential-61-mk3-daw",
            vec![[0xb0, 105, 41], [0xb0, 105, 71]],
            "/tracks/0/volume",
            71,
        ),
        (
            "Launchkey MK3 49 LKMK3 DAW Out",
            "novation.launchkey-mk3",
            vec![[0xbf, 61, 0], [0xbf, 61, 101]],
            "/transport/masterVolume",
            101,
        ),
    ] {
        assert!(
            catalog["profiles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|profile| {
                    profile["id"] == id
                        && profile["origin"] == "shipped"
                        && profile["source"]
                            .as_str()
                            .unwrap()
                            .contains("Nota DAW ea4778c2")
                })
        );
        let uid = format!("test:{port}");
        let inject = ControllerAction::Inject {
            port: port.into(),
            packets,
        };
        assert_eq!(monitor.mcp(&inject, &session, None).unwrap(), uid);
        let list = monitor
            .mcp(&ControllerAction::Controllers, &session, None)
            .unwrap();
        let controller = list
            .as_array()
            .unwrap()
            .iter()
            .find(|info| info["portUid"] == uid)
            .unwrap();
        assert_eq!(controller["profileId"], id);
        assert_eq!(controller["pickup"], true);
        let commands = monitor.poll(&ctx, Some(&session), None, true, |_, _, _, _| {
            panic!("a simulated message reached a physical input listener");
        });
        assert_eq!(commands.len(), 1, "{port}");
        session.apply(session.stamp(), &commands).unwrap();
        let actual = session
            .document()
            .manifest()
            .pointer(key)
            .and_then(Value::as_f64)
            .unwrap();
        assert!(
            (actual - f64::from(expected) / 127.0 * 1.5).abs() < 1e-9,
            "{port}: {actual}"
        );

        let sent = ControllerAction::Sent { port: port.into() };
        if id == "novation.launchkey-mk3" {
            assert_eq!(
                monitor.mcp(&sent, &session, None).unwrap(),
                "9F 0C 7F BF 09 02"
            );
            monitor.poll(&ctx, Some(&session), None, true, |_, _, _, _| {});
            assert_eq!(monitor.mcp(&sent, &session, None).unwrap(), "");
            let set_enabled = |enabled| ControllerAction::SetController {
                uid: uid.clone(),
                profile: None,
                enabled: Some(enabled),
                pickup: None,
            };
            let status = monitor.mcp(&set_enabled(false), &session, None).unwrap();
            assert_eq!(status["stage"], "Matched");
            assert_eq!(status["enabled"], false);
            assert!(monitor.mcp(&inject, &session, None).is_err());
            monitor.poll(&ctx, Some(&session), None, true, |_, _, _, _| {});
            assert_eq!(monitor.mcp(&sent, &session, None).unwrap(), "9F 0C 00");
            monitor.mcp(&set_enabled(true), &session, None).unwrap();
            monitor.poll(&ctx, Some(&session), None, true, |_, _, _, _| {});
            assert_eq!(
                monitor.mcp(&sent, &session, None).unwrap(),
                "9F 0C 7F BF 09 02"
            );
        } else {
            assert_eq!(monitor.mcp(&sent, &session, None).unwrap(), "");
        }
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_bundled_transport_and_jog_respect_edges_and_simulator_scope() {
    use crate::{Desktop, Workspace};
    use ndms_mcp::ControllerAction;
    use profiles::{ProfileAction, Runtime};
    use serde_json::json;

    let catalog = profiles::Catalog::default();
    let mut runtime = Runtime::default();
    let port = "KL Essential 61 mk3 MIDI";
    assert!(runtime.rematch(&catalog, port, true));
    let intent = |runtime: &mut Runtime, cc, value, held| {
        let word = u32::from_be_bytes([0x20, 0xb0, cc, value]);
        let event = ndms_io::MidiEvent::new(0, &[word]).unwrap();
        runtime
            .decode(mapping::Signal::decode(event).unwrap(), held, |_| false)?
            .action()
    };
    assert_eq!(
        intent(&mut runtime, 20, 127, false),
        Some(ProfileAction::Stop)
    );
    assert_eq!(
        intent(&mut runtime, 21, 127, false),
        Some(ProfileAction::Play)
    );
    assert_eq!(intent(&mut runtime, 21, 127, true), None);
    assert_eq!(intent(&mut runtime, 21, 0, true), None);
    assert_eq!(
        intent(&mut runtime, 22, 127, false),
        Some(ProfileAction::Record)
    );
    assert_eq!(
        intent(&mut runtime, 42, 127, false),
        Some(ProfileAction::Undo)
    );
    assert_eq!(
        intent(&mut runtime, 116, 62, false),
        Some(ProfileAction::Jog(-2))
    );
    assert_eq!(intent(&mut runtime, 116, 64, false), None);
    assert_eq!(
        intent(&mut runtime, 117, 127, false),
        Some(ProfileAction::ToggleSlot)
    );
    assert_eq!(intent(&mut runtime, 117, 127, true), None);
    assert_eq!(intent(&mut runtime, 117, 0, true), None);
    assert!(runtime.rematch(&catalog, "MiniLab 3 MIDI", true));
    assert_eq!(
        intent(&mut runtime, 29, 62, false),
        Some(ProfileAction::Track(-1))
    );
    assert_eq!(
        intent(&mut runtime, 29, 65, false),
        Some(ProfileAction::Track(1))
    );

    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.workspace = Some(Workspace::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "sceneCount": 1,
                "tracks": [{"type": 0, "name": "One"}, {"type": 0, "name": "Two"}]
            }))
            .unwrap(),
        &ctx,
        false,
    ));
    // ControlApplier.cs 278-289 winds by the numerator in quarter beats without markers.
    for (numerator, denominator) in [(3, 4), (4, 4), (6, 8), (7, 8)] {
        let workspace = app.workspace.as_mut().unwrap();
        workspace
            .session
            .apply(
                workspace.session.stamp(),
                &[Command::SetTimeSignature {
                    numerator,
                    denominator,
                }],
            )
            .unwrap();
        workspace.refresh();
        let bar = f64::from(numerator);
        app.dispatch(crate::Action::Seek(bar + 1.0), &ctx);
        for (direction, expected) in [(1, 2.0 * bar), (-1, bar), (-1, 0.0)] {
            app.dispatch_profile_action(&ctx, ProfileAction::Bar(direction), false);
            assert_eq!(app.playback.beat, expected, "{numerator}/{denominator}");
        }
    }
    app.dispatch_profile_action(&ctx, ProfileAction::Track(1), false);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), workspace.session.track_id(1));
    app.dispatch_profile_action(&ctx, ProfileAction::Track(-1), false);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), workspace.session.track_id(0));

    let session = &workspace.session;
    let mut monitor = Monitor::default();
    monitor
        .mcp(
            &ControllerAction::Inject {
                port: port.into(),
                packets: vec![[0xb0, 21, 127], [0xb0, 22, 127], [0xb0, 44, 127]],
            },
            session,
            None,
        )
        .unwrap();
    let simulator = monitor.simulated.get_mut(port).unwrap();
    simulator.profile_actions_enabled = true;
    let commands = monitor.poll(&ctx, Some(session), None, true, |_, _, _, _| {});
    assert!(commands.is_empty());
    assert!(monitor.take_profile_action().is_none());
    assert!(monitor.simulated[port].profile_action.is_none());
    assert!(!app.playback.playing);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
fn keylab_for_test(manifest: serde_json::Value) -> (crate::Desktop, Context) {
    use crate::{Desktop, Workspace};
    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.workspace = Some(Workspace::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(manifest)
            .unwrap(),
        &ctx,
        false,
    ));
    let monitor = &mut app.midi_monitor;
    monitor.controller.preferences.source = Some(mapping::Port {
        id: 10,
        name: "KL Essential 61 mk3 MIDI".into(),
    });
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.controller.profile.pickup_choice = Some(false);
    (app, ctx)
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
impl Monitor {
    /// Connect a synthetic port by its name. It stays connected after its packets.
    pub(crate) fn plug_for_test(
        &mut self,
        session: &ProjectSession,
        name: &str,
        packets: &[[u8; 3]],
    ) {
        self.controller.preferences.source = Some(mapping::Port {
            id: 10,
            name: name.into(),
        });
        self.controller.rematch_profile(&self.profiles);
        let now = ndms_io::midi_host_time();
        let packets = packets.iter().map(|&packet| (now, packet));
        self.controller.queue_timed_for_test(session, packets, true);
    }

    /// Connect a port whose knobs are on the device that the editor shows, then play packets.
    pub(crate) fn turn_for_test(
        &mut self,
        ctx: &Context,
        (session, track): (&ProjectSession, TrackId),
        editor: &mut crate::devices_editor::DeviceEditor,
        packets: &[[u8; 3]],
    ) -> Vec<Command> {
        let mut commands = Vec::new();
        for packets in [&[], packets] {
            self.plug_for_test(session, "X-Touch Mini", packets);
            let mut budget = Self::PACKET_LIMIT;
            let (edits, ..) = self.poll_hosted(
                ctx,
                (Some(session), Some(track)),
                (true, false, &[], &mut budget),
                true,
                editor,
                |_, _, _, _| {},
            );
            commands.extend(edits.into_iter().map(|edit| edit.command));
        }
        commands
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
fn poll_keylab_for_test(app: &mut crate::Desktop, ctx: &Context, packets: &[[u8; 3]]) {
    let session = &app.workspace.as_ref().unwrap().session;
    let monitor = &mut app.midi_monitor;
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.controller.queue_physical_for_test(session, packets);
    app.poll_midi_controller(ctx);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_undo_then_fader_in_one_poll() {
    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "tracks": [{"type": 0, "volume": 0.0}]
    }));
    let workspace = app.workspace.as_mut().unwrap();
    let session = &mut workspace.session;
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetVolume {
                track: session.track_id(0).unwrap(),
                value: 0.25,
            }],
        )
        .unwrap();
    workspace.refresh();

    app.midi_monitor
        .controller
        .queue_physical_for_test(&workspace.session, &[[0xb0, 42, 127], [0xb0, 105, 127]]);
    app.poll_midi_controller(&ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 1.5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.0);
    assert!(!session.can_undo());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_steps_across_arrangement_group_and_follows_bank() {
    let mut tracks = vec![serde_json::json!({"type": 0, "volume": 0.0}); 9];
    tracks[0]["groupId"] = serde_json::json!(8);
    tracks[8]["type"] = serde_json::json!(3);
    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "tracks": tracks
    }));
    let workspace = app.workspace.as_mut().unwrap();
    let session = &workspace.session;
    let group = session.track_id(8).unwrap();
    let child = session.track_id(0).unwrap();
    workspace.arrangement.select(session.track_id(7).unwrap());
    app.midi_monitor.controller.queue_physical_for_test(
        session,
        &[
            [0xb0, 45, 127],
            [0xb0, 112, 127],
            [0xb0, 45, 0],
            [0xb0, 45, 127],
        ],
    );
    app.poll_midi_controller(&ctx);

    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), Some(child));
    let tracks = &workspace.session.document().manifest()["tracks"];
    assert_eq!(
        tracks[workspace.session.track_index(group).unwrap()]["volume"],
        1.5
    );
    assert_eq!(tracks[7]["volume"], 0.0);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_keeps_the_packet_limit_across_profile_actions() {
    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "tracks": [{"type": 0, "volume": 0.0}, {"type": 0}]
    }));
    let session = &app.workspace.as_ref().unwrap().session;
    let second = session.track_id(1);
    let mut packets = vec![[0xb0, 1, 0]; Monitor::PACKET_LIMIT - 1];
    packets.extend([[0xb0, 45, 127], [0xb0, 105, 127]]);
    app.midi_monitor
        .controller
        .queue_physical_for_test(session, &packets);

    app.poll_midi_controller(&ctx);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), second);
    assert_eq!(
        workspace.session.document().manifest()["tracks"][0]["volume"],
        0.0
    );

    app.poll_midi_controller(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 1.5);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1022_surface_record_led_tracks_hardware_automation_without_an_armed_track() {
    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "tracks": [{"type": 0, "volume": 0.0}]
    }));
    assert!(!app.record_button_active());
    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 22, 127]]);
    assert!(app.record_button_active());
    assert!(!app.recording.busy());
    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 22, 0], [0xb0, 22, 127]]);
    assert!(!app.record_button_active());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_record_blocks_the_following_fader_during_session_capture() {
    use crate::record::{RecordingAction, RecordingState};

    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "sceneCount": 2, "tracks": [{"type": 0, "volume": 0.0}]
    }));
    let recovery = tempfile::tempdir().unwrap();
    app.recording = RecordingState::with_recovery_root(Some(recovery.path()));
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.stamp();
    app.playback.connect_recording_test_clock(session);
    app.playback.play_recording_test_clock();
    app.recording_action(RecordingAction::ShowSession, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    app.midi_monitor.controller.queue_physical_for_test(
        session,
        &[[0xb0, 22, 127], [0xb0, 105, 127], [0xb0, 20, 127]],
    );
    app.poll_midi_controller(&ctx);

    assert!(app.recording.busy());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), before);
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.0);

    assert!(
        !app.playback.playing,
        "allowed: {}, capture: {}, notice: {:?}",
        app.controller_launch_available(),
        app.recording.session_capture(),
        app.notice.as_ref().map(|notice| &notice.message)
    );
    app.recording_tick(&ctx);
    assert!(!app.recording.session_capture());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f0140_controller_taps_follow_the_windows_own_tap_rule_until_a_take_lands() {
    use crate::record::{RecordingAction, RecordingState};

    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "transport": {"bpm": 120}, "sceneCount": 2,
        "tracks": [{"type": 0, "volume": 0.0}]
    }));
    let recovery = tempfile::tempdir().unwrap();
    app.recording = RecordingState::with_recovery_root(Some(recovery.path()));
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.stamp();
    app.playback.connect_recording_test_clock(session);
    app.playback.play_recording_test_clock();
    app.recording_action(RecordingAction::ShowSession, &ctx);
    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 22, 127]]);
    assert!(app.recording.capturing());
    let tap = |app: &mut crate::Desktop| {
        app.tap_tempo_until = 0.0;
        poll_keylab_for_test(app, &ctx, &[[0xb0, 23, 127], [0xb0, 23, 0]]);
        app.tap_tempo_until > 0.0
    };
    assert_eq!(tap(&mut app), app.can_tap_tempo());
    assert!(app.recording.capturing());

    app.recording.test_take_awaiting_review();
    assert!(app.recording.busy() && !app.recording.capturing());
    assert!(app.can_tap_tempo());
    assert!(tap(&mut app));
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), before);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_skips_folded_session_tracks_and_keeps_the_scene() {
    use crate::{Desktop, View, arrangement::add_track::TrackMenu, studio};
    use eframe::egui::{self, accesskit};

    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "sceneCount": 2,
        "tracks": [
            {"type": 3, "name": "Group"},
            {"type": 0, "name": "Hidden", "groupId": 0},
            {"type": 0, "name": "Outside"},
            {"type": 2, "name": "Return", "returnIndex": 0}
        ]
    }));
    app.view = View::Session;
    crate::theme::install(&ctx);
    ctx.enable_accesskit();
    let draw = |app: &mut Desktop, events| {
        let session = &app.workspace.as_ref().unwrap().session;
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.studio.show_session_with_layout(
                        ui,
                        session,
                        &studio::StudioRuntime {
                            launch: Ok(studio::StudioLaunch::default()),
                            session_recording: false,
                            connectable: false,
                        },
                        TrackMenu {
                            language: crate::settings::Language::English,
                            recent: &[],
                        },
                        studio::SessionLayout::default(),
                        &crate::mixer::CueOutput::Active("Synthetic cue".into()),
                    );
                });
            },
        )
    };
    let collapse = draw(&mut app, vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some("Collapse Group"))
        .unwrap()
        .0;
    draw(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: collapse,
                data: None,
            },
        )],
    );

    let workspace = app.workspace.as_mut().unwrap();
    let session = &workspace.session;
    let group = session.track_id(0).unwrap();
    let outside = session.track_id(2).unwrap();
    workspace.arrangement.select(group);
    app.studio.select_slot(session.stamp(), group, 1);
    app.midi_monitor
        .controller
        .queue_physical_for_test(session, &[[0xb0, 45, 127], [0xb0, 45, 0], [0xb0, 45, 127]]);
    app.poll_midi_controller(&ctx);

    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), Some(outside));
    assert_eq!(
        app.studio.session_selection(&workspace.session),
        Some(studio::SessionSelection::Slot {
            track: outside,
            scene: 1
        })
    );
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_jog_and_track_keep_session_clip_and_scene_row_selection() {
    use crate::{View, studio::SessionSelection};
    use serde_json::json;

    let (mut app, ctx) = keylab_for_test(json!({
        "formatVersion": 39, "sceneCount": 3, "tracks": [
            {"type": 1, "volume": 0.0, "sessionSlots": [
                {"scene": 1, "lengthBeats": 4.0, "notes": []}
            ]},
            {"type": 1, "volume": 0.0, "sessionSlots": [
                {"scene": 1, "lengthBeats": 4.0, "notes": []}
            ]}
        ]
    }));
    app.view = View::Session;
    let workspace = app.workspace.as_mut().unwrap();
    let session = &workspace.session;
    let first = session.track_id(0).unwrap();
    let second = session.track_id(1).unwrap();
    workspace.arrangement.select(first);
    app.studio.set_session_selection(
        session,
        SessionSelection::Slot {
            track: first,
            scene: 0,
        },
    );
    app.midi_monitor.controller.queue_physical_for_test(
        session,
        &[
            [0xb0, 116, 65],
            [0xb0, 105, 127],
            [0xb0, 45, 127],
            [0xb0, 106, 127],
        ],
    );
    app.poll_midi_controller(&ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    app.studio.follow_clip_revision(session);
    assert_eq!(app.studio.selected_clip_slot(session), Some((second, 1)));
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 1.5);
    assert_eq!(session.document().manifest()["tracks"][1]["volume"], 1.5);

    app.studio
        .set_session_selection(session, SessionSelection::Scene(1));
    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 116, 65]]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        app.studio.session_selection(session),
        Some(SessionSelection::Scene(2))
    );

    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 45, 0], [0xb0, 45, 127]]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        app.studio.session_selection(session),
        Some(SessionSelection::Slot {
            track: first,
            scene: 2
        })
    );
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_ordered_keylab_encoder_push_launches_and_stops_selected_clip() {
    use crate::{Desktop, View};
    use std::time::{Duration, Instant};

    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion": 39, "sceneCount": 2, "session": {"launchQuant": 0.0},
        "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
            {"scene": 1, "lengthBeats": 4.0, "launchMode": 1, "notes": []}
        ]}]
    }));
    app.view = View::Session;
    let workspace = app.workspace.as_mut().unwrap();
    let session = &workspace.session;
    let track = session.track_id(0).unwrap();
    workspace.arrangement.select(track);
    app.playback.connect_recording_test_clock(session);
    let wait_for_slot = |app: &mut Desktop, active: bool| {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                &ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                64.0,
                Default::default(),
                |_| {},
            );
            if let Ok(launch) = app
                .playback
                .studio_runtime(&workspace.session, false)
                .launch
                && let Some(slots) = launch.slots
                && slots.pending.is_empty()
                && slots.active.contains(&(track, 1)) == active
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "selected slot active state did not become {active}: {:?}",
                app.notice.as_ref().map(|notice| &notice.message),
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    poll_keylab_for_test(
        &mut app,
        &ctx,
        &[
            [0xb0, 116, 65],
            [0xb0, 117, 127],
            [0xb0, 117, 127],
            [0xb0, 117, 0],
        ],
    );
    wait_for_slot(&mut app, true);
    poll_keylab_for_test(&mut app, &ctx, &[[0xb0, 117, 127]]);
    wait_for_slot(&mut app, false);
    assert!(app.playback.playing);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_surface_touch_undo_survives_poll_boundaries_and_stops_at_release() {
    use crate::Action;

    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion": 39,
        "tracks": [{"type":0,"volume":0.75}, {"type":0,"volume":0.75}],
    }));
    fn volume(app: &crate::Desktop) -> f64 {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["volume"]
            .as_f64()
            .unwrap()
    }
    poll_hardware_for_test(&mut app, &ctx, &[[0x90, 104, 127], [0xe0, 0, 30]], false);
    assert!((volume(&app) - 3840.0 / 16383.0 * 1.5).abs() < 1e-8);
    poll_hardware_for_test(&mut app, &ctx, &[[0xe0, 5, 32], [0x90, 104, 0]], false);
    assert!((volume(&app) - 4101.0 / 16383.0 * 1.5).abs() < 1e-8);
    poll_hardware_for_test(
        &mut app,
        &ctx,
        &[[0x90, 104, 127], [0xe0, 0, 120], [0x90, 104, 0]],
        false,
    );
    assert!((volume(&app) - 15360.0 / 16383.0 * 1.5).abs() < 1e-8);
    app.dispatch(Action::Undo, &ctx);
    assert!((volume(&app) - 4101.0 / 16383.0 * 1.5).abs() < 1e-8);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(volume(&app), 0.75);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_overlapping_fader_touches_keep_independent_undo_steps() {
    use crate::Action;

    for protocol in [surface::Protocol::Mcu, surface::Protocol::Hui] {
        let (mut app, ctx) = hardware_for_test(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type":0,"volume":0.75}, {"type":0,"volume":0.5}],
        }));
        let monitor = &mut app.midi_monitor;
        monitor.controller.preferences.source.as_mut().unwrap().name =
            format!("Synthetic {}", protocol.id());
        monitor.controller.rematch_profile(&monitor.profiles);
        assert_eq!(monitor.controller.profile.protocol(), Some(protocol));
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        let mix = |app: &crate::Desktop| {
            let tracks = &app
                .workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"];
            (
                tracks[0]["volume"].as_f64().unwrap(),
                tracks[1]["volume"].as_f64().unwrap(),
                tracks[0]["pan"].as_f64() == Some(0.5),
            )
        };

        let touch = |strip: u8, down| match protocol {
            surface::Protocol::Mcu => vec![[0x90, 104 + strip, if down { 127 } else { 0 }]],
            surface::Protocol::Hui => {
                vec![[0xb0, 0x0f, strip], [0xb0, 0x2f, if down { 64 } else { 0 }]]
            }
        };
        let movement = |first: u8, second: u8| match protocol {
            surface::Protocol::Mcu => vec![[0xe0, 0, first], [0xe1, 0, second]],
            surface::Protocol::Hui => vec![
                [0xb0, 0, first],
                [0xb0, 0x20, 0],
                [0xb0, 1, second],
                [0xb0, 0x21, 0],
            ],
        };
        let mut start = touch(0, true);
        start.extend(touch(1, true));
        start.extend(movement(20, 32));
        poll_hardware_for_test(&mut app, &ctx, &start, false);
        app.dispatch(
            Action::Commands(vec![Command::SetPan { track, value: 0.5 }]),
            &ctx,
        );
        for step in 1..=70 {
            poll_hardware_for_test(&mut app, &ctx, &movement(20 + step, 32 + step), false);
        }
        let mut release = touch(0, false);
        release.extend(touch(1, false));
        poll_hardware_for_test(&mut app, &ctx, &release, false);

        let gain = |high: u8| f64::from(high) * 128.0 / 16383.0 * 1.5;
        let initial = (0.75, 0.5, false);
        let final_mix = (gain(90), gain(102), true);
        assert_eq!(mix(&app), final_mix, "{protocol:?}");
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(mix(&app), (gain(90), gain(102), false), "{protocol:?}");
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(mix(&app), (gain(90), initial.1, false), "{protocol:?}");
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(mix(&app), initial, "{protocol:?}");
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());

        app.dispatch(Action::Redo, &ctx);
        assert_eq!(mix(&app), (gain(90), initial.1, false), "{protocol:?}");
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(mix(&app), (gain(90), gain(102), false), "{protocol:?}");
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(mix(&app), final_mix, "{protocol:?}");
        assert!(!app.workspace.as_ref().unwrap().session.can_redo());
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_single_poll_undo_keeps_mute_in_either_packet_order() {
    use crate::Action;

    for fader_first in [false, true] {
        let (mut app, ctx) = hardware_for_test(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type":0,"volume":0.75}],
        }));
        let (fader, mute) = ([0xe0, 0, 32], [0x90, 16, 127]);
        let (first, second) = if fader_first {
            (fader, mute)
        } else {
            (mute, fader)
        };
        poll_hardware_for_test(
            &mut app,
            &ctx,
            &[[0x90, 104, 127], first, second, [0x90, 104, 0]],
            false,
        );
        let mix = |app: &crate::Desktop| {
            let track = &app
                .workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"][0];
            (track["volume"].as_f64().unwrap(), track["mute"] == true)
        };
        let gain = 4096.0 / 16383.0 * 1.5;
        assert_eq!(mix(&app), (gain, true));
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(mix(&app), (0.75, true));
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(mix(&app), (gain, true));
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_switching_virtual_protocol_drops_stale_packets_and_cannot_start_transport() {
    use ndms_mcp::ControllerAction;
    let (mut app, ctx) = keylab_for_test(serde_json::json!({
        "formatVersion":39,"tracks":[{"type":0,"volume":0.75}],
    }));
    let session = &app.workspace.as_ref().unwrap().session;
    let monitor = &mut app.midi_monitor;
    let port = "Synthetic HUI".to_owned();
    let injected = ControllerAction::Inject {
        port: port.clone(),
        packets: vec![[0xe8, 127, 127]],
    };
    assert!(monitor.mcp(&injected, session, None).is_ok());
    let selected = ControllerAction::SetController {
        uid: format!("test:{port}"),
        profile: Some("mcu".into()),
        enabled: None,
        pickup: None,
    };
    assert_eq!(
        monitor.mcp(&selected, session, None).unwrap()["protocol"],
        "mcu"
    );
    monitor
        .mcp(
            &ControllerAction::Inject {
                port: port.clone(),
                packets: vec![[0x90, 94, 127], [0x90, 95, 127]],
            },
            session,
            None,
        )
        .unwrap();
    let commands = monitor.poll(
        &ctx,
        Some(session),
        session.track_id(0),
        true,
        |_, _, _, _| panic!("virtual input reached a local listener"),
    );
    assert!(commands.is_empty());
    assert!(monitor.simulated[&port].profile_action.is_none());
    assert!(!app.playback.playing);
    assert!(!app.recording.busy());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
pub(crate) fn hardware_for_test(manifest: serde_json::Value) -> (crate::Desktop, Context) {
    let (mut app, ctx) = keylab_for_test(manifest);
    let monitor = &mut app.midi_monitor;
    monitor.controller.preferences.source = Some(mapping::Port {
        id: 1500,
        name: "Synthetic MCU".into(),
    });
    monitor.controller.profile.choice = None;
    monitor
        .controller
        .sync_project(app.workspace.as_ref().map(|workspace| &workspace.session));
    monitor.controller.rematch_profile(&monitor.profiles);
    (app, ctx)
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
pub(crate) fn poll_hardware_for_test(
    app: &mut crate::Desktop,
    ctx: &Context,
    packets: &[[u8; 3]],
    disconnect: bool,
) {
    let mut input = packets.to_vec();
    if !disconnect {
        input.resize(Monitor::PACKET_LIMIT, [0xb0, 127, 0]);
    }
    app.midi_monitor
        .controller
        .queue_physical_for_test(&app.workspace.as_ref().unwrap().session, &input);
    app.poll_midi_controller(ctx);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_surface_touch_parameters_close_on_release_and_disconnect() {
    for disconnect in [false, true] {
        let (mut app, ctx) = hardware_for_test(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type":0,"volume":0.75}, {"type":0,"volume":0.75}],
        }));
        app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        poll_hardware_for_test(
            &mut app,
            &ctx,
            &[
                [0x90, 104, 127],
                [0xe0, 0, 32],
                [0x90, 105, 127],
                [0xe1, 0, 48],
            ],
            false,
        );
        assert_eq!(app.hardware_fader_targets().len(), 2);
        app.playback.beat = 3.0;
        poll_hardware_for_test(
            &mut app,
            &ctx,
            if disconnect {
                &[[0xe0, 5, 40]]
            } else {
                &[[0x90, 104, 0]]
            },
            disconnect,
        );
        assert_eq!(app.hardware_fader_targets().len(), usize::from(!disconnect));
        let session = &app.workspace.as_ref().unwrap().session;
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(
            tracks[0]["automation"][0]["points"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["beat"],
            3.0
        );
        if disconnect {
            let value = tracks[0]["automation"][0]["points"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["value"]
                .as_f64()
                .unwrap();
            assert!((value - 5125.0 / 16383.0 * 1.5).abs() < 1e-8);
        } else {
            assert!(tracks[1]["automation"].is_null());
            app.playback.beat = 4.0;
            poll_hardware_for_test(&mut app, &ctx, &[[0x80, 105, 64]], false);
            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(
                session.document().manifest()["tracks"][1]["automation"][0]["points"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()["beat"],
                4.0
            );
        }
        assert!(app.hardware_fader_targets().is_empty());
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_surface_order_follows_groups_then_returns_and_knobs_follow_modes() {
    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion": 39,
        "tracks": [
            {"type": 2, "name": "Return", "volume": 0.75},
            {"type": 3, "name": "Group", "volume": 0.75},
            {"type": 0, "name": "Unrelated", "volume": 0.75},
            {"type": 0, "name": "Child", "groupId": 1, "volume": 0.75,
                "devices": [{"builtinKind": 4, "params": [0.8]}]},
        ],
    }));
    let child = app.workspace.as_ref().unwrap().session.track_id(3).unwrap();
    poll_hardware_for_test(&mut app, &ctx, &[[0x90, 25, 127], [0xe3, 0, 0]], false);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(child)
    );
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["volume"],
        0.0
    );

    app.midi_monitor
        .controller
        .profile
        .set_mode(profiles::Mode::Device);
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 16, 4]], false);
    let tracks = &app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"];
    assert!(tracks[3]["devices"][0]["params"][0].as_f64().unwrap() > 0.8);

    app.midi_monitor
        .controller
        .profile
        .set_mode(profiles::Mode::Send(0));
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 17, 8], [0xb0, 19, 8]], false);
    let tracks = &app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"];
    assert_eq!(tracks[3]["sends"][0], 0.125);
    assert!(tracks[0]["sends"][0].is_null());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_arturia_companion_runs_transport_and_only_skips_paired_mirrored_faders() {
    let rows = (0..5)
        .map(|_| serde_json::json!({"type":0,"volume":0.75}))
        .collect::<Vec<_>>();
    let (mut app, ctx) = hardware_for_test(serde_json::json!({"formatVersion":39,"tracks":rows}));
    let monitor = &mut app.midi_monitor;
    let main = mapping::Port {
        id: 7,
        name: "MiniLab 3 MIDI".into(),
    };
    monitor.paired_main = Some(main.clone());
    monitor.controller.preferences.source = Some(main);
    monitor.controller.profile.pickup_choice = Some(false);
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.companion.preferences.source = Some(mapping::Port {
        id: 8,
        name: "MIDIIN3 (MiniLab3)".into(),
    });
    monitor.companion.profile.pickup_choice = Some(false);
    monitor.companion.rematch_profile(&monitor.profiles);
    let session = &app.workspace.as_ref().unwrap().session;
    monitor.controller.sync_project(Some(session));
    monitor.companion.sync_project(Some(session));
    let now = ndms_io::midi_host_time();
    monitor
        .controller
        .queue_timed_for_test(session, [(now, [0xb0, 14, 32])], true);
    monitor.companion.queue_timed_for_test(
        session,
        [
            (now, [0xe0, 127, 127]),
            (now, [0xe4, 0, 16]),
            (now, [0x90, 86, 127]),
        ],
        true,
    );
    app.poll_midi_controller(&ctx);
    let manifest = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest();
    let volume = |index: usize| manifest["tracks"][index]["volume"].as_f64().unwrap();
    assert!((volume(0) - 32.0 / 127.0 * 1.5).abs() < 1e-8);
    assert!((volume(4) - 2048.0 / 16383.0 * 1.5).abs() < 1e-8);
    assert_eq!(manifest["transport"]["loopOn"], true);

    let monitor = &mut app.midi_monitor;
    let session = &app.workspace.as_ref().unwrap().session;
    monitor.controller.disconnect();
    monitor.companion.rematch_profile(&monitor.profiles);
    monitor
        .companion
        .queue_physical_for_test(session, &[[0xe0, 0, 64], [0xe0, 0, 30]]);
    app.poll_midi_controller(&ctx);
    let manifest = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest();
    let volume = manifest["tracks"][0]["volume"].as_f64().unwrap();
    assert!((volume - 3840.0 / 16383.0 * 1.5).abs() < 1e-8);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_companion_touch_does_not_own_primary_mapping_to_same_gain() {
    let (mut app, ctx) = paired_gain_for_test();
    let poll = |app: &mut crate::Desktop, primary: &[[u8; 3]], companion: &[[u8; 3]]| {
        let session = &app.workspace.as_ref().unwrap().session;
        for (controller, packets) in [
            (&mut app.midi_monitor.controller, primary),
            (&mut app.midi_monitor.companion, companion),
        ] {
            let now = ndms_io::midi_host_time();
            controller.queue_timed_for_test(
                session,
                packets.iter().map(|&packet| (now, packet)),
                true,
            );
        }
        app.poll_midi_controller(&ctx);
    };
    let gain = |app: &crate::Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][4]["volume"]
            .as_f64()
            .unwrap()
    };
    poll(&mut app, &[], &[[0x90, 108, 127], [0xe4, 0, 32]]);
    assert_eq!(gain(&app), 4096.0 / 16383.0 * 1.5);
    poll(&mut app, &[[0xb0, 70, 70]], &[[0xe4, 0, 48]]);
    poll(&mut app, &[], &[[0x90, 108, 0]]);
    assert_eq!(gain(&app), 6144.0 / 16383.0 * 1.5);
    for expected in [70.0 / 127.0 * 1.5, 4096.0 / 16383.0 * 1.5, 0.75] {
        app.dispatch(crate::Action::Undo, &ctx);
        assert_eq!(gain(&app), expected);
    }
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    app.playback.beat = 2.0;
    poll(&mut app, &[], &[[0x90, 108, 127], [0xe4, 0, 32]]);
    app.playback.beat = 3.0;
    poll(&mut app, &[[0xb0, 70, 100]], &[[0xe4, 0, 32]]);
    app.playback.beat = 4.0;
    poll(&mut app, &[], &[[0x90, 108, 0]]);
    let points = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][4]["automation"][0]["points"]
        .as_array()
        .unwrap();
    assert_eq!(points.last().unwrap()["beat"], 4.0);
    assert_eq!(points.last().unwrap()["value"], 4096.0 / 16383.0 * 1.5);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
fn paired_gain_for_test() -> (crate::Desktop, Context) {
    let rows = vec![serde_json::json!({"type":0,"volume":0.75}); 5];
    let (mut app, ctx) = hardware_for_test(serde_json::json!({"formatVersion":39,"tracks":rows}));
    let monitor = &mut app.midi_monitor;
    let primary = mapping::Port {
        id: 7,
        name: "MiniLab 3 MIDI".into(),
    };
    monitor.paired_main = Some(primary.clone());
    monitor.controller.preferences.source = Some(primary.clone());
    monitor.controller.profile.pickup_choice = Some(false);
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.companion.preferences.source = Some(mapping::Port {
        id: 8,
        name: "MIDIIN3 (MiniLab3)".into(),
    });
    monitor.companion.rematch_profile(&monitor.profiles);
    let session = &app.workspace.as_ref().unwrap().session;
    monitor.controller.sync_project(Some(session));
    monitor.companion.sync_project(Some(session));
    let track = session.track_id(4).unwrap();
    monitor
        .controller
        .preferences
        .bind(
            primary,
            mapping::Control {
                kind: mapping::Kind::Cc,
                channel: 0,
                number: 70,
            },
            mapping::LearnTarget::Fixed(track, mapping::Parameter::Gain),
            session,
            None,
        )
        .unwrap();
    (app, ctx)
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_same_poll_gain_ownership_follows_both_port_timestamps() {
    for (primary_time, companion_connected) in [(2, true), (0, true), (1, true), (4, false)] {
        let (mut app, ctx) = paired_gain_for_test();
        app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(4).unwrap();
        let now = ndms_io::midi_host_time();
        app.midi_monitor.controller.queue_timed_for_test(
            session,
            [(now + primary_time, [0xb0, 70, 100])],
            true,
        );
        app.midi_monitor.companion.queue_timed_for_test(
            session,
            [(now + 1, [0x90, 108, 127]), (now + 3, [0xe4, 0, 64])],
            companion_connected,
        );
        app.poll_midi_controller(&ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let target = ndms_session::AutomationTarget::Volume { track };
        app.publish_parameter_latches(&ctx);
        let latches = crate::record::parameters::read_latches(&ctx, session.stamp());
        let hardware_won = primary_time == 2;
        let gain = if hardware_won {
            8192.0 / 16383.0 * 1.5
        } else {
            100.0 / 127.0 * 1.5
        };
        assert_eq!(
            latches,
            [(target, gain)],
            "primary offset {primary_time}, companion connected {companion_connected}"
        );
        assert_eq!(app.hardware_fader_targets().contains(&target), hardware_won);
        if !companion_connected {
            let points = session.document().manifest()["tracks"][4]["automation"][0]["points"]
                .as_array()
                .unwrap();
            assert_eq!(points.last().unwrap()["value"], 8192.0 / 16383.0 * 1.5);
        }
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_packet_budget_defers_companion_head_without_dropping_it() {
    let (mut app, ctx) = paired_gain_for_test();
    let session = &app.workspace.as_ref().unwrap().session;
    let now = ndms_io::midi_host_time();
    app.midi_monitor.controller.queue_timed_for_test(
        session,
        std::iter::repeat_n((now, [0xb0, 127, 0]), Monitor::PACKET_LIMIT),
        true,
    );
    app.midi_monitor.companion.queue_timed_for_test(
        session,
        [
            (now + 2, [0x90, 108, 127]),
            (now + 1, [0xe4, 0, 64]),
            (now + 3, [0x90, 108, 0]),
        ],
        true,
    );
    let gain = |app: &crate::Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][4]["volume"]
            .as_f64()
            .unwrap()
    };
    app.poll_midi_controller(&ctx);
    assert_eq!(gain(&app), 0.75);
    app.poll_midi_controller(&ctx);
    assert_eq!(gain(&app), 8192.0 / 16383.0 * 1.5);
    app.dispatch(crate::Action::Undo, &ctx);
    assert_eq!(gain(&app), 0.75);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_vpot_gain_remains_an_ordinary_edit_during_a_touch() {
    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion":39,"tracks":[{"type":0,"volume":0.75}],
    }));
    app.midi_monitor
        .controller
        .profile
        .set_mode(profiles::Mode::Volume);
    let gain = |app: &crate::Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["volume"]
            .as_f64()
            .unwrap()
    };
    poll_hardware_for_test(
        &mut app,
        &ctx,
        &[
            [0x90, 104, 127],
            [0xe0, 0, 32],
            [0xb0, 16, 8],
            [0x90, 104, 0],
        ],
        false,
    );
    let fader_gain = 4096.0 / 16383.0;
    assert_eq!(gain(&app), (fader_gain + 8.0 / 128.0) * 1.5);
    app.dispatch(crate::Action::Undo, &ctx);
    assert_eq!(gain(&app), fader_gain * 1.5);
    app.dispatch(crate::Action::Undo, &ctx);
    assert_eq!(gain(&app), 0.75);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_vpot_cannot_hide_a_matching_physical_sample_during_automation() {
    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion":39,"tracks":[{"type":0,"volume":1.4}],
    }));
    app.midi_monitor
        .controller
        .profile
        .set_mode(profiles::Mode::Volume);
    app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    app.playback.beat = 2.0;
    poll_hardware_for_test(&mut app, &ctx, &[[0x90, 104, 127]], false);
    app.playback.beat = 3.0;
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 16, 16], [0xe0, 127, 127]], false);
    app.playback.beat = 4.0;
    poll_hardware_for_test(&mut app, &ctx, &[[0x90, 104, 0]], false);
    let manifest = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest();
    let points = manifest["tracks"][0]["automation"][0]["points"]
        .as_array()
        .unwrap();
    assert_eq!(points.last().unwrap()["value"], 1.5);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_duplicate_touch_after_bank_shift_cannot_extend_owners_write() {
    let rows = vec![serde_json::json!({"type":0,"volume":0.75}); 9];
    let (mut app, ctx) = hardware_for_test(serde_json::json!({"formatVersion":39,"tracks":rows}));
    app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    app.playback.beat = 2.0;
    let track = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
    poll_hardware_for_test(&mut app, &ctx, &[[0x90, 105, 127], [0xe1, 0, 40]], false);
    assert_eq!(
        app.hardware_fader_targets(),
        vec![ndms_session::AutomationTarget::Volume { track }]
    );
    app.playback.beat = 3.0;
    poll_hardware_for_test(
        &mut app,
        &ctx,
        &[[0x90, 49, 127], [0x90, 104, 127], [0xe0, 0, 110]],
        false,
    );
    app.playback.beat = 4.0;
    poll_hardware_for_test(&mut app, &ctx, &[[0x90, 105, 0]], false);
    assert!(app.hardware_fader_targets().is_empty());
    let points = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][1]["automation"][0]["points"]
        .as_array()
        .unwrap();
    assert_eq!(points.last().unwrap()["beat"], 4.0);
    assert_eq!(points.last().unwrap()["value"], 5120.0 / 16383.0 * 1.5);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_hui_learns_zone_switches_and_preserves_explicit_legacy_cc() {
    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion":39,"tracks":[{"type":0,"volume":0.75},{"type":0,"volume":0.75}],
    }));
    let session = &app.workspace.as_ref().unwrap().session;
    let first = session.track_id(0).unwrap();
    let second = session.track_id(1).unwrap();
    let monitor = &mut app.midi_monitor;
    monitor.controller.preferences.source = Some(mapping::Port {
        id: 9,
        name: "Synthetic HUI".into(),
    });
    monitor.controller.rematch_profile(&monitor.profiles);
    let controller = &mut monitor.controller;
    controller.learn_target(mapping::LearnTarget::Fixed(
        second,
        mapping::Parameter::Mute,
    ));
    poll_hardware_for_test(
        &mut app,
        &ctx,
        &[[0xb0, 0x0f, 0], [0xb0, 0x2f, 0x42], [0xb0, 0x2f, 2]],
        false,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let port = app
        .midi_monitor
        .controller
        .preferences
        .source
        .clone()
        .unwrap();
    assert!(
        app.midi_monitor
            .controller
            .preferences
            .binding(
                &port,
                mapping::Control {
                    kind: mapping::Kind::HuiSwitch,
                    channel: 0,
                    number: 2,
                },
                session
            )
            .is_some()
    );
    assert!(
        session.document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|track| track["mute"] != true)
    );

    poll_hardware_for_test(
        &mut app,
        &ctx,
        &[[0xb0, 0x0f, 0], [0xb0, 0x2f, 0x42], [0xb0, 0x2f, 2]],
        false,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest()["tracks"][1]["mute"], true);
    assert_ne!(session.document().manifest()["tracks"][0]["mute"], true);
    let controller = &mut app.midi_monitor.controller;
    controller
        .preferences
        .bind(
            port,
            mapping::Control {
                kind: mapping::Kind::Cc,
                channel: 0,
                number: 0x40,
            },
            mapping::LearnTarget::Fixed(second, mapping::Parameter::Gain),
            session,
            None,
        )
        .unwrap();
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 0x40, 32]], false);
    let manifest = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest();
    assert_eq!(manifest["tracks"][0]["volume"], 0.75);
    assert!((manifest["tracks"][1]["volume"].as_f64().unwrap() - 32.0 / 127.0 * 1.5).abs() < 1e-8);

    app.midi_monitor
        .controller
        .learn_target(mapping::LearnTarget::Fixed(first, mapping::Parameter::Gain));
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 0, 64], [0xb0, 0x20, 0]], false);
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 0, 64], [0xb0, 0x20, 1]], false);
    let manifest = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest();
    assert!(
        (manifest["tracks"][0]["volume"].as_f64().unwrap() - 8193.0 / 16383.0 * 1.5).abs() < 1e-8
    );
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_touch_starts_a_volume_pass_even_before_the_first_movement() {
    for move_later in [false, true] {
        let (mut app, ctx) = hardware_for_test(serde_json::json!({
            "formatVersion":39,"tracks":[{"type":0,"volume":0.75}],
        }));
        app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        poll_hardware_for_test(&mut app, &ctx, &[[0x90, 104, 127]], false);
        assert_eq!(app.hardware_fader_targets().len(), 1);
        if move_later {
            app.playback.beat = 3.0;
            poll_hardware_for_test(&mut app, &ctx, &[[0xe0, 0, 32]], false);
        }
        app.playback.beat = 4.0;
        poll_hardware_for_test(&mut app, &ctx, &[[0x90, 104, 0]], false);
        assert!(app.hardware_fader_targets().is_empty());
        let session = &app.workspace.as_ref().unwrap().session;
        let values = session.document().manifest()["tracks"][0]["automation"][0]["points"]
            .as_array()
            .unwrap();
        assert_eq!(values[0]["beat"], 2.0);
        assert_eq!(values[0]["value"], 0.75);
        let end = values.last().unwrap();
        assert_eq!(end["beat"], 4.0);
        let expected = if move_later {
            4096.0 / 16383.0 * 1.5
        } else {
            0.75
        };
        assert!((end["value"].as_f64().unwrap() - expected).abs() < 1e-7);
    }
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_master_fader_writes_on_motion_and_finishes_on_release() {
    use ndms_session::AutomationTarget::MasterVolume;

    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion": 39,
        "transport": {"masterVolume": 0.75},
        "masterVolumeAutomation": [
            {"beat": 0.0, "value": 0.25},
            {"beat": 6.0, "value": 0.5},
        ],
        "tracks": [{"type": 0}],
    }));
    let original = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let start = ndms_io::midi_host_time();
    let poll = |app: &mut crate::Desktop, offset: u64, beat, packet| {
        app.playback.beat = beat;
        let session = &app.workspace.as_ref().unwrap().session;
        app.midi_monitor
            .controller
            .queue_timed_for_test(session, [(start + offset, packet)], true);
        app.poll_midi_controller(&ctx);
    };

    app.playback.playing = true;
    poll(&mut app, 0, 0.5, [0x90, 112, 127]);
    poll(&mut app, 1, 1.0, [0x80, 112, 64]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());

    app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
    poll(&mut app, 2, 1.5, [0x90, 112, 127]);
    poll(&mut app, 3, 2.0, [0x80, 112, 64]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());

    poll(&mut app, 4, 2.5, [0x90, 112, 127]);
    poll(&mut app, 5, 3.0, [0xe8, 0, 32]);
    assert_eq!(app.hardware_fader_targets(), [MasterVolume]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &original);
    poll(&mut app, 6, 4.0, [0xe8, 0, 96]);
    poll(&mut app, 7, 5.0, [0x80, 112, 64]);
    assert!(app.hardware_fader_targets().is_empty());

    let session = &app.workspace.as_ref().unwrap().session;
    let manifest = session.document().manifest();
    let low = 4096.0 / 16383.0 * 1.5;
    let high = 12288.0 / 16383.0 * 1.5;
    assert_eq!(
        manifest["masterVolumeAutomation"],
        serde_json::json!([
            {"beat": 0.0, "value": 0.25},
            {"beat": 3.0, "value": 0.375},
            {"beat": 3.0, "value": low},
            {"beat": 4.0, "value": high},
            {"beat": 5.0, "value": high},
            {"beat": 6.0, "value": 0.5},
        ]),
    );
    assert_eq!(manifest["transport"]["masterVolume"], high);
    app.dispatch(crate::Action::Undo, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_minilab_main_knobs_control_the_focused_device_with_pickup() {
    use crate::Action;
    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion": 39, "tracks": [
            {"type":0,"volume":0.75,"devices":[{"builtinKind":4,"params":[0.8]}]},
            {"type":0,"volume":0.75,"devices":[{"builtinKind":4,"params":[0.2]}]},
        ],
    }));
    let first = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    let second = app.workspace.as_ref().unwrap().session.track_id(1).unwrap();
    let monitor = &mut app.midi_monitor;
    monitor.controller.preferences.source = Some(mapping::Port {
        id: 71,
        name: "MiniLab 3 MIDI".into(),
    });
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.controller.profile.pickup_choice = Some(true);
    app.dispatch(Action::SelectTrack(first), &ctx);
    let knob = |app: &crate::Desktop, index: usize| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][index]["devices"][0]["params"][0]
            .as_f64()
            .unwrap()
    };
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 86, 0]], false);
    assert!((knob(&app, 0) - 0.8).abs() < 1e-8);
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 86, 127]], false);
    assert!(knob(&app, 0) > 0.8);
    assert!((knob(&app, 1) - 0.2).abs() < 1e-8);
    app.dispatch(Action::SelectTrack(second), &ctx);
    poll_hardware_for_test(&mut app, &ctx, &[[0xb0, 86, 127]], false);
    assert!((knob(&app, 1) - 0.2).abs() < 1e-8);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_touch_overrides_only_a_nonempty_volume_lane_without_project_edits() {
    let manifest = serde_json::json!({
        "formatVersion":39,"tracks":[
            {"type":0,"automation":[{"target":0,"points":[{"beat":0,"value":0.2}]}]},
            {"type":0,"automation":[{"target":0,"points":[]}]}
        ],
    });
    let (mut app, ctx) = hardware_for_test(manifest);
    let original = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    poll_hardware_for_test(
        &mut app,
        &ctx,
        &[
            [0x90, 104, 127],
            [0x90, 105, 127],
            [0x90, 104, 0],
            [0x90, 105, 0],
        ],
        false,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.automation_override_count(), 1);
    assert_eq!(session.document().manifest(), &original);
    assert!(app.hardware_fader_targets().is_empty());
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_a_page_button_turns_the_page_of_its_own_controller() {
    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion": 39,
        "tracks": [{"type": 1, "instrument": {"kind": 0}}],
    }));
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let knobs = |editor: &mut crate::devices_editor::DeviceEditor| {
        editor.hardware_knobs(session, track, None)
    };
    let monitor = &mut app.midi_monitor;
    let main = knobs(&mut app.device_editor);
    monitor.controller.set_device_knobs(main);
    let companion = knobs(&mut app.device_editor);
    monitor.companion.set_device_knobs(companion);
    let mut turn = |direction, companion| {
        let action = profiles::ProfileAction::Page(direction);
        app.dispatch_ordered_profile_action(&ctx, action, 1, companion);
        [&app.midi_monitor.controller, &app.midi_monitor.companion]
            .map(|controller| controller.profile.surface_page)
    };
    assert_eq!(turn(1, true), [0, 1]);
    assert_eq!(turn(1, false), [1, 1]);
    assert_eq!(turn(-1, true), [1, 0]);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_minilab_companion_play_does_not_route_to_the_primary_session_mapping() {
    use ndms_session::{LaunchMapping, LaunchSource, LaunchTarget};
    let (mut app, ctx) = hardware_for_test(serde_json::json!({
        "formatVersion":39,"sceneCount":1,"tracks":[{"type":0,"volume":0.75}],
    }));
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::SetSessionLaunchMapping {
                target: LaunchTarget::Scene(0),
                mapping: Some(LaunchMapping::new(LaunchSource::Note {
                    channel: 0,
                    number: 94,
                })),
            }],
        )
        .unwrap();
    let monitor = &mut app.midi_monitor;
    monitor.controller.preferences.source = Some(mapping::Port {
        id: 90,
        name: "MiniLab 3 MIDI".into(),
    });
    monitor.controller.rematch_profile(&monitor.profiles);
    monitor.companion.preferences.source = Some(mapping::Port {
        id: 91,
        name: "MiniLab 3 MCU/HUI".into(),
    });
    monitor.companion.rematch_profile(&monitor.profiles);
    monitor
        .companion
        .queue_physical_for_test(session, &[[0x90, 94, 127]]);
    let poll = |monitor: &mut Monitor, editor: &mut crate::devices_editor::DeviceEditor| {
        monitor.poll_hosted(
            &ctx,
            (Some(session), session.track_id(0)),
            (true, false, &[], &mut 8),
            true,
            editor,
            |_, _, _, _| {},
        )
    };
    let (_, launches, _) = poll(monitor, &mut app.device_editor);
    assert!(launches.is_empty());
    assert!(matches!(
        monitor.take_profile_action(),
        Some((profiles::ProfileAction::Play, _, true))
    ));
    monitor.companion.disconnect();
    monitor
        .controller
        .queue_physical_for_test(session, &[[0x90, 94, 127]]);
    let (_, launches, _) = poll(monitor, &mut app.device_editor);
    assert_eq!(launches.len(), 1);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_user_profile_assignments_learn_move_and_survive_restart() {
    use crate::midi_inputs::Delivery;
    use eframe::egui::{self, Event, FullOutput, RawInput, accesskit};
    use ndms_io::{MidiEvent, MidiInputPoll};
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[derive(Default)]
    struct Storage(std::collections::BTreeMap<String, String>);
    impl eframe::Storage for Storage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn flush(&mut self) {}
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("controllers");
    std::fs::create_dir(&folder).unwrap();
    let config = json!({
        "format": 1, "name": "Synthetic", "id": "behringer.x-touch-mini",
        "match": {"portNames": ["^Synthetic Mixer$"]}, "pickup": false,
        "controls": [
            {"role": "fader", "index": 1, "message": "cc", "channel": 1, "number": 7},
            {"role": "fader", "index": 2, "message": "cc", "channel": 1, "number": 8}
        ]
    });
    let path = folder.join("surface.json");
    std::fs::write(&path, config.to_string()).unwrap();
    std::fs::write(folder.join("pages.json"), "{}").unwrap();
    std::fs::write(folder.join("overrides.json"), "{}").unwrap();
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "name": "One"}, {"type": 0, "name": "Two"}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut monitor = Monitor::load(None, Some(&root));
    assert!(monitor.profile_scope().is_none());
    assert!(monitor.profiles.warnings.is_empty());
    assert_eq!(
        monitor.profiles.matched("Synthetic Mixer").unwrap().name,
        "Synthetic"
    );
    let set_source = |monitor: &mut Monitor| {
        monitor.controller.preferences.source = Some(mapping::Port {
            id: 1,
            name: "Synthetic Mixer".into(),
        });
        monitor.controller.rematch_profile(&monitor.profiles);
        monitor.controller.queue_timed_for_test(&session, [], true);
    };
    set_source(&mut monitor);
    let mut musical = monitor.controller.input_for_test().musical_peer_for_test();
    let frame = |monitor: &mut Monitor, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(280.0, 420.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                let mut budget = Monitor::PACKET_LIMIT;
                monitor.poll_hosted(
                    ctx,
                    (Some(&session), Some(track)),
                    (true, false, &[], &mut budget),
                    true,
                    &mut crate::devices_editor::DeviceEditor::default(),
                    |_, _, _, _| {},
                );
                egui::CentralPanel::default().show(ctx, |ui| {
                    monitor.show_profile_editor(ui, false, |_| true);
                });
                monitor.finish_profile_ui(ctx);
            },
        )
    };
    let click = |monitor: &mut Monitor, output: &FullOutput, label| {
        let action = accesskit::Action::Click;
        let target = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.supports_action(action))
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("missing clickable control {label}"));
        frame(
            monitor,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action,
                target,
                data: None,
            })],
        )
    };
    let queue = |monitor: &Monitor, status, number, value| {
        let word = u32::from_be_bytes([0x20, status, number, value]);
        let packet = MidiEvent::new(ndms_io::midi_host_time(), &[word]).unwrap();
        monitor
            .controller
            .input_for_test()
            .queue_packet_for_test(packet);
        packet
    };
    let apply = |monitor: &mut Monitor, number| {
        queue(monitor, 0xB0, number, 127);
        monitor
            .controller
            .poll_with_hosted(
                &ctx,
                (Some(&session), Some(track)),
                (true, false),
                (None, None),
                &mut |_, _, _, _| {},
                None,
            )
            .0
    };

    let output = frame(&mut monitor, vec![]);
    let press = queue(&monitor, 0x90, 60, 127);
    assert_eq!(
        musical.poll_musical(),
        Delivery::Midi(MidiInputPoll::Event(press))
    );
    let output = click(&mut monitor, &output, "Edit controller assignments…");
    let release = queue(&monitor, 0x80, 60, 0);
    assert_eq!(
        musical.poll_musical(),
        Delivery::Midi(MidiInputPoll::Event(release))
    );
    let output = click(&mut monitor, &output, "Learn assignment");
    assert!(matches!(
        musical.poll_musical(),
        Delivery::SurfaceClaimed(_)
    ));
    assert!(
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.value()
                == Some("Move a control or press a button on this MIDI input."))
    );
    frame(&mut monitor, vec![]);
    let edits = apply(&mut monitor, 8);
    assert!(edits.is_empty(), "learning routed mixer edits: {edits:?}");
    assert_eq!(musical.poll_musical(), Delivery::Midi(MidiInputPoll::Empty));
    let output = frame(&mut monitor, vec![]);
    click(&mut monitor, &output, "Use 7-bit CC");
    frame(&mut monitor, vec![]);
    let press = queue(&monitor, 0x90, 61, 127);
    assert_eq!(
        musical.poll_musical(),
        Delivery::Midi(MidiInputPoll::Event(press))
    );
    let output = frame(&mut monitor, vec![]);
    let output = click(&mut monitor, &output, "Move here");
    click(&mut monitor, &output, "Save assignments");
    assert!(apply(&mut monitor, 7).is_empty());
    assert_eq!(
        apply(&mut monitor, 8),
        [Command::SetVolume { track, value: 1.5 }]
    );

    let mut storage = Storage::default();
    monitor.save(&mut storage);
    let mut restarted = Monitor::load(Some(&storage), Some(&root));
    set_source(&mut restarted);
    assert!(apply(&mut restarted, 7).is_empty());
    assert_eq!(
        apply(&mut restarted, 8),
        [Command::SetVolume { track, value: 1.5 }]
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), config.to_string());

    let mut changed = config;
    changed["controls"][0]["number"] = json!(9);
    std::fs::write(path, changed.to_string()).unwrap();
    restarted.reload_profiles(|| true);
    assert_eq!(
        apply(&mut restarted, 8),
        [Command::SetVolume { track, value: 1.5 }]
    );
    restarted.reload_local_profiles();
    assert_eq!(
        restarted.profiles.warnings,
        ["behringer.x-touch-mini: Saved assignments no longer match this profile."]
    );
    assert_eq!(
        apply(&mut restarted, 9),
        [Command::SetVolume { track, value: 1.5 }]
    );
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn f1055_unknown_controller_setup_applies_only_saved_profile() {
    use crate::midi_inputs::Delivery;
    use eframe::egui::{self, Event, FullOutput, RawInput, accesskit};
    use ndms_io::{MidiEvent, MidiInputPoll, MidiPortInfo, midi_host_time};
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[derive(Default)]
    struct Storage(std::collections::BTreeMap<String, String>);
    impl eframe::Storage for Storage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn flush(&mut self) {}
    }

    const PORT: &str = "Synthetic [Faders]+";
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "name": "Test track"}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let endpoint = MidiPortInfo {
        id: 10,
        name: PORT.into(),
    };
    let inventory = std::cell::RefCell::new(vec![endpoint.clone()]);
    let live_inventory = std::cell::RefCell::new(vec![endpoint.clone()]);
    let connect = |monitor: &mut Monitor| {
        monitor.controller.preferences.source = Some(mapping::Port {
            id: 10,
            name: PORT.into(),
        });
        monitor.controller.queue_timed_for_test(&session, [], true);
        monitor.refresh_controller_profile(&inventory.borrow());
    };
    let ctx = Context::default();
    ctx.enable_accesskit();
    let capture_active = std::cell::Cell::new(false);
    let poll = |monitor: &mut Monitor| {
        monitor
            .controller
            .poll_with_hosted(
                &ctx,
                (Some(&session), Some(track)),
                (true, false),
                (None, None),
                &mut |_, _, _, _| {},
                None,
            )
            .0
    };
    let frame = |monitor: &mut Monitor, events, visible| {
        ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(260.0, 410.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                if visible {
                    monitor.refresh_controller_profile(&inventory.borrow());
                    egui::CentralPanel::default().show(ctx, |ui| {
                        monitor.show_profile_editor(ui, capture_active.get(), |port| {
                            controller::unique_profile_port(port, &live_inventory.borrow())
                        });
                    });
                }
                monitor.finish_profile_ui(ctx);
                assert!(poll(monitor).is_empty(), "setup applied a draft assignment");
            },
        )
    };
    let tick = |monitor: &mut Monitor| {
        frame(monitor, vec![], true);
        frame(monitor, vec![], true)
    };
    let node = |output: &FullOutput, label| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .map(|(id, node)| {
                (
                    *id,
                    node.is_disabled(),
                    node.supports_action(accesskit::Action::Click),
                )
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    let click = |monitor: &mut Monitor, output: &FullOutput, label| {
        let (target, disabled, clickable) = node(output, label);
        assert!(!disabled && clickable, "{label} was unavailable");
        frame(
            monitor,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            })],
            true,
        );
        frame(monitor, vec![], true)
    };
    let queue = |monitor: &Monitor, timestamp, number, value| {
        let word = u32::from_be_bytes([0x20, 0xB2, number, value]);
        let packet = MidiEvent::new(timestamp, &[word]).unwrap();
        monitor
            .controller
            .input_for_test()
            .queue_packet_for_test(packet);
        packet
    };

    let mut monitor = Monitor::load(None, None);
    connect(&mut monitor);
    let mut musical = monitor.controller.input_for_test().musical_peer_for_test();
    capture_active.set(true);
    let output = tick(&mut monitor);
    assert!(node(&output, "Set up controller…").1);
    let recording_packet = queue(&monitor, midi_host_time(), 42, 127);
    assert_eq!(
        musical.poll_musical(),
        Delivery::Midi(MidiInputPoll::Event(recording_packet))
    );

    capture_active.set(false);
    let output = tick(&mut monitor);
    click(&mut monitor, &output, "Set up controller…");
    assert!(matches!(
        musical.poll_musical(),
        Delivery::SurfaceClaimed(_)
    ));

    monitor.cancel_profile_setup();
    capture_active.set(true);
    let output = tick(&mut monitor);
    assert!(node(&output, "Set up controller…").1);
    let recording_packet = queue(&monitor, midi_host_time(), 42, 127);
    assert_eq!(
        musical.poll_musical(),
        Delivery::Midi(MidiInputPoll::Event(recording_packet))
    );

    capture_active.set(false);
    let output = tick(&mut monitor);
    let output = click(&mut monitor, &output, "Set up controller…");
    assert!(matches!(
        musical.poll_musical(),
        Delivery::SurfaceClaimed(_)
    ));
    let output = click(&mut monitor, &output, "Review profile");
    assert!(node(&output, "Save profile").1);
    let output = click(&mut monitor, &output, "Back to setup");
    let stale = midi_host_time();
    let output = click(&mut monitor, &output, "Listen for control");
    assert!(node(&output, "Use control").1);
    assert_eq!(musical.poll_musical(), Delivery::Midi(MidiInputPoll::Empty));
    queue(&monitor, stale, 42, 64);
    let output = tick(&mut monitor);
    assert!(node(&output, "Use control").1);

    queue(&monitor, midi_host_time(), 11, 63);
    let output = tick(&mut monitor);
    queue(&monitor, midi_host_time(), 43, 63);
    let output = click(&mut monitor, &output, "Use control");
    assert!(node(&output, "Use control").1);
    click(&mut monitor, &output, "Listen again");
    queue(&monitor, midi_host_time(), 42, 127);
    let output = tick(&mut monitor);
    monitor
        .controller
        .input_for_test()
        .queue_poll_for_test(MidiInputPoll::Overrun);
    let output = click(&mut monitor, &output, "Use control");
    assert!(node(&output, "Use control").1);
    queue(&monitor, midi_host_time(), 42, 127);
    let output = tick(&mut monitor);
    assert!(
        node(&output, "Use control").1,
        "interrupted capture accepted input before retry"
    );
    let output = click(&mut monitor, &output, "Review profile");
    assert!(node(&output, "Save profile").1);
    let output = click(&mut monitor, &output, "Back to setup");
    let output = click(&mut monitor, &output, "Listen for control");
    assert!(node(&output, "Use control").1);
    queue(&monitor, midi_host_time(), 42, 127);
    let output = tick(&mut monitor);
    click(&mut monitor, &output, "Use control");
    queue(&monitor, midi_host_time(), 42, 16);
    let output = tick(&mut monitor);
    assert_eq!(musical.poll_musical(), Delivery::Midi(MidiInputPoll::Empty));
    let output = click(&mut monitor, &output, "Listen for control");
    assert!(node(&output, "Use control").1);
    queue(&monitor, midi_host_time(), 42, 0);
    let output = tick(&mut monitor);
    assert!(
        node(&output, "Use control").1,
        "assigned MIDI address was offered twice"
    );
    let output = click(&mut monitor, &output, "Review profile");
    assert!(!node(&output, "Save profile").1);
    let output = click(&mut monitor, &output, "Cancel setup");

    let port = mapping::Port::from(&endpoint);
    let mut storage = Storage::default();
    assert!(!monitor.save_pending_profile(&mut storage));
    monitor.save(&mut storage);
    assert!(
        Monitor::load(Some(&storage), None)
            .profiles
            .matched_port(&port)
            .is_none()
    );
    assert!(monitor.profiles.matched_port(&port).is_none());
    assert!(monitor.controller.profile.active.is_none());

    let output = click(&mut monitor, &output, "Set up controller…");
    click(&mut monitor, &output, "Listen for control");
    assert!(matches!(
        musical.poll_musical(),
        Delivery::SurfaceClaimed(_)
    ));
    frame(&mut monitor, vec![], false);
    let normal = queue(&monitor, midi_host_time(), 42, 127);
    assert_eq!(
        musical.poll_musical(),
        Delivery::Midi(MidiInputPoll::Event(normal))
    );
    assert!(poll(&mut monitor).is_empty());

    let output = tick(&mut monitor);
    let output = click(&mut monitor, &output, "Set up controller…");
    click(&mut monitor, &output, "Listen for control");
    queue(&monitor, midi_host_time(), 42, 127);
    let output = tick(&mut monitor);
    monitor
        .controller
        .input_for_test()
        .queue_poll_for_test(MidiInputPoll::Disconnected);
    click(&mut monitor, &output, "Use control");
    assert!(!monitor.controller.input_connected());
    assert!(monitor.profiles.matched_port(&port).is_none());

    connect(&mut monitor);
    let output = tick(&mut monitor);
    let output = click(&mut monitor, &output, "Set up controller…");
    click(&mut monitor, &output, "Listen for control");
    queue(&monitor, midi_host_time(), 42, 127);
    let output = tick(&mut monitor);
    inventory.borrow_mut()[0].name = "Renamed MIDI input".into();
    click(&mut monitor, &output, "Use control");
    assert!(monitor.profiles.matched_port(&port).is_none());
    inventory.borrow_mut()[0] = endpoint.clone();

    let learn_knob = |monitor: &mut Monitor| {
        let output = tick(monitor);
        let mut output = click(monitor, &output, "Set up controller…");
        for _ in 0..9 {
            output = click(monitor, &output, "Skip step");
        }
        click(monitor, &output, "Listen for control");
        queue(monitor, midi_host_time(), 42, 127);
        let output = tick(monitor);
        let output = click(monitor, &output, "Use control");
        click(monitor, &output, "Review profile")
    };

    let output = learn_knob(&mut monitor);
    queue(&monitor, midi_host_time(), 42, 127);
    monitor
        .controller
        .input_for_test()
        .queue_poll_for_test(MidiInputPoll::Disconnected);
    click(&mut monitor, &output, "Save profile");
    assert!(!monitor.controller.input_connected());
    assert!(monitor.profiles.matched_port(&port).is_none());

    connect(&mut monitor);
    let output = learn_knob(&mut monitor);
    assert!(monitor.profiles.matched_port(&port).is_none());
    live_inventory.borrow_mut()[0].name = "Renamed before save".into();
    let output = click(&mut monitor, &output, "Save profile");
    assert!(monitor.profiles.matched_port(&port).is_none());
    live_inventory.borrow_mut()[0] = endpoint.clone();
    click(&mut monitor, &output, "Save profile");
    assert_eq!(
        monitor.controller.profile.active.as_ref().unwrap().name,
        PORT
    );
    assert!(monitor.profiles.matched(PORT).is_none());
    let other = MidiPortInfo {
        id: 11,
        name: PORT.into(),
    };
    assert!(
        monitor
            .profiles
            .matched_port(&mapping::Port::from(&other))
            .is_none()
    );
    inventory.borrow_mut().push(other);
    tick(&mut monitor);
    assert!(monitor.controller.profile.active.is_none());
    inventory.borrow_mut().pop();
    tick(&mut monitor);
    assert!(monitor.profiles.warnings.is_empty());
    let verify_mapping = |monitor: &mut Monitor| {
        queue(monitor, midi_host_time(), 43, 127);
        assert!(poll(monitor).is_empty());
        queue(monitor, midi_host_time(), 42, 0);
        queue(monitor, midi_host_time(), 42, 127);
        assert_eq!(poll(monitor), [Command::SetVolume { track, value: 1.5 }]);
    };
    verify_mapping(&mut monitor);

    assert!(monitor.save_pending_profile(&mut storage));
    assert!(!monitor.save_pending_profile(&mut storage));
    let mut reopened = Monitor::load(Some(&storage), None);
    connect(&mut reopened);
    assert_eq!(
        reopened.controller.profile.active.as_ref().unwrap().name,
        PORT
    );
    verify_mapping(&mut reopened);

    // Setup from an existing profile stages edits. Neither Cancel path should
    // change the live binding or replace the originally learned profile.
    let output = tick(&mut reopened);
    let output = click(&mut reopened, &output, "Edit controller assignments…");
    let output = click(&mut reopened, &output, "Learn everything again…");
    let output = click(&mut reopened, &output, "Knobs");
    let output = click(&mut reopened, &output, "Skip group");
    let output = click(&mut reopened, &output, "Cancel setup");
    let output = click(&mut reopened, &output, "Learn everything again…");
    let output = click(&mut reopened, &output, "Knobs");
    let output = click(&mut reopened, &output, "Keep assignment");
    let output = click(&mut reopened, &output, "Review profile");
    let output = click(&mut reopened, &output, "Apply to assignments");
    click(&mut reopened, &output, "Cancel editing");
    verify_mapping(&mut reopened);
    assert!(!reopened.save_pending_profile(&mut storage));

    let output = tick(&mut reopened);
    let output = click(&mut reopened, &output, "Edit controller assignments…");
    let output = click(&mut reopened, &output, "Learn everything again…");
    let output = click(&mut reopened, &output, "Knobs");
    click(&mut reopened, &output, "Listen for control");
    queue(&reopened, midi_host_time(), 43, 127);
    let output = tick(&mut reopened);
    let output = click(&mut reopened, &output, "Use control");
    let output = click(&mut reopened, &output, "Review profile");
    let output = click(&mut reopened, &output, "Apply to assignments");
    assert!(!reopened.save_pending_profile(&mut storage));
    verify_mapping(&mut reopened);
    click(&mut reopened, &output, "Save assignments");
    assert!(reopened.save_pending_profile(&mut storage));
    let mut edited = Monitor::load(Some(&storage), None);
    connect(&mut edited);
    assert!(edited.profiles.warnings.is_empty());
    queue(&edited, midi_host_time(), 42, 127);
    assert!(poll(&mut edited).is_empty());
    queue(&edited, midi_host_time(), 43, 0);
    queue(&edited, midi_host_time(), 43, 127);
    assert_eq!(
        poll(&mut edited),
        [Command::SetVolume { track, value: 1.5 }]
    );
}
