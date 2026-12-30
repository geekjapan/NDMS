// SPDX-License-Identifier: AGPL-3.0-only
// Based on the ProfileRead methods of DeviceTools at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! What each effect measures, in units. The names, their order and the rounding are Nota's.

use serde_json::{Value, json};

use super::{CHORUS_DIVISIONS, CHORUS_MODES};
use super::{Entry, FLANGER_DIVISIONS, LEVEL_SCALES, PHASER_DIVISIONS, PHASER_STAGES, WAVES};

const NOTES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

pub(in super::super) fn round(value: impl Into<f64>, places: i32) -> f64 {
    let scale = 10_f64.powi(places);
    (value.into() * scale).round_ties_even() / scale
}

pub(in super::super) fn tenth(value: impl Into<f64>) -> f64 {
    round(value, 1)
}

/// The level of a linear peak, with silence at −120 dB.
fn decibels(peak: f32) -> f64 {
    if peak > 1e-6 {
        tenth(20. * f64::from(peak).log10())
    } else {
        -120.
    }
}

/// The level of a gain factor, with −120 dB below −60 dB.
fn gain_decibels(gain: f64) -> f64 {
    if gain < 1e-3 {
        -120.
    } else {
        tenth(20. * gain.log10())
    }
}

/// One device: its saved controls, its texts and the meters that its observer published.
///
/// Controls and meters stay `f32`, because Nota multiplies them as `float` before it rounds.
pub(super) struct Reading<'a> {
    pub parameters: &'a [f32],
    pub scope: &'a [f32],
    pub text: &'a dyn Fn(i32) -> String,
    pub key_source: Value,
    /// The keyed track as `track <id> (<name>)`, or `none`.
    pub key_name: String,
    pub bypassed: bool,
}

impl Reading<'_> {
    /// A control's saved value.
    fn p(&self, index: usize) -> f32 {
        self.parameters[index]
    }

    fn on(&self, index: usize) -> bool {
        self.p(index) >= 0.5
    }

    fn choice(&self, index: usize, last: usize) -> usize {
        ((self.p(index) * last as f32).round_ties_even().max(0.) as usize).min(last)
    }

    /// A meter, or zero before the first measurement.
    fn v(&self, index: usize) -> f32 {
        self.scope.get(index).copied().unwrap_or(0.)
    }

    /// A meter in decibels, or silence before the first measurement.
    fn db(&self, index: usize) -> f64 {
        tenth(self.scope.get(index).copied().unwrap_or(-120.))
    }

    fn lit(&self, index: usize) -> bool {
        self.v(index) > 0.5
    }

    fn state(&self, index: usize, last: usize) -> usize {
        (self.v(index).round_ties_even().max(0.) as usize).min(last)
    }

    fn slice(&self, from: usize, to: usize) -> impl Iterator<Item = f64> + '_ {
        self.scope[from..to].iter().map(|value| f64::from(*value))
    }

    fn texts(&self) -> [Entry; 2] {
        [
            ("summary", json!((self.text)(0))),
            ("live", json!((self.text)(1))),
        ]
    }

    fn with_texts(&self, values: impl IntoIterator<Item = Entry>) -> Vec<Entry> {
        self.texts().into_iter().chain(values).collect()
    }
}

/// How many meters each reading asks its observer for.
pub(super) const fn scope_length(kind: i32) -> usize {
    match kind {
        1 => 14 + 2 * 2048,
        4 => 48 + 6 * 80 + 5 * 32 + 96,
        6 => 32 + 4 * 96,
        7 => 16 + 2 * 2048,
        8 => 32 + 48 + 2 * 1024,
        9 | 23..=25 => 32,
        10 => 32 + 12 + 3 * 384,
        11 => 32 + 3 * 64 + 128,
        12 => 32 + 2 * 40,
        14 => 40 + 7 * 64 + 3 * 120,
        18 => 21,
        19 => 24 + 3 * 128 + 8,
        _ => 0,
    }
}

pub(super) fn read(kind: i32, r: &Reading<'_>) -> Vec<Entry> {
    match kind {
        1 => compressor(r),
        4 => utility(r),
        6 => valve(r),
        7 => auto_filter(r),
        8 => vintage(r),
        9 => orbit(r),
        10 => auto_shift(r),
        11 => beat_repeat(r),
        12 => crush(r),
        14 => ceiling(r),
        18 => level(r),
        19 => shutter(r),
        22 => lens(r),
        23 => flanger(r),
        24 => phaser(r),
        25 => chorus(r),
        _ => Vec::new(),
    }
}

/// Counts how often a level rises past `on` after it fell below `off`.
fn onsets(values: impl Iterator<Item = f64>, on: impl Fn(f64) -> bool, off: f64) -> i32 {
    let (mut count, mut armed) = (0, true);
    for value in values {
        if armed && on(value) {
            count += 1;
            armed = false;
        } else if !armed && value < off {
            armed = true;
        }
    }
    count
}

