// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Port of instruments/operator/OperatorSynth.{h,cpp} at ea4778c2d0b1048340542d955fdaec28642636e7.

use std::array;
use std::f64::consts::{PI, TAU};

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Expression, Key, Stage, Sustain, exp_map, expression_coeff, note_frequency,
    phase_wrap, rate, steps, velocity,
};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, decode_params};

mod scope;
pub(crate) use scope::Readback;

const MOD_PREVIEW: i32 = 0;

/// While the pointer is down, override CC1 without replacing the patch's wheel value.
pub fn preview_operator_modulation(
    sender: &ndms_effects::ActionSender,
    value: Option<f32>,
) -> bool {
    sender.enqueue(MOD_PREVIEW, 45, value.unwrap_or(-1.))
}

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 9,
    slug: "operator",
    parameters: &PARAMETERS,
};

const fn parameter(id: &'static str, default: f32) -> Parameter {
    Parameter {
        id,
        default,
        units: "normalized",
    }
}

const PARAMETERS: [Parameter; 64] = [
    parameter("algo", 0.0),
    parameter("feedback", 0.0),
    parameter("acoarse", 0.0667),
    parameter("afine", 0.5),
    parameter("alevel", 0.0),
    parameter("awave", 0.0),
    parameter("aatk", 0.0),
    parameter("adec", 0.4),
    parameter("asus", 0.0),
    parameter("arel", 0.3),
    parameter("bcoarse", 0.0667),
    parameter("bfine", 0.5),
    parameter("blevel", 0.0),
    parameter("bwave", 0.0),
    parameter("batk", 0.0),
    parameter("bdec", 0.4),
    parameter("bsus", 0.0),
    parameter("brel", 0.3),
    parameter("ccoarse", 0.0667),
    parameter("cfine", 0.5),
    parameter("clevel", 0.45),
    parameter("cwave", 0.0),
    parameter("catk", 0.0),
    parameter("cdec", 0.45),
    parameter("csus", 0.0),
    parameter("crel", 0.3),
    parameter("dcoarse", 0.0667),
    parameter("dfine", 0.5),
    parameter("dlevel", 1.0),
    parameter("dwave", 0.0),
    parameter("datk", 0.0),
    parameter("ddec", 0.5),
    parameter("dsus", 0.6),
    parameter("drel", 0.35),
    parameter("filtype", 0.0),
    parameter("filfreq", 0.85),
    parameter("filreso", 0.1),
    parameter("volume", 0.8),
    parameter("fmdepth", 0.5),
    parameter("glide", 0.0),
    parameter("veltofm", 0.0),
    parameter("keylevel", 0.0),
    parameter("mono", 0.0),
    parameter("bend", 0.5),
    parameter("bendrange", 1.0 / 11.0),
    parameter("modwheel", 0.0),
    parameter("filkeytrk", 0.0),
    parameter("veltolevel", 1.0),
    parameter("adcurve", 0.5),
    parameter("arcurve", 0.5),
    parameter("aenvexp", 0.0),
    parameter("bdcurve", 0.5),
    parameter("brcurve", 0.5),
    parameter("benvexp", 0.0),
    parameter("cdcurve", 0.5),
    parameter("crcurve", 0.5),
    parameter("cenvexp", 0.0),
    parameter("ddcurve", 0.5),
    parameter("drcurve", 0.5),
    parameter("denvexp", 0.0),
    parameter("asemi", 0.5),
    parameter("bsemi", 0.5),
    parameter("csemi", 0.5),
    parameter("dsemi", 0.5),
];

const ALGORITHMS: [[usize; 4]; 11] = [
    [1, 2, 3, 4],
    [2, 2, 3, 4],
    [1, 3, 3, 4],
    [1, 3, 4, 4],
    [3, 3, 3, 4],
    [1, 4, 3, 4],
    [3, 4, 4, 4],
    [1, 2, 4, 4],
    [4, 3, 4, 4],
    [2, 4, 4, 4],
    [4, 4, 4, 4],
];
pub const RATIOS: [f64; 16] = [
    0.5, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 16.0,
];

fn algorithm(value: f32) -> ([usize; 4], f64) {
    let route = ALGORITHMS[steps(value, 10.)];
    let carriers = route.into_iter().filter(|&target| target == 4).count();
    (route, (carriers as f64).sqrt().recip())
}

fn glide(value: f32, sample_rate: f64) -> f64 {
    if value > 0.0 {
        1.0 - (-1.0 / (exp_map(value, 0.005, 1.2) * sample_rate)).exp()
    } else {
        1.0
    }
}

