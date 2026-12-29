// SPDX-License-Identifier: AGPL-3.0-only
// Controller submenu adapted from Nota ControllerContextMenu.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use ndms_session::AutomationTarget;

const MENU: &str = "control-controller-menu";

#[derive(PartialEq)]
struct Menu {
    stamp: Stamp,
    connection: u64,
    revision: u64,
    profile: String,
    name: String,
    controls: Vec<(Address, Option<Target>, bool)>,
    changed: Vec<Target>,
}

#[derive(Clone)]
struct Edit {
    menu: Arc<Menu>,
    target: Target,
    change: Change,
}

impl Controller {
    fn controller_assignments(&self, session: &ProjectSession) -> Option<Menu> {
        let profile = self.profile.active.as_ref()?;
        let port = self.preferences.source.as_ref()?;
        if !self.input_connected()
            || self.listening_paused
            || self.test.is_some()
            || self.learn_armed.is_some()
            || self.profile_learning()
            || self.pending.is_some()
            || self.script_learn.is_some()
            || profile.protocol.is_some()
            || !profile.available_on(Some(port))
        {
            return None;
        }

        let claimed = |control: Control| {
            self.song.claims(control)
                || self.preferences.binding(port, control, session).is_some()
                || control.launch_source().is_some_and(|source| {
                    rack_learn::claims(&self.rack_mappings, source)
                        || self
                            .launch_mappings
                            .iter()
                            .any(|(_, mapping)| mapping.source == source)
                })
        };
        let controls = self
            .profile
            .controller_assignments(session, claimed)
            .map(|(address, default)| {
                if let Some(target) = self.song.pin(&self.profile, address) {
                    return (address, Some(target), true);
                }
                let role = default.filter(|key| {
                    !self.song.blocks_role(*key, |track, parameter| {
                        self.preferences.has_target(
                            port,
                            session,
                            self.selected_track,
                            track,
                            parameter,
                        )
                    })
                });
                let target = match role {
                    Some(Key::Track(track, parameter)) => track_target(track, parameter),
                    Some(Key::Send(track, bus))
                        if surface::send_level(session, track, bus).is_some() =>
                    {
                        Some(Target::Send(track, bus))
                    }
                    Some(Key::Master) => Some(Target::Master),
                    _ => None,
                };
                (address, target, false)
            })
            .collect();
        Some(Menu {
            stamp: session.stamp(),
            connection: self.connection_revision,
            revision: self.profile_revision,
            profile: profile.id.clone(),
            name: profile.name.clone(),
            controls,
            changed: self
                .song
                .changes
                .iter()
                .map(|(target, _)| *target)
                .collect(),
        })
    }

    pub(in crate::midi_monitor::controller) fn prepare_controller_menu(
        &self,
        ctx: &Context,
        session: Option<&ProjectSession>,
    ) {
        let visible = egui::Popup::is_any_open(ctx)
            || ctx.input(|i| i.pointer.secondary_clicked() || i.key_pressed(egui::Key::F10));
        let menu = session
            .filter(|_| visible)
            .and_then(|s| self.controller_assignments(s))
            .map(Arc::new);
        ctx.data_mut(|data| data.insert_temp(egui::Id::new(MENU), menu));
    }

    pub(in crate::midi_monitor::controller) fn handle_controller_menu(
        &mut self,
        ctx: &Context,
        session: Option<&ProjectSession>,
        enabled: bool,
    ) {
        let edit = ctx.data_mut(|data| {
            data.remove_temp::<Option<Edit>>(egui::Id::new(MENU))
                .flatten()
        });
        if let Some(edit) = edit
            && enabled
            && self.song_mapping_edit.is_none()
            && session
                .and_then(|s| self.controller_assignments(s))
                .as_ref()
                == Some(&edit.menu)
        {
            self.song_mapping_edit = Some((
                edit.menu.stamp,
                Command::SetControllerOverride {
                    target: edit.target,
                    change: edit.change,
                },
            ));
        }
    }
}

pub(in crate::midi_monitor) fn controller_menu(
    ui: &mut Ui,
    stamp: Stamp,
    parameter: AutomationTarget,
) {
    let target = match parameter {
        AutomationTarget::Volume { track } => Target::Gain(track),
        AutomationTarget::Pan { track } => Target::Pan(track),
        AutomationTarget::MasterVolume => Target::Master,
        AutomationTarget::Send { track, bus } => Target::Send(track, bus),
        _ => return,
    };
    let id = egui::Id::new(MENU);
    let Some(menu) = ui
        .data(|data| data.get_temp::<Option<Arc<Menu>>>(id))
        .flatten()
        .filter(|m| m.stamp == stamp)
    else {
        return;
    };
    ui.separator();
    let mut change = None;
    ui.menu_button("Controller", |ui| {
        ui.weak(&menu.name);
        let mut bound = false;
        for &(address, current, pinned) in &menu.controls {
            if current == Some(target) {
                let label = address.label();
                ui.label(if pinned {
                    format!("Pinned · {label}")
                } else {
                    label
                });
                bound = true;
            }
        }
        if !bound {
            ui.weak("Not bound");
        } else if ui.button("Unbind").clicked() {
            change = Some(Change::Unbind);
        }
        if !menu.controls.is_empty() {
            ui.menu_button("Bind to", |ui| {
                egui::ScrollArea::vertical()
                    .max_height(300.)
                    .show(ui, |ui| {
                        for &(address, _, _) in &menu.controls {
                            if ui.button(address.label()).clicked() {
                                change = Some(Change::Pin {
                                    profile: menu.profile.clone(),
                                    control: address.key(),
                                    label: address.label(),
                                });
                                ui.close();
                            }
                        }
                    });
            });
        }
        if menu.changed.contains(&target) && ui.button("Back to default").clicked() {
            change = Some(Change::Reset);
        }
        if change.is_some() {
            ui.close();
        }
    });
    if let Some(change) = change {
        ui.data_mut(|data| {
            data.insert_temp(
                id,
                Some(Edit {
                    menu,
                    target,
                    change,
                }),
            )
        });
        ui.close();
    }
}