fn compressor(r: &Reading<'_>) -> Vec<Entry> {
    const REDUCTION: usize = 14 + 2048;
    let (mut hits, mut deepest) = (0, 0_f64);
    if r.scope.len() >= REDUCTION + 2048 {
        hits = onsets(r.slice(REDUCTION, REDUCTION + 2048), |v| v > 1., 0.5);
        deepest = r.slice(REDUCTION, REDUCTION + 2048).fold(0., f64::max);
    }
    vec![
        ("summary", json!((r.text)(0))),
        ("gainReductionDb", json!(round(r.v(4), 2))),
        ("inputPeakDb", json!(decibels(r.v(0)))),
        ("inputRmsDb", json!(decibels(r.v(2)))),
        ("outputPeakDb", json!(decibels(r.v(1)))),
        ("outputRmsDb", json!(decibels(r.v(3)))),
        ("keyPeakDb", json!(decibels(r.v(5)))),
        ("externalKey", json!(r.lit(12))),
        ("attackMs", json!(round(r.v(6), 2))),
        ("releaseMs", json!(tenth(r.v(7)))),
        ("latencySamples", json!(r.v(10) as i32)),
        ("sampleRate", json!(r.v(8))),
        ("hitsLast2s", json!(hits)),
        ("deepestReductionLast2sDb", json!(tenth(deepest))),
    ]
}

fn utility(r: &Reading<'_>) -> Vec<Entry> {
    const BANDS: usize = 32;
    const FIRST: usize = 48 + 6 * 80;
    let unit = ["LUFS-S", "Peak", "RMS"][(r.v(24) as usize).min(2)];
    let measured = r.scope.len() > 17 && r.v(16) > -119. && r.v(17) > -119.;
    let delta = if measured {
        tenth(f64::from(r.v(17)) - f64::from(r.v(16)))
    } else {
        0.
    };
    let mut bands = Vec::new();
    if r.scope.len() >= FIRST + 5 * BANDS {
        let low = f64::from(if r.v(28) > 0. { r.v(28) } else { 30. });
        let high = f64::from(r.v(29));
        let high = if high > low { high } else { 16_000. };
        for band in (1..BANDS).step_by(4) {
            let hz = low * (high / low).powf((band as f64 + 0.5) / BANDS as f64);
            let at = |row: usize| r.v(FIRST + row * BANDS + band);
            bands.push(json!({
                "hz": round(hz, 0), "pan": round(at(0), 2), "width": round(at(1), 2),
                "correlation": round(at(2), 2), "levelDb": tenth(at(3)),
                "setWidthPercent": round(at(4), 0)
            }));
        }
    }
    r.with_texts([
        ("meter", json!(unit)),
        ("inLevel", json!(r.db(16))),
        ("outLevel", json!(r.db(17))),
        ("deltaDb", json!(delta)),
        ("inLufsShort", json!(r.db(5))),
        ("outLufsShort", json!(r.db(6))),
        ("inPeakDb", json!(r.db(9))),
        ("outPeakDb", json!(r.db(10))),
        ("inRmsDb", json!(r.db(7))),
        ("outRmsDb", json!(r.db(8))),
        ("truePeakDb", json!(r.db(11))),
        ("correlation", json!(round(r.v(4), 2))),
        ("widthPercent", json!(round(r.v(21), 0))),
        ("configuredWidthPercent", json!(round(r.v(22), 0))),
        ("energyBalanceDb", json!(tenth(r.v(20)))),
        ("autoMatchDb", json!(tenth(r.v(14)))),
        ("limiterDb", json!(tenth(r.v(15)))),
        ("monoHz", json!(round(r.v(23), 0))),
        ("bands", json!(bands)),
        ("sampleRate", json!(r.v(3))),
    ])
}

fn valve(r: &Reading<'_>) -> Vec<Entry> {
    const POINTS: usize = 96;
    const MODELS: [&str; 7] = ["Clean", "Boost", "Blues", "Rock", "Lead", "Heavy", "Bass"];
    let low = f64::from(if r.v(24) > 0. { r.v(24) } else { 30. });
    let high = f64::from(if r.v(25) > 0. { r.v(25) } else { 16_000. });
    let complete = r.scope.len() >= 32 + 4 * POINTS;
    let curve = |first: usize| -> Vec<Value> {
        [60., 120., 250., 500., 1000., 2000., 4000., 8000.]
            .iter()
            .map(|hz: &f64| {
                let last = (POINTS - 1) as f64;
                let at = ((hz / low).ln() / (high / low).ln() * last).clamp(0., last);
                let left = at as usize;
                let right = (left + 1).min(POINTS - 1);
                let db = if complete {
                    let (a, b) = (r.v(first + left), r.v(first + right));
                    f64::from(a) + f64::from(b - a) * (at - left as f64)
                } else {
                    0.
                };
                json!({"hz": hz, "db": tenth(db)})
            })
            .collect()
    };
    r.with_texts([
        ("model", json!(MODELS[(r.v(17) as usize).min(6)])),
        ("inputPeakDb", json!(decibels(r.v(0)))),
        ("outputPeakDb", json!(decibels(r.v(1)))),
        ("thdPercent", json!(round(r.v(4) * 100., 2))),
        ("testLevelDb", json!(decibels(r.v(12)))),
        (
            "harmonicsDb",
            json!((6..12).map(|i| tenth(r.v(i))).collect::<Vec<_>>()),
        ),
        ("aliasingDb", json!(tenth(r.v(15)))),
        ("oversampling", json!((r.v(18) as i32).max(1))),
        ("drive", json!(round(r.v(16), 2))),
        ("gateOpen", json!(r.lit(14))),
        ("gateThresholdDb", json!(tenth(r.v(23)))),
        ("autoCompDb", json!(tenth(r.v(13)))),
        ("midHz", json!(round(r.v(20), 0))),
        ("cabLossAt4kDb", json!(tenth(r.v(19)))),
        ("micDistanceCm", json!(tenth(r.v(27)))),
        ("toneStack", json!(curve(32))),
        ("cabinet", json!(curve(32 + 2 * POINTS))),
        ("sampleRate", json!(r.v(3))),
    ])
}

