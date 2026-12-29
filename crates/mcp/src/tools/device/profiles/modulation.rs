// SPDX-License-Identifier: AGPL-3.0-only
// Auto Filter, Orbit, Flanger, Phaser and Chorus, adapted from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

use super::guides;
use super::reading::{Reading, Readout, note, peak, round};
use super::units::{Law::*, Setter, Unit, log};

const WAVES: &[&str] = &["Sine", "Triangle", "Saw"];
const FLANGER_DIVISIONS: &[&str] = &[
    "2/1", "1/1", "1/2", "1/4D", "1/4", "1/4T", "1/8", "1/8T", "1/16",
];
const PHASER_DIVISIONS: &[&str] = &[
    "4/1", "2/1", "1/1", "1/2", "1/4D", "1/4", "1/4T", "1/8", "1/16",
];
const CHORUS_DIVISIONS: &[&str] = &[
    "4/1", "2/1", "1/1", "1/2", "1/4", "1/4T", "1/8", "1/8T", "1/16",
];
const ORBIT_DIVISIONS: &[&str] = &[
    "4/1", "2/1", "1/1", "1/2D", "1/2", "1/2T", "1/4D", "1/4", "1/4T", "1/8D", "1/8", "1/8T",
    "1/16D", "1/16", "1/16T", "1/32",
];
const STAGES: [i64; 5] = [2, 4, 6, 8, 12];

fn waveform() -> Unit {
    Unit(
        "waveform",
        Choice {
            index: 5,
            ignored: &[],
            options: &[&["sine", "sin"], &["triangle", "tri"], &["saw", "sawtooth"]],
            error: "waveform must be Sine, Triangle or Saw",
        },
    )
}

/// The free rate, 0.02..8 Hz.
fn rate(sync: usize) -> Unit {
    Unit(
        "rateHz",
        Rate {
            index: 0,
            sync,
            low: 0.02,
            ratio: 400.,
        },
    )
}

fn division(index: usize, sync: usize, names: &'static [&'static str]) -> Unit {
    Unit("division", Division { index, sync, names })
}

pub(super) const FLANGER_SET: Setter = Setter {
    guide: guides::FLANGER_SET,
    specs: guides::FLANGER_SET_VALUES,
    units: |_| {
        vec![
            waveform(),
            rate(6),
            Unit("sync", Toggle(6)),
            division(7, 6, FLANGER_DIVISIONS),
            Unit("stereoDeg", Number(8, |d| d.clamp(0., 180.) / 180.)),
            Unit("delayMs", Number(1, |ms| log(ms, 0.1, 80.))),
            Unit("depthPercent", Number(2, |p| p / 100.)),
            Unit(
                "feedbackPercent",
                Number(3, |p| 0.5 + p.clamp(-95., 95.) / 190.),
            ),
            Unit("mixPercent", Number(4, |p| p / 100.)),
        ]
    },
};

pub(super) const PHASER_SET: Setter = Setter {
    guide: guides::PHASER_SET,
    specs: guides::PHASER_SET_VALUES,
    units: |_| {
        vec![
            Unit(
                "stages",
                Integer(
                    9,
                    |n| {
                        let index = STAGES.iter().position(|&stages| stages == n)?;
                        Some(index as f64 / 4.)
                    },
                    "stages must be 2, 4, 6, 8 or 12",
                ),
            ),
            waveform(),
            rate(6),
            Unit("sync", Toggle(6)),
            division(7, 6, PHASER_DIVISIONS),
            Unit("stereoDeg", Number(8, |d| d.clamp(0., 180.) / 180.)),
            Unit("centerHz", Number(1, |hz| log(hz, 50., 100.))),
            Unit("depthOctaves", Number(2, |o| o.clamp(0., 3.) / 3.)),
            Unit(
                "feedbackPercent",
                Number(3, |p| 0.5 + p.clamp(-95., 95.) / 190.),
            ),
            Unit("mixPercent", Number(4, |p| p / 100.)),
        ]
    },
};

pub(super) const CHORUS_SET: Setter = Setter {
    guide: guides::CHORUS_SET,
    specs: guides::CHORUS_SET_VALUES,
    units: |_| {
        vec![
            Unit(
                "mode",
                Choice {
                    index: 1,
                    ignored: &[],
                    options: &[&["classic"], &["ensemble"], &["vibrato"]],
                    error: "mode must be Classic, Ensemble or Vibrato",
                },
            ),
            rate(2),
            Unit("sync", Toggle(2)),
            division(3, 2, CHORUS_DIVISIONS),
            Unit("offsetDeg", Number(4, |d| d.clamp(0., 180.) / 180.)),
            Unit("hpfHz", Number(5, |hz| log(hz, 20., 100.))),
            Unit("amountPercent", Number(6, |p| p / 100.)),
            Unit(
                "feedbackPercent",
                Number(7, |p| 0.5 + p.clamp(-90., 90.) / 180.),
            ),
            Unit("widthPercent", Number(8, |p| p / 200.)),
            Unit("warmthPercent", Number(9, |p| p / 100.)),
            Unit("mixPercent", Number(10, |p| p / 100.)),
        ]
    },
};

