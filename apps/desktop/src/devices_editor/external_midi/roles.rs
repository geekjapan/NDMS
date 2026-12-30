// SPDX-License-Identifier: AGPL-3.0-only
// Project role management follows Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::loc;

fn push(commands: &mut Vec<Command>, edit: RoleEdit) {
    commands.push(Command::EditMidiOutputRole { edit });
}

// Imported IDs may be ambiguous under the project's case-insensitive lookup.
pub(super) fn unique_roles(roles: &[Value]) -> impl Iterator<Item = (&str, &Value)> {
    let entries = roles.iter().filter_map(|role| {
        let id = role["id"].as_str().filter(|id| !id.is_empty())?;
        Some((id, role))
    });
    let mut counts = std::collections::BTreeMap::new();
    for (id, _) in entries.clone() {
        *counts.entry(id.to_ascii_lowercase()).or_insert(0usize) += 1;
    }
    entries.filter(move |(id, _)| counts[&id.to_ascii_lowercase()] == 1)
}

#[derive(Default)]
pub(super) struct Roles {
    rename: Option<(String, String)>,
    pending: Option<(Stamp, RoleEdit)>,
}

impl Roles {
    pub(super) fn show(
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
        let dialog = egui::Modal::new(egui::Id::new("external-midi-roles")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 50.).clamp(250., 480.));
            ui.heading(loc("MIDI output roles"));
            if busy {
                ui.label(loc("Stop playback and recording to rebind a role."));
            }
            if roles.is_empty() {
                ui.weak(loc("No project output roles"));
            }
            ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 180.).clamp(125., 360.))
                .show(ui, |ui| {
                    for (id, role) in unique_roles(roles) {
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
                            self.title(ui, id, role, followers.is_empty(), commands);
                            if let Some(edit) = pick_port(ui, id, role, ports, busy) {
                                if followers.is_empty() {
                                    push(commands, edit);
                                } else {
                                    self.pending = Some((stamp, edit));
                                }
                            }
                            if followers.is_empty() {
                                ui.weak(loc("Unused"));
                            } else {
                                ui.label(format!("Used by {}", followers.join(", ")));
                            }
                            self.preview(ui, id, &followers, ports, busy, commands);
                            ui.separator();
                        });
                    }
                });
            ui.horizontal(|ui| {
                if ui.button(loc("Add role")).clicked()
                    && let Ok(id) = chain.session.new_midi_output_role_id()
                {
                    let name = (1..)
                        .map(|i| format!("Role {i}"))
                        .find(|n| !roles.iter().any(|r| name(r).eq_ignore_ascii_case(n)))
                        .unwrap();
                    push(commands, RoleEdit::Create { id, name });
                }
                ui.button(loc("Close")).clicked()
            })
            .inner
        });
        dialog.inner || dialog.should_close()
    }

    fn title(
        &mut self,
        ui: &mut Ui,
        id: &str,
        role: &Value,
        unused: bool,
        commands: &mut Vec<Command>,
    ) {
        ui.horizontal_wrapped(|ui| {
            if let Some((_, text)) = self.rename.as_mut().filter(|(role, _)| role == id) {
                ui.add(
                    egui::TextEdit::singleline(text)
                        .char_limit(40)
                        .desired_width(160.),
                );
                if ui.button(loc("Save name")).clicked() {
                    push(
                        commands,
                        RoleEdit::Rename {
                            id: id.into(),
                            name: text.clone(),
                        },
                    );
                    self.rename = None;
                }
                if ui.button(loc("Cancel")).clicked() {
                    self.rename = None;
                }
            } else {
                ui.strong(name(role));
                if ui.button(loc("Rename")).clicked() {
                    self.rename = Some((id.into(), name(role).into()));
                }
                if ui.add_enabled(unused, Button::new(loc("Delete"))).clicked() {
                    push(commands, RoleEdit::Delete { id: id.into() });
                }
            }
        });
    }

    fn preview(
        &mut self,
        ui: &mut Ui,
        id: &str,
        followers: &[&str],
        ports: &[MidiPortInfo],
        busy: bool,
        commands: &mut Vec<Command>,
    ) {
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
                    .add_enabled(!busy && connected, Button::new(loc("Rebind")))
                    .clicked()
                    && let Some((_, edit)) = self.pending.take()
                {
                    push(commands, edit);
                }
                if ui.button(loc("Cancel")).clicked() {
                    self.pending = None;
                }
            });
        }
    }
}

fn pick_port(
    ui: &mut Ui,
    id: &str,
    role: &Value,
    ports: &[MidiPortInfo],
    busy: bool,
) -> Option<RoleEdit> {
    let mut edit = None;
    ui.add_enabled_ui(!busy, |ui| {
        ComboBox::from_id_salt("role-port")
            .width(215.)
            .truncate()
            .selected_text(output_name(ports, role))
            .show_ui(ui, |ui| {
                let mut choose = |label: String, target: String, display: String| {
                    let selected = target == uid(role);
                    if ui.selectable_label(selected, label).clicked() && !selected {
                        edit = Some(RoleEdit::Rebind {
                            id: id.into(),
                            uid: target,
                            name: display,
                        });
                    }
                };
                choose("Unbound".into(), String::new(), String::new());
                for port in ports {
                    choose(port_label(port), port.id.to_string(), port.name.clone());
                }
            });
    });

    edit
}