fn auto_filter(r: &Reading<'_>) -> Vec<Entry> {
    const HISTORY: usize = 2048;
    let hertz = |position: f64| tenth(30. * 600_f64.powf(position.clamp(0., 1.)));
    let base = f64::from(r.v(0));
    let (mut recent, mut low, mut high) = (0, base, base);
    if r.scope.len() >= 16 + 2 * HISTORY {
        recent = onsets(
            r.slice(16, 16 + HISTORY),
            |v| v >= f64::from(0.063_f32),
            f64::from(0.0316_f32),
        );
        let cutoffs = || r.slice(16 + HISTORY, 16 + 2 * HISTORY);
        low = cutoffs().fold(1., f64::min);
        high = cutoffs().fold(0., f64::max);
        if high < low {
            (low, high) = (base, base);
        }
    }
    let hz = hertz(base);
    let midi = 69. + 12. * (hz / 440.).log2();
    let note = midi.round_ties_even();
    let cents = ((midi - note) * 100.).round_ties_even() as i32;
    let cents = if cents == 0 {
        "0".to_owned()
    } else {
        format!("{cents:+}")
    };
    r.with_texts([
        ("cutoffHz", json!(hz)),
        ("cutoffRightHz", json!(hertz(r.v(1).into()))),
        (
            "cutoffNote",
            json!(format!("{} {cents} ct", note_name(note))),
        ),
        ("baseCutoffHz", json!(hertz(r.p(0).into()))),
        ("resonance", json!(round(r.v(2), 3))),
        ("envelopeDb", json!(decibels(r.v(3)))),
        ("envelopeHeld", json!(r.lit(12))),
        ("lfo", json!(round(r.v(4), 3))),
        ("lfoPhaseDeg", json!(tenth(r.v(5) * 360.))),
        ("inputPeakDb", json!(decibels(r.v(6)))),
        ("outputPeakDb", json!(decibels(r.v(7)))),
        ("onsets", json!(r.v(11) as i32)),
        ("onsetsLast2s", json!(recent)),
        ("cutoffMinLast2sHz", json!(hertz(low))),
        ("cutoffMaxLast2sHz", json!(hertz(high))),
        ("sampleRate", json!(r.v(9))),
    ])
}

fn note_name(note: f64) -> String {
    let note = note as i32;
    format!("{}{}", NOTES[note.rem_euclid(12) as usize], note / 12 - 1)
}

fn vintage(r: &Reading<'_>) -> Vec<Entry> {
    const HISTORY: usize = 1024;
    const FIRST: usize = 32 + 48;
    const CHARACTERS: [&str; 6] = ["Vinyl", "Cassette", "Reel", "VHS", "Tube", "Analog"];
    let (mut low, mut high) = (0_f64, 0_f64);
    if r.scope.len() >= FIRST + 2 * HISTORY {
        for i in 0..HISTORY {
            let cents = f64::from(r.v(FIRST + i) + r.v(FIRST + HISTORY + i));
            (low, high) = (low.min(cents), high.max(cents));
        }
    }
    let delay = if r.v(3) > 0. {
        round(r.v(5) / r.v(3) * 1000., 2)
    } else {
        0.
    };
    r.with_texts([
        ("character", json!(CHARACTERS[(r.v(23) as usize).min(5)])),
        ("inputPeakDb", json!(decibels(r.v(0)))),
        ("outputPeakDb", json!(decibels(r.v(1)))),
        ("thdPercent", json!(round(r.v(12) * 100., 2))),
        ("testLevelDb", json!(decibels(r.v(20)))),
        (
            "harmonicsDb",
            json!((14..20).map(|i| tenth(r.v(i))).collect::<Vec<_>>()),
        ),
        ("asymmetry", json!(round(r.v(21), 3))),
        ("wowCents", json!(tenth(r.v(8)))),
        ("wowHz", json!(round(r.v(6), 3))),
        ("flutterCents", json!(tenth(r.v(9)))),
        ("flutterHz", json!(round(r.v(7), 2))),
        ("pitchMinCentsLast4s", json!(tenth(low))),
        ("pitchMaxCentsLast4s", json!(tenth(high))),
        ("bandLimitHz", json!(round(r.v(10), 0))),
        ("hissDbfs", json!(tenth(r.v(11)))),
        ("autoCompDb", json!(tenth(r.v(22)))),
        ("tapeDelayMs", json!(delay)),
        ("sampleRate", json!(r.v(3))),
    ])
}

fn orbit(r: &Reading<'_>) -> Vec<Entry> {
    const SHAPES: [&str; 5] = ["Sine", "Triangle", "Saw", "Square", "S&H"];
    const DIVISIONS: [&str; 16] = [
        "4/1", "2/1", "1/1", "1/2D", "1/2", "1/2T", "1/4D", "1/4", "1/4T", "1/8D", "1/8", "1/8T",
        "1/16D", "1/16", "1/16T", "1/32",
    ];
    let degrees = round(r.p(4) * 360., 0);
    let mode = if degrees <= 15. || degrees >= 345. {
        "tremolo"
    } else if (degrees - 180.).abs() <= 15. {
        "auto-pan"
    } else {
        "offset pan"
    };
    let gain = |index: usize| gain_decibels(r.scope.get(index).map_or(1., |gain| f64::from(*gain)));
    r.with_texts([
        ("waveform", json!(SHAPES[r.choice(2, 4)])),
        ("sync", json!(r.on(6))),
        ("division", json!(DIVISIONS[r.choice(7, 15)])),
        ("rateHz", json!(round(r.v(7), 3))),
        ("periodMs", json!(period(r.v(7)))),
        ("shapeOrGlide", json!(round(r.p(3), 3))),
        ("phaseDeg", json!(degrees)),
        ("mode", json!(mode)),
        ("amount", json!(round(r.p(1), 3))),
        ("mix", json!(round(r.p(5), 3))),
        (
            "floorDb",
            json!(gain_decibels((1. - r.p(1) * r.p(5)).into())),
        ),
        ("gainLDb", json!(gain(3))),
        ("gainRDb", json!(gain(4))),
        ("pan", json!(round(r.v(5), 3))),
        ("panMin", json!(round(r.v(16), 3))),
        ("panMax", json!(round(r.v(17), 3))),
        ("windowPhase", json!(round(r.v(6), 3))),
        ("locked", json!(r.lit(10))),
        ("playing", json!(r.lit(9))),
        ("bpm", json!(round(r.v(8), 2))),
        ("barBeats", json!(r.v(19))),
        ("inputPeakDb", json!(r.db(0))),
        ("outputPeakLDb", json!(r.db(1))),
        ("outputPeakRDb", json!(r.db(2))),
        ("signal", json!(r.lit(21))),
        ("sampleRate", json!(r.v(11))),
    ])
}

