// SPDX-License-Identifier: AGPL-3.0-only
// FollowInstrument in DeviceChainView.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::{Arc, Weak};

use eframe::egui::{Id, Ui};
use ndms_engine::MixerAutomation;
use ndms_project::ProjectDocument;
use ndms_session::TrackId;

use super::{Chain, DeviceEditor, parameters::Parameter};
use crate::{control_automation::named_slot, song::array};

/// A lane's place on the track, the control it moves and its curve.
type Lanes = Arc<[(usize, usize, MixerAutomation)]>;

impl DeviceEditor {
    /// The instrument's controls stand where their lanes are at the playhead. Values rest while
    /// the pointer holds something on the card, and a control taken over by hand keeps its own.
    pub(super) fn follow_lanes(
        &mut self,
        ui: &Ui,
        chain: Chain<'_>,
        kind: i32,
        params: &mut [Parameter],
    ) {
        let held = ui.input(|input| {
            let origin = input.pointer.press_origin();
            input.pointer.any_down() && origin.is_some_and(|at| ui.clip_rect().contains(at))
        });
        if !held {
            self.followed = self.playhead;
        }
        let lanes = lanes(ui, chain, kind);
        if lanes.is_empty() {
            return;
        }
        let track = Some(chain.track);
        let overridden: Vec<_> = chain.session.overridden_automation(track).collect();
        for (lane, index, curve) in lanes.iter() {
            if !overridden.contains(lane)
                && let Some(parameter) = params.iter_mut().find(|p| p.index == *index)
            {
                parameter.follow(curve.value_at(self.followed).into());
            }
        }
    }
}

fn lanes(ui: &Ui, chain: Chain<'_>, kind: i32) -> Lanes {
    type Cache = (Weak<ProjectDocument>, TrackId, Lanes);
    let key = Id::new("instrument-lanes");
    let identity = chain.session.document_identity();
    let cached = ui.data(|data| data.get_temp::<Cache>(key));
    if let Some((_, _, lanes)) =
        cached.filter(|(document, track, _)| document.ptr_eq(&identity) && *track == chain.track)
    {
        return lanes;
    }
    let mut registrations = ndms_instruments::REGISTRATIONS.iter();
    let registration = registrations.find(|entry| entry.kind == kind);
    let lanes: Lanes = array(&chain.node["automation"])
        .iter()
        .enumerate()
        .filter(|(_, lane)| named_slot(lane, -1) && lane["suppressRead"] != true)
        .filter_map(|(at, lane)| {
            let id = lane["pluginParamId"].as_str()?;
            let index = registration?.parameters.iter().position(|p| p.id == id)?;
            let points = serde_json::from_value(lane["points"].clone()).ok()?;
            let curve = MixerAutomation::new(points).ok()?;
            (!curve.points().is_empty()).then_some((at, index, curve))
        })
        .collect();
    ui.data_mut(|data| data.insert_temp::<Cache>(key, (identity, chain.track, lanes.clone())));
    lanes
}