fn semi_ratio(value: f32) -> f64 {
    let semitones = ((f64::from(value) - 0.5) * 24.0).round();
    (semitones / 12.0).exp2()
}

fn fine_ratio(value: f32) -> f64 {
    ((f64::from(value) - 0.5) * 0.08).exp2()
}

fn bends([decay, release, exp]: [f32; 3]) -> [f32; 3] {
    let exp = if exp >= 0.5 { 0.6 } else { 0.0 };
    let curve = |value: f32| ((value - 0.5) * 2.0 + exp).clamp(-1.0, 1.0);
    [exp, curve(decay), curve(release)]
}

struct Oscillator {
    coarse: f64,
    semi: f64,
    fine: f64,
    shape: [f32; 3],
    level: f64,
    wave: usize,
    env: Adsr,
}

#[derive(Clone, Copy, Default)]
struct Voice {
    key: Key,
    active: bool,
    velocity: f64,
    target: f64,
    frequency: f64,
    phase: [f64; 4],
    env: [Envelope; 4],
    previous_a: f64,
    filter: [f64; 2],
    filter_coefficients: Option<[f64; 2]>,
    expression: Expression,
    bend: f64,
    bend_multiplier: f64,
}

pub(crate) struct Operator {
    voices: [Voice; 12],
    last_voice: usize,
    tap: scope::Tap,
    pedal: Sustain,
    operators: [Oscillator; 4],
    route: [usize; 4],
    carrier_gain: f64,
    feedback: f64,
    fm_depth: f64,
    glide: f64,
    velocity_fm: f64,
    key_level: f64,
    mono: bool,
    manual_bend: f32,
    pitch_preview: Option<f32>,
    bend_range: f32,
    mod_wheel: f32,
    initial_mod_wheel: f32,
    mod_preview: Option<(f32, usize)>,
    filter_key_track: f64,
    velocity_level: f64,
    filter_mode: usize,
    cutoff: f64,
    filter_k: f64,
    volume: f32,
    sample_rate: f64,
    expression_coeff: f32,
    global: [f32; 3],
    last_frequency: f64,
}

impl Operator {
    pub(crate) fn prepare(
        _: &ProjectDocument,
        _: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let mut p = PARAMETERS.map(|parameter| parameter.default);
        if let Some(state) = state {
            decode_params(state, &mut p, true)?;
        }
        let operators = array::from_fn(|op| {
            let base = 2 + op * 8;
            let shape = array::from_fn(|i| p[48 + op * 3 + i]);
            Oscillator {
                coarse: RATIOS[steps(p[base], 15.)],
                semi: semi_ratio(p[60 + op]),
                fine: fine_ratio(p[base + 1]),
                shape,
                level: p[base + 2].into(),
                wave: steps(p[base + 3], 3.0),
                env: Adsr {
                    attack: rate(p[base + 4], 0.001, 4.0, sample_rate),
                    decay: rate(p[base + 5], 0.002, 6.0, sample_rate),
                    sustain: p[base + 6],
                    release: rate(p[base + 7], 0.002, 8.0, sample_rate),
                    bends: bends(shape),
                },
            }
        });
        let (route, carrier_gain) = algorithm(p[0]);
        let bend_range = (1.0 + f64::from(p[44]) * 11.0).round() as f32;
        Ok(Self {
            voices: [Voice::default(); 12],
            last_voice: 0,
            tap: scope::Tap::new(),
            pedal: Sustain::default(),
            operators,
            route,
            carrier_gain,
            feedback: f64::from(p[1]) * 0.9,
            fm_depth: f64::from(p[38]) * 2.0,
            glide: glide(p[39], sample_rate),
            velocity_fm: p[40].into(),
            key_level: p[41].into(),
            mono: p[42] >= 0.5,
            manual_bend: p[43],
            pitch_preview: None,
            bend_range,
            mod_wheel: p[45],
            initial_mod_wheel: p[45],
            mod_preview: None,
            filter_key_track: p[46].into(),
            velocity_level: p[47].into(),
            filter_mode: steps(p[34], 2.0),
            cutoff: exp_map(p[35], 60.0, 18_000.0),
            filter_k: 2.0 - 1.9 * f64::from(p[36]),
            volume: p[37],
            sample_rate,
            expression_coeff: expression_coeff(sample_rate),
            global: [0.0; 3],
            last_frequency: 0.0,
        })
    }

    fn modulation(&self) -> f32 {
        self.mod_preview.map_or(self.mod_wheel, |(v, _)| v)
    }

