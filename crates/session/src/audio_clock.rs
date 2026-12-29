// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Audio edits read Nota's TempoMap.h table, the clock their clips play on (ea4778c2).

use ndms_transport::TempoMap;
use serde_json::Value;

use crate::curves::overrides::ManualTarget;
use crate::edit::Candidate;
use crate::{ProjectSession, SessionError};

pub(crate) fn seconds_at(clock: &TempoMap, beat: f64) -> f64 {
    clock.playback_sample_at(beat, 1.0)
}

pub(crate) fn beat_at_seconds(clock: &TempoMap, seconds: f64) -> f64 {
    clock.playback_beat_at_sample(seconds, 1.0)
}

/// Source frames before a cut. Nota drops the fraction; rounding error must not drop a frame.
pub(crate) fn whole_frames(frames: f64) -> u64 {
    if (frames - frames.round()).abs() < 1e-7 {
        frames.round() as u64
    } else {
        frames as u64
    }
}

/// The project BPM. A manual tempo override holds this value.
fn authoring_bpm(manifest: &Value) -> f64 {
    manifest["transport"]["bpm"]
        .as_f64()
        .filter(|bpm| *bpm > 0.0)
        .unwrap_or(120.0)
}

/// Nota measures its 4 ms at the project BPM even where a tempo lane plays another one.
pub(crate) fn split_fade_beats(manifest: &Value) -> f64 {
    0.004 * authoring_bpm(manifest) / 60.0
}

/// The tempo lane's clock.
pub(crate) fn lane_clock(manifest: &Value) -> Result<TempoMap, SessionError> {
    let mut clock = TempoMap::from_manifest(manifest)?;
    clock.prepare_playback();
    Ok(clock)
}

impl Candidate<'_> {
    /// The clock audio is cut on: the held tempo during a manual override, else the tempo lane.
    pub(crate) fn audio_clock(&self) -> Result<TempoMap, SessionError> {
        let held = self
            .automation_overrides
            .is_some_and(|targets| targets.contains(&ManualTarget::Tempo));
        if held {
            Ok(TempoMap::constant(authoring_bpm(&self.manifest))?)
        } else {
            lane_clock(&self.manifest)
        }
    }
}

impl ProjectSession {
    /// Length in beats of the fade written at an audio cut or join.
    pub fn split_fade_beats(&self) -> f64 {
        split_fade_beats(self.document().manifest())
    }
}
