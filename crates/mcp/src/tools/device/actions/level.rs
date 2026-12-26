// SPDX-License-Identifier: AGPL-3.0-only
// Level reading adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

pub(super) const MATCH_DESCRIPTION: &str = "Nota Level: switch to Manual with the gain set to the difference between the measured input and the target. Requires measured audio.";

pub(super) fn readout(params: [f32; 11], scope: [f32; 21], reference: String) -> Value {
    let p = params.map(f64::from);
    let s = scope.map(f64::from);
    let round = |value: f64| (value * 10.0).round_ties_even() / 10.0;
    let target = -36.0 + p[0] * 36.0;
    let scale = ["Momentary", "ShortTerm", "Integrated"][(p[1] * 2.0).round_ties_even() as usize];
    let trim = (p[3] - 0.5) * 24.0;
    let fast = p[4] < 0.5;
    let window = 0.4 * 25.0_f64.powf(p[5]);
    let glide = window * if fast { 0.25 } else { 1.0 };
    let maximum = p[6] * 24.0;
    let safe = p[7] >= 0.5;
    let ceiling = -6.0 + p[8] * 6.0;
    let gain = (p[9] - 0.5) * 48.0;
    let silent = s[15] > 0.5;
    let state = if silent { "silent, holding" } else { "manual" };
    let held = if safe && s[20] > 0.3 { "true-peak" } else { "" };
    json!({
        "summary":format!("target {target:.1} LUFS - {scale} - manual gain {gain:+.1} dB"),
        "live":format!("{state} - in {:.1} LUFS - out {:.1} LUFS - target {:.1} LUFS", s[9], s[10], s[3]),
        "mode":"Manual", "state":state, "targetLufs":round(target), "reference":reference,
        "scale":scale, "response":if fast { "Fast" } else { "Slow" },
        "windowSeconds":(window * 100.0).round_ties_even() / 100.0,
        "glideSeconds":(glide * 100.0).round_ties_even() / 100.0,
        "maxGainDb":round(maximum), "trimDb":round(trim), "manualGainDb":round(gain),
        "truePeakSafe":safe, "ceilingDbtp":round(ceiling),
        "inputLufs":round(s[9]), "outputLufs":round(s[10]),
        "inputMomentaryLufs":round(s[2]), "outputMomentaryLufs":round(s[11]),
        "inputShortTermLufs":round(s[0]), "outputShortTermLufs":round(s[1]),
        "targetInEffectLufs":round(s[3]), "deltaLu":round(s[19]), "correctionDb":round(s[12]),
        "appliedDb":round(s[4]), "wantedDb":round(gain.clamp(-maximum, maximum) + trim),
        "limiterDb":round(s[13]), "truePeakDbtp":round(s[5]),
        "correlation":(s[6] * 100.0).round_ties_even() / 100.0,
        "heldBy":held, "primed":true, "silent":silent,
        "latencySamples":s[16] as i32, "sampleRate":s[17],
    })
}