fn period(hertz: f32) -> f64 {
    if hertz > 0. {
        round(1000. / f64::from(hertz), 0)
    } else {
        0.
    }
}

fn auto_shift(r: &Reading<'_>) -> Vec<Entry> {
    const HISTORY: usize = 384;
    const TRACES: usize = 32 + 12;
    const SCALES: [&str; 5] = ["Chromatic", "Major", "Minor", "Penta Maj", "Penta Min"];
    let name = |midi: f64| {
        if midi > 0.5 {
            note_name(midi.round_ties_even())
        } else {
            String::new()
        }
    };
    let source = match r.p(8) {
        v if v < 0.25 => "Auto",
        v if v < 0.75 => "Manual",
        _ => "MIDI",
    };
    let scale = if source == "MIDI" {
        "MIDI".to_owned()
    } else {
        let scale = if r.on(17) {
            "Custom"
        } else {
            SCALES[r.choice(1, 4)]
        };
        format!("{} {scale}", NOTES[r.choice(0, 11)])
    };
    let mask = r.v(26) as u32;
    let notes: Vec<_> = (0..12)
        .filter(|i| mask >> i & 1 != 0)
        .map(|i| NOTES[i])
        .collect();
    let guess = |key: usize| {
        if r.scope.len() > key && r.v(key) >= 0. {
            json!({
                "key": NOTES[(r.v(key) as usize).min(11)],
                "scale": if r.v(key + 1) > 1.5 { "Minor" } else { "Major" },
                "match": round(r.v(key + 2), 2)
            })
        } else {
            Value::Null
        }
    };
    let window = f64::from(if r.v(24) > 0. { r.v(24) } else { 2. });
    let mut history = Vec::new();
    if r.scope.len() >= TRACES + 3 * HISTORY {
        for step in 0..16 {
            let (from, to) = (step * HISTORY / 16, (step + 1) * HISTORY / 16);
            let average = |trace: usize| {
                let first = TRACES + trace * HISTORY;
                let (sum, count) = r
                    .slice(first + from, first + to)
                    .filter(|v| *v > 0.)
                    .fold((0., 0), |(sum, count), v| (sum + v, count + 1));
                if count > 0 {
                    tenth(sum / f64::from(count))
                } else {
                    0.
                }
            };
            history.push(json!({
                "ms": age(to, HISTORY, window), "detectedMidi": average(0),
                "outputMidi": average(1), "midiTarget": average(2)
            }));
        }
    }
    let detected = f64::from(r.v(0));
    let cents = if detected > 0.5 {
        round((detected - detected.round_ties_even()) * 100., 0)
    } else {
        0.
    };
    let classes: Vec<_> = (32..44).map(|i| round(r.v(i), 3)).collect();
    r.with_texts([
        ("keySource", json!(source)),
        ("voiced", json!(r.lit(6))),
        ("sibilant", json!(r.lit(7))),
        ("detectedMidi", json!(round(detected, 2))),
        ("detectedNote", json!(name(detected))),
        ("detectedCents", json!(cents)),
        ("hz", json!(tenth(r.v(5)))),
        ("clarity", json!(round(r.v(4), 2))),
        ("targetMidi", json!(round(r.v(1), 2))),
        ("targetNote", json!(name(r.v(1).into()))),
        ("correctionCents", json!(round(r.v(3), 0))),
        ("ratio", json!(round(r.v(28), 4))),
        ("inputDb", json!(tenth(r.v(29)))),
        ("scale", json!(scale)),
        ("scaleNotes", json!(notes)),
        ("inScale", json!(round(r.v(22), 2))),
        ("sungPitchClasses", json!(classes)),
        ("analysedSeconds", json!(tenth(r.v(23)))),
        ("best", guess(16)),
        ("runnerUp", guess(19)),
        ("learning", json!(r.lit(15))),
        ("midiSourceTrackId", r.key_source.clone()),
        ("midiLive", json!(r.lit(14))),
        ("midiNote", json!(r.v(11) as i32)),
        ("midiVelocity", json!(r.v(12) as i32)),
        ("midiHeld", json!(r.v(13) as i32)),
        ("latencySamples", json!(r.v(10) as i32)),
        ("windowSeconds", json!(tenth(window))),
        ("history", json!(history)),
        ("sampleRate", json!(r.v(8))),
    ])
}

/// Milliseconds from the end of one step of a history until now.
fn age(end: usize, length: usize, seconds: f64) -> f64 {
    round((1. - end as f64 / length as f64) * seconds * 1000., 0)
}

