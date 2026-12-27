// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ColorDsp.cpp and ColorHelpers.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::color_fft::Shift;
use super::fft::{Fft, lerp};
use crate::Frame;
use std::f64::consts::{FRAC_1_SQRT_2, TAU};

pub(super) const ALL_NOTES: u16 = 0xFFF;
const FIRST_NOTE: usize = 36;
const NOTES: usize = 116;
const BANK_CAPACITY: usize = 80;

#[derive(Clone, Copy)]
struct Coeff([f64; 5]);

impl Default for Coeff {
    fn default() -> Self {
        Self([1.0, 0.0, 0.0, 0.0, 0.0])
    }
}

impl Coeff {
    fn normalized(b: [f64; 3], a: [f64; 3]) -> Self {
        Self([b[0], b[1], b[2], a[1], a[2]].map(|v| v / a[0]))
    }

    fn pass(rate: f64, hz: f64, high: bool) -> Self {
        let (s, c) = (TAU * hz / rate).sin_cos();
        let alpha = s / (2.0 * FRAC_1_SQRT_2);
        let b = if high {
            (1.0 + c) * 0.5
        } else {
            (1.0 - c) * 0.5
        };
        Self::normalized(
            [b, if high { -2.0 * b } else { 2.0 * b }, b],
            [1.0 + alpha, -2.0 * c, 1.0 - alpha],
        )
    }

    fn notch(sin: f64, cos: f64, q: f64) -> Self {
        let a = sin / (2.0 * q);
        Self::normalized([1.0, -2.0 * cos, 1.0], [1.0 + a, -2.0 * cos, 1.0 - a])
    }

    fn bell(sin: f64, cos: f64, q: f64, gain: f64) -> Self {
        let a = sin / (2.0 * q);
        let gain = gain.sqrt();
        Self::normalized(
            [1.0 + a * gain, -2.0 * cos, 1.0 - a * gain],
            [1.0 + a / gain, -2.0 * cos, 1.0 - a / gain],
        )
    }
}

#[derive(Clone, Copy, Default)]
struct Section {
    z1: [f64; 2],
    z2: [f64; 2],
}

impl Section {
    fn sample(&mut self, c: usize, x: f64, coefficients: Coeff) -> f64 {
        let [b0, b1, b2, a1, a2] = coefficients.0;
        let y = b0.mul_add(x, self.z1[c]);
        self.z1[c] = b1.mul_add(x, -a1 * y) + self.z2[c];
        self.z2[c] = b2.mul_add(x, -a2 * y);
        y
    }

    fn run(&mut self, mut frame: [f64; 2], coefficients: Coeff) -> [f64; 2] {
        for (c, value) in frame.iter_mut().enumerate() {
            *value = self.sample(c, *value, coefficients);
        }
        frame
    }
}

#[derive(Default)]
pub(super) struct Filter {
    state: Section,
    coefficient: Coeff,
}

impl Filter {
    pub(super) fn tune(&mut self, rate: f64, hz: f64, high: bool) {
        self.coefficient = Coeff::pass(rate, hz, high);
    }

    pub(super) fn run(&mut self, frame: Frame) -> Frame {
        self.state
            .run(frame.map(f64::from), self.coefficient)
            .map(|v| v as f32)
    }

