// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Color.cpp, ColorDsp.cpp and ColorHelpers.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::color_fft::{Bands, Gate, OutputFrame, Pre, PreDelta};
use super::fft::{Complex, Fft, lerp};
use super::notes::{ALL_NOTES, Analysis, Band, Filter, Path, Sample, Tunings, approach, tunings};
use super::{exp_map, parameter_index};
use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor};
use std::f64::consts::TAU;

mod observation;
use observation::{Meter, SCOPE};

const NAMES: [&str; 32] = [
    "Root",
    "Scale",
    "Amount",
    "Resonance",
    "Decay",
    "Low",
    "High",
    "Mix",
    "Output",
    "C",
    "C#",
    "D",
    "D#",
    "E",
    "F",
    "F#",
    "G",
    "G#",
    "A",
    "A#",
    "B",
    "Morph",
    "Gate",
    "Gate threshold",
    "",
    "Mute low",
    "Mute high",
    "View",
    "FFT size",
    "Pre",
    "Post",
    "Pre enabled",
];
const GATE: usize = 22;
const RETIRED: usize = 24;
const FFT_SIZE: usize = 28;
const PRE_ENABLED: usize = 31;

pub(super) fn clean(value: f32) -> f32 {
    if value.is_finite() && value.abs() > 1e-20 {
        value
    } else {
        0.0
    }
}

fn defaults() -> [f32; 32] {
    let mut values = [0.0; 32];
    values[..9].copy_from_slice(&[
        0.0,
        0.25,
        1.0,
        0.25,
        (6.0_f64.ln() / 50.0_f64.ln()) as f32,
        (3.75_f64.ln() / 50.0_f64.ln()) as f32,
        (8.0_f64.ln() / 20.0_f64.ln()) as f32,
        1.0,
        2.0 / 3.0,
    ]);
    for i in 0..12 {
        values[9 + i] = if 0x5AD & (1 << i) != 0 { 1.0 } else { 0.0 };
    }
    values[23] = 0.25;
    values[FFT_SIZE..31].fill(0.5);
    values
}

fn note_mask(p: &[f32; 32]) -> u16 {
    let scale = (p[1] * 4.0).round() as usize;
    if scale == 4 {
        return p[9..21]
            .iter()
            .enumerate()
            .fold(0, |mask, (i, value)| mask | (u16::from(*value >= 0.5) << i));
    }
    let mask = [0xAB5, 0x5AD, 0x295, 0x4A9][scale];
    let root = (p[0] * 11.0).round() as usize;
    ((mask << root) | (mask >> (12 - root))) & ALL_NOTES
}

#[derive(Default)]
struct Crossovers {
    mid: [Filter; 2],
    low: [Filter; 2],
    high: [Filter; 2],
    wet: [Filter; 2],
}

impl Crossovers {
    fn tune(&mut self, band: Band) {
        for filters in [&mut self.mid, &mut self.wet] {
            filters[0].tune(band.rate, band.low, true);
            filters[1].tune(band.rate, band.high, false);
        }
        for filter in &mut self.low {
            filter.tune(band.rate, band.low, false);
        }
        for filter in &mut self.high {
            filter.tune(band.rate, band.high, true);
        }
    }

    fn split(&mut self, frame: Frame) -> Bands {
        let cascade = |filters: &mut [Filter; 2]| {
            let first = filters[0].run(frame);
            filters[1].run(first)
        };
        Bands {
            full: frame,
            mid: cascade(&mut self.mid),
            low: cascade(&mut self.low),
            high: cascade(&mut self.high),
        }
    }

    fn finish(&mut self, frame: Frame) -> Frame {
        let first = self.wet[0].run(frame);
        self.wet[1].run(first)
    }
}

#[derive(Default)]
struct Envelope(f64);

impl Envelope {
    fn run(&mut self, input: f64, attack: f64, release: f64) -> f64 {
        self.0 = input + if input > self.0 { attack } else { release } * (self.0 - input);
        self.0
    }
}

