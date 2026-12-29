// SPDX-License-Identifier: AGPL-3.0-only
// Readout rules adapted from Nota ea4778c2 (DeviceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Value, json};

/// A readout's name, JSON type and value.
pub(super) type Readout = (&'static str, &'static str, fn(&Reading) -> Value);

/// The parameters and meters of one insert. The meters come from the running insert, or from an
/// idle copy of it when nothing plays.
pub(super) struct Reading {
    pub parameters: Vec<f32>,
    /// Only the slots the observer returned.
    pub scope: Vec<f32>,
    /// Whether a running insert supplied the meters.
    pub observed: bool,
    pub bypassed: bool,
    /// The track routed as the key, or -1.
    pub source: Value,
    /// The key track's own name.
    pub source_name: String,
    /// Texts 1 to 4 of Nota Lens.
    pub texts: [String; 4],
    /// Label and note of each EQ band.
    pub bands: Vec<(String, String)>,
}

impl Reading {
    pub fn p(&self, index: usize) -> f32 {
        self.parameters.get(index).copied().unwrap_or_default()
    }

    pub fn on(&self, index: usize) -> bool {
        self.p(index) >= 0.5
    }

    pub fn v(&self, index: usize) -> f32 {
        self.scope.get(index).copied().unwrap_or_default()
    }

    pub fn flag(&self, index: usize) -> Value {
        json!(self.v(index) > 0.5)
    }

    pub fn whole(&self, index: usize) -> Value {
        json!(self.v(index) as i32)
    }

    /// A slot rounded to `digits` places.
    pub fn round(&self, index: usize, digits: i32) -> Value {
        json!(round(self.v(index), digits))
    }

    /// A slot that already holds dB or LUFS. A missing slot reads as silence.
    pub fn level(&self, index: usize) -> Value {
        json!(round(self.level_db(index), 1))
    }

    pub fn level_db(&self, index: usize) -> f32 {
        self.scope.get(index).copied().unwrap_or(-120.)
    }

    /// A slot that holds a linear level.
    pub fn db(&self, index: usize) -> Value {
        let linear = self.v(index);
        json!(if linear > 1e-6 {
            round(20. * f64::from(linear).log10(), 1)
        } else {
            -120.
        })
    }

    /// The device rate. An idle copy runs at no device's rate.
    pub fn rate(&self, index: usize) -> Value {
        json!(if self.observed { self.v(index) } else { 0. })
    }

    pub fn period_ms(&self, index: usize) -> Value {
        let rate = f64::from(self.v(index));
        json!(if rate > 0. {
            (1000. / rate).round_ties_even()
        } else {
            0.
        })
    }

    /// The option a normalized parameter selects.
    pub fn choice(&self, index: usize, names: &[&'static str]) -> Value {
        json!(names[self.step(index, names.len() - 1)])
    }

    pub fn step(&self, index: usize, last: usize) -> usize {
        nearest(self.p(index) * last as f32, last)
    }

    /// The option whose position a slot holds.
    pub fn state(&self, index: usize, names: &[&'static str]) -> Value {
        json!(names[nearest(self.v(index), names.len() - 1)])
    }
}

pub(super) fn round(value: impl Into<f64>, digits: i32) -> f64 {
    let scale = 10_f64.powi(digits);
    (value.into() * scale).round_ties_even() / scale
}

pub(super) fn nearest(value: f32, last: usize) -> usize {
    (value.round_ties_even() as usize).min(last)
}

pub(super) const NOTES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// A pitch class and octave. `/` truncates toward zero, as pinned.
pub(super) fn note(note: i32) -> String {
    format!("{}{}", NOTES[note.rem_euclid(12) as usize], note / 12 - 1)
}

/// The level of several spectrum bands together, in dB.
pub(super) fn power_db(bands: &[f32]) -> f64 {
    let power: f64 = bands
        .iter()
        .map(|&db| 10_f64.powf(f64::from(db / 10.)))
        .sum();
    round((10. * power.max(1e-12).log10()).max(-120.), 1)
}

/// The largest value, no less than `floor`.
pub(super) fn peak(values: &[f32], floor: f32) -> f32 {
    values.iter().copied().fold(floor, f32::max)
}
