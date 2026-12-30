// SPDX-License-Identifier: AGPL-3.0-only
// Shared MIDI Learn switch adapted from Nota MidiCardHeader.cs. The outlines around the
// controls follow MidiLearnOverlay.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::{Translation, loc};
use std::{collections::BTreeMap, sync::Arc};

use eframe::egui::{self, Context, Id, Response, Sense, Stroke, StrokeKind, Ui};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceId, DeviceKind, Stamp, TrackId};
use serde_json::Value;

use super::{cue_learn::Transport, profiles::Target};
use crate::theme::{AMBER, GREEN, RadiusStep, color, radius, role_color};

const LEARN: &str = "midi-card-learn";

/// A control that MIDI Learn outlines and picks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum OnScreen {
    Known(Target),
    CueLevel,
    Transport(Transport),
}

pub(super) struct State {
    pub stamp: Stamp,
    pub connection: u64,
    pub armed: bool,
    pub pending: Option<(DeviceId, usize)>,
    pub mapped: BTreeMap<(DeviceId, usize), String>,
    /// The outlined control that waits for a message, and the ones that have a mapping.
    pub picked: Option<OnScreen>,
    pub assigned: Vec<OnScreen>,
    pub error: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub(super) enum Intent {
    Toggle,
    Pick(TrackId, DeviceId, usize),
    PickControl(OnScreen),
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
        let state = state
            .filter(|state| state.armed && (state.pending.is_some() || state.picked.is_some()))?;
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

/// While MIDI Learn is on, outline a control that it can map. A click then picks the control
/// instead of moving it.
pub(super) fn control(ui: &Ui, response: &Response, target: OnScreen) {
    if outline(ui, response, target)
        && let Some(state) = state(ui)
    {
        ui.data_mut(|data| {
            data.insert_temp(Id::new(LEARN), (state, Intent::PickControl(target)));
        });
    }
}

/// Whether a click picked the outlined control.
pub(super) fn outline(ui: &Ui, response: &Response, target: OnScreen) -> bool {
    // Nota maps no send either.
    if matches!(target, OnScreen::Known(Target::Send(..))) {
        return false;
    }
    let Some(state) = state(ui).filter(|state| state.armed) else {
        return false;
    };
    let rect = response.rect.expand(2.0);
    let glass = ui.interact(rect, response.id.with(LEARN), Sense::click_and_drag());
    let accent = role_color("Accent", color(AMBER));
    let (outline, wash, width) = if state.picked == Some(target) {
        (accent, 0x4D, 2.5)
    } else if state.assigned.contains(&target) {
        (role_color("Success", color(GREEN)), 0x2E, 1.5)
    } else {
        (accent, 0x26, 1.5)
    };
    ui.painter().rect(
        rect,
        f32::from(radius(RadiusStep::ValueBar, 3)),
        outline.gamma_multiply_u8(wash),
        Stroke::new(width, outline),
        StrokeKind::Inside,
    );
    // A press of any length picks it, and so does one that then moves.
    let picked = glass.clicked() || glass.drag_stopped();
    if picked {
        ui.ctx().request_repaint();
    }
    picked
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
    button_with_keys(ui, label, "", transport)
}

/// `keys` stand at the right edge, as in a menu.
pub(crate) fn button_with_keys(ui: &mut Ui, label: &str, keys: &str, transport: bool) -> bool {
    let state = state(ui);
    let armed = state.as_ref().is_some_and(|s| s.armed);
    let mut button = egui::Button::new(label).selected(armed);
    if !keys.is_empty() {
        button = button.shortcut_text(keys);
    }
    let response = ui
        .add_enabled(transport || state.is_some(), button)
        .on_hover_text(loc(
            "Select a parameter, then move a hardware control. Click again to exit MIDI Learn.",
        ))
        .on_disabled_hover_text(loc(
            "Connect a controller or enable a gamepad to use MIDI Learn.",
        ));
    response.widget_info(|| {
        let kind = egui::WidgetType::Button;
        egui::WidgetInfo::selected(kind, response.enabled(), armed, label)
    });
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
pub(crate) fn pick_control(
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
