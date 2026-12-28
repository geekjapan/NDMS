// SPDX-License-Identifier: AGPL-3.0-only
// Cue MIDI Learn targets follow Nota CueKey.cs and MixerView.Cue.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{Context, Id, Response};
use ndms_session::{Stamp, TrackId};

const AVAILABLE: &str = "cue-midi-learn-available";
const PICK: &str = "cue-midi-learn-pick";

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
    let stamp = response.ctx.data(|data| data.get_temp(Id::new(AVAILABLE)));
    if let Some(stamp) = stamp {
        response.context_menu(|ui| {
            let label = if track.is_some() {
                "MIDI Learn Cue"
            } else {
                "MIDI Learn Cue level"
            };
            if ui.button(label).clicked() {
                ui.data_mut(|data| data.insert_temp(Id::new(PICK), Pick { stamp, track }));
                ui.close();
            }
        });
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
