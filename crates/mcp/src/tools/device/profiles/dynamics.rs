// SPDX-License-Identifier: AGPL-3.0-only
// Compressor, Ceiling and Level, adapted from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::json;

use super::guides;
use super::modulation::rises;
use super::reading::{Reading, Readout, peak, round};
use super::units::{Law::*, Setter, Unit, log, position};

const COMPRESSOR_HEADER: usize = 14;
const COMPRESSOR_HISTORY: usize = 2048;
pub(super) const COMPRESSOR_SCOPE: usize = COMPRESSOR_HEADER + 2 * COMPRESSOR_HISTORY;

/// The gain reduction of the last 2 s.
fn reductions(r: &Reading) -> &[f32] {
    r.scope
        .get(COMPRESSOR_HEADER + COMPRESSOR_HISTORY..COMPRESSOR_SCOPE)
        .unwrap_or_default()
}

pub(super) const COMPRESSOR: &[Readout] = &[
    ("gainReductionDb", "number", |r| r.round(4, 2)),
    ("inputPeakDb", "number", |r| r.db(0)),
    ("inputRmsDb", "number", |r| r.db(2)),
    ("outputPeakDb", "number", |r| r.db(1)),
    ("outputRmsDb", "number", |r| r.db(3)),
    ("keyPeakDb", "number", |r| r.db(5)),
    ("externalKey", "boolean", |r| r.flag(12)),
    ("attackMs", "number", |r| r.round(6, 2)),
    ("releaseMs", "number", |r| r.round(7, 1)),
    ("latencySamples", "integer", |r| r.whole(10)),
    ("sampleRate", "number", |r| r.rate(8)),
    ("hitsLast2s", "integer", |r| {
        json!(rises(reductions(r), |db| db > 1., 0.5))
    }),
    ("deepestReductionLast2sDb", "number", |r| {
        json!(round(peak(reductions(r), 0.), 1))
    }),
];

const CEILING_HEADER: usize = 40;
const LEVEL_CELLS: usize = 64;
const LOUDNESS_CELLS: usize = 120;
const LOUDNESS: usize = CEILING_HEADER + 7 * LEVEL_CELLS;
pub(super) const CEILING_SCOPE: usize = LOUDNESS + 3 * LOUDNESS_CELLS;

