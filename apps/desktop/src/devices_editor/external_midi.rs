// SPDX-License-Identifier: AGPL-3.0-only
// Output selection and role edits follow Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::playback::{
    Playback,
    external_midi::{Status, outputs},
};
use ndms_io::{MidiInventory, MidiPortInfo};
use ndms_session::{
    ExternalMidiDestination as Destination, MidiOutputRoleEdit as RoleEdit, external_midi_role,
    external_midi_route,
};

#[derive(Default)]
pub(super) struct Editor {
    ports: Vec<MidiPortInfo>,
    visible: bool,
    busy: bool,
    playing: bool,
    request: Option<(Stamp, i32, bool)>,
    selected: Option<(TrackId, i32)>,
    status: Status,
    roles: Option<Roles>,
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
        editor.status = editor
            .selected
            .and_then(|(track, id)| {
                Some(playback.midi_output_status(session, id, session.track_index(track)?))
            })
            .unwrap_or_default();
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
        format!("Channel {channel}")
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
        let field = ui.label(theme::secondary("MIDI output"));
        ComboBox::from_id_salt("external-midi-output")
            .selected_text(&label)
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                for entry in array(&manifest["midiOutputRoles"]) {
                    let Some(id) = entry["id"].as_str().filter(|id| !id.is_empty()) else {
                        continue;
                    };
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
                if ui.button("Manage roles…").clicked() {
                    self.roles = Some(Roles::default());
                    ui.close();
                }
                ui.separator();
                if self.ports.is_empty() {
                    ui.weak("No outputs connected");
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
                if ui.selectable_label(none, "None").clicked() && !none {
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
            ui.label(theme::secondary("No output assigned"));
        } else if let Ok(id) = output.parse::<i32>()
            && id.to_string() == output
            && id != 0
        {
            self.connection(ui, chain, id);
        } else {
            ui.label(theme::secondary("Not connected"));
        }
        if let Some(roles) = &mut self.roles
            && roles.show(ui.ctx(), chain, &self.ports, self.busy, commands)
        {
            self.roles = None;
        }
    }

    fn connection(&mut self, ui: &mut Ui, chain: Chain<'_>, id: i32) {
        if self.selected != Some((chain.track, id)) {
            self.selected = Some((chain.track, id));
            self.status = Status::default();
            ui.ctx().request_repaint();
        }
        let status = self.status;
        let present = self.ports.iter().any(|p| p.id == id);
        let mut enabled = status.enabled;
        let checkbox = egui::Checkbox::new(&mut enabled, "Enable port for project");
        let response = ui
            .add_enabled(status.enabled || present && !self.busy, checkbox)
            .on_hover_text(
                "Allow all tracks routed to this port to send MIDI until the project closes.",
            )
            .on_disabled_hover_text(
                "Connect the output and stop playback and recording to enable it.",
            );
        if response.changed() {
            self.request = Some((chain.session.stamp(), id, enabled));
            ui.ctx().request_repaint();
        }
        let message = if !present || status.failed {
            "Not connected"
        } else if !status.enabled && !status.shared {
            "Output disabled"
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
            ui.colored_label(WARNING, format!("Dropped events · {}", status.dropped));
        }
    }
}

#[derive(Default)]
struct Roles {
    rename: Option<(String, String)>,
    pending: Option<(Stamp, RoleEdit)>,
}

impl Roles {
    fn show(
        &mut self,
        ctx: &egui::Context,
        chain: Chain<'_>,
        ports: &[MidiPortInfo],
        busy: bool,
        commands: &mut Vec<Command>,
    ) -> bool {
        let manifest = chain.session.document().manifest();
        let roles = array(&manifest["midiOutputRoles"]);
        let stamp = chain.session.stamp();
        if self
            .pending
            .as_ref()
            .is_some_and(|(before, _)| *before != stamp)
        {
            self.pending = None;
        }
        let push =
            |commands: &mut Vec<Command>, edit| commands.push(Command::EditMidiOutputRole { edit });
        let dialog = egui::Modal::new(egui::Id::new("external-midi-roles")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 50.).clamp(250., 480.));
            ui.heading("MIDI output roles");
            if busy {
                ui.label("Stop playback and recording to rebind a role.");
            }
            if roles.is_empty() {
                ui.weak("No project output roles");
            }
            ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 180.).clamp(125., 360.))
                .show(ui, |ui| {
                    for role in roles {
                        let Some(id) = role["id"].as_str().filter(|id| !id.is_empty()) else {
                            continue;
                        };
                        let followers: Vec<_> = chain
                            .tracks
                            .iter()
                            .filter(|t| {
                                t["instrument"]["kind"] == 19
                                    && t["instrument"]["externalMidi"]["roleId"]
                                        .as_str()
                                        .is_some_and(|r| r.eq_ignore_ascii_case(id))
                            })
                            .map(|t| t["name"].as_str().unwrap_or("Untitled"))
                            .collect();
                        ui.push_id(id, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if let Some((_, text)) =
                                    self.rename.as_mut().filter(|(role, _)| role == id)
                                {
                                    ui.add(
                                        egui::TextEdit::singleline(text)
                                            .char_limit(40)
                                            .desired_width(160.),
                                    );
                                    if ui.button("Save name").clicked() {
                                        push(
                                            commands,
                                            RoleEdit::Rename {
                                                id: id.into(),
                                                name: text.clone(),
                                            },
                                        );
                                        self.rename = None;
                                    }
                                    if ui.button("Cancel").clicked() {
                                        self.rename = None;
                                    }
                                } else {
                                    ui.strong(name(role));
                                    if ui.button("Rename").clicked() {
                                        self.rename = Some((id.into(), name(role).into()));
                                    }
                                    if ui
                                        .add_enabled(followers.is_empty(), Button::new("Delete"))
                                        .clicked()
                                    {
                                        push(commands, RoleEdit::Delete { id: id.into() });
                                    }
                                }
                            });
                            ui.add_enabled_ui(!busy, |ui| {
                                ComboBox::from_id_salt("role-port")
                                    .width(215.)
                                    .truncate()
                                    .selected_text(output_name(ports, role))
                                    .show_ui(ui, |ui| {
                                        let mut choose =
                                            |label: String, target: String, display: String| {
                                                let selected = target == uid(role);
                                                if ui.selectable_label(selected, label).clicked()
                                                    && !selected
                                                {
                                                    let edit = RoleEdit::Rebind {
                                                        id: id.into(),
                                                        uid: target,
                                                        name: display,
                                                    };
                                                    if followers.is_empty() {
                                                        push(commands, edit);
                                                    } else {
                                                        self.pending = Some((stamp, edit));
                                                    }
                                                }
                                            };
                                        choose("Unbound".into(), String::new(), String::new());
                                        for port in ports {
                                            choose(
                                                port_label(port),
                                                port.id.to_string(),
                                                port.name.clone(),
                                            );
                                        }
                                    });
                            });
                            if followers.is_empty() {
                                ui.weak("Unused");
                            } else {
                                ui.label(format!("Used by {}", followers.join(", ")));
                            }
                            if let Some((
                                _,
                                RoleEdit::Rebind {
                                    id: target,
                                    uid,
                                    name,
                                },
                            )) = &self.pending
                                && target == id
                            {
                                let connected = uid.is_empty()
                                    || ports
                                        .iter()
                                        .any(|p| p.id.to_string() == *uid && p.name == *name);
                                let to = if uid.is_empty() {
                                    "Unbound".to_owned()
                                } else {
                                    format!("{name} ({uid})")
                                };
                                ui.label(format!("Move {} to {to}?", followers.join(", ")));
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(!busy && connected, Button::new("Rebind"))
                                        .clicked()
                                        && let Some((_, edit)) = self.pending.take()
                                    {
                                        push(commands, edit);
                                    }
                                    if ui.button("Cancel").clicked() {
                                        self.pending = None;
                                    }
                                });
                            }
                            ui.separator();
                        });
                    }
                });
            ui.horizontal(|ui| {
                if ui.button("Add role").clicked()
                    && let Ok(id) = chain.session.new_midi_output_role_id()
                {
                    let name = (1..)
                        .map(|i| format!("Role {i}"))
                        .find(|n| !roles.iter().any(|r| name(r).eq_ignore_ascii_case(n)))
                        .unwrap();
                    push(commands, RoleEdit::Create { id, name });
                }
                ui.button("Close").clicked()
            })
            .inner
        });
        dialog.inner || dialog.should_close()
    }
}

#[cfg(test)]
mod tests;