fn beat_repeat(r: &Reading<'_>) -> Vec<Entry> {
    const CELLS: usize = 64;
    let window = f64::from(if r.v(8) > 0. { r.v(8) } else { 8. });
    let mut timeline = Vec::new();
    if r.scope.len() >= 32 + 3 * CELLS {
        for step in 0..32 {
            let (from, to) = (step * CELLS / 32, (step + 1) * CELLS / 32);
            let highest = |row: usize, least: f64| {
                let first = 32 + row * CELLS;
                r.slice(first + from, first + to).fold(least, f64::max)
            };
            let kind = (highest(1, 0.).round_ties_even() as usize).min(2);
            let kind = ["dry", "capture", "repeat"][kind];
            timeline.push(json!({
                "beat": round(from as f64 / CELLS as f64 * window, 3),
                "inputDb": tenth(highest(0, -120.)),
                "kind": kind,
                "repeatGain": round(highest(2, 0.), 3)
            }));
        }
    }
    r.with_texts([
        ("mode", json!(["Mix", "Insert", "Gate"][r.choice(13, 2)])),
        (
            "state",
            json!(["idle", "capturing", "repeating"][r.state(3, 2)]),
        ),
        ("pass", json!(r.v(4) as i32)),
        ("passes", json!(r.v(5) as i32)),
        ("repeatHeld", json!(r.lit(18))),
        ("intervalBeats", json!(round(r.v(9), 3))),
        ("sliceBeats", json!(round(r.v(10), 4))),
        ("sliceMs", json!(tenth(r.v(11)))),
        ("repeatGain", json!(round(r.v(19), 3))),
        ("repeatPitchSt", json!(tenth(r.v(20)))),
        ("filterHz", json!(round(r.v(21), 0))),
        ("filterOctaves", json!(round(r.v(22), 2))),
        ("inputDb", json!(tenth(r.v(0)))),
        ("repeatDb", json!(tenth(r.v(1)))),
        ("outputDb", json!(tenth(r.v(2)))),
        ("bpm", json!(round(r.v(12), 2))),
        ("bar", json!(r.v(13) as i32)),
        ("beatInBar", json!(round(r.v(14), 2))),
        ("intervalPhase", json!(round(r.v(6), 3))),
        ("bursts", json!(r.v(23) as i32)),
        ("skipped", json!(r.v(29) as i32)),
        ("playing", json!(r.lit(24))),
        ("windowBeats", json!(tenth(window))),
        ("timeline", json!(timeline)),
        ("sampleRate", json!(r.v(15))),
    ])
}

fn crush(r: &Reading<'_>) -> Vec<Entry> {
    const BANDS: usize = 40;
    let mut spectrum = Vec::new();
    if r.scope.len() >= 32 + 2 * BANDS {
        for pair in 0..20 {
            let level = |first: usize| {
                let power: f64 = [0, 1]
                    .map(|i| 10_f64.powf((r.v(first + 2 * pair + i) / 10.).into()))
                    .iter()
                    .sum();
                tenth((10. * power.max(1e-12).log10()).max(-120.))
            };
            let hz = 20. * 1000_f64.powf((pair as f64 + 0.5) / 20.);
            spectrum.push(json!({
                "hz": round(hz, 0), "inputDb": level(32), "outputDb": level(32 + BANDS)
            }));
        }
    }
    r.with_texts([
        ("mode", json!(["Digital", "Analog", "Fold"][r.choice(2, 2)])),
        ("bits", json!(tenth(r.v(8)))),
        ("levels", json!(round(r.v(9), 0))),
        ("quantNoiseDb", json!(tenth(r.v(10)))),
        ("rateHz", json!(round(r.v(6), 0))),
        ("holdSamples", json!(r.v(7))),
        ("nyquistHz", json!(round(r.v(20), 0))),
        ("driveDb", json!(tenth(-12. + r.p(10) * 36.))),
        ("wet", json!(round(r.p(7), 3))),
        ("postFilterHz", json!(round(r.v(21), 0))),
        ("antiAlias", json!(r.on(8))),
        ("autoGain", json!(r.on(11))),
        ("dcFilter", json!(r.on(12))),
        ("inputPeakDb", json!(r.db(0))),
        ("outputPeakDb", json!(r.db(1))),
        ("inputRmsDb", json!(r.db(2))),
        ("outputRmsDb", json!(r.db(3))),
        ("crestDb", json!(tenth(r.v(4)))),
        ("inputPeakHoldDb", json!(r.db(25))),
        ("outputPeakHoldDb", json!(r.db(24))),
        ("thdNPercent", json!(tenth(r.v(11) * 100.))),
        ("imagesDb", json!(r.db(12))),
        ("drivenPeak", json!(round(r.v(16), 3))),
        ("folds", json!(r.v(17) as i32)),
        ("autoGainDb", json!(tenth(r.v(13)))),
        ("signal", json!(r.lit(23))),
        ("spectrumValid", json!(r.lit(22))),
        ("sampleRate", json!(r.v(5))),
        ("spectrum", json!(spectrum)),
    ])
}

