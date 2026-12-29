// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui;
use ndms_io::MidiPortInfo;
use ndms_mcp::{McpServer, MidiRouteView, ScriptMidiAccess, SelectedMidiInput, SelectedMidiOutput};

use crate::record::midi_source_uid;

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(super) struct Grants {
    sharing: bool,
    editing: bool,
    editing_roles: bool,
    deleting_roles: bool,
    input_generation: Option<u64>,
    input_handles: BTreeMap<i32, u64>,
    output: OutputGrant,
}

#[derive(Default)]
struct OutputGrant {
    playing: bool,
    generation: Option<u64>,
    ports: Vec<MidiPortInfo>,
    // The handle changes with the selection and never contains the native port id.
    selected: Option<(i32, u64)>,
    edit: bool,
    send: bool,
    scripts: ScriptMidiAccess,
    error: Option<String>,
}

impl OutputGrant {
    fn select(&mut self, id: Option<i32>) {
        if id != self.selected.map(|(id, _)| id) {
            self.selected = id.map(|id| (id, NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)));
            self.edit = false;
            self.send = false;
            self.scripts = ScriptMidiAccess::None;
        }
    }

    fn refresh(&mut self, ports: Vec<MidiPortInfo>) {
        let eligible = |id| id != 0 && ports.iter().filter(|port| port.id == id).count() == 1;
        if self.selected.is_some_and(|(id, _)| !eligible(id)) {
            self.select(None);
        }
        self.ports = ports
            .iter()
            .filter(|port| eligible(port.id))
            .cloned()
            .collect();
    }

    fn show(&mut self, ui: &mut egui::Ui, scripting: bool) {
        if ui.button("Refresh MIDI outputs").clicked() {
            match ndms_io::inventory() {
                Ok(devices) => {
                    self.refresh(devices.outputs);
                    self.error = devices
                        .error
                        .map(|_| "Could not refresh MIDI devices.".into());
                }
                Err(_) => {
                    self.refresh(Vec::new());
                    self.error = Some("Could not refresh MIDI devices.".into());
                }
            }
        }
        if let Some(error) = &self.error {
            ui.label(error);
        }
        let current = self.selected.map(|(id, _)| id);
        let mut selected = current;
        egui::ComboBox::from_id_salt("mcp-external-midi-port")
            .selected_text(
                self.ports
                    .iter()
                    .find(|port| Some(port.id) == current)
                    .map_or("No MIDI output shared", |port| port.name.as_str()),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut selected, None, "No MIDI output shared");
                for port in &self.ports {
                    ui.selectable_value(
                        &mut selected,
                        Some(port.id),
                        format!("{} ({})", port.name, port.id),
                    );
                }
            });
        self.select(selected);
        if self.selected.is_some() {
            ui.checkbox(
                &mut self.edit,
                "Allow MCP to edit routes to this MIDI output",
            );
            if scripting {
                let mut list = self.scripts != ScriptMidiAccess::None;
                ui.checkbox(&mut list, "Share this output with approved local scripts");
                let mut edit = self.scripts == ScriptMidiAccess::Edit && self.edit && list;
                if list {
                    ui.add_enabled(
                        self.edit,
                        egui::Checkbox::new(
                            &mut edit,
                            "Allow local scripts to route to this output while stopped",
                        ),
                    );
                }
                self.scripts = if edit {
                    ScriptMidiAccess::Edit
                } else if list {
                    ScriptMidiAccess::List
                } else {
                    ScriptMidiAccess::None
                };
            }
            ui.add_enabled(
                !self.playing || self.send,
                egui::Checkbox::new(
                    &mut self.send,
                    "Enable MIDI output during playback for this project",
                ),
            );
        }
    }
}

