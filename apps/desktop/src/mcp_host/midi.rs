// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui;
use ndms_mcp::{McpServer, MidiRouteView, SelectedMidiInput};

use crate::record::midi_source_uid;

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(super) struct Grants {
    sharing: bool,
    editing: bool,
    editing_roles: bool,
    deleting_roles: bool,
    selection: Option<(u64, i32, u64)>,
}

impl Grants {
    pub fn show(&mut self, ui: &mut egui::Ui, server: &McpServer) {
        if server.has_toolset("mixer") || server.has_toolset("arrangement") {
            ui.checkbox(
                &mut self.sharing,
                "Share saved MIDI routes and the selected input",
            );
        }
        if self.sharing && server.has_toolset("mixer") {
            ui.checkbox(&mut self.editing, "Allow MIDI input edits while stopped");
            ui.small("Choose the MIDI input in Recording. MCP cannot open or select a device.");
        }
        if self.sharing && server.has_toolset("arrangement") {
            ui.checkbox(
                &mut self.editing_roles,
                "Allow MIDI output role edits while stopped",
            );
            if self.editing_roles {
                ui.checkbox(
                    &mut self.deleting_roles,
                    "Allow removal of unused MIDI output roles",
                );
            } else {
                self.deleting_roles = false;
            }
        }
        if !self.sharing {
            self.editing = false;
            self.editing_roles = false;
            self.deleting_roles = false;
        }
    }

    pub fn view(
        &mut self,
        generation: u64,
        selected: Option<(i32, bool)>,
        idle: bool,
    ) -> Option<MidiRouteView> {
        if !self.sharing {
            self.selection = None;
            return None;
        }
        let selected_input = selected.map(|(id, available)| {
            let handle = match self.selection {
                Some((saved_generation, saved_id, token))
                    if (saved_generation, saved_id) == (generation, id) =>
                {
                    token
                }
                _ => NEXT_HANDLE.fetch_add(1, Ordering::Relaxed),
            };
            self.selection = Some((generation, id, handle));
            SelectedMidiInput {
                project_uid: midi_source_uid(id),
                handle,
                available,
            }
        });
        if selected_input.is_none() {
            self.selection = None;
        }
        Some(MidiRouteView {
            generation,
            selected_input,
            allow_input_edit: self.editing && idle,
            allow_role_edit: self.editing_roles && idle,
            allow_role_delete: self.deleting_roles && idle,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_midi_input_handles_change_on_selection_project_switch_and_revocation() {
        let mut grants = Grants {
            sharing: true,
            editing: true,
            ..Default::default()
        };
        let first = grants
            .view(1, Some((11, true)), true)
            .unwrap()
            .selected_input
            .unwrap();
        let suspended = grants.view(1, Some((11, false)), false).unwrap();
        assert!(!suspended.allow_input_edit);
        assert_eq!(suspended.selected_input.unwrap().handle, first.handle);
        let changed = grants
            .view(1, Some((12, true)), true)
            .unwrap()
            .selected_input
            .unwrap();
        assert_ne!(changed.handle, first.handle);
        let replacement = grants
            .view(2, Some((12, true)), true)
            .unwrap()
            .selected_input
            .unwrap();
        assert_ne!(replacement.handle, changed.handle);
        grants.sharing = false;
        assert!(grants.view(2, Some((12, true)), true).is_none());
        grants.sharing = true;
        let restored = grants
            .view(2, Some((12, true)), true)
            .unwrap()
            .selected_input
            .unwrap();
        assert_ne!(restored.handle, replacement.handle);
    }
}