pub(super) const CEILING: &[Readout] = &[
    ("character", "string", |r| {
        let names = ["Clean", "Punch", "Glue"];
        json!(names[super::reading::nearest(r.p(4), 2)])
    }),
    ("ceilingDb", "number", |r| json!(round(r.p(0), 1))),
    ("truePeakMode", "boolean", |r| json!(r.on(7))),
    ("delta", "boolean", |r| json!(r.on(8))),
    ("reductionDb", "number", |r| r.round(2, 1)),
    ("avgReductionDb", "number", |r| r.round(14, 1)),
    ("maxReductionDb", "number", |r| r.round(15, 1)),
    ("maxReductionHoldDb", "number", |r| r.round(9, 1)),
    ("inputDb", "number", |r| r.level(0)),
    ("outputDb", "number", |r| r.level(1)),
    ("peakInHoldDb", "number", |r| r.level(7)),
    ("peakOutHoldDb", "number", |r| r.level(8)),
    ("truePeakHoldDb", "number", |r| r.level(10)),
    ("overShare", "number", |r| r.round(13, 3)),
    ("releaseMs", "number", |r| r.round(16, 0)),
    ("releaseMinMs", "number", |r| r.round(17, 0)),
    ("releaseMaxMs", "number", |r| r.round(18, 0)),
    ("clips", "integer", |r| r.whole(19)),
    ("momentaryLufs", "number", |r| r.level(3)),
    ("shortTermLufs", "number", |r| r.level(4)),
    ("integratedLufs", "number", |r| r.level(5)),
    ("targetLufs", "number", |r| json!(round(r.p(10), 1))),
    ("fromTargetLu", "number", |r| {
        let integrated = r.level_db(5);
        json!(if integrated > -119. {
            round(f64::from(integrated) - f64::from(r.p(10)), 1)
        } else {
            0.
        })
    }),
    ("lraLu", "number", |r| r.round(11, 1)),
    ("plrDb", "number", |r| r.round(12, 1)),
    ("measuredSeconds", "number", |r| r.round(30, 1)),
    ("latencySamples", "integer", |r| r.whole(22)),
    ("sampleRate", "number", |r| r.rate(20)),
    // The last 4 s in 16 steps of four cells.
    ("level", "object[]", |r| {
        if r.scope.len() < CEILING_SCOPE {
            return json!([]);
        }
        (0..16)
            .map(|step| {
                let row =
                    |row: usize| &r.scope[CEILING_HEADER + row * LEVEL_CELLS + step * 4..][..4];
                json!({
                    "seconds":round(-4. + (step + 1) as f64 * 0.25, 2),
                    "inputDb":round(peak(row(0), -120.), 1),
                    "outputDb":round(peak(row(1), -120.), 1),
                    "reductionDb":round(peak(row(2), 0.), 1),
                    "clipped":row(3).iter().any(|&clipped| clipped > 0.5)
                })
            })
            .collect()
    }),
    // The last 60 s in 20 steps.
    ("loudness", "object[]", |r| {
        if r.scope.len() < CEILING_SCOPE {
            return json!([]);
        }
        (1..=20)
            .map(|step: usize| {
                let row = |row| {
                    let cell = step * LOUDNESS_CELLS / 20 - 1;
                    r.round(LOUDNESS + row * LOUDNESS_CELLS + cell, 1)
                };
                json!({
                    "seconds":-60. + step as f64 * 3.,
                    "momentaryLufs":row(0),"shortTermLufs":row(1),"integratedLufs":row(2)
                })
            })
            .collect()
    }),
];

pub(super) const LEVEL_SET: Setter = Setter {
    guide: guides::LEVEL_SET,
    specs: guides::LEVEL_SET_VALUES,
    units: |_| {
        vec![
            Unit("targetLufs", Number(0, |t| (t.clamp(-36., 0.) + 36.) / 36.)),
            Unit(
                "scale",
                Choice {
                    index: 1,
                    ignored: &['-', ' '],
                    options: &[
                        &["momentary", "mom"],
                        &["shortterm", "short"],
                        &["integrated", "integ"],
                    ],
                    error: "scale must be Momentary, ShortTerm or Integrated",
                },
            ),
            Unit(
                "response",
                Choice {
                    index: 4,
                    ignored: &[],
                    options: &[&["fast"], &["slow"]],
                    error: "response must be Fast or Slow",
                },
            ),
            Unit("windowSeconds", Number(5, |s| log(s, 0.4, 25.))),
            Unit("maxGainDb", Number(6, |g| g / 24.)),
            Unit("trimDb", Number(3, |t| 0.5 + t.clamp(-12., 12.) / 24.)),
            Unit(
                "manualGainDb",
                Number(9, |g| 0.5 + g.clamp(-24., 24.) / 48.),
            ),
            Unit("truePeakSafe", Toggle(7)),
            Unit("ceilingDbtp", Number(8, |c| (c.clamp(-6., 0.) + 6.) / 6.)),
            Unit(
                "mode",
                Special(|edit, value| {
                    let manual = match value
                        .as_str()
                        .and_then(|mode| position(&["Manual", "Auto"], mode))
                    {
                        Some(mode) => mode == 0,
                        None => return Err("mode must be Auto or Manual".into()),
                    };
                    // Switching to Manual keeps the gain Auto was riding (DeviceTools.cs:958-963).
                    if manual
                        && edit.parameter(2) >= 0.5
                        && !edit.has("manualGainDb")
                        && let Some(correction) = edit.correction
                    {
                        edit.set(9, 0.5 + round(correction, 1) / 48.);
                    }
                    edit.set(2, f64::from(u8::from(!manual)));
                    Ok(())
                }),
            ),
        ]
    },
};

