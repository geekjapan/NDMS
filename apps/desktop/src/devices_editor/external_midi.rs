// SPDX-License-Identifier: AGPL-3.0-only
// Output selection and role edits follow Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

mod roles;

use super::*;
use crate::playback::{
    Playback,
    external_midi::{Status, outputs},
};
use crate::settings::loc;
use ndms_io::{MidiInventory, MidiPortInfo};
use ndms_session::{
    ExternalMidiDestination as Destination, MidiOutputRoleEdit as RoleEdit, external_midi_role,
    external_midi_route,
};
use roles::{Roles, unique_roles};

#[derive(Default)]
pub(super) struct Editor {
    ports: Vec<MidiPortInfo>,
    visible: bool,
    busy: bool,
    playing: bool,
    request: Option<(Stamp, i32, bool)>,
    /// The routes of the cards in the dock and in the windows, and what is known about them.
    shown: Vec<(TrackId, i32)>,
    statuses: Vec<((TrackId, i32), Status)>,
    /// The dialog belongs to the card that opened it.
    roles: Option<(TrackId, Roles)>,
}

impl DeviceEditor {
    pub(crate) fn sync_midi_outputs(
        &mut self,
        session: &ProjectSession,
        playback: &mut Playback,
        inventory: Option<&MidiInventory>,
        recording: bool,
    ) {
        let editor = &mut self.external;
        if let Some((stamp, id, enabled)) = editor.request.take()
            && stamp == session.stamp()
            && (!recording || !enabled)
        {
            playback.set_midi_output_enabled(session, inventory, id, enabled);
        }
        editor.playing = playback.playing;
        editor.busy = recording || playback.playing || playback.preparing;
        if !std::mem::take(&mut editor.visible) {
            return;
        }
        editor.ports.clear();
        editor.ports.extend(outputs(inventory).cloned());
        editor.statuses.clear();
        for (track, id) in std::mem::take(&mut editor.shown) {
            let status = session
                .track_index(track)
                .map(|row| playback.midi_output_status(session, id, row));
            editor
                .statuses
                .push(((track, id), status.unwrap_or_default()));
        }
    }
}

fn uid(route: &Value) -> &str {
    route["outputUid"].as_str().unwrap_or_default()
}

fn name(role: &Value) -> &str {
    role["name"].as_str().unwrap_or("Unnamed role")
}

fn port_label(port: &MidiPortInfo) -> String {
    format!("{} ({})", port.name, port.id)
}

fn output_name(ports: &[MidiPortInfo], route: &Value) -> String {
    let uid = uid(route);
    if uid.is_empty() {
        return "Unbound".into();
    }
    ports
        .iter()
        .find(|port| port.id.to_string() == uid)
        .map(port_label)
        .unwrap_or_else(|| {
            let saved = route["outputName"]
                .as_str()
                .filter(|name| !name.is_empty())
                .unwrap_or(uid);
            format!("{saved} · Not connected")
        })
}

fn channel_label(channel: u8) -> String {
    if channel == 0 {
        "Keep channels (MPE)".into()
    } else {
        crate::settings::loc_format("Channel {0}", &[&channel.to_string()])
    }
}

