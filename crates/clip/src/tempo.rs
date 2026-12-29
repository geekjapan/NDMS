// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::Arc;

use ndms_transport::TempoMap;

use crate::{ClipError, invalid};

/// The song clock that clips share, counted from the song start without a renderer's seek phase.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipTempo {
    map: Arc<TempoMap>,
}

impl ClipTempo {
    pub fn prepare(tempo: &TempoMap) -> Result<Self, ClipError> {
        if !tempo.is_piecewise_linear() {
            return Err(invalid(
                "clip tempo map exceeds the playback clock resolution limit",
            ));
        }
        let mut map = tempo.clone();
        map.set_sample_phase(0.0);
        Ok(Self { map: Arc::new(map) })
    }

    /// Timeline seconds at an arrangement beat on the playback clock.
    pub fn seconds_at(&self, beat: f64) -> f64 {
        self.map.seconds_at(beat)
    }

    /// Intermediate (beat, seconds) anchors for a neutral warp on this clock.
    pub fn warp_anchors(&self, start: f64, end: f64) -> impl Iterator<Item = (f64, f64)> + '_ {
        self.map.nodes_between(start, end)
    }

    pub(crate) fn beat_at(&self, seconds: f64) -> f64 {
        self.map.beat_at_seconds(seconds)
    }

    pub(crate) fn flat_bpm(&self) -> Option<f64> {
        (!self.map.has_tempo_lane()).then(|| self.map.bpm_at(0.0))
    }
}
