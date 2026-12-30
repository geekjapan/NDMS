// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::BTreeMap;

use ndms_mcp::{ControllerAction, HostRequestError};
use serde_json::{Value, json};

use crate::{mcp_host::midi::SharedPort, midi_monitor::InputActivity, settings::Preferences};

#[derive(Default)]
pub(super) struct Inputs {
    generation: Option<u64>,
    ports: BTreeMap<i32, Input>,
}

struct Input {
    port: SharedPort,
    enabled: bool,
    activity: Option<InputActivity>,
}

impl Input {
    fn uid(&self) -> String {
        format!("performance-{}", self.port.handle)
    }
}

impl Inputs {
    #[cfg(test)]
    pub(super) fn inject(&self, id: i32, event: ndms_io::MidiInputPoll) {
        self.ports[&id].activity.as_ref().unwrap().inject(event);
    }

    pub(super) fn show(&mut self, ui: &mut eframe::egui::Ui, prefs: &Preferences) {
        let Some(inventory) = prefs.midi_devices() else {
            return;
        };
        ui.small(loc("Choose performance inputs in MIDI settings. Sharing here includes their names, notes and CCs. Listening changes also affect playback and recording."));
        for port in inventory
            .inputs
            .iter()
            .filter_map(|p| prefs.midi_input(p.id))
        {
            let mut share = self.ports.contains_key(&port.id);
            if !share && !prefs.selected_midi_ports().any(|id| id == port.id) {
                continue;
            }
            let label = format!(
                "Share activity and listening for {} ({})",
                port.name, port.id
            );
            if ui.checkbox(&mut share, label).changed() {
                if share {
                    self.ports.insert(
                        port.id,
                        Input {
                            port: SharedPort::new(port),
                            enabled: true,
                            activity: None,
                        },
                    );
                } else {
                    self.ports.remove(&port.id);
                }
            }
            if let Some(input) = self.ports.get(&port.id) {
                ui.small(input.uid());
            }
        }
    }

    pub(super) fn sync(&mut self, generation: u64, prefs: &Preferences) {
        if self
            .generation
            .replace(generation)
            .is_some_and(|old| old != generation)
        {
            self.ports.clear();
        }
        self.ports.retain(|&id, input| {
            if !input.port.matches(prefs.midi_input(id))
                || prefs.selected_midi_ports().any(|selected| selected == id) != input.enabled
            {
                return false;
            }
            if !input.enabled || !prefs.approved_midi_ports().any(|active| active == id) {
                input.activity = None;
                return true;
            }
            if input.activity.is_none() {
                input.activity = InputActivity::open(id);
            }
            input.activity.as_mut().is_some_and(InputActivity::poll)
        });
    }

    pub(super) fn set_enabled(
        &mut self,
        uid: &str,
        enabled: bool,
        prefs: &mut Preferences,
    ) -> Result<Value, HostRequestError> {
        let (&id, input) = self
            .ports
            .iter_mut()
            .find(|(_, input)| input.uid() == uid)
            .ok_or(HostRequestError::Unavailable)?;
        if enabled != input.enabled {
            prefs.set_performance_midi_input(id, enabled);
            input.enabled = enabled;
            input.activity = None;
        }
        Ok(Value::Null)
    }

    pub(super) fn append(
        &mut self,
        action: &ControllerAction,
        response: &mut Value,
        routes: &crate::mcp_host::midi::Grants,
    ) {
        match action {
            ControllerAction::Devices => {
                if let Some(rows) = response.as_array_mut() {
                    rows.extend(self.ports.values().map(|input| {
                        let mut row = json!({
                            "uid": input.uid(),
                            "name": ndms_mcp::midi_input_name(&input.port.connection.name),
                            "enabled": input.enabled,
                            "overLimit": input.enabled && input.activity.is_none(),
                        });
                        // Route and activity permissions can be withdrawn independently.
                        if input.enabled
                            && let Some(uid) = routes.input_uid(&input.port)
                        {
                            row["routeUid"] = Value::String(uid);
                        }
                        row
                    }));
                }
            }
            ControllerAction::Activity => {
                if let Some(rows) = response.as_array_mut() {
                    for input in self.ports.values() {
                        if let Some(activity) = &input.activity {
                            activity.append(&input.uid(), rows);
                        }
                    }
                }
            }
            ControllerAction::ClearActivity => {
                for input in self.ports.values_mut() {
                    if let Some(activity) = &mut input.activity {
                        activity.clear();
                    }
                }
            }
            _ => {}
        }
    }
}