struct Protection {
    fast: [Envelope; 2],
    slow: [Envelope; 2],
    notes: [Envelope; 2],
    guard: Envelope,
    release: Envelope,
    filters: [Filter; 2],
    position: usize,
    length: usize,
    poles: [f64; 7],
}

impl Protection {
    fn new(rate: f64) -> Self {
        let mut filters = [Filter::default(), Filter::default()];
        filters[0].tune(rate, 100.0, true);
        filters[1].tune(rate, 3000.0, false);
        Self {
            fast: Default::default(),
            slow: Default::default(),
            notes: Default::default(),
            guard: Default::default(),
            release: Default::default(),
            filters,
            position: 0,
            length: (0.0025 * rate).max(1.0) as usize,
            poles: [32.0, 100.0, 400.0, 8.0, 75.0, 300.0, 88.0].map(|ms| f64::from(pole(rate, ms))),
        }
    }

    fn correction(&mut self, mid: Frame) -> Frame {
        std::array::from_fn(|c| {
            let magnitude = f64::from(mid[c].abs());
            let quick = 4.2 * self.fast[c].run(magnitude, 0.0, self.poles[0]);
            let slow = self.slow[c].run(magnitude, self.poles[1], self.poles[2]);
            let mask = if quick >= slow && quick > 0.001 {
                1.0
            } else {
                0.0
            };
            self.notes[c].run(mask, 0.0, self.poles[3]) as f32
        })
    }

    fn transient(&mut self, dry: Frame) -> f32 {
        let mono = 0.5 * f64::from(dry[0] + dry[1]);
        let high = self.filters[0].mono(mono);
        let detected = self.filters[1].mono(high);
        if detected > 0.001 && detected >= 10.0 * self.guard.0 {
            if self.position == 0 {
                self.position = 1;
            }
            self.guard.0 = 0.25 * detected;
        } else {
            self.guard.run(detected.abs(), self.poles[4], self.poles[5]);
        }
        let ramp = if self.position == 0 {
            0.0
        } else {
            let ramp = (self.position as f64 / self.length as f64).sqrt();
            self.position += 1;
            if self.position > self.length {
                self.position = 0;
            }
            ramp
        };
        self.release.run(ramp, 0.0, self.poles[6]) as f32
    }
}

fn pole(rate: f64, ms: f64) -> f32 {
    (-TAU * 1000.0 / (rate * ms)).exp() as f32
}

#[derive(Clone, Copy, Default)]
struct Values {
    mix: f32,
    gain: f32,
    morph: f32,
    resonance: f32,
    mute: [f32; 2],
}

struct Controls {
    current: Values,
    target: Values,
    amount: f32,
    amount_target: f32,
    amount_delta: f32,
    remaining: usize,
    band: Band,
    post_smooth: f64,
    period: usize,
    band_pole: f32,
    control_pole: f32,
    resonant_pole: f32,
    amount_ramp: usize,
    mute_step: f32,
    blend_step: f32,
}

impl Controls {
    fn new(rate: f64) -> Self {
        let period = (0.000_181_405_89 * rate).round().max(1.0) as usize;
        Self {
            current: Values::default(),
            target: Values::default(),
            amount: 0.0,
            amount_target: 0.0,
            amount_delta: 0.0,
            remaining: 0,
            band: Band {
                low: 0.0,
                high: 0.0,
                decay: 0.0,
                post: 0.0,
                rate,
            },
            post_smooth: 0.0,
            period,
            band_pole: (-(period as f64) / (0.02 * rate)).exp() as f32,
            control_pole: (-1.0 / (0.010 * rate)).exp() as f32,
            resonant_pole: pole(rate, 200.0),
            amount_ramp: (0.001 * rate).round() as usize,
            mute_step: 1.0 / (0.01 * rate).round() as f32,
            blend_step: (10.0 / rate) as f32,
        }
    }