/// The feedback of Flanger and Phaser, −0.95..0.95.
fn feedback(r: &Reading) -> f64 {
    (f64::from(r.p(3)) - 0.5) * 1.9
}

fn feedback_mode(r: &Reading, neutral: &str) -> Value {
    let feedback = feedback(r);
    json!(if feedback.abs() >= 0.85 {
        "resonant"
    } else if feedback <= -0.15 {
        "negative"
    } else if feedback >= 0.15 {
        "positive"
    } else {
        neutral
    })
}

pub(super) const FLANGER: &[Readout] = &[
    ("waveform", "string", |r| r.choice(5, WAVES)),
    ("sync", "boolean", |r| json!(r.on(6))),
    ("division", "string", |r| r.choice(7, FLANGER_DIVISIONS)),
    ("rateHz", "number", |r| r.round(6, 3)),
    ("periodMs", "number", |r| r.period_ms(6)),
    ("stereoDeg", "number", |r| json!(round(r.p(8) * 180., 0))),
    ("delayMs", "number", |r| {
        json!(round(0.1 * 80_f64.powf(r.p(1).into()), 2))
    }),
    ("depthPercent", "number", |r| json!(round(r.p(2) * 100., 1))),
    ("feedbackPercent", "number", |r| {
        json!(round(feedback(r) * 100., 1))
    }),
    ("mixPercent", "number", |r| json!(round(r.p(4) * 100., 1))),
    ("mode", "string", |r| feedback_mode(r, "through")),
    ("tauMinMs", "number", |r| r.round(12, 2)),
    ("tauMaxMs", "number", |r| r.round(13, 2)),
    ("tauLMs", "number", |r| r.round(3, 2)),
    ("tauRMs", "number", |r| r.round(4, 2)),
    ("notchHz", "number", |r| r.round(14, 0)),
    ("notchMinHz", "number", |r| r.round(15, 0)),
    ("notchMaxHz", "number", |r| r.round(16, 0)),
    ("nullDb", "number", |r| r.round(17, 1)),
    ("peakDb", "number", |r| r.round(18, 1)),
    ("windowPhase", "number", |r| r.round(5, 3)),
    ("locked", "boolean", |r| r.flag(9)),
    ("playing", "boolean", |r| r.flag(8)),
    ("bpm", "number", |r| r.round(7, 2)),
    ("inputPeakDb", "number", |r| r.level(0)),
    ("outputPeakLDb", "number", |r| r.level(1)),
    ("outputPeakRDb", "number", |r| r.level(2)),
    ("signal", "boolean", |r| r.flag(22)),
    ("sampleRate", "number", |r| r.rate(10)),
];

pub(super) const PHASER: &[Readout] = &[
    ("stages", "integer", |r| json!(STAGES[r.step(9, 4)])),
    ("notches", "integer", |r| {
        json!(STAGES[r.step(9, 4)] / 2 - i64::from(feedback(r) < 0.))
    }),
    ("waveform", "string", |r| r.choice(5, WAVES)),
    ("sync", "boolean", |r| json!(r.on(6))),
    ("division", "string", |r| r.choice(7, PHASER_DIVISIONS)),
    ("rateHz", "number", |r| r.round(6, 3)),
    ("periodMs", "number", |r| r.period_ms(6)),
    ("stereoDeg", "number", |r| json!(round(r.p(8) * 180., 0))),
    ("centerHz", "number", |r| {
        json!(round(50. * 100_f64.powf(r.p(1).into()), 0))
    }),
    ("depthOctaves", "number", |r| json!(round(r.p(2) * 3., 2))),
    ("feedbackPercent", "number", |r| {
        json!(round(feedback(r) * 100., 1))
    }),
    ("mixPercent", "number", |r| json!(round(r.p(4) * 100., 1))),
    ("mode", "string", |r| feedback_mode(r, "clean")),
    ("fcMinHz", "number", |r| r.round(12, 0)),
    ("fcMaxHz", "number", |r| r.round(13, 0)),
    ("fcLHz", "number", |r| r.round(3, 0)),
    ("fcRHz", "number", |r| r.round(4, 0)),
    ("notchHz", "number", |r| r.round(14, 0)),
    ("notchMinHz", "number", |r| r.round(15, 0)),
    ("notchMaxHz", "number", |r| r.round(16, 0)),
    ("nullDb", "number", |r| r.round(17, 1)),
    ("peakDb", "number", |r| r.round(18, 1)),
    ("windowPhase", "number", |r| r.round(5, 3)),
    ("locked", "boolean", |r| r.flag(9)),
    ("playing", "boolean", |r| r.flag(8)),
    ("bpm", "number", |r| r.round(7, 2)),
    ("inputPeakDb", "number", |r| r.level(0)),
    ("outputPeakLDb", "number", |r| r.level(1)),
    ("outputPeakRDb", "number", |r| r.level(2)),
    ("signal", "boolean", |r| r.flag(22)),
    ("sampleRate", "number", |r| r.rate(10)),
];