    fn expression_offsets(&self) -> [f32; 3] {
        let [wheel, pressure, slide] = self.global;
        [wheel * self.bend_range, pressure, slide]
    }

    fn note_on(&mut self, key: Key, velocity: f32) {
        while self.pedal.take_for_pitch(key.pitch).is_some() {}
        let index = if self.mono {
            0
        } else {
            self.voices
                .iter()
                .position(|voice| !voice.active)
                .unwrap_or_else(|| {
                    self.voices
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| a.env[3].level.total_cmp(&b.env[3].level))
                        .unwrap()
                        .0
                })
        };
        let offsets = self.expression_offsets();
        self.last_voice = index;
        let voice = &mut self.voices[index];
        let legato =
            self.mono && self.glide < 1.0 && voice.active && voice.env[0].stage != Stage::Off;
        let target = note_frequency(key.pitch);
        if !legato {
            *voice = Voice {
                filter_coefficients: voice.filter_coefficients,
                frequency: if self.glide < 1.0 && self.last_frequency > 0.0 {
                    self.last_frequency
                } else {
                    target
                },
                ..Voice::default()
            };
            for env in &mut voice.env {
                env.start();
            }
        }
        self.last_frequency = target;
        voice.active = true;
        voice.key = key;
        voice.velocity = velocity.into();
        voice.target = target;
        voice.expression = Expression::new(offsets);
        voice.bend = 0.0;
        voice.bend_multiplier = 1.0;
    }

    fn key_up(&mut self, key: Key) {
        if !self.pedal.defer(key) {
            self.release_pitch(key.pitch);
        }
    }

    fn release_pitch(&mut self, pitch: u8) {
        for voice in &mut self.voices {
            if voice.active && voice.key.pitch == pitch && voice.env[0].stage != Stage::Release {
                for env in &mut voice.env {
                    // Native note-off also enters release on an operator that already reached zero.
                    env.stage = Stage::Release;
                }
            }
        }
    }

    fn expression(&mut self, pitch: u8, dimension: ExpressionDimension, value: f32) {
        let offsets = self.expression_offsets();
        for voice in &mut self.voices {
            if voice.active && voice.key.pitch == pitch && voice.env[0].playing() {
                voice.expression.set(dimension, value, offsets);
            }
        }
    }
}

impl VoiceEngine for Operator {
    fn action_filter(&self) -> Option<fn(u32, i32) -> bool> {
        Some(|id, index| id == MOD_PREVIEW as u32 && index == 45)
    }

    fn apply_action(&mut self, action: ndms_effects::DeviceAction) {
        // The card refreshes a held gesture. Closing the window can swallow the release.
        self.mod_preview = (0.0..=1.0)
            .contains(&action.value)
            .then_some((action.value, (self.sample_rate * 0.25) as usize));
    }

    fn set_live_parameter(&mut self, index: usize, value: f32) {
        self.mod_preview = None;
        self.set_automated_parameter(index, value);
    }

    fn synth_scope(&self) -> Option<crate::SynthScope> {
        Some(crate::SynthScope::Operator(self.sample_rate))
    }

    fn publish_operator_scope(&self, readback: &Readback) {
        readback.publish(self);
    }

    fn pitch_preview(&mut self) -> Option<&mut Option<f32>> {
        Some(&mut self.pitch_preview)
    }