    fn update(&mut self, p: &[f32; 32], snap: bool) {
        let smooth = |value: f64, target: f64, threshold: f64| {
            if snap || (value - target).abs() < threshold {
                target
            } else {
                target + f64::from(self.band_pole) * (value - target)
            }
        };
        let rate = self.band.rate;
        let low = (0.245 * rate).min(exp_map(p[5], 40.0, 2000.0));
        let high = (0.49 * rate).min((2.0 * low).max(exp_map(p[6], 1000.0, 20000.0)));
        self.band.low = smooth(self.band.low, low, 0.01);
        self.band.high = smooth(self.band.high, high, 0.01);
        self.band.decay = smooth(self.band.decay, exp_map(p[4], 0.02, 1.0), 1e-5);
        self.post_smooth = smooth(self.post_smooth, (f64::from(p[30]) - 0.5) * 200.0, 0.01);
        self.band.post = (self.post_smooth * 20.0).round() / 20.0;
        let db = -24.0 + 36.0 * p[8];
        self.target = Values {
            mix: p[7],
            gain: if p[8] == 2.0 / 3.0 {
                1.0
            } else {
                10.0_f64.powf(f64::from(db) / 20.0) as f32
            },
            morph: p[21],
            resonance: f64::from(p[3]).powf(1.736_965_594_166_206) as f32,
            mute: [p[25], p[26]].map(|p| if p >= 0.5 { 1.0 } else { 0.0 }),
        };
        if p[2] != self.amount_target {
            self.amount_target = p[2];
            self.remaining = self.amount_ramp;
            self.amount_delta = (self.amount_target - self.amount) / self.remaining as f32;
        }
        if snap {
            self.current = self.target;
            self.amount = self.amount_target;
            self.remaining = 0;
        }
    }

    fn advance(&mut self) {
        let smooth = |value, target, pole| target + pole * (value - target);
        let target = self.target;
        let current = &mut self.current;
        current.mix = smooth(current.mix, target.mix, self.control_pole);
        current.gain = smooth(current.gain, target.gain, self.control_pole);
        current.morph = smooth(current.morph, target.morph, self.control_pole);
        current.resonance = if (current.resonance - target.resonance).abs() < 1e-4 {
            target.resonance
        } else {
            smooth(current.resonance, target.resonance, self.resonant_pole)
        };
        for (value, target) in current.mute.iter_mut().zip(target.mute) {
            *value = approach(*value, target, self.mute_step);
        }
        if self.remaining > 0 {
            self.remaining -= 1;
            self.amount = if self.remaining == 0 {
                self.amount_target
            } else {
                self.amount + self.amount_delta
            };
        }
    }
}

#[derive(Default)]
struct MaskFade {
    wait: usize,
    remaining: usize,
    length: usize,
}

impl MaskFade {
    fn active(&self) -> bool {
        self.remaining != 0
    }

    fn blend(&self) -> f32 {
        if self.wait == 0 {
            1.0 - self.remaining as f32 / self.length as f32
        } else {
            0.0
        }
    }

    fn advance(&mut self) -> bool {
        if self.wait != 0 {
            self.wait -= 1;
        } else if self.active() {
            self.remaining -= 1;
            return !self.active();
        }
        false
    }
}

pub(super) struct Color {
    params: [f32; 32],
    rate: f64,
    position: usize,
    quiet: usize,
    idle: bool,
    snap: bool,
    fft: Fft,
    time: Vec<f32>,
    spectrum: Vec<Complex>,
    dry_magnitude: Vec<f32>,
    delay: Vec<(Bands, PreDelta)>,
    pre: Option<Pre>,
    gate: Option<Gate>,
    controls: Controls,
    tunings: Tunings,
    shifted: Tunings,
    crossovers: Crossovers,
    protection: Protection,
    paths: [Path; 2],
    current: usize,
    fade: MaskFade,
    manual_fade_length: usize,
    midi_key_mask: Option<u16>,
    onset_pole: f32,
    refractory: usize,
    meter: Option<Box<Meter>>,
}

