// SPDX-License-Identifier: AGPL-3.0-only
// Replacement contract adapted from Nota DAW Team and contributors (2026).

use ndms_session::{
    DeviceKind,
    rack_layout::{RackKind, RackLayout},
};
use serde_json::json;

use crate::{
    project_view::{Device, ProjectView},
    rack::{RackChains, RackKind as ScriptRackKind},
};

impl ProjectView {
    pub(crate) fn replace_track_instrument(
        &mut self,
        id: u32,
        kind: u32,
    ) -> Result<(), &'static str> {
        let index = self
            .tracks
            .iter()
            .position(|track| track.id == id)
            .ok_or("unknown trackId")?;
        let track = &self.tracks[index];
        if track.kind != "instrument" || !track.editable_instrument && track.instrument_kind != -2 {
            return Err("track has no replaceable built-in instrument");
        }
        if matches!(track.instrument_kind, 3 | 4) {
            self.automation.remove_rack_child_lanes(id);
        }
        self.clear_instrument_view(id);
        self.sidechains
            .replace_instrument(id, i64::from(kind), false);
        self.install_instrument_view(index, kind);
        Ok(())
    }

    pub(crate) fn clear_instrument_view(&mut self, id: u32) {
        self.midi_roles.forget_track(id);
        self.racks.remove(&id);
        self.rack_chains.remove(&id);
        self.rack_layouts.remove(&id);
        self.instrument_restorations.remove(&id);
        self.rhythms.remove(&id);
        self.twins.remove(&id);
        self.mosaics.remove(&id);
        self.sample_infos.remove(&id);
    }

    pub(crate) fn install_instrument_view(&mut self, index: usize, kind: u32) {
        let track = &mut self.tracks[index];
        let id = track.id;
        let node = json!({"kind":kind});
        let mut instrument = Device::capture(&node, "kind");
        let kind = instrument.kind;
        track.instrument_kind = kind;
        track.external_midi = Default::default();
        track.instrument_off = false;
        track.editable_instrument = true;
        track.groupable_instrument = ndms_session::rack_layout::can_group_instrument(&node);
        instrument.parameters = DeviceKind::Instrument.builtin_parameter_defaults(kind);
        track.parameter_instrument = Some(instrument);
        let rack = match kind {
            3 => Some((ScriptRackKind::Instrument, RackKind::Instrument)),
            4 => Some((ScriptRackKind::Drum, RackKind::Drum)),
            _ => None,
        };
        if let Some((script_kind, kind)) = rack {
            self.racks.insert(id, script_kind);
            self.rack_chains.insert(id, RackChains::for_new_track());
            self.rack_layouts.insert(id, RackLayout::empty(kind));
        }
        if kind == 12 && self.rhythms.len() < crate::rhythm::MAX_RHYTHM_TRACKS {
            self.rhythms
                .insert(id, crate::rhythm::RhythmTrack::for_new_instrument());
        }
        if track.is_builtin_twin()
            && self.twins.len() < crate::twin::MAX_TWIN_TRACKS
            && let Ok(snapshot) = ndms_session::twin::ScriptTwinSnapshot::for_new_instrument()
        {
            self.twins.insert(id, snapshot.into());
        }
        if kind == 17 && self.mosaics.len() < crate::mosaic::MAX_TRACKS {
            self.mosaics.insert(id, String::new());
        }
    }
}
