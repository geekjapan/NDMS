// SPDX-License-Identifier: AGPL-3.0-only
// Level reading adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::LevelMeasurement;
use ndms_session::ProjectSession;
use serde_json::Value;

use super::super::profiles;

pub(in super::super) const MATCH_DESCRIPTION: &str = "Nota Level: switch to Manual with the gain set to the difference between the measured input and the target. Requires measured audio.";

/// The device as read back after `match`. The caller adds the summary of the edited device.
pub(super) fn readout(
    params: &[f32; 11],
    mut scope: [f32; 21],
    node: &Value,
    session: &ProjectSession,
) -> Value {
    // The insert has not run with the new gain yet, so its wanted gain is set here.
    let maximum = params[6] * 24.0;
    let gain = (params[9] - 0.5) * 48.0;
    scope[8] = gain.clamp(-maximum, maximum) + (params[3] - 0.5) * 24.0;
    let live = LevelMeasurement::live_text(params, &scope);
    profiles::measured_level(params, &scope, node, session, &live.into())
}