fn ceiling(r: &Reading<'_>) -> Vec<Entry> {
    const LEVELS: usize = 64;
    const LOUDNESS: usize = 120;
    const FIRST_LOUDNESS: usize = 40 + 7 * LEVELS;
    let (mut levels, mut loudness) = (Vec::new(), Vec::new());
    if r.scope.len() >= FIRST_LOUDNESS + 3 * LOUDNESS {
        for step in 0..16 {
            let (from, to) = (step * LEVELS / 16, (step + 1) * LEVELS / 16);
            let highest = |row: usize, least: f64| {
                let first = 40 + row * LEVELS;
                r.slice(first + from, first + to).fold(least, f64::max)
            };
            levels.push(json!({
                "seconds": round(-4. + (step + 1) as f64 * 0.25, 2),
                "inputDb": tenth(highest(0, -120.)), "outputDb": tenth(highest(1, -120.)),
                "reductionDb": tenth(highest(2, 0.)), "clipped": highest(3, 0.) > 0.5
            }));
        }
        for step in 1..=20 {
            let at =
                |row: usize| tenth(r.v(FIRST_LOUDNESS + row * LOUDNESS + step * LOUDNESS / 20 - 1));
            loudness.push(json!({
                "seconds": -60. + step as f64 * 3., "momentaryLufs": at(0),
                "shortTermLufs": at(1), "integratedLufs": at(2)
            }));
        }
    }
    let integrated = r.scope.get(5).map_or(-120., |v| f64::from(*v));
    let from_target = if integrated > -119. {
        tenth(integrated - f64::from(r.p(10)))
    } else {
        0.
    };
    let character = (r.p(4).round_ties_even().max(0.) as usize).min(2);
    r.with_texts([
        ("character", json!(["Clean", "Punch", "Glue"][character])),
        ("ceilingDb", json!(tenth(r.p(0)))),
        ("truePeakMode", json!(r.on(7))),
        ("delta", json!(r.on(8))),
        ("reductionDb", json!(tenth(r.v(2)))),
        ("avgReductionDb", json!(tenth(r.v(14)))),
        ("maxReductionDb", json!(tenth(r.v(15)))),
        ("maxReductionHoldDb", json!(tenth(r.v(9)))),
        ("inputDb", json!(r.db(0))),
        ("outputDb", json!(r.db(1))),
        ("peakInHoldDb", json!(r.db(7))),
        ("peakOutHoldDb", json!(r.db(8))),
        ("truePeakHoldDb", json!(r.db(10))),
        ("overShare", json!(round(r.v(13), 3))),
        ("releaseMs", json!(round(r.v(16), 0))),
        ("releaseMinMs", json!(round(r.v(17), 0))),
        ("releaseMaxMs", json!(round(r.v(18), 0))),
        ("clips", json!(r.v(19) as i32)),
        ("momentaryLufs", json!(r.db(3))),
        ("shortTermLufs", json!(r.db(4))),
        ("integratedLufs", json!(tenth(integrated))),
        ("targetLufs", json!(tenth(r.p(10)))),
        ("fromTargetLu", json!(from_target)),
        ("lraLu", json!(tenth(r.v(11)))),
        ("plrDb", json!(tenth(r.v(12)))),
        ("measuredSeconds", json!(tenth(r.v(30)))),
        ("latencySamples", json!(r.v(22) as i32)),
        ("sampleRate", json!(r.v(20))),
        ("level", json!(levels)),
        ("loudness", json!(loudness)),
    ])
}

fn level(r: &Reading<'_>) -> Vec<Entry> {
    let (auto, fast) = (r.on(2), r.p(4) < 0.5);
    let (primed, silent) = (r.lit(18), r.lit(15));
    let window = 0.4 * 25_f64.powf(r.p(5).into());
    let clamped = r.state(14, 2);
    let held = match clamped {
        _ if r.v(20) > 0.3 && r.on(7) => "true-peak",
        1 => "max gain",
        2 => "max cut",
        _ => "",
    };
    let state = match clamped {
        _ if !primed => "waiting for signal",
        _ if silent => "silent, holding",
        _ if !auto => "manual",
        1 => "held at +max gain",
        2 => "held at -max gain",
        _ if r.v(19).abs() < 1. => "on target",
        _ => "tracking",
    };
    r.with_texts([
        ("mode", json!(if auto { "Auto" } else { "Manual" })),
        ("state", json!(state)),
        ("targetLufs", json!(tenth(-36. + r.p(0) * 36.))),
        ("reference", json!(r.key_name)),
        ("scale", json!(LEVEL_SCALES[r.choice(1, 2)])),
        ("response", json!(if fast { "Fast" } else { "Slow" })),
        ("windowSeconds", json!(round(window, 2))),
        (
            "glideSeconds",
            json!(round(window * if fast { 0.25 } else { 1. }, 2)),
        ),
        ("maxGainDb", json!(tenth(r.p(6) * 24.))),
        ("trimDb", json!(tenth((f64::from(r.p(3)) - 0.5) * 24.))),
        (
            "manualGainDb",
            json!(tenth((f64::from(r.p(9)) - 0.5) * 48.)),
        ),
        ("truePeakSafe", json!(r.on(7))),
        ("ceilingDbtp", json!(tenth(-6. + r.p(8) * 6.))),
        ("inputLufs", json!(r.db(9))),
        ("outputLufs", json!(r.db(10))),
        ("inputMomentaryLufs", json!(r.db(2))),
        ("outputMomentaryLufs", json!(r.db(11))),
        ("inputShortTermLufs", json!(r.db(0))),
        ("outputShortTermLufs", json!(r.db(1))),
        ("targetInEffectLufs", json!(r.db(3))),
        ("deltaLu", json!(tenth(r.v(19)))),
        ("correctionDb", json!(tenth(r.v(12)))),
        ("appliedDb", json!(tenth(r.v(4)))),
        ("wantedDb", json!(tenth(r.v(8)))),
        ("limiterDb", json!(tenth(r.v(13)))),
        ("truePeakDbtp", json!(r.db(5))),
        ("correlation", json!(round(r.v(6), 2))),
        ("heldBy", json!(held)),
        ("primed", json!(primed)),
        ("silent", json!(silent)),
        ("latencySamples", json!(r.v(16) as i32)),
        ("sampleRate", json!(r.v(17))),
    ])
}

