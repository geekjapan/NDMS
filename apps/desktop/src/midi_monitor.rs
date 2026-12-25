// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_session::{Command, ProjectSession, TrackId};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod mapping;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use controller::*;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod controller;

#[derive(Default)]
pub struct Monitor {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    controller: Controller,
}

impl Monitor {
    pub fn load(_storage: Option<&dyn eframe::Storage>) -> Self {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return Self {
            controller: Controller::load(_storage),
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Self::default()
    }

    pub fn save(&self, _storage: &mut dyn eframe::Storage) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.controller.save(_storage);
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
    }

    pub fn poll(
        &mut self,
        _ctx: &Context,
        _session: Option<&ProjectSession>,
        _selected: Option<TrackId>,
        _enabled: bool,
    ) -> Vec<Command> {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        return self.controller.poll(_ctx, _session, _selected, _enabled);
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        Vec::new()
    }
}