impl Color {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        let params = state.parameters(defaults())?.map(|v| v.clamp(0.0, 1.0));
        let rate = if rate >= 8000.0 {
            rate.min(768000.0)
        } else {
            44100.0
        };
        let size = 512 << (2.0 * params[FFT_SIZE]).round() as usize;
        let tunings = tunings(rate, 0.0);
        Ok(Self {
            params,
            rate,
            position: 0,
            quiet: 0,
            idle: true,
            snap: true,
            fft: Fft::new(size),
            time: vec![0.0; size],
            spectrum: vec![Complex::default(); size / 2 + 1],
            dry_magnitude: vec![0.0; size / 2 + 1],
            delay: vec![(Bands::default(), PreDelta::default()); size],
            pre: (params[PRE_ENABLED] >= 0.5).then(|| Pre::new(rate)),
            gate: (params[GATE] >= 0.5).then(|| Gate::new(size, rate)),
            controls: Controls::new(rate),
            shifted: tunings,
            tunings,
            crossovers: Crossovers::default(),
            protection: Protection::new(rate),
            paths: std::array::from_fn(|_| Path::new(size, rate)),
            current: 0,
            fade: MaskFade::default(),
            manual_fade_length: (0.15 * rate).round() as usize,
            midi_key_mask: None,
            onset_pole: f64::from(pole(rate, 10.0)).powf((size / 4) as f64) as f32,
            refractory: (0.08 * rate).round() as usize / (size / 4),
            meter: None,
        })
    }

    fn clear_history(&mut self) {
        self.snap = true;
        self.idle = true;
        self.quiet = 0;
        self.current = 0;
        self.fade = MaskFade::default();
        self.delay.fill((Bands::default(), PreDelta::default()));
        if let Some(pre) = &mut self.pre {
            pre.reset();
        }
        if let Some(gate) = &mut self.gate {
            gate.reset();
        }
        self.controls = Controls::new(self.rate);
        self.crossovers = Crossovers::default();
        self.protection = Protection::new(self.rate);
        for path in &mut self.paths {
            path.reset(0);
        }
        if let Some(meter) = &mut self.meter {
            meter.reset();
        }
    }

    fn update(&mut self, mask: u16, midi: bool) {
        let before = self.controls.band;
        self.controls.update(&self.params, self.snap);
        let band = self.controls.band;
        if self.snap || before.low != band.low || before.high != band.high {
            self.crossovers.tune(band);
        }
        if before.post != band.post && band.post != 0.0 {
            self.shifted = tunings(self.rate, band.post);
        }
        if self.snap {
            self.paths[self.current].reset(mask);
            self.snap = false;
        } else if !self.fade.active() && mask != self.paths[self.current].mask {
            self.paths[1 - self.current].reset(mask);
            // The new path analyzes from the MIDI boundary, and fades in when
            // that sample emerges from the main FFT delay.
            let (wait, length) = if midi {
                (self.fft.size, self.fft.hop)
            } else {
                (0, self.manual_fade_length)
            };
            self.fade = MaskFade {
                wait,
                remaining: length,
                length,
            };
        }
        let tunings = if band.post == 0.0 {
            &self.tunings
        } else {
            &self.shifted
        };
        self.paths[self.current].tune(tunings, band, self.controls.current.resonance);
        if self.fade.active() {
            self.paths[1 - self.current].tune(tunings, band, self.controls.current.resonance);
        }
    }

    fn analyze(&mut self) {
        let shape = self.controls.current.morph > 1e-6
            && (self.paths[self.current].shifts()
                || (self.fade.active() && self.paths[1 - self.current].shifts()));
        if shape {
            self.dry_magnitude.fill(0.0);
            let mask = self.delay.len() - 1;
            for c in 0..2 {
                self.fft.forward(
                    |i| self.delay[(self.position + i) & mask].0.mid[c],
                    &mut self.spectrum,
                );
                let half = self.fft.size / 2;
                for (magnitude, bin) in self.dry_magnitude[1..half]
                    .iter_mut()
                    .zip(&self.spectrum[1..half])
                {
                    *magnitude += bin.power();
                }
            }
            for magnitude in &mut self.dry_magnitude {
                *magnitude = magnitude.sqrt();
            }
        }
        let settings = Analysis {
            dry: shape.then_some(self.dry_magnitude.as_slice()),
            morph: self.controls.current.morph,
            onset_pole: self.onset_pole,
            refractory: self.refractory,
        };
        self.paths[self.current].analyze(&mut self.fft, &mut self.time, self.position, settings);
        if self.fade.active() {
            self.paths[1 - self.current].analyze(
                &mut self.fft,
                &mut self.time,
                self.position,
                settings,
            );
        }
        if let Some(gate) = &mut self.gate {
            gate.analyze(
                &mut self.fft,
                &mut self.time,
                self.position,
                -80.0 + 80.0 * self.params[23],
            );
        }
    }
}

