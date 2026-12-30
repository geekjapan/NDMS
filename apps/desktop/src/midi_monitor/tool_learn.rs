// SPDX-License-Identifier: AGPL-3.0-only
// Nota tool MIDI Learn behavior adapted from MidiLearnService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{Context, Id, Response};
use ndms_session::{LaunchSource, Stamp};

const AVAILABLE: &str = "tool-midi-learn-available";
const PICK: &str = "tool-midi-learn-pick";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Pick {
    pub stamp: Stamp,
    pub id: String,
}

pub(crate) struct Trigger {
    pub stamp: Stamp,
    pub id: String,
    pub source: LaunchSource,
    pub value: Option<f64>,
}

pub(super) fn prepare(ctx: &Context, target: Option<Pick>) {
    ctx.data_mut(|data| {
        let id = Id::new(AVAILABLE);
        if let Some(target) = target {
            data.insert_temp(id, target);
        } else {
            data.remove::<Pick>(id);
        }
    });
}

pub(crate) fn menu(response: &Response, stamp: Stamp) {
    let Some(pick) = active(&response.ctx).filter(|pick| pick.stamp == stamp) else {
        return;
    };
    response.context_menu(|ui| {
        if ui.button(loc("MIDI Learn Run")).clicked() {
            ui.data_mut(|data| data.insert_temp(Id::new(PICK), pick));
            ui.close();
        }
    });
}

pub(super) fn active(ctx: &Context) -> Option<Pick> {
    ctx.data(|data| data.get_temp(Id::new(AVAILABLE)))
}

pub(super) fn take_pick(ctx: &Context) -> Option<Pick> {
    ctx.data_mut(|data| {
        let id = Id::new(PICK);
        let pick = data.get_temp(id);
        data.remove::<Pick>(id);
        pick
    })
}
