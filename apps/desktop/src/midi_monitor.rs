// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_session::{Command, ProjectSession, TrackId};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mapping;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use controller::*;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod controller;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mcp;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod profiles;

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

    pub fn poll(
        &mut self,
        _ctx: &Context,
        _session: Option<&ProjectSession>,
        _selected: Option<TrackId>,
        _enabled: bool,
    ) -> Vec<Command> {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            let mut commands = self.controller.poll(_ctx, _session, _selected, _enabled);
            for controller in self.simulated.values_mut() {
                commands.extend(controller.poll(_ctx, _session, _selected, _enabled));
            }
            commands
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Vec::new()
    }
}