impl Processor for Color {
    fn is_idle(&self) -> bool {
        self.idle
    }

    fn reset(&mut self) {
        self.position = 0;
        self.midi_key_mask = self.midi_key_mask.map(|_| 0);
        self.clear_history();
    }

    fn set_midi_key_mask(&mut self, mask: Option<u16>) {
        self.midi_key_mask = mask.map(|mask| mask & ALL_NOTES);
    }

    fn disconnect_midi_key(&mut self) {
        self.midi_key_mask = None;
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::TruncatedWithMinimum {
            size: SCOPE,
            minimum: 2,
        })
    }

    fn enable_scope_sampling(&mut self) {
        self.meter
            .get_or_insert_with(|| Box::new(Meter::new(self.rate)));
    }

    fn observed_scope(&self, output: &mut [f32]) {
        if let Some(meter) = &self.meter {
            meter.write(
                output,
                self.latency_frames(),
                self.midi_key_mask.unwrap_or(0),
            );
        }
    }

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key).filter(|index| self.supports_parameter(*index))
    }

    fn supports_parameter(&self, index: u32) -> bool {
        (index as usize) < NAMES.len() && ![GATE, FFT_SIZE, PRE_ENABLED].contains(&(index as usize))
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if index as usize != RETIRED && self.supports_parameter(index) {
            self.params[index as usize] = value.clamp(0.0, 1.0);
        }
    }

    fn latency_frames(&self) -> usize {
        self.fft.size * (1 + usize::from(self.gate.is_some()))
            + self.pre.as_ref().map_or(0, Pre::delay)
    }

    fn tail_frames(&self) -> u64 {
        (self.latency_frames() + self.fft.size).max((0.4 * self.rate) as usize) as u64
    }

    fn process(&mut self, frames: &mut [Frame], _: ProcessContext<'_>) {
        let settle = self.tail_frames() as usize;
        let mask = self.delay.len() - 1;
        let raw_key = self.midi_key_mask.unwrap_or(0);
        let midi = self.midi_key_mask.is_some();
        for frame in frames {
            let input = frame.map(|v| clean(v).clamp(-64.0, 64.0));
            if self.idle {
                if input == [0.0; 2] {
                    *frame = [0.0; 2];
                    self.position += 1;
                    continue;
                }
                if !self.snap {
                    self.clear_history();
                }
                self.idle = false;
            }
            let key = if midi {
                self.pre.as_ref().map_or(raw_key, Pre::delayed_mask)
            } else {
                0
            };
            if self.snap
                || self.position.is_multiple_of(self.controls.period)
                || (midi && !self.fade.active() && key != self.paths[self.current].mask)
            {
                let wanted = if midi { key } else { note_mask(&self.params) };
                self.update(wanted, midi);
            }
            self.controls.advance();

            let bands = self.crossovers.split(input);
            let pre_ready = self.pre.as_ref().is_none_or(Pre::ready);
            let (bands, delta) = if let Some(pre) = &mut self.pre {
                pre.sample(bands, raw_key, (self.params[29] - 0.5) * 200.0)
            } else {
                (bands, PreDelta::default())
            };
            let slot = self.position & mask;
            let (delayed, delayed_pre) = std::mem::replace(&mut self.delay[slot], (bands, delta));
            let transient = self.protection.transient(std::array::from_fn(|c| {
                delayed.mid[c] - delayed_pre.difference[c]
            }));
            let settings = Sample {
                dynamics: self.protection.correction(bands.mid),
                correction: self.controls.amount * (1.0 - transient),
                resonance: self.controls.current.resonance,
                blend_step: self.controls.blend_step,
                makeup_pole: self.controls.control_pole,
            };
            let current = &mut self.paths[self.current];
            let mut active = current.active();
            let mut weight = if active { 1.0 } else { 0.0 };
            let (mut wet, mut tuned) =
                current.sample(bands.mid, delayed.mid, settings, self.position);
            if self.fade.active() {
                let next = &mut self.paths[1 - self.current];
                let fade = self.fade.blend();
                let (next_wet, next_tuned) =
                    next.sample(bands.mid, delayed.mid, settings, self.position);
                tuned = std::array::from_fn(|c| lerp(tuned[c], next_tuned[c], fade));
                weight = lerp(weight, if next.active() { 1.0 } else { 0.0 }, fade);
                if next.active() {
                    wet = if active {
                        std::array::from_fn(|c| lerp(wet[c], next_wet[c], fade))
                    } else {
                        next_wet
                    };
                }
                active |= next.active();
            }
            let values = self.controls.current;
            let crossover =
                (1.0 - weight) * values.mute[0].max(values.mute[1]).max(delayed_pre.blend);
            let effect = weight + crossover;
            if crossover > 0.0 {
                wet = std::array::from_fn(|c| lerp(wet[c], delayed.mid[c], crossover / effect));
            }
            wet = self.crossovers.finish(wet);
            let output = OutputFrame {
                dry: delayed.full,
                tuned: std::array::from_fn(|c| tuned[c] + delayed_pre.tuned[c]),
                wet,
                effect,
                sides: std::array::from_fn(|c| delayed.low[c] + delayed.high[c]),
                muted: std::array::from_fn(|c| {
                    values.mute[0] * delayed.low[c] + values.mute[1] * delayed.high[c]
                }),
                gate: if active && effect > 0.0 {
                    weight / effect
                } else {
                    0.0
                },
            };
            let output = if let Some(gate) = &mut self.gate {
                gate.sample(output, self.position)
            } else {
                output
            };
            for (c, sample) in frame.iter_mut().enumerate() {
                let mix = lerp(
                    output.dry[c],
                    output.wet[c] + output.sides[c],
                    values.mix * output.effect,
                ) - values.mix * output.muted[c];
                *sample = clean(values.gain * mix);
            }
            self.quiet = if input == [0.0; 2] && frame[0].abs().max(frame[1].abs()) < 3.162_277_8e-5
            {
                self.quiet + 1
            } else {
                0
            };
            self.position += 1;
            if self.fade.advance() {
                self.current = 1 - self.current;
            }
            if self.quiet >= settle && !self.fade.active() {
                self.idle = true;
                continue;
            }
            if pre_ready && self.position.is_multiple_of(self.fft.hop) {
                self.analyze();
            }
            if pre_ready && let Some(meter) = &mut self.meter {
                meter.sample(
                    output.dry,
                    output.tuned.map(|sample| sample * values.mix * values.gain),
                    self.gate.as_ref(),
                );
            }
        }
    }
}