    pub(super) fn mono(&mut self, input: f64) -> f64 {
        self.state.sample(0, input, self.coefficient)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Tuning {
    hz: f64,
    sin: f64,
    cos: f64,
    input_notch: Coeff,
    reject_notch: Coeff,
}

pub(super) type Tunings = [Tuning; NOTES];

pub(super) fn tunings(rate: f64, cents: f64) -> Tunings {
    let ratio = (cents / 1200.0).exp2();
    std::array::from_fn(|i| {
        let hz = 440.0 * ((i as f64 + FIRST_NOTE as f64 - 69.0) / 12.0).exp2() * ratio;
        let (sin, cos) = (TAU * hz / rate).sin_cos();
        Tuning {
            hz,
            sin,
            cos,
            input_notch: Coeff::notch(sin, cos, 16.0),
            reject_notch: Coeff::notch(sin, cos, 12.5),
        }
    })
}

#[derive(Clone, Copy, Default)]
struct Note {
    coefficient: Coeff,
    sections: [Section; 2],
    active: bool,
}

enum Shape {
    InputNotch,
    RejectNotch,
    Bell { q: f64, gain: f64 },
}

#[derive(Clone, Copy)]
pub(super) struct Band {
    pub(super) low: f64,
    pub(super) high: f64,
    pub(super) decay: f64,
    pub(super) post: f64,
    pub(super) rate: f64,
}

struct Bank {
    notes: Box<[Note]>,
    active: [usize; BANK_CAPACITY],
    count: usize,
}

impl Default for Bank {
    fn default() -> Self {
        Self {
            notes: vec![Note::default(); NOTES].into_boxed_slice(),
            active: [0; BANK_CAPACITY],
            count: 0,
        }
    }
}

impl Bank {
    fn clear(&mut self) {
        self.notes.fill(Note::default());
        self.count = 0;
    }

    fn tune(&mut self, tunings: &Tunings, band: Band, mask: u16, shape: Shape) {
        let first = band.low / 1.8;
        let last = band.high * 1.8;
        let mut candidates = 0;
        self.count = 0;
        for (i, (note, tuning)) in self.notes.iter_mut().zip(tunings).enumerate() {
            let selected = mask & (1 << ((i + FIRST_NOTE) % 12)) != 0;
            candidates += usize::from(selected);
            let enabled = selected
                && candidates <= BANK_CAPACITY
                && tuning.hz >= first
                && tuning.hz <= last
                && tuning.hz < 0.49 * band.rate;
            if enabled {
                note.coefficient = match shape {
                    Shape::InputNotch => tuning.input_notch,
                    Shape::RejectNotch => tuning.reject_notch,
                    Shape::Bell { q, gain } => {
                        let edge = 1.0_f64
                            .min((tuning.hz - first) / (band.low - first))
                            .min((last - tuning.hz) / (last - band.high));
                        Coeff::bell(tuning.sin, tuning.cos, q, 1.0 + edge * (gain - 1.0))
                    }
                };
                self.active[self.count] = i;
                self.count += 1;
            } else if note.active {
                note.sections = Default::default();
            }
            note.active = enabled;
        }
    }

    fn run(&mut self, input: Frame) -> Frame {
        let mut wet = input.map(f64::from);
        for &i in &self.active[..self.count] {
            let note = &mut self.notes[i];
            for section in &mut note.sections {
                wet = section.run(wet, note.coefficient);
            }
        }
        wet.map(|sample| sample as f32)
    }
}

pub(super) struct Path {
    pub(super) mask: u16,
    down: u16,
    up: u16,
    common: u16,
    shared: Bank,
    down_input: Bank,
    up_input: Bank,
    reject: Bank,
    resonator: Bank,
    correction_high: Filter,
    correction_low: Filter,
    notch_gain: f32,
    resonance_gain: f32,
    resonance_gain_target: f32,
    resonance_blend: f32,
    tuned_band: Option<[f64; 3]>,
    tuned_resonance: Option<[f64; 2]>,
    shift: [Shift; 2],
    power: Vec<f32>,
}

impl Path {
    pub(super) fn new(size: usize, rate: f64) -> Self {
        let rms = (0.008 * rate).round().max(1.0) as usize;
        Self {
            mask: 0,
            down: 0,
            up: 0,
            common: 0,
            shared: Default::default(),
            down_input: Default::default(),
            up_input: Default::default(),
            reject: Default::default(),
            resonator: Default::default(),
            correction_high: Default::default(),
            correction_low: Default::default(),
            tuned_band: None,
            tuned_resonance: None,
            notch_gain: 1.0,
            resonance_gain: 1.0,
            resonance_gain_target: 1.0,
            resonance_blend: 0.0,
            shift: [
                Shift::new(size, rms, 242.0 / 256.0),
                Shift::new(size, rms, 271.0 / 256.0),
            ],
            power: vec![0.0; size / 2 + 1],
        }
    }

    pub(super) fn reset(&mut self, mask: u16) {
        self.mask = mask;
        self.down = 0;
        self.up = 0;
        self.common = 0;
        if self.active() {
            for note in 0..12 {
                let bit = 1 << note;
                if mask & bit != 0 {
                    continue;
                }
                if mask & (1 << ((note + 11) % 12)) != 0 {
                    self.down |= bit;
                } else if mask & (1 << ((note + 1) % 12)) != 0 {
                    self.up |= bit;
                }
            }
            self.common = ALL_NOTES ^ (self.down | self.up);
        }
        self.shared.clear();
        self.down_input.clear();
        self.up_input.clear();
        self.reject.clear();
        self.resonator.clear();
        self.correction_high = Filter::default();
        self.correction_low = Filter::default();
        for branch in &mut self.shift {
            branch.reset();
        }
        self.notch_gain =
            crate::db_gain(1.0 + 1.9 * ((ALL_NOTES ^ mask).count_ones() as f32 - 1.0));
        self.resonance_gain = 1.0;
        self.resonance_gain_target = 1.0;
        self.resonance_blend = 0.0;
        self.tuned_band = None;
        self.tuned_resonance = None;
    }

    pub(super) fn active(&self) -> bool {
        self.mask != 0 && self.mask != ALL_NOTES
    }

    pub(super) fn shifts(&self) -> bool {
        self.down != 0
    }

    pub(super) fn tune(&mut self, tunings: &Tunings, band: Band, resonance: f32) {
        if !self.active() {
            return;
        }
        let key = [band.low, band.high, band.post];
        let band_changed = self.tuned_band != Some(key);
        if band_changed {
            self.shared
                .tune(tunings, band, self.common, Shape::InputNotch);
            self.down_input
                .tune(tunings, band, self.up, Shape::InputNotch);
            self.up_input
                .tune(tunings, band, self.down, Shape::InputNotch);
            self.reject
                .tune(tunings, band, ALL_NOTES ^ self.mask, Shape::RejectNotch);
            let (low, high) = if self.shared.count > 0 {
                (
                    tunings[self.shared.active[0]].hz,
                    tunings[self.shared.active[self.shared.count - 1]].hz,
                )
            } else {
                (band.low, band.high)
            };
            self.correction_high
                .tune(band.rate, (low * 1.5).min(0.49 * band.rate), true);
            self.correction_low.tune(band.rate, high / 1.5, false);
            self.tuned_band = Some(key);
        }
        let resonance = f64::from(resonance);
        let q = (18.0 + resonance) * band.decay / 0.12;
        let gain = 1.0 + 5.0 * resonance;
        let key = [q, gain];
        if resonance > 0.0 && (band_changed || self.tuned_resonance != Some(key)) {
            self.resonator
                .tune(tunings, band, self.mask, Shape::Bell { q, gain });
            let density = (f64::from(self.mask.count_ones()) - 1.0) / 11.0;
            self.resonance_gain_target = 10.0_f64.powf(
                -34.0 * resonance.powf(0.661_198_086_548_241_5) * 0.7 * (1.0 + density) / 20.0,
            ) as f32;
            self.tuned_resonance = Some(key);
        } else if resonance == 0.0 {
            self.resonance_gain_target = 1.0;
            if self.resonance_blend == 0.0 && self.resonator.count != 0 {
                self.resonator.clear();
                self.tuned_resonance = None;
            }
        }
    }

    pub(super) fn sample(
        &mut self,
        mid: Frame,
        dry: Frame,
        settings: Sample,
        position: usize,
    ) -> (Frame, Frame) {
        if !self.active() {
            return (dry, [0.0; 2]);
        }
        let mut correction = [0.0; 2];
        if self.shifts() {
            let source = self.shared.run(mid);
            correction = self.shift[0].sample(self.down_input.run(source), position);
            if self.up != 0 {
                let raised = self.shift[1].sample(self.up_input.run(source), position);
                for c in 0..2 {
                    correction[c] += raised[c];
                }
            }
            for (value, dynamics) in correction.iter_mut().zip(settings.dynamics) {
                *value *= 1.6 * dynamics;
            }
            correction = self.correction_high.run(correction);
            correction = self.correction_low.run(correction);
        }
        let mut wet = self
            .reject
            .run([dry[0] + correction[0], dry[1] + correction[1]])
            .map(|v| v * self.notch_gain);
        self.resonance_blend = approach(
            self.resonance_blend,
            if settings.resonance > 0.0 { 1.0 } else { 0.0 },
            settings.blend_step,
        );
        if self.resonator.count != 0 && self.resonance_blend > 0.0 {
            self.resonance_gain = self.resonance_gain_target
                + settings.makeup_pole * (self.resonance_gain - self.resonance_gain_target);
            let resonated = self.resonator.run(wet);
            for c in 0..2 {
                wet[c] = lerp(
                    wet[c],
                    resonated[c] * self.resonance_gain,
                    self.resonance_blend,
                );
            }
        }
        (
            std::array::from_fn(|c| lerp(dry[c], wet[c], settings.correction)),
            correction.map(|sample| sample * settings.correction),
        )
    }

    pub(super) fn analyze(
        &mut self,
        fft: &mut Fft,
        time: &mut [f32],
        end: usize,
        settings: Analysis<'_>,
    ) {
        if !self.shifts() {
            return;
        }
        let branches = &mut self.shift[..if self.up != 0 { 2 } else { 1 }];
        for branch in &mut *branches {
            branch.analyze(fft, end, settings.onset_pole, settings.refractory);
        }
        let gain = settings.dry.map(|dry| {
            self.power.fill(0.0);
            for branch in &*branches {
                branch.power(&mut self.power);
            }
            for (wet, dry) in self.power.iter_mut().zip(dry) {
                let amplitude = wet.sqrt();
                *wet = if amplitude > 1e-8 {
                    lerp(1.0, (dry / amplitude).min(16.0), settings.morph)
                } else {
                    1.0
                };
            }
            self.power.as_slice()
        });
        for branch in branches {
            branch.synthesize(fft, time, end, gain);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub(super) dynamics: Frame,
    pub(super) correction: f32,
    pub(super) resonance: f32,
    pub(super) blend_step: f32,
    pub(super) makeup_pole: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Analysis<'a> {
    pub(super) dry: Option<&'a [f32]>,
    pub(super) morph: f32,
    pub(super) onset_pole: f32,
    pub(super) refractory: usize,
}

pub(super) fn approach(value: f32, target: f32, step: f32) -> f32 {
    value + (target - value).clamp(-step, step)
}