impl Grants {
    pub fn show(&mut self, ui: &mut egui::Ui, server: &McpServer) {
        if server.has_toolset("mixer") || server.has_toolset("arrangement") {
            ui.checkbox(
                &mut self.sharing,
                "Share saved MIDI routes and selected MIDI inputs",
            );
        }
        if self.sharing && server.has_toolset("mixer") {
            ui.checkbox(&mut self.editing, "Allow MIDI input edits while stopped");
            ui.small("Choose MIDI inputs in Settings or Recording. MCP can edit track routes.");
        }
        if self.sharing && server.has_toolset("arrangement") {
            ui.checkbox(
                &mut self.editing_roles,
                "Allow MIDI output role edits while stopped",
            );
            self.output.show(ui, server.has_toolset("scripting"));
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
            self.output.select(None);
        }
    }

    pub fn script_access(&self, idle: bool) -> ScriptMidiAccess {
        if (self.output.playing || !idle) && self.output.scripts == ScriptMidiAccess::Edit {
            ScriptMidiAccess::Suspended
        } else {
            self.output.scripts
        }
    }

    pub fn output_permission(
        &mut self,
        generation: u64,
        arrangement: bool,
        playing: bool,
        failed: bool,
    ) -> Option<(u64, i32)> {
        if self
            .output
            .generation
            .is_some_and(|prior| prior != generation)
            || !self.sharing
            || !arrangement
            || failed
        {
            self.output.select(None);
        }
        if failed {
            self.output.error =
                Some("MIDI output disconnected. Refresh and select it again.".into());
        }
        self.output.generation = Some(generation);
        self.output.playing = playing;
        self.output
            .selected
            .filter(|_| self.output.send)
            .map(|(id, _)| (generation, id))
    }