fn shutter(r: &Reading<'_>) -> Vec<Entry> {
    const HISTORY: usize = 128;
    const PATTERN: usize = 24 + 3 * HISTORY;
    let window = f64::from(if r.v(20) > 0. { r.v(20) } else { 1. });
    let mut history = Vec::new();
    if r.scope.len() >= PATTERN {
        for step in 0..16 {
            let (from, to) = (step * HISTORY / 16, (step + 1) * HISTORY / 16);
            let peak = r.slice(24 + from, 24 + to).fold(-120., f64::max);
            let gain = r
                .slice(24 + HISTORY + from, 24 + HISTORY + to)
                .fold(1., f64::min);
            history.push(json!({
                "ms": age(to, HISTORY, window), "inputDb": tenth(peak), "gain": round(gain, 3)
            }));
        }
    }
    let state = ["closed", "attack", "open", "hold", "release"][r.state(5, 4)];
    r.with_texts([
        ("mode", json!(if r.on(7) { "Duck" } else { "Gate" })),
        ("state", json!(state)),
        ("gain", json!(round(r.v(1), 3))),
        ("reductionDb", json!(tenth(r.v(2)))),
        ("peakReductionDb", json!(tenth(r.v(18)))),
        ("inputDb", json!(tenth(r.v(0)))),
        ("outputDb", json!(tenth(r.v(6)))),
        ("detectorDb", json!(tenth(r.v(3)))),
        ("keyDb", json!(tenth(r.v(14)))),
        ("externalKey", json!(r.lit(13))),
        ("keySourceTrackId", r.key_source.clone()),
        ("thresholdDb", json!(tenth(r.v(15)))),
        ("closeDb", json!(tenth(r.v(16)))),
        ("floorDb", json!(tenth(r.v(17)))),
        ("openShare", json!(round(r.v(7), 2))),
        ("windowSeconds", json!(window)),
        ("openingsLastBar", json!(r.v(8) as i32)),
        ("openingsSinceReset", json!(r.v(9) as i32)),
        ("latencySamples", json!(r.v(12) as i32)),
        ("history", json!(history)),
        ("sampleRate", json!(r.v(10))),
        (
            "pattern",
            json!(["Off", "Volume", "Map"][r.state(PATTERN + 4, 2)]),
        ),
        ("patternStep", json!(r.v(PATTERN + 1) as i32 + 1)),
        ("patternSteps", json!(r.v(PATTERN + 5) as i32)),
        ("patternPhase", json!(round(r.v(PATTERN), 3))),
        ("patternValue", json!(round(r.v(PATTERN + 3), 3))),
    ])
}

/// The Lens writes its spectrum and peaks as lines of tab-separated text.
fn lens(r: &Reading<'_>) -> Vec<Entry> {
    let number = |field: &str| -> Option<f64> {
        let field = field.trim().replace('−', "-");
        let end = field
            .find(|c: char| !c.is_ascii_digit() && !matches!(c, '-' | '+' | '.'))
            .unwrap_or(field.len());
        field[..end].parse().ok()
    };
    let rows = |text: String, note: bool| -> Vec<Value> {
        text.lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let (hz, db) = (number(fields.next()?)?, number(fields.next()?)?);
                let mut row = json!({"hz": hz, "db": db});
                if note {
                    row["note"] = json!(fields.next()?.trim());
                }
                Some(row)
            })
            .collect()
    };
    vec![
        ("summary", json!((r.text)(0))),
        ("scope", json!((r.text)(2))),
        ("cursors", json!((r.text)(4))),
        ("bands", json!(rows((r.text)(1), false))),
        ("peaks", json!(rows((r.text)(3), true))),
    ]
}

fn flanger(r: &Reading<'_>) -> Vec<Entry> {
    let feedback = (f64::from(r.p(3)) - 0.5) * 1.9;
    r.with_texts([
        ("waveform", json!(WAVES[r.choice(5, 2)])),
        ("sync", json!(r.on(6))),
        ("division", json!(FLANGER_DIVISIONS[r.choice(7, 8)])),
        ("rateHz", json!(round(r.v(6), 3))),
        ("periodMs", json!(period(r.v(6)))),
        ("stereoDeg", json!(round(r.p(8) * 180., 0))),
        ("delayMs", json!(round(0.1 * 80_f64.powf(r.p(1).into()), 2))),
        ("depthPercent", json!(tenth(r.p(2) * 100.))),
        ("feedbackPercent", json!(tenth(feedback * 100.))),
        ("mixPercent", json!(tenth(r.p(4) * 100.))),
        ("mode", json!(feedback_mode(feedback, "through"))),
        ("tauMinMs", json!(round(r.v(12), 2))),
        ("tauMaxMs", json!(round(r.v(13), 2))),
        ("tauLMs", json!(round(r.v(3), 2))),
        ("tauRMs", json!(round(r.v(4), 2))),
        ("notchHz", json!(round(r.v(14), 0))),
        ("notchMinHz", json!(round(r.v(15), 0))),
        ("notchMaxHz", json!(round(r.v(16), 0))),
        ("nullDb", json!(tenth(r.v(17)))),
        ("peakDb", json!(tenth(r.v(18)))),
        ("windowPhase", json!(round(r.v(5), 3))),
        ("locked", json!(r.lit(9))),
        ("playing", json!(r.lit(8))),
        ("bpm", json!(round(r.v(7), 2))),
        ("inputPeakDb", json!(r.db(0))),
        ("outputPeakLDb", json!(r.db(1))),
        ("outputPeakRDb", json!(r.db(2))),
        ("signal", json!(r.lit(22))),
        ("sampleRate", json!(r.v(10))),
    ])
}