const ENSEMBLE: usize = 1;
const VIBRATO: usize = 2;

fn chorus_mode(r: &Reading) -> usize {
    r.step(1, 2)
}

pub(super) const CHORUS: &[Readout] = &[
    ("mode", "string", |r| {
        r.choice(1, &["Classic", "Ensemble", "Vibrato"])
    }),
    ("voices", "integer", |r| {
        json!(if chorus_mode(r) == ENSEMBLE { 3 } else { 2 })
    }),
    ("sync", "boolean", |r| json!(r.on(2))),
    ("division", "string", |r| r.choice(3, CHORUS_DIVISIONS)),
    ("rateHz", "number", |r| r.round(10, 3)),
    ("periodMs", "number", |r| r.period_ms(10)),
    ("offsetDeg", "number", |r| {
        json!(if chorus_mode(r) == ENSEMBLE {
            120.
        } else {
            round(r.p(4) * 180., 0)
        })
    }),
    ("hpfHz", "number", |r| {
        json!(if r.p(5) < 0.01 {
            0.
        } else {
            round(20. * 100_f64.powf(r.p(5).into()), 0)
        })
    }),
    ("amountPercent", "number", |r| {
        json!(round(r.p(6) * 100., 1))
    }),
    ("feedbackPercent", "number", |r| {
        json!(round((f64::from(r.p(7)) - 0.5) * 1.8 * 100., 1))
    }),
    ("widthPercent", "number", |r| json!(round(r.p(8) * 200., 0))),
    ("warmthPercent", "number", |r| {
        json!(round(r.p(9) * 100., 1))
    }),
    ("mixPercent", "number", |r| {
        json!(if chorus_mode(r) == VIBRATO {
            100.
        } else {
            round(r.p(10) * 100., 1)
        })
    }),
    ("state", "string", |r| {
        json!(if r.bypassed {
            "bypass"
        } else if chorus_mode(r) == VIBRATO {
            "wet only"
        } else if ((f64::from(r.p(7)) - 0.5) * 1.8).abs() >= 0.6 {
            "resonant"
        } else if chorus_mode(r) == ENSEMBLE {
            "3 voices"
        } else {
            "2 voices"
        })
    }),
    ("delayMinMs", "number", |r| r.round(16, 2)),
    ("delayMaxMs", "number", |r| r.round(17, 2)),
    ("maxCents", "number", |r| r.round(18, 1)),
    // An IReadOnlyList, which the pinned type names give as a plain object.
    ("voicesNow", "object", |r| {
        let names: &[&str] = if chorus_mode(r) == ENSEMBLE {
            &["V1", "V2", "V3"]
        } else {
            &["L", "R"]
        };
        names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                json!({"name":name,"delayMs":r.round(3 + i, 2),"cents":r.round(6 + i, 1)})
            })
            .collect()
    }),
    ("windowPhase", "number", |r| r.round(9, 3)),
    ("locked", "boolean", |r| r.flag(13)),
    ("playing", "boolean", |r| r.flag(12)),
    ("bpm", "number", |r| r.round(11, 2)),
    ("inputPeakDb", "number", |r| r.level(0)),
    ("outputPeakLDb", "number", |r| r.level(1)),
    ("outputPeakRDb", "number", |r| r.level(2)),
    ("signal", "boolean", |r| r.flag(26)),
    ("sampleRate", "number", |r| r.rate(14)),
];

fn gain_db(gain: f32) -> Value {
    json!(if f64::from(gain) < 1e-3 {
        -120.
    } else {
        round(20. * f64::from(gain).log10(), 1)
    })
}

