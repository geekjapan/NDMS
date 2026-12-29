// SPDX-License-Identifier: AGPL-3.0-only
// Auto Shift, Beat Repeat and Shutter, adapted from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

use super::reading::{NOTES, Reading, Readout, note, peak, round};

/// A slot that counts, or its default while the device has not filled it.
fn or(r: &Reading, slot: usize, default: f32) -> f32 {
    if r.v(slot) > 0. { r.v(slot) } else { default }
}

/// Milliseconds before now at the end of a history step out of 16.
fn age_ms(step: usize, window: f32) -> f64 {
    round(
        (1. - (step + 1) as f64 / 16.) * f64::from(window) * 1000.,
        0,
    )
}

const SHUTTER_HEADER: usize = 24;
const SHUTTER_HISTORY: usize = 128;
const PATTERN: usize = SHUTTER_HEADER + 3 * SHUTTER_HISTORY;
pub(super) const SHUTTER_SCOPE: usize = PATTERN + 8;

pub(super) const SHUTTER: &[Readout] = &[
    ("mode", "string", |r| {
        json!(if r.on(7) { "Duck" } else { "Gate" })
    }),
    ("state", "string", |r| {
        r.state(5, &["closed", "attack", "open", "hold", "release"])
    }),
    ("gain", "number", |r| r.round(1, 3)),
    ("reductionDb", "number", |r| r.round(2, 1)),
    ("peakReductionDb", "number", |r| r.round(18, 1)),
    ("inputDb", "number", |r| r.round(0, 1)),
    ("outputDb", "number", |r| r.round(6, 1)),
    ("detectorDb", "number", |r| r.round(3, 1)),
    ("keyDb", "number", |r| r.round(14, 1)),
    ("externalKey", "boolean", |r| r.flag(13)),
    ("keySourceTrackId", "integer", |r| r.source.clone()),
    ("thresholdDb", "number", |r| r.round(15, 1)),
    ("closeDb", "number", |r| r.round(16, 1)),
    ("floorDb", "number", |r| r.round(17, 1)),
    ("openShare", "number", |r| r.round(7, 2)),
    ("windowSeconds", "number", |r| json!(or(r, 20, 1.))),
    ("openingsLastBar", "integer", |r| r.whole(8)),
    ("openingsSinceReset", "integer", |r| r.whole(9)),
    ("latencySamples", "integer", |r| r.whole(12)),
    ("history", "object[]", |r| {
        let Some(history) = r.scope.get(SHUTTER_HEADER..PATTERN) else {
            return json!([]);
        };
        (0..16)
            .map(|step| {
                let input = &history[step * 8..][..8];
                let gain = &history[SHUTTER_HISTORY + step * 8..][..8];
                json!({
                    "ms":age_ms(step, or(r, 20, 1.)),"inputDb":round(peak(input, -120.), 1),
                    "gain":round(gain.iter().copied().fold(1., f32::min), 3)
                })
            })
            .collect()
    }),
    ("sampleRate", "number", |r| r.rate(10)),
    ("pattern", "string", |r| {
        r.state(PATTERN + 4, &["Off", "Volume", "Map"])
    }),
    ("patternStep", "integer", |r| {
        json!(r.v(PATTERN + 1) as i32 + 1)
    }),
    ("patternSteps", "integer", |r| r.whole(PATTERN + 5)),
    ("patternPhase", "number", |r| r.round(PATTERN, 3)),
    ("patternValue", "number", |r| r.round(PATTERN + 3, 3)),
];

const REPEAT_HEADER: usize = 32;
const REPEAT_CELLS: usize = 64;
const TIMELINE: usize = REPEAT_HEADER + 3 * REPEAT_CELLS;
pub(super) const BEAT_REPEAT_SCOPE: usize = TIMELINE + 128;

pub(super) const BEAT_REPEAT: &[Readout] = &[
    ("mode", "string", |r| {
        r.choice(13, &["Mix", "Insert", "Gate"])
    }),
    ("state", "string", |r| {
        r.state(3, &["idle", "capturing", "repeating"])
    }),
    ("pass", "integer", |r| r.whole(4)),
    ("passes", "integer", |r| r.whole(5)),
    ("repeatHeld", "boolean", |r| r.flag(18)),
    ("intervalBeats", "number", |r| r.round(9, 3)),
    ("sliceBeats", "number", |r| r.round(10, 4)),
    ("sliceMs", "number", |r| r.round(11, 1)),
    ("repeatGain", "number", |r| r.round(19, 3)),
    ("repeatPitchSt", "number", |r| r.round(20, 1)),
    ("filterHz", "number", |r| r.round(21, 0)),
    ("filterOctaves", "number", |r| r.round(22, 2)),
    ("inputDb", "number", |r| r.round(0, 1)),
    ("repeatDb", "number", |r| r.round(1, 1)),
    ("outputDb", "number", |r| r.round(2, 1)),
    ("bpm", "number", |r| r.round(12, 2)),
    ("bar", "integer", |r| r.whole(13)),
    ("beatInBar", "number", |r| r.round(14, 2)),
    ("intervalPhase", "number", |r| r.round(6, 3)),
    ("bursts", "integer", |r| r.whole(23)),
    ("skipped", "integer", |r| r.whole(29)),
    ("playing", "boolean", |r| r.flag(24)),
    ("windowBeats", "number", |r| json!(round(or(r, 8, 8.), 1))),
    // The last two intervals in 32 steps of two cells.
    ("timeline", "object[]", |r| {
        let Some(cells) = r.scope.get(REPEAT_HEADER..TIMELINE) else {
            return json!([]);
        };
        let window = f64::from(or(r, 8, 8.));
        (0..32)
            .map(|step| {
                let row = |row: usize| &cells[row * REPEAT_CELLS + step * 2..][..2];
                let kind = peak(row(1), 0.).round_ties_even() as usize;
                let kind = ["dry", "capture", "repeat"][kind.min(2)];
                json!({
                    "beat":round(step as f64 / 32. * window, 3),
                    "inputDb":round(peak(row(0), -120.), 1),
                    "kind":kind,
                    "repeatGain":round(peak(row(2), 0.), 3)
                })
            })
            .collect()
    }),
    ("sampleRate", "number", |r| r.rate(15)),
];

