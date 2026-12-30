// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui;
use ndms_io::MidiPortInfo;
use ndms_mcp::{
    McpServer, MidiInputAvailability, MidiRouteView, ScriptMidiAccess, SelectedMidiInput,
    SelectedMidiOutput,
};

use crate::{record::midi_source_uid, settings::Preferences};

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);

pub(super) struct SharedPort {
    pub connection: Arc<MidiPortInfo>,
    pub handle: u64,
}

impl SharedPort {
    pub fn new(port: &Arc<MidiPortInfo>) -> Self {
        Self {
            connection: Arc::clone(port),
            handle: NEXT_HANDLE.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub fn matches(&self, current: Option<&Arc<MidiPortInfo>>) -> bool {
        current.is_some_and(|port| Arc::ptr_eq(port, &self.connection))
    }
}

#[derive(Default)]
pub(super) struct Grants {
    pub sharing: bool,
    editing: bool,
    editing_roles: bool,
    deleting_roles: bool,
    generation: Option<u64>,
    inputs: BTreeMap<i32, SharedPort>,
    outputs: BTreeMap<i32, OutputGrant>,
    playing: bool,
    scripts: ScriptMidiAccess,
    disconnected: bool,
}

struct OutputGrant {
    port: SharedPort,
    edit: bool,
    send: bool,
}

impl OutputGrant {
    fn new(port: &Arc<MidiPortInfo>) -> Self {
        Self {
            port: SharedPort::new(port),
            edit: false,
            send: false,
        }
    }
}

impl Grants {
    pub fn show(&mut self, ui: &mut egui::Ui, server: &McpServer, preferences: &Preferences) {
        if !server.has_toolset("mixer") && !server.has_toolset("arrangement") {
            return;
        }
        ui.checkbox(&mut self.sharing, loc("Share saved MIDI routes"));
        if !self.sharing {
            *self = Self::default();
            return;
        }
        ui.small(loc(
            "Only checked ports share a name and ID with MCP. Reconnects require sharing again.",
        ));
        if self.disconnected {
            ui.label(loc(
                "A shared MIDI port disconnected or changed. Check the port list.",
            ));
        }
        let inventory = preferences.midi_devices();
        let inputs = inventory.map_or(&[][..], |devices| devices.inputs.as_slice());
        for port in inputs.iter().filter_map(|p| preferences.midi_input(p.id)) {
            if !preferences.selected_midi_ports().any(|id| id == port.id) {
                continue;
            }
            let mut share = self.inputs.contains_key(&port.id);
            let label = format!("Share MIDI input {} ({})", port.name, port.id);
            if ui.checkbox(&mut share, label).changed() {
                if share {
                    self.inputs.insert(port.id, SharedPort::new(port));
                } else {
                    self.inputs.remove(&port.id);
                }
            }
            if let Some(input) = self.inputs.get(&port.id) {
                ui.small(format!("midi-input-{}", input.handle));
            }
        }
        if server.has_toolset("mixer") {
            ui.checkbox(
                &mut self.editing,
                loc("Allow MIDI input edits while stopped"),
            );
            ui.small(loc(
                "Choose MIDI inputs in Settings or Recording. MCP can edit track routes.",
            ));
        }
        if server.has_toolset("arrangement") {
            ui.checkbox(
                &mut self.editing_roles,
                loc("Allow MIDI output role edits while stopped"),
            );
            for port in crate::playback::external_midi::outputs(inventory)
                .filter_map(|p| preferences.midi_output(p.id))
            {
                let label = format!("{} ({})", port.name, port.id);
                let mut share = self.outputs.contains_key(&port.id);
                if ui
                    .checkbox(&mut share, format!("Share MIDI output {label}"))
                    .changed()
                {
                    self.scripts = ScriptMidiAccess::None;
                    if share {
                        self.outputs.insert(port.id, OutputGrant::new(port));
                    } else {
                        self.outputs.remove(&port.id);
                    }
                }
                if let Some(output) = self.outputs.get_mut(&port.id) {
                    ui.indent(("midi-output", port.id), |ui| {
                        ui.small(format!("midi-output-{}", output.port.handle));
                        ui.checkbox(&mut output.edit, format!("Allow route edits to {label}"));
                        ui.add_enabled(
                            !self.playing || output.send,
                            egui::Checkbox::new(
                                &mut output.send,
                                format!("Enable playback to {label} for this project"),
                            ),
                        );
                    });
                }
            }
            if server.has_toolset("scripting") && self.outputs.len() == 1 {
                let output = self.outputs.values().next().unwrap();
                let mut list = self.scripts != ScriptMidiAccess::None;
                ui.checkbox(
                    &mut list,
                    loc("Share this output with approved local scripts"),
                );
                let mut edit = self.scripts == ScriptMidiAccess::Edit && output.edit && list;
                if list {
                    ui.add_enabled(
                        output.edit,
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
            if self.editing_roles {
                ui.checkbox(
                    &mut self.deleting_roles,
                    loc("Allow removal of unused MIDI output roles"),
                );
            } else {
                self.deleting_roles = false;
            }
        }
    }

    pub fn script_access(&self, idle: bool) -> ScriptMidiAccess {
        if (self.playing || !idle) && self.scripts == ScriptMidiAccess::Edit {
            ScriptMidiAccess::Suspended
        } else {
            self.scripts
        }
    }

    pub fn sync(
        &mut self,
        generation: u64,
        preferences: &Preferences,
        arrangement: bool,
        playing: bool,
        failed: impl Iterator<Item = i32>,
    ) {
        if self.generation.is_some_and(|was| was != generation) || !self.sharing {
            *self = Self::default();
        }
        self.generation = Some(generation);
        self.playing = playing;
        let count = self.inputs.len() + self.outputs.len();
        self.inputs.retain(|&id, port| {
            preferences
                .selected_midi_ports()
                .any(|selected| selected == id)
                && port.matches(preferences.midi_input(id))
        });
        self.outputs
            .retain(|&id, grant| arrangement && grant.port.matches(preferences.midi_output(id)));
        for id in failed {
            self.outputs.remove(&id);
        }
        if self.outputs.len() != 1 {
            self.scripts = ScriptMidiAccess::None;
        }
        self.disconnected |= count != self.inputs.len() + self.outputs.len();
    }

    pub(super) fn input_uid(&self, device: &SharedPort) -> Option<String> {
        let port = self.inputs.get(&device.connection.id)?;
        (self.sharing && port.matches(Some(&device.connection)))
            .then(|| format!("midi-input-{}", port.handle))
    }

    pub fn playback_ports(&self) -> impl Iterator<Item = (u64, i32)> + '_ {
        self.outputs
            .iter()
            .filter_map(|(&id, grant)| grant.send.then_some((self.generation?, id)))
    }

    pub fn view(&self, selected: &[(i32, bool)], idle: bool) -> Option<MidiRouteView> {
        if !self.sharing {
            return None;
        }
        let selected_inputs = selected
            .iter()
            .filter_map(|&(id, available)| {
                let port = self.inputs.get(&id)?;
                Some(SelectedMidiInput {
                    project_uid: midi_source_uid(id),
                    handle: port.handle,
                    name: port.connection.name.clone(),
                    availability: if available {
                        MidiInputAvailability::Available
                    } else {
                        MidiInputAvailability::OverLimit
                    },
                })
            })
            .collect();
        Some(MidiRouteView {
            generation: self.generation?,
            selected_inputs,
            selected_outputs: self
                .outputs
                .iter()
                .map(|(&id, grant)| SelectedMidiOutput {
                    project_uid: id.to_string(),
                    handle: grant.port.handle,
                    name: grant.port.connection.name.clone(),
                    allow_edit: grant.edit && idle,
                })
                .collect(),
            allow_input_edit: self.editing && idle,
            allow_role_edit: self.editing_roles && idle,
            allow_role_delete: self.deleting_roles && idle,
        })
    }
}

#[cfg(test)]
mod tests;