impl Editor {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
    ) {
        self.visible = true;
        crate::midi_monitor::ports::overview(ui.ctx());
        let manifest = chain.session.document().manifest();
        let settings = &card.value["externalMidi"];
        let role = external_midi_role(manifest, settings);
        let route = external_midi_route(manifest, settings);
        let output = route.map(uid).unwrap_or_default();
        let channel = settings["channel"]
            .as_u64()
            .filter(|c| *c <= 16)
            .unwrap_or(1) as u8;
        let label = match (role, route) {
            (_, None) => "Missing output role".to_owned(),
            (Some(r), _) => name(r).to_owned(),
            (_, Some(r)) if !output.is_empty() => output_name(&self.ports, r),
            _ => "Choose output".to_owned(),
        };
        let mut select = |destination| {
            commands.push(Command::SetExternalMidi {
                track: chain.track,
                destination,
            })
        };
        let width = ui.available_width().min(196.);
        let field = ui.label(theme::secondary(loc("MIDI output")));
        ComboBox::from_id_salt("external-midi-output")
            .selected_text(&label)
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                for (id, entry) in unique_roles(array(&manifest["midiOutputRoles"])) {
                    let selected = role.is_some_and(|r| std::ptr::eq(r, entry));
                    let title = if uid(entry).is_empty() {
                        name(entry).to_owned()
                    } else {
                        format!("{} → {}", name(entry), output_name(&self.ports, entry))
                    };
                    if ui.selectable_label(selected, title).clicked() && !selected {
                        select(Destination::Role { id: id.to_owned() });
                    }
                }
                if ui.button(loc("Manage roles…")).clicked() {
                    self.roles = Some((chain.track, Roles::default()));
                    ui.close();
                }
                ui.separator();
                if role.is_none()
                    && !output.is_empty()
                    && !self.ports.iter().any(|p| p.id.to_string() == output)
                {
                    ui.add_enabled(false, egui::Button::selectable(true, &label));
                }
                if self.ports.is_empty() {
                    ui.weak(loc("No outputs connected"));
                }
                for port in &self.ports {
                    let id = port.id.to_string();
                    let selected = role.is_none() && output == id;
                    if ui.selectable_label(selected, port_label(port)).clicked() && !selected {
                        select(Destination::Port {
                            uid: id,
                            name: port.name.clone(),
                            channel,
                        });
                    }
                }
                let none = role.is_none() && route.is_some() && output.is_empty();
                if ui.selectable_label(none, loc("None")).clicked() && !none {
                    select(Destination::None);
                }
            })
            .response
            .labelled_by(field.id)
            .on_hover_text(label);
        ComboBox::from_id_salt("external-midi-channel")
            .selected_text(channel_label(channel))
            .width(width)
            .height(405.)
            .show_ui(ui, |ui| {
                for c in (1..=16).chain([0]) {
                    if ui
                        .selectable_label(c == channel, channel_label(c))
                        .clicked()
                        && c != channel
                    {
                        select(Destination::Channel { channel: c });
                    }
                }
            });
        if let Some(route) = route
            && role.is_some()
            && !output.is_empty()
        {
            let port = output_name(&self.ports, route);
            ui.add(egui::Label::new(&port).truncate())
                .on_hover_text(port);
        }
        if output.is_empty() {
            ui.label(theme::secondary(loc("No output assigned")));
        } else if let Ok(id) = output.parse::<i32>()
            && id.to_string() == output
            && id != 0
        {
            self.connection(ui, chain, id);
        } else {
            ui.label(theme::secondary(loc("Not connected")));
        }
        if let Some((track, roles)) = &mut self.roles
            && *track == chain.track
            && roles.show(ui.ctx(), chain, &self.ports, self.busy, commands)
        {
            self.roles = None;
        }
    }

    fn connection(&mut self, ui: &mut Ui, chain: Chain<'_>, id: i32) {
        let route = (chain.track, id);
        if !self.shown.contains(&route) {
            self.shown.push(route);
        }
        let known = self.statuses.iter().find(|(owner, _)| *owner == route);
        if known.is_none() {
            ui.ctx().request_repaint();
        }
        let status = known.map_or_else(Status::default, |(_, status)| *status);
        let present = self.ports.iter().any(|p| p.id == id);
        let mut enabled = status.enabled;
        let checkbox = egui::Checkbox::new(&mut enabled, "Enable port for project");
        let response = ui
            .add_enabled(status.enabled || present && !self.busy, checkbox)
            .on_hover_text(loc(
                "Allow all tracks routed to this port to send MIDI until the project closes.",
            ))
            .on_disabled_hover_text(loc(
                "Connect the output and stop playback and recording to enable it.",
            ));
        if response.changed() {
            self.request = Some((chain.session.stamp(), id, enabled));
            ui.ctx().request_repaint();
        }
        let message = if !present || status.failed {
            "Not connected"
        } else if !status.enabled && !status.shared {
            "Output disabled"
        } else if chain.node["instrument"]["bypassed"] == true {
            "Bypassed"
        } else if chain.node["mute"] == true {
            "Muted"
        } else if !status.attached {
            "Waiting for audio route"
        } else if self.playing {
            "Sending MIDI"
        } else {
            "Ready"
        };
        ui.label(theme::secondary(message));
        if status.shared {
            ui.small("Also enabled in MCP");
        }
        if status.dropped > 0 {
            ui.colored_label(
                theme::role("Warning"),
                format!("Dropped events · {}", status.dropped),
            );
        }
    }
}

#[cfg(test)]
mod tests;
