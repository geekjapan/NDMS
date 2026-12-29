// SPDX-License-Identifier: AGPL-3.0-only
// Shared MIDI Learn switch adapted from Nota MidiCardHeader.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::{Translation, loc};
use std::{collections::BTreeMap, sync::Arc};

use eframe::egui::{self, Context, Id, Ui};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceId, DeviceKind, Stamp, TrackId};
use serde_json::Value;

const LEARN: &str = "midi-card-learn";

pub(super) struct State {
    pub stamp: Stamp,
    pub connection: u64,
    pub armed: bool,
    pub pending: Option<(DeviceId, usize)>,
    pub mapped: BTreeMap<(DeviceId, usize), String>,
    pub error: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub(super) enum Intent {
    Toggle,
    Pick(TrackId, DeviceId, usize),
    Cancel,
}

pub(super) fn prepare(ctx: &Context, state: Option<State>) {
    ctx.data_mut(|data| data.insert_temp(Id::new(LEARN), state.map(Arc::new)));
}

pub(super) fn take(ctx: &Context) -> Option<(Arc<State>, Intent)> {
    let (state, intent) = ctx.data_mut(|data| {
        let id = Id::new(LEARN);
        let state = data.remove_temp::<Option<Arc<State>>>(id).flatten();
        let intent = data.get_temp(id);
        data.remove::<(Arc<State>, Intent)>(id);
        (state, intent)
    });
    intent.or_else(|| {
        let state = state.filter(|state| state.armed && state.pending.is_some())?;
        let clicked = ctx.input(|input| {
            input.pointer.primary_clicked()
                || input.events.iter().any(|event| {
                    matches!(event, egui::Event::AccessKitActionRequest(request)
                        if request.action == egui::accesskit::Action::Click)
                })
        });
        clicked.then_some((state, Intent::Cancel))
    })
}

fn state(ui: &Ui) -> Option<Arc<State>> {
    ui.data(|data| data.get_temp::<Option<Arc<State>>>(Id::new(LEARN)))
        .flatten()
}

pub(crate) fn toggle(ctx: &Context) {
    ctx.data_mut(|data| {
        let id = Id::new(LEARN);
        if let Some(state) = data.get_temp::<Option<Arc<State>>>(id).flatten() {
            data.insert_temp(id, (state, Intent::Toggle));
        }
    });
    ctx.request_repaint();
}

pub(crate) fn button(ui: &mut Ui, label: &str, transport: bool) -> bool {
    let state = state(ui);
    let armed = state.as_ref().is_some_and(|s| s.armed);
    let response = ui
        .add_enabled(
            transport || state.is_some(),
            egui::Button::new(label).selected(armed),
        )
        .on_hover_text(loc(
            "Select a parameter, then move a hardware control. Click again to exit MIDI Learn.",
        ))
        .on_disabled_hover_text(loc(
            "Connect a controller or enable a gamepad to use MIDI Learn.",
        ));
    if response.clicked() {
        toggle(ui.ctx());
    }
    response.clicked()
}

pub(crate) fn header(
    ui: &mut Ui,
    document: &ProjectDocument,
    track: TrackId,
    (device, stage, node): (DeviceId, DeviceKind, &Value),
    mini: bool,
) -> bool {
    if !mini {
        button(ui, "MIDI Learn", false);
    }
    let Some(state) = state(ui).filter(|state| state.armed) else {
        return false;
    };
    let pending = state.pending.filter(|(id, _)| *id == device);
    let mut intent = None;
    if pending.is_some() {
        ui.small(loc("Move a control or press a button."));
        if ui.small_button(loc("Cancel")).clicked() {
            intent = Some(Intent::Cancel);
        }
    } else {
        ui.small(loc("Select a parameter to learn."));
    }
    if let Some(error) = state.error {
        ui.label(error);
    }
    egui::ScrollArea::vertical()
        .id_salt(("learn", device))
        .max_height(260.0)
        .show(ui, |ui| {
            for (index, name, ..) in
                crate::devices_editor::learnable_parameters(document, stage, node)
            {
                let picked = pending == Some((device, index));
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(egui::Button::selectable(picked, name).truncate())
                        .clicked()
                    {
                        intent = Some(Intent::Pick(track, device, index));
                    }
                    if let Some(source) = state.mapped.get(&(device, index)) {
                        ui.small(source);
                    }
                });
            }
        });
    if let Some(intent) = intent {
        ui.data_mut(|data| data.insert_temp(Id::new(LEARN), (state, intent)));
        ui.ctx().request_repaint();
    }
    true
}

/// The pick for one control of a card that has no parameter list, while MIDI Learn is armed.
pub(crate) fn control(
    ui: &mut Ui,
    label: &str,
    (track, device, index): (TrackId, DeviceId, usize),
) {
    let Some(state) = state(ui).filter(|state| state.armed) else {
        return;
    };
    let pending = state.pending == Some((device, index));
    ui.horizontal_wrapped(|ui| {
        let intent = if pending {
            ui.small(loc("Move a control or press a button."));
            ui.small_button(loc("Cancel"))
                .clicked()
                .then_some(Intent::Cancel)
        } else {
            let label = Translation::shared(ui.ctx()).format("Learn {0}", &[label]);
            ui.add(egui::Button::new(label).fill(crate::theme::AMBER_WELL))
                .clicked()
                .then_some(Intent::Pick(track, device, index))
        };
        if let Some(source) = state.mapped.get(&(device, index)) {
            ui.small(source);
        }
        if let Some(intent) = intent {
            ui.data_mut(|data| data.insert_temp(Id::new(LEARN), (Arc::clone(&state), intent)));
            ui.ctx().request_repaint();
        }
    });
}
