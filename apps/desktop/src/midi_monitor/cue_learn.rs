// SPDX-License-Identifier: AGPL-3.0-only
// Cue MIDI Learn targets follow Nota CueKey.cs and MixerView.Cue.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::card_learn::{self, OnScreen};
use eframe::egui::{Context, Id, Response, Ui};
use ndms_session::{ControllerTarget, Stamp, TrackId};
use serde::{Deserialize, Serialize};

const AVAILABLE: &str = "cue-midi-learn-available";
const PICK: &str = "cue-midi-learn-pick";

/// The transport buttons that take MIDI Learn themselves, as in MainWindow.axaml.cs.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(crate) enum Transport {
    Play,
    Stop,
    Record,
}

impl Transport {
    pub const ALL: [Self; 3] = [Self::Play, Self::Stop, Self::Record];

    pub fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Stop => "Stop",
            Self::Record => "Record",
        }
    }

    fn controller(self) -> ControllerTarget {
        match self {
            Self::Play => ControllerTarget::Play,
            Self::Stop => ControllerTarget::Stop,
            Self::Record => ControllerTarget::Record,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Cue(TrackId),
    CueLevel,
    Transport(Transport),
}

#[derive(Clone, Copy)]
pub(super) struct Pick {
    pub stamp: Stamp,
    pub target: Target,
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
    if let Some(stamp) = available(response) {
        response.context_menu(|ui| {
            cue_item(ui, track, stamp);
            super::controller::target_menu(ui, cue_target(track));
        });
    } else {
        super::button_menu(response, cue_target(track));
    }
}

/// MainWindow.axaml.cs 219 to 221.
pub(crate) fn transport_menu(ui: &Ui, response: &Response, button: Transport) {
    card_learn::control(ui, response, OnScreen::Transport(button));
    if let Some(stamp) = available(response) {
        response.context_menu(|ui| {
            let label = format!("MIDI Learn {}", button.label());
            learn_item(ui, &label, Target::Transport(button), stamp);
            super::controller::target_menu(ui, button.controller());
        });
    } else {
        super::button_menu(response, button.controller());
    }
}

pub(crate) fn level_menu(response: &Response, field: Id) -> bool {
    let mut reset = false;
    response.context_menu(|ui| {
        if ui.button(crate::settings::loc("Type value…")).clicked() {
            ui.memory_mut(|memory| memory.request_focus(field));
            ui.close();
        }
        if ui
            .button(crate::settings::loc("Reset to default"))
            .clicked()
        {
            reset = true;
            ui.close();
        }
        if let Some(stamp) = available(response) {
            cue_item(ui, None, stamp);
        }
        super::controller::target_menu(ui, cue_target(None));
    });
    reset
}

fn available(response: &Response) -> Option<Stamp> {
    response.ctx.data(|data| data.get_temp(Id::new(AVAILABLE)))
}

fn cue_target(track: Option<TrackId>) -> ControllerTarget {
    track.map_or(ControllerTarget::CueLevel, ControllerTarget::Cue)
}

fn cue_item(ui: &mut Ui, track: Option<TrackId>, stamp: Stamp) {
    let (label, target) = match track {
        Some(track) => ("MIDI Learn Cue", Target::Cue(track)),
        None => ("MIDI Learn Cue level", Target::CueLevel),
    };
    learn_item(ui, label, target, stamp);
}

fn learn_item(ui: &mut Ui, label: &str, target: Target, stamp: Stamp) {
    if ui.button(label).clicked() {
        ui.data_mut(|data| data.insert_temp(Id::new(PICK), Pick { stamp, target }));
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