fn feedback_mode(feedback: f64, neutral: &'static str) -> &'static str {
    match feedback {
        f if f.abs() >= 0.85 => "resonant",
        f if f <= -0.15 => "negative",
        f if f >= 0.15 => "positive",
        _ => neutral,
    }
}

fn phaser(r: &Reading<'_>) -> Vec<Entry> {
    let stages = PHASER_STAGES[r.choice(9, 4)];
    let feedback = (f64::from(r.p(3)) - 0.5) * 1.9;
    let notches = stages / 2 - i64::from(feedback < 0.);
    r.with_texts([
        ("stages", json!(stages)),
        ("notches", json!(notches)),
        ("waveform", json!(WAVES[r.choice(5, 2)])),
        ("sync", json!(r.on(6))),
        ("division", json!(PHASER_DIVISIONS[r.choice(7, 8)])),
        ("rateHz", json!(round(r.v(6), 3))),
        ("periodMs", json!(period(r.v(6)))),
        ("stereoDeg", json!(round(r.p(8) * 180., 0))),
        (
            "centerHz",
            json!(round(50. * 100_f64.powf(r.p(1).into()), 0)),
        ),
        ("depthOctaves", json!(round(r.p(2) * 3., 2))),
        ("feedbackPercent", json!(tenth(feedback * 100.))),
        ("mixPercent", json!(tenth(r.p(4) * 100.))),
        ("mode", json!(feedback_mode(feedback, "clean"))),
        ("fcMinHz", json!(round(r.v(12), 0))),
        ("fcMaxHz", json!(round(r.v(13), 0))),
        ("fcLHz", json!(round(r.v(3), 0))),
        ("fcRHz", json!(round(r.v(4), 0))),
        ("notchHz", json!(round(r.v(14), 0))),
        ("notchMinHz", json!(round(r.v(15), 0))),
        ("notchMaxHz", json!(round(r.v(16), 0))),
        ("nullDb", json!(tenth(r.v(17)))),
        ("peakDb", json!(tenth(r.v(18)))),
        ("windowPhase", json!(round(r.v(5), 3))),
        ("locked", json!(r.lit(9))),
        ("playing", json!(r.lit(8))),
        ("bpm", json!(round(r.v(7), 2))),
        ("inputPeakDb", json!(r.db(0))),
        ("outputPeakLDb", json!(r.db(1))),
        ("outputPeakRDb", json!(r.db(2))),
        ("signal", json!(r.lit(22))),
        ("sampleRate", json!(r.v(10))),
    ])
}

fn chorus(r: &Reading<'_>) -> Vec<Entry> {
    let mode = r.choice(1, 2);
    let names: &[&str] = if mode == 1 {
        &["V1", "V2", "V3"]
    } else {
        &["L", "R"]
    };
    let feedback = (f64::from(r.p(7)) - 0.5) * 1.8;
    let state = match mode {
        _ if r.bypassed => "bypass",
        2 => "wet only",
        _ if feedback.abs() >= 0.6 => "resonant",
        1 => "3 voices",
        _ => "2 voices",
    };
    let high_pass = if r.p(5) < 0.01 {
        0.
    } else {
        20. * 100_f64.powf(r.p(5).into())
    };
    let voices: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            json!({"name": name, "delayMs": round(r.v(3 + i), 2), "cents": tenth(r.v(6 + i))})
        })
        .collect();
    r.with_texts([
        ("mode", json!(CHORUS_MODES[mode])),
        ("voices", json!(names.len() as i64)),
        ("sync", json!(r.on(2))),
        ("division", json!(CHORUS_DIVISIONS[r.choice(3, 8)])),
        ("rateHz", json!(round(r.v(10), 3))),
        ("periodMs", json!(period(r.v(10)))),
        (
            "offsetDeg",
            json!(if mode == 1 {
                120.
            } else {
                round(r.p(4) * 180., 0)
            }),
        ),
        ("hpfHz", json!(round(high_pass, 0))),
        ("amountPercent", json!(tenth(r.p(6) * 100.))),
        ("feedbackPercent", json!(tenth(feedback * 100.))),
        ("widthPercent", json!(round(r.p(8) * 200., 0))),
        ("warmthPercent", json!(tenth(r.p(9) * 100.))),
        (
            "mixPercent",
            json!(if mode == 2 {
                100.
            } else {
                tenth(r.p(10) * 100.)
            }),
        ),
        ("state", json!(state)),
        ("delayMinMs", json!(round(r.v(16), 2))),
        ("delayMaxMs", json!(round(r.v(17), 2))),
        ("maxCents", json!(tenth(r.v(18)))),
        ("voicesNow", json!(voices)),
        ("windowPhase", json!(round(r.v(9), 3))),
        ("locked", json!(r.lit(13))),
        ("playing", json!(r.lit(12))),
        ("bpm", json!(round(r.v(11), 2))),
        ("inputPeakDb", json!(r.db(0))),
        ("outputPeakLDb", json!(r.db(1))),
        ("outputPeakRDb", json!(r.db(2))),
        ("signal", json!(r.lit(26))),
        ("sampleRate", json!(r.v(14))),
    ])
}