    fn active_voices(&self) -> Option<usize> {
        Some(self.voices.iter().filter(|voice| voice.active).count())
    }

    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        let v = f64::from(value);
        match index {
            0 => (self.route, self.carrier_gain) = algorithm(value),
            1 => self.feedback = v * 0.9,
            2..=33 => {
                let op = &mut self.operators[(index - 2) / 8];
                match (index - 2) % 8 {
                    0 => op.coarse = RATIOS[steps(value, 15.)],
                    1 => op.fine = fine_ratio(value),
                    2 => op.level = v,
                    3 => op.wave = steps(value, 3.),
                    4 => op.env.attack = rate(value, 0.001, 4.0, self.sample_rate),
                    5 => op.env.decay = rate(value, 0.002, 6.0, self.sample_rate),
                    6 => op.env.sustain = value,
                    7 => op.env.release = rate(value, 0.002, 8.0, self.sample_rate),
                    _ => {}
                }
            }
            34 => self.filter_mode = steps(value, 2.),
            35 => self.cutoff = exp_map(value, 60.0, 18_000.0),
            36 => self.filter_k = 2.0 - 1.9 * v,
            37 => self.volume = value,
            38 => self.fm_depth = v * 2.0,
            39 => self.glide = glide(value, self.sample_rate),
            40 => self.velocity_fm = v,
            41 => self.key_level = v,
            42 => self.mono = value >= 0.5,
            43 => self.manual_bend = value,
            44 => self.bend_range = (1. + v * 11.).round() as f32,
            45 => {
                self.mod_wheel = value;
                self.initial_mod_wheel = value;
            }
            46 => self.filter_key_track = v,
            47 => self.velocity_level = v,
            48..=59 => {
                let op = &mut self.operators[(index - 48) / 3];
                op.shape[(index - 48) % 3] = value;
                op.env.bends = bends(op.shape);
            }
            60..=63 => self.operators[index - 60].semi = semi_ratio(value),
            _ => {}
        }
    }

    fn event(&mut self, event: &MidiEvent) {
        let key = |id, pitch| Key {
            id,
            pitch,
            channel: event.channel,
        };
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                self.key_up(key(note_id, pitch));
            }
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => {
                self.note_on(key(note_id, pitch), velocity);
            }
            MidiEventKind::Controller {
                controller: 1,
                value,
                ..
            } => self.mod_wheel = value,
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                self.pedal.pedal(event.channel, value);
                while let Some(key) = self.pedal.release_next() {
                    self.release_pitch(key.pitch);
                }
            }
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.global[2] = value - 0.5,
            MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            }
            | MidiEventKind::AllNotesOff => {
                self.voices
                    .iter_mut()
                    .for_each(|voice| voice.active = false);
                self.global = [0.0; 3];
                self.pedal = Sustain::default();
                self.tap.stop();
            }
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => self.global[0] = value,
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.global[1] = value,
            MidiEventKind::PolyPressure { pitch, value } => {
                self.expression(pitch, ExpressionDimension::Pressure, velocity(value));
            }
            MidiEventKind::Expression {
                pitch,
                dimension,
                value,
                ..
            } => self.expression(pitch, dimension, value),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        let offsets = self.expression_offsets();
        let straight = self.operators.each_ref().map(|op| op.env.bends == [0.; 3]);
        let mixed = straight.contains(&false) && straight.contains(&true);
        let wheel = self.pitch_preview.unwrap_or(self.manual_bend);
        let semitones = (f64::from(wheel) - 0.5) * 2. * f64::from(self.bend_range);
        let manual_bend = (semitones / 12.0).exp2();
        let inv_rate = self.sample_rate.recip();
        let smoothing = 1.0 - (-1.0 / (0.005 * self.sample_rate)).exp();
        let filter_goals = self.voices.each_ref().map(|voice| {
            let offset = f64::from(voice.key.pitch) - 60.0;
            let hz = self.cutoff * (self.filter_key_track * offset / 12.0).exp2();
            (PI * hz
                .min(self.sample_rate * 0.49)
                .max(20.0_f64.min(self.sample_rate * 0.49))
                * inv_rate)
                .tan()
        });
        let depth = 6.0 * self.fm_depth * (1.0 + f64::from(self.modulation()));
        let fm_controls = self.voices.each_ref().map(|voice| {
            let key = f64::from(voice.key.pitch) - 60.0;
            let key_factor = (-self.key_level * key / 24.0).exp2();
            let vel_factor = 1.0 - self.velocity_fm * (1.0 - voice.velocity);
            depth * vel_factor * key_factor
        });
        for (voice, goal) in self.voices.iter_mut().zip(filter_goals) {
            if voice
                .filter_coefficients
                .is_none_or(|[g, k]| (g - goal).abs() < 1e-9 && (k - self.filter_k).abs() < 1e-9)
            {
                voice.filter_coefficients = Some([goal, self.filter_k]);
            }
        }
        let mut f0 = 0.;
        for (i, frame) in output.iter_mut().enumerate() {
            let mut mono = 0.0;
            for (index, voice) in self.voices.iter_mut().enumerate() {
                if !voice.active {
                    continue;
                }
                let goal = filter_goals[index];
                let [g, k] = voice.filter_coefficients.as_mut().unwrap();
                *g += (goal - *g) * smoothing;
                *k += (self.filter_k - *k) * smoothing;
                voice.frequency += (voice.target - voice.frequency) * self.glide;
                voice.expression.tick(offsets, self.expression_coeff);
                let bend = voice.expression.bend();
                if bend != voice.bend {
                    voice.bend = bend;
                    voice.bend_multiplier = (bend / 12.0).exp2();
                }
                let hz = voice.frequency * manual_bend * voice.bend_multiplier;
                let pressure = f64::from(voice.expression.pressure());
                let fm = fm_controls[index]
                    * (f64::from(voice.expression.slide()).exp2() * (1.0 + pressure));
                let mut phase_mod = [self.feedback * voice.previous_a, 0.0, 0.0, 0.0];
                let mut carrier = 0.0;
                for (op, oscillator) in self.operators.iter().enumerate() {
                    if mixed && straight[op] {
                        // Nota's shaped path records the stage origin before advancing even straight siblings.
                        voice.env[op].trace(oscillator.env.sustain);
                    }
                    voice.env[op].tick_tracked(&oscillator.env);
                    let sample = waveform(oscillator.wave, voice.phase[op] + phase_mod[op])
                        * oscillator.level
                        * f64::from(voice.env[op].level);
                    // Feedback amplifies even one bit of phase error from regrouping the ratios.
                    let step =
                        hz * oscillator.coarse * oscillator.semi * oscillator.fine * inv_rate;
                    voice.phase[op] = phase_wrap(voice.phase[op] + step);
                    if op == 0 {
                        voice.previous_a = sample;
                    }
                    let destination = self.route[op];
                    if destination < 4 {
                        phase_mod[destination] += sample * fm;
                    } else {
                        carrier += sample;
                    }
                }
                if voice.env.iter().all(|env| env.stage == Stage::Off) {
                    voice.active = false;
                    continue;
                }
                if f0 == 0. {
                    f0 = hz;
                }
                let sample = carrier * self.carrier_gain;
                let a1 = 1.0 / (1.0 + *g * (*g + *k));
                let [one, two] = voice.filter;
                let band = a1 * one + a1 * *g * (sample - two);
                let low = two + *g * band;
                voice.filter = [2.0 * band - one, 2.0 * low - two];
                let filtered = match self.filter_mode {
                    1 => sample - *k * band - low,
                    2 => band,
                    _ => low,
                };
                mono += (filtered
                    * (1.0 - self.velocity_level * (1.0 - voice.velocity))
                    * (1.0 + 0.5 * pressure)) as f32;
            }
            if i % 4 == 0 {
                self.tap.push(mono);
            }
            let sample = mono * self.volume * 0.4;
            frame[0] += sample;
            frame[1] += sample;
        }
        self.tap.finish(f0);
        if let Some((value, remaining)) = self.mod_preview {
            self.mod_preview = remaining
                .checked_sub(output.len())
                .map(|left| (value, left));
        }
        let voice = &mut self.voices[self.last_voice];
        self.tap.envelopes = array::from_fn(|op| {
            if voice.active {
                voice.env[op].trace(self.operators[op].env.sustain)
            } else {
                [4., 0.]
            }
        });
    }

    fn reset(&mut self) {
        self.tap.reset();
        self.pitch_preview = None;
        self.mod_preview = None;
        self.voices = [Voice::default(); 12];
        self.pedal = Sustain::default();
        self.global = [0.0; 3];
        self.last_frequency = 0.0;
        self.mod_wheel = self.initial_mod_wheel;
    }

    fn tail_frames(&self) -> u64 {
        self.operators
            .iter()
            .map(|osc| osc.env.tail_frames())
            .max()
            .unwrap()
    }

    fn tail_frames_with_automation(&self, bounds: &crate::AutomationBounds) -> u64 {
        self.operators
            .iter()
            .enumerate()
            .map(|(i, op)| {
                let release = bounds.get(&(9 + 8 * i)).map_or(op.env.release, |range| {
                    rate(range[1], 0.002, 8., self.sample_rate)
                });
                crate::dsp::release_frames(release)
            })
            .max()
            .unwrap()
    }

    fn can_restart_release(&self, index: usize, bounds: &crate::AutomationBounds) -> bool {
        if !(48..60).contains(&index) || index.is_multiple_of(3) {
            return false;
        }
        let op = (index - 48) / 3;
        let [_, curve, exp] = self.operators[op].shape;
        crate::dsp::can_restart_release(index, bounds, 49 + 3 * op, [curve, exp])
    }
}

fn waveform(wave: usize, phase: f64) -> f64 {
    if wave == 0 {
        return (TAU * phase).sin();
    }
    let fraction = phase - phase.floor();
    match wave {
        1 => 4.0 * (fraction - 0.5).abs() - 1.0,
        2 => 2.0 * fraction - 1.0,
        _ if fraction < 0.5 => 1.0,
        _ => -1.0,
    }
}

#[cfg(test)]
mod tests;