const SHIFT_HEADER: usize = 32;
const SHIFT_HISTORY: usize = 384;
const PITCH: usize = SHIFT_HEADER + 12;
pub(super) const AUTO_SHIFT_SCOPE: usize = PITCH + 3 * SHIFT_HISTORY;

fn key_source(r: &Reading) -> &'static str {
    match r.p(8) {
        value if value < 0.25 => "Auto",
        value if value < 0.75 => "Manual",
        _ => "MIDI",
    }
}

/// The name of a detected pitch, or nothing.
fn pitch_name(midi: f32) -> Value {
    json!(if midi > 0.5 {
        note(midi.round_ties_even() as i32)
    } else {
        String::new()
    })
}

fn key_guess(r: &Reading, [key, scale, score]: [usize; 3]) -> Value {
    if r.v(key) < 0. || r.scope.len() <= key {
        return Value::Null;
    }
    json!({
        "key":NOTES[(r.v(key) as usize).min(11)],
        "scale":if r.v(scale) > 1.5 { "Minor" } else { "Major" },
        "match":r.round(score, 2)
    })
}

/// The mean of the voiced entries, or 0.
fn mean_pitch(pitches: &[f32]) -> f64 {
    let voiced = pitches.iter().filter(|&&pitch| pitch > 0.);
    let count = voiced.clone().count();
    if count == 0 {
        return 0.;
    }
    round(
        voiced.map(|&pitch| f64::from(pitch)).sum::<f64>() / count as f64,
        1,
    )
}

pub(super) const AUTO_SHIFT: &[Readout] = &[
    ("keySource", "string", |r| json!(key_source(r))),
    ("voiced", "boolean", |r| r.flag(6)),
    ("sibilant", "boolean", |r| r.flag(7)),
    ("detectedMidi", "number", |r| r.round(0, 2)),
    ("detectedNote", "string", |r| pitch_name(r.v(0))),
    ("detectedCents", "number", |r| {
        let midi = f64::from(r.v(0));
        json!(if midi > 0.5 {
            round((midi - midi.round_ties_even()) * 100., 0)
        } else {
            0.
        })
    }),
    ("hz", "number", |r| r.round(5, 1)),
    ("clarity", "number", |r| r.round(4, 2)),
    ("targetMidi", "number", |r| r.round(1, 2)),
    ("targetNote", "string", |r| pitch_name(r.v(1))),
    ("correctionCents", "number", |r| r.round(3, 0)),
    ("ratio", "number", |r| r.round(28, 4)),
    ("inputDb", "number", |r| r.round(29, 1)),
    ("scale", "string", |r| {
        if key_source(r) == "MIDI" {
            return json!("MIDI");
        }
        let scale = if r.on(17) {
            "Custom"
        } else {
            ["Chromatic", "Major", "Minor", "Penta Maj", "Penta Min"][r.step(1, 4)]
        };
        json!(format!("{} {scale}", NOTES[r.step(0, 11)]))
    }),
    ("scaleNotes", "string[]", |r| {
        let mask = r.v(26) as i32;
        (0..12)
            .filter(|note| mask >> note & 1 != 0)
            .map(|note: usize| NOTES[note])
            .collect()
    }),
    ("inScale", "number", |r| r.round(22, 2)),
    ("sungPitchClasses", "number[]", |r| {
        (SHIFT_HEADER..PITCH).map(|slot| r.round(slot, 3)).collect()
    }),
    ("analysedSeconds", "number", |r| r.round(23, 1)),
    ("best", "object", |r| key_guess(r, [16, 17, 18])),
    ("runnerUp", "object", |r| key_guess(r, [19, 20, 21])),
    ("learning", "boolean", |r| r.flag(15)),
    ("midiSourceTrackId", "integer", |r| r.source.clone()),
    ("midiLive", "boolean", |r| r.flag(14)),
    ("midiNote", "integer", |r| r.whole(11)),
    ("midiVelocity", "integer", |r| r.whole(12)),
    ("midiHeld", "integer", |r| r.whole(13)),
    ("latencySamples", "integer", |r| r.whole(10)),
    ("windowSeconds", "number", |r| {
        json!(round(or(r, 24, 2.), 1))
    }),
    ("history", "object[]", |r| {
        let Some(history) = r.scope.get(PITCH..AUTO_SHIFT_SCOPE) else {
            return json!([]);
        };
        (0..16)
            .map(|step| {
                let mean = |row| mean_pitch(&history[row * SHIFT_HISTORY + step * 24..][..24]);
                json!({
                    "ms":age_ms(step, or(r, 24, 2.)),"detectedMidi":mean(0),
                    "outputMidi":mean(1),"midiTarget":mean(2)
                })
            })
            .collect()
    }),
    ("sampleRate", "number", |r| r.rate(8)),
];