pub(super) const LEVEL: &[Readout] = &[
    ("mode", "string", |r| {
        json!(if r.on(2) { "Auto" } else { "Manual" })
    }),
    ("state", "string", |r| {
        json!(if r.v(18) <= 0.5 {
            "waiting for signal"
        } else if r.v(15) > 0.5 {
            "silent, holding"
        } else if !r.on(2) {
            "manual"
        } else {
            match level_limit(r) {
                1 => "held at +max gain",
                2 => "held at -max gain",
                _ if r.v(19).abs() < 1. => "on target",
                _ => "tracking",
            }
        })
    }),
    ("targetLufs", "number", |r| {
        json!(round(-36. + r.p(0) * 36., 1))
    }),
    ("reference", "string", |r| {
        json!(match (r.source.as_i64(), r.source_name.as_str()) {
            (Some(-1), _) => "none".into(),
            (_, "") => format!("track {}", r.source),
            (_, name) => format!("track {} ({name})", r.source),
        })
    }),
    ("scale", "string", |r| {
        r.choice(1, &["Momentary", "ShortTerm", "Integrated"])
    }),
    ("response", "string", |r| {
        json!(if r.on(4) { "Slow" } else { "Fast" })
    }),
    ("windowSeconds", "number", |r| json!(round(window(r), 2))),
    ("glideSeconds", "number", |r| {
        json!(round(window(r) * if r.on(4) { 1. } else { 0.25 }, 2))
    }),
    ("maxGainDb", "number", |r| json!(round(r.p(6) * 24., 1))),
    ("trimDb", "number", |r| {
        json!(round((f64::from(r.p(3)) - 0.5) * 24., 1))
    }),
    ("manualGainDb", "number", |r| {
        json!(round((f64::from(r.p(9)) - 0.5) * 48., 1))
    }),
    ("truePeakSafe", "boolean", |r| json!(r.on(7))),
    ("ceilingDbtp", "number", |r| {
        json!(round(-6. + r.p(8) * 6., 1))
    }),
    ("inputLufs", "number", |r| r.level(9)),
    ("outputLufs", "number", |r| r.level(10)),
    ("inputMomentaryLufs", "number", |r| r.level(2)),
    ("outputMomentaryLufs", "number", |r| r.level(11)),
    ("inputShortTermLufs", "number", |r| r.level(0)),
    ("outputShortTermLufs", "number", |r| r.level(1)),
    ("targetInEffectLufs", "number", |r| r.level(3)),
    ("deltaLu", "number", |r| r.round(19, 1)),
    ("correctionDb", "number", |r| r.round(12, 1)),
    ("appliedDb", "number", |r| r.round(4, 1)),
    ("wantedDb", "number", |r| r.round(8, 1)),
    ("limiterDb", "number", |r| r.round(13, 1)),
    ("truePeakDbtp", "number", |r| r.level(5)),
    ("correlation", "number", |r| r.round(6, 2)),
    ("heldBy", "string", |r| {
        json!(if r.v(20) > 0.3 && r.on(7) {
            "true-peak"
        } else {
            match level_limit(r) {
                1 => "max gain",
                2 => "max cut",
                _ => "",
            }
        })
    }),
    ("primed", "boolean", |r| r.flag(18)),
    ("silent", "boolean", |r| r.flag(15)),
    ("latencySamples", "integer", |r| r.whole(16)),
    ("sampleRate", "number", |r| r.rate(17)),
];

fn level_limit(r: &Reading) -> i32 {
    r.v(14).round_ties_even() as i32
}

fn window(r: &Reading) -> f64 {
    0.4 * 25_f64.powf(r.p(5).into())
}