    pub fn view(
        &mut self,
        generation: u64,
        selected: &[(i32, bool)],
        idle: bool,
    ) -> Option<MidiRouteView> {
        if !self.sharing || self.input_generation != Some(generation) {
            self.input_handles.clear();
        }
        if !self.sharing {
            return None;
        }
        self.input_generation = Some(generation);
        self.input_handles
            .retain(|id, _| selected.iter().any(|(selected_id, _)| id == selected_id));
        let selected_inputs = selected
            .iter()
            .map(|&(id, available)| SelectedMidiInput {
                project_uid: midi_source_uid(id),
                handle: *self
                    .input_handles
                    .entry(id)
                    .or_insert_with(|| NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)),
                name: String::new(),
                availability: if available {
                    ndms_mcp::MidiInputAvailability::Available
                } else {
                    ndms_mcp::MidiInputAvailability::Missing
                },
            })
            .collect();
        Some(MidiRouteView {
            generation,
            selected_inputs,
            selected_outputs: self
                .output
                .selected
                .into_iter()
                .map(|(id, handle)| SelectedMidiOutput {
                    project_uid: id.to_string(),
                    handle,
                    name: String::new(),
                    allow_edit: self.output.edit && idle,
                })
                .collect(),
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
    fn f2315_script_dispatch_and_commit_observe_same_frame_output_withdrawal() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = crate::mcp_host::appearance::http_tests::start(
            &egui::Context::default(),
            dir.path(),
            "scripting,arrangement",
            ndms_project::ProjectDocument::new(),
        );
        app.sync_mcp_grants().unwrap();
        let grant = &mut app.mcp.host.midi;
        grant.sharing = true;
        grant.output.select(Some(17));
        grant.output.edit = true;
        grant.output.scripts = ScriptMidiAccess::Edit;
        app.sync_script_views();
        let publication = |app: &crate::Desktop| {
            let workspace = app.workspace.as_ref().unwrap();
            app.mcp
                .server
                .as_ref()
                .unwrap()
                .script_live_publication(&workspace.session)
        };
        let old = publication(&app).unwrap();
        assert!(old.editable_midi_output().is_some());
        app.mcp.host.midi.output.scripts = ScriptMidiAccess::None;
        app.sync_script_views();
        assert!(publication(&app).is_none() && !old.is_current());
        app.mcp.host.midi.output.scripts = ScriptMidiAccess::Edit;
        app.sync_script_views();
        let old = publication(&app).unwrap();
        app.mcp.host.midi.output.refresh(Vec::new());
        app.sync_script_views();
        assert!(publication(&app).is_none() && old.editable_midi_output().is_none());
        app.stop_mcp();
    }

    #[test]
    fn mcp_external_midi_owner_selection_is_unique_scoped_and_revocable() {
        let mut grants = Grants {
            sharing: true,
            ..Default::default()
        };
        let fixture = |id| MidiPortInfo {
            id,
            name: "Synthetic output".into(),
        };
        assert_eq!(grants.output_permission(1, true, false, false), None);
        grants
            .output
            .refresh(vec![fixture(10), fixture(10), fixture(20)]);
        assert_eq!(
            grants
                .output
                .ports
                .iter()
                .map(|port| port.id)
                .collect::<Vec<_>>(),
            [20]
        );
        grants.output.select(Some(20));
        let original = grants.view(1, &[], true).unwrap().selected_outputs[0].handle;
        assert_eq!(grants.output_permission(1, true, false, false), None);
        assert_eq!(grants.script_access(true), ScriptMidiAccess::None);
        grants.output.scripts = ScriptMidiAccess::Edit;
        assert_eq!(grants.output_permission(1, true, true, false), None);
        assert_eq!(grants.script_access(true), ScriptMidiAccess::Suspended);
        grants.output.send = true;
        assert_eq!(
            grants.output_permission(1, true, false, false),
            Some((1, 20))
        );
        assert_eq!(grants.script_access(true), ScriptMidiAccess::Edit);
        assert_eq!(grants.script_access(false), ScriptMidiAccess::Suspended);
        assert_eq!(grants.output_permission(2, true, false, false), None);
        assert_eq!(grants.script_access(true), ScriptMidiAccess::None);
        assert!(
            grants
                .view(2, &[], true)
                .unwrap()
                .selected_outputs
                .is_empty()
        );
        grants.output.select(Some(20));
        let replacement = grants.view(2, &[], true).unwrap().selected_outputs[0].handle;
        assert_ne!(original, replacement);
        grants.output.send = true;
        assert_eq!(grants.output_permission(2, true, true, true), None);
        assert!(
            grants
                .view(2, &[], true)
                .unwrap()
                .selected_outputs
                .is_empty()
        );
    }

    #[test]
    fn mcp_midi_input_handles_change_on_selection_project_switch_and_revocation() {
        let mut grants = Grants {
            sharing: true,
            editing: true,
            ..Default::default()
        };
        let original = grants.view(1, &[(11, true), (12, true)], true).unwrap();
        let left = original.selected_inputs[0].handle;
        let right = original.selected_inputs[1].handle;
        assert_ne!(left, right);
        let suspended = grants.view(1, &[(11, false), (12, true)], false).unwrap();
        assert!(
            !suspended.allow_input_edit
                && suspended.selected_inputs[0].availability
                    == ndms_mcp::MidiInputAvailability::Missing
        );
        assert_eq!(suspended.selected_inputs[0].handle, left);

        let changed = grants.view(1, &[(12, true)], true).unwrap();
        assert_eq!(changed.selected_inputs[0].handle, right);
        let restored = grants.view(1, &[(11, true), (12, true)], true).unwrap();
        assert_ne!(restored.selected_inputs[0].handle, left);
        assert_eq!(restored.selected_inputs[1].handle, right);

        let replacement = grants.view(2, &[(12, true)], true).unwrap();
        let switched = replacement.selected_inputs[0].handle;
        assert_ne!(switched, right);
        grants.sharing = false;
        assert!(grants.view(2, &[(12, true)], true).is_none());
        grants.sharing = true;
        let restored = grants.view(2, &[(12, true)], true).unwrap();
        assert_ne!(restored.selected_inputs[0].handle, switched);
    }
}
