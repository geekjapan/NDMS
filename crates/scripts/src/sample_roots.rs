// SPDX-License-Identifier: AGPL-3.0-only
// Sample root tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::SampleInstrumentKind;

use crate::{project_view::ProjectView, wire::Edit};

impl Edit {
    pub(crate) fn sample_root(
        &self,
        project: &ProjectView,
    ) -> Result<Option<(u32, SampleInstrumentKind, u8)>, &'static str> {
        let (track, root, kind, code) = match *self {
            Self::SetSamplerRoot {
                track_id,
                root_note,
            } => (track_id, root_note, SampleInstrumentKind::Sampler, 1),
            Self::SetGrainRoot {
                track_id,
                root_note,
            } => (track_id, root_note, SampleInstrumentKind::Grain, 10),
            _ => return Ok(None),
        };
        if project.native_instrument_kind(track) != Some(code) {
            return Err("sample root needs a matching native instrument track");
        }
        Ok(Some((track, kind, root.clamp(0, 127) as u8)))
    }
}