pub(super) const ORBIT: &[Readout] = &[
    ("waveform", "string", |r| {
        r.choice(2, &["Sine", "Triangle", "Saw", "Square", "S&H"])
    }),
    ("sync", "boolean", |r| json!(r.on(6))),
    ("division", "string", |r| r.choice(7, ORBIT_DIVISIONS)),
    ("rateHz", "number", |r| r.round(7, 3)),
    ("periodMs", "number", |r| r.period_ms(7)),
    ("shapeOrGlide", "number", |r| json!(round(r.p(3), 3))),
    ("phaseDeg", "number", |r| json!(round(r.p(4) * 360., 0))),
    ("mode", "string", |r| {
        let degrees = round(r.p(4) * 360., 0);
        json!(if degrees <= 15. || degrees >= 345. {
            "tremolo"
        } else if (degrees - 180.).abs() <= 15. {
            "auto-pan"
        } else {
            "offset pan"
        })
    }),
    ("amount", "number", |r| json!(round(r.p(1), 3))),
    ("mix", "number", |r| json!(round(r.p(5), 3))),
    ("floorDb", "number", |r| gain_db(1. - r.p(1) * r.p(5))),
    ("gainLDb", "number", |r| {
        gain_db(r.scope.get(3).copied().unwrap_or(1.))
    }),
    ("gainRDb", "number", |r| {
        gain_db(r.scope.get(4).copied().unwrap_or(1.))
    }),
    ("pan", "number", |r| r.round(5, 3)),
    ("panMin", "number", |r| r.round(16, 3)),
    ("panMax", "number", |r| r.round(17, 3)),
    ("windowPhase", "number", |r| r.round(6, 3)),
    ("locked", "boolean", |r| r.flag(10)),
    ("playing", "boolean", |r| r.flag(9)),
    ("bpm", "number", |r| r.round(8, 2)),
    ("barBeats", "number", |r| json!(r.v(19))),
    ("inputPeakDb", "number", |r| r.level(0)),
    ("outputPeakLDb", "number", |r| r.level(1)),
    ("outputPeakRDb", "number", |r| r.level(2)),
    ("signal", "boolean", |r| r.flag(21)),
    ("sampleRate", "number", |r| r.rate(11)),
];

const FILTER_HEADER: usize = 16;
const FILTER_HISTORY: usize = 2048;
pub(super) const AUTO_FILTER_SCOPE: usize = FILTER_HEADER + 2 * FILTER_HISTORY;

fn cutoff_hz(norm: f32) -> f64 {
    round(30. * 600_f64.powf(f64::from(norm).clamp(0., 1.)), 1)
}

/// The envelope and the cutoff of the last 2 s.
fn filter_history(r: &Reading) -> Option<(&[f32], &[f32])> {
    let history = r.scope.get(FILTER_HEADER..AUTO_FILTER_SCOPE)?;
    Some(history.split_at(FILTER_HISTORY))
}

/// How often a level rises to `arm` after falling under `disarm`.
pub(super) fn rises(levels: &[f32], arm: impl Fn(f32) -> bool, disarm: f32) -> usize {
    let mut armed = true;
    let mut count = 0;
    for &level in levels {
        if armed && arm(level) {
            count += 1;
            armed = false;
        } else if !armed && level < disarm {
            armed = true;
        }
    }
    count
}

pub(super) const AUTO_FILTER: &[Readout] = &[
    ("cutoffHz", "number", |r| json!(cutoff_hz(r.v(0)))),
    ("cutoffRightHz", "number", |r| json!(cutoff_hz(r.v(1)))),
    ("cutoffNote", "string", |r| {
        let midi = 69. + 12. * (cutoff_hz(r.v(0)) / 440.).log2();
        let nearest = midi.round_ties_even();
        let cents = ((midi - nearest) * 100.).round_ties_even() as i32;
        let sign = if cents > 0 { "+" } else { "" };
        json!(format!("{} {sign}{cents} ct", note(nearest as i32)))
    }),
    ("baseCutoffHz", "number", |r| json!(cutoff_hz(r.p(0)))),
    ("resonance", "number", |r| r.round(2, 3)),
    ("envelopeDb", "number", |r| r.db(3)),
    ("envelopeHeld", "boolean", |r| r.flag(12)),
    ("lfo", "number", |r| r.round(4, 3)),
    ("lfoPhaseDeg", "number", |r| json!(round(r.v(5) * 360., 1))),
    ("inputPeakDb", "number", |r| r.db(6)),
    ("outputPeakDb", "number", |r| r.db(7)),
    ("onsets", "integer", |r| r.whole(11)),
    ("onsetsLast2s", "integer", |r| {
        json!(filter_history(r).map_or(0, |(envelope, _)| rises(
            envelope,
            |level| level >= 0.063,
            0.0316
        )))
    }),
    ("cutoffMinLast2sHz", "number", |r| {
        json!(cutoff_hz(filter_history(r).map_or(r.v(0), |(_, cut)| {
            cut.iter().copied().fold(1., f32::min)
        })))
    }),
    ("cutoffMaxLast2sHz", "number", |r| {
        json!(cutoff_hz(
            filter_history(r).map_or(r.v(0), |(_, cut)| peak(cut, 0.))
        ))
    }),
    ("sampleRate", "number", |r| r.rate(9)),
];
