// SPDX-License-Identifier: AGPL-3.0-only
// Controller submenu adapted from Nota ControllerContextMenu.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::midi_monitor::profiles::Role;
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
    layout: Option<Arc<pages::Layout>>,
    focus: Option<(ndms_session::DeviceId, usize)>,
    available: [bool; 8],
}

#[derive(Clone)]
struct Edit {
    menu: Arc<Menu>,
    action: Action,
}

#[derive(Clone)]
enum Action {
    Assignment(Target, Change),
    Page(pages::Edit),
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
        let mut available = [false; 8];
        let controls = self
            .profile
            .controller_assignments(session, claimed)
            .map(|(address, default, role)| {
                if let Some(target) = self.song.pin(&self.profile, address) {
                    return (address, Some(target), true);
                }
                if let Role::Knob(knob) = role
                    && let Some(slot) = available.get_mut(knob)
                {
                    *slot = true;
                }
                if let Role::Action(action) = role {
                    let target = TRANSPORT
                        .iter()
                        .find(|row| row.1 == action && !self.song.unbound(row.0));
                    return (address, target.map(|row| row.0), false);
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
            available,
            layout: (!self.pages.blocked
                && self.remote_pages.is_none()
                && available.contains(&true))
            .then(|| self.pages.layout.clone()),
            focus: match self.device_knobs.first() {
                Some(surface::DeviceKnob::Local { device, .. }) if self.needs_device_knobs() => {
                    Some((*device, self.profile.surface_page))
                }
                _ => None,
            },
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
    ) -> bool {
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
            match edit.action {
                Action::Assignment(target, change) => {
                    self.song_mapping_edit = Some((
                        edit.menu.stamp,
                        Command::SetControllerOverride { target, change },
                    ))
                }
                Action::Page(edit) => {
                    self.apply_page(edit);
                    return true;
                }
            }
        }
        false
    }
}

fn published(ctx: &Context) -> Option<Arc<Menu>> {
    ctx.data(|data| data.get_temp::<Option<Arc<Menu>>>(egui::Id::new(MENU)))
        .flatten()
}

fn choose(ui: &mut Ui, menu: Arc<Menu>, action: Option<Action>) {
    if let Some(action) = action {
        let id = egui::Id::new(MENU);
        ui.data_mut(|data| data.insert_temp(id, Some(Edit { menu, action })));
        ui.close();
    }
}

fn submenu(ui: &mut Ui, menu: Arc<Menu>, contents: impl FnOnce(&mut Ui) -> Option<Action>) {
    ui.separator();
    let selected = ui
        .menu_button("Controller", |ui| {
            ui.weak(&menu.name);
            let action = contents(ui);
            if action.is_some() {
                ui.close();
            }
            action
        })
        .inner
        .flatten();
    choose(ui, menu, selected);
}

/// The submenu that a control's own menu ends with.
pub(in crate::midi_monitor) fn target_item(ui: &mut Ui, target: Target) {
    if let Some(menu) = published(ui.ctx()) {
        submenu(ui, menu.clone(), |ui| assignment(ui, &menu, target));
    }
}

/// The same choices for a control that has no menu of its own.
pub(in crate::midi_monitor) fn target_menu(response: &egui::Response, target: Target) {
    if let Some(menu) = published(&response.ctx) {
        crate::midi_monitor::context_menu(response, |ui| {
            ui.weak(&menu.name);
            let action = assignment(ui, &menu, target);
            choose(ui, menu, action);
        });
    }
}

pub(in crate::midi_monitor) fn controller_menu(
    ui: &mut Ui,
    control: &crate::control_automation::Control<'_>,
) {
    let stamp = control.session.stamp();
    let Some(menu) = published(ui.ctx()).filter(|menu| menu.stamp == stamp) else {
        return;
    };
    let target = match control.target {
        AutomationTarget::Volume { track } => Target::Gain(track),
        AutomationTarget::Pan { track } => Target::Pan(track),
        AutomationTarget::MasterVolume => Target::Master,
        AutomationTarget::Send { track, bus } => Target::Send(track, bus),
        AutomationTarget::Device { .. } => {
            if let Some(layout) = &menu.layout
                && let Some(parameter) = pages::Parameter::new(control, layout, menu.focus)
            {
                submenu(ui, menu.clone(), |ui| {
                    parameter.menu(ui, menu.available).map(Action::Page)
                });
            }
            return;
        }
        _ => return,
    };
    submenu(ui, menu.clone(), |ui| assignment(ui, &menu, target));
}

/// What drives the target now, and the ways to change that.
fn assignment(ui: &mut Ui, menu: &Menu, target: Target) -> Option<Action> {
    let mut change = None;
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
        ui.weak(crate::settings::loc("Not bound"));
    } else if ui.button(crate::settings::loc("Unbind")).clicked() {
        change = Some(Change::Unbind);
    }
    if !menu.controls.is_empty() {
        ui.menu_button(crate::settings::loc("Bind to"), |ui| {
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
    if menu.changed.contains(&target)
        && ui.button(crate::settings::loc("Back to default")).clicked()
    {
        change = Some(Change::Reset);
    }
    change.map(|value| Action::Assignment(target, value))
}
