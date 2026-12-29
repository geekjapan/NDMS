// SPDX-License-Identifier: AGPL-3.0-only
// Cue MIDI Learn targets follow Nota CueKey.cs and MixerView.Cue.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{Context, Id, Response};
use ndms_session::{ControllerTarget, Stamp, TrackId};

const AVAILABLE: &str = "cue-midi-learn-available";
const PICK: &str = "cue-midi-learn-pick";

/// The transport buttons with a Controller menu, as in MainWindow.axaml.cs 219-221.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Transport {
    Play,
    Stop,
    Record,
}

#[derive(Clone, Copy)]
pub(super) struct Pick {
    pub stamp: Stamp,
    pub track: Option<TrackId>,
}

pub(super) fn prepare(ctx: &Context, stamp: Option<Stamp>) {
    ctx.data_mut(|data| {
        let id = Id::new(AVAILABLE);
        if let Some(stamp) = stamp {
            data.insert_temp(id, stamp);
        } else {
            data.remove::<Stamp>(id);
        }
    });
}

pub(crate) fn menu(response: &Response, track: Option<TrackId>) {
    let target = track.map_or(ControllerTarget::CueLevel, ControllerTarget::Cue);
    match available(response) {
        Some(stamp) => super::context_menu(response, |ui| {
            learn_item(ui, track, stamp);
            super::target_item(ui, target);
        }),
        None => super::target_menu(response, target),
    }
}

pub(crate) fn transport_menu(response: &Response, button: Transport) {
    super::target_menu(
        response,
        match button {
            Transport::Play => ControllerTarget::Play,
            Transport::Stop => ControllerTarget::Stop,
            Transport::Record => ControllerTarget::Record,
        },
    );
}

pub(crate) fn level_menu(response: &Response, field: Id) -> bool {
    let mut reset = false;
    super::context_menu(response, |ui| {
        if ui.button("Type value…").clicked() {
            ui.memory_mut(|memory| memory.request_focus(field));
            ui.close();
        }
        if ui.button("Reset to default").clicked() {
            reset = true;
            ui.close();
        }
        if let Some(stamp) = available(response) {
            learn_item(ui, None, stamp);
        }
        super::target_item(ui, ControllerTarget::CueLevel);
    });
    reset
}

fn available(response: &Response) -> Option<Stamp> {
    response.ctx.data(|data| data.get_temp(Id::new(AVAILABLE)))
}

fn learn_item(ui: &mut eframe::egui::Ui, track: Option<TrackId>, stamp: Stamp) {
    let label = if track.is_some() {
        "MIDI Learn Cue"
    } else {
        "MIDI Learn Cue level"
    };
    if ui.button(label).clicked() {
        ui.data_mut(|data| data.insert_temp(Id::new(PICK), Pick { stamp, track }));
        ui.close();
    }
}

pub(super) fn take_pick(ctx: &Context) -> Option<Pick> {
    ctx.data_mut(|data| {
        let id = Id::new(PICK);
        let pick = data.get_temp(id);
        data.remove::<Pick>(id);
        pick
    })
}
