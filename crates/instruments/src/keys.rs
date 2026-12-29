// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Keys modal resonators and effects from Nota ea4778c2.

pub mod authoring;
mod effects;

use std::f32::consts::PI;
use std::f64::consts::TAU;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Expression, exp_map, expression_coeff, pitch_ratio, steps, tanh_precise, velocity,
};
use crate::{
    InstrumentError, LfoPlayback, Parameter, Registration, SynthScope, VoiceEngine, decode_params,
};

use effects::Effects;

const VOICES: usize = 64;
const MODES: usize = 24;
const CHUNK: usize = 64;

macro_rules! parameters {
    ($($field:ident: $default:expr, $units:literal;)*) => {
        const PARAMETERS: [Parameter; 36] = [$(
            Parameter { id: stringify!($field), default: $default, units: $units }
        ),*];

        struct Params { $($field: f32),* }
        impl Params {
            fn read(values: [f32; 36]) -> Self {
                let [$($field),*] = values;
                Self { $($field),* }
            }

            fn set(&mut self, id: &str, value: f32) -> bool {
                let current = match id {
                    $(stringify!($field) => &mut self.$field,)*
                    _ => return false,
                };
                if *current == value { return false; }
                *current = value;
                true
            }
        }
    };
}

parameters! {
    model: 0.0, "tine stage, tine suitcase, reed, clav";
    hard: 0.5, "normalized";
    velhard: 0.6, "normalized";
    noise: 0.25, "normalized";
    decay: 0.5, "normalized";
    body: 0.5, "normalized";
    bright: 0.5, "normalized";
    keybright: 0.65, "normalized";
    sym: 0.6, "normalized";
    dist: 0.4, "normalized";
    pupos: 0.5, "normalized";
    damper: 0.7, "normalized";
    relnoise: 0.3, "normalized";
    pedal: 0.0, "normalized";
    tune: 0.5, "±50 cents";
    age: 0.15, "normalized";
    stretch: 0.3, "0–30 cents at ±48 semitones";
    voices: 2.0 / 3.0, "8, 16, 32, 64 voices";
    preon: 1.0, "normalized";
    drive: 0.35, "normalized";
    bass: 0.62, "±12 dB";
    treble: 0.46, "±12 dB";
    tremon: 0.0, "normalized";
    tremmode: 1.0, "normalized";
    tremsync: 0.0, "normalized";
    tremrate: 0.65, "0.5–15 Hz or beat division";
    tremdepth: 0.5, "normalized";
    phaseron: 0.0, "normalized";
    phaserrate: 0.3, "0.05–5 Hz";
    phaserdepth: 0.6, "normalized";
    choruson: 0.0, "normalized";
    chorusmix: 0.35, "normalized";
    cab: 1.0, "off, suitcase, combo, DI";
    volume: 0.8, "normalized";
    pan: 0.5, "normalized";
    view: 0.0, "editor card size";
}

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 16,
    slug: "keys",
    parameters: &PARAMETERS,
};

pub(super) fn lfo_preview(
    address: [usize; 3],
    live: Option<LfoPlayback>,
    output: &mut [f32],
) -> (usize, LfoPlayback) {
    if address != [0, 0, 0] || output.len() < 2 {
        return (0, LfoPlayback::default());
    }
    let phase = live.map_or(0.0, |live| f64::from(live.phase.max(0.0)));
    let playhead = 1.0_f32 / 3.0;
    let inverse_tanh = 1.0 / tanh_precise(2.2);
    let intervals = (output.len() - 1) as f64;
    for (index, sample) in output.iter_mut().enumerate() {
        let offset = (index as f64 / intervals - f64::from(playhead)) * 2.25;
        *sample = effects::tremolo_shape((phase + offset).rem_euclid(1.0), inverse_tanh);
    }
    (
        output.len(),
        LfoPlayback {
            phase: playhead,
            value: effects::tremolo_shape(phase, inverse_tanh),
            ..LfoPlayback::default()
        },
    )
}

fn db_map(value: f32) -> f32 {
    if value <= 0.001 {
        0.0
    } else {
        10.0_f32.powf((-60.0 + 48.0 * value.sqrt()) / 20.0)
    }
}

fn hash(mut value: u32) -> u32 {
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb_352d);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846c_a68b);
    value ^ (value >> 16)
}

fn key_rand(pitch: u8, slot: u32) -> f32 {
    (hash(u32::from(pitch) * 131 + slot * 7919 + 17) & 0xff_ffff) as f32 / 8_388_607.5 - 1.0
}

struct Pickup {
    compression: f32,
    distortion: f32,
    symmetry: f32,
    distance: f32,
}

impl Pickup {
    fn new(distance: f32, model: usize) -> Self {
        let compression = (1.0 - distance).mul_add(3.2, 0.3) * [1.0, 1.0, 0.6, 0.5][model];
        Self {
            compression,
            distortion: if model == 2 {
                (1.0 - distance) * 0.8
            } else {
                0.0
            },
            symmetry: if model == 2 { 0.35 } else { 0.55 },
            distance: 2.0 - distance,
        }
    }

    fn tick(&self, sample: f32, symmetry: f32) -> f32 {
        let base = sample / self.compression.mul_add(sample.abs(), 1.0)
            * (self.distortion * sample).mul_add(sample, 1.0)
            / (1.0 + self.distortion);
        (symmetry * self.symmetry * self.distance * sample).mul_add(sample, base)
    }
}

#[derive(Clone, Copy, Default)]
struct Mode {
    frequency: f32,
    ring: f32,
    damper: f32,
    gain: f32,
    coefficients: [f32; 3],
    history: [f32; 2],
}

impl Mode {
    fn retune(&mut self, multiplier: f32, damped: bool) {
        let w = self.frequency * multiplier;
        let r = if damped { self.damper } else { self.ring };
        self.coefficients = if w >= PI * 0.98 {
            [0.0; 3]
        } else {
            [2.0 * r * w.cos(), r * r, self.gain * w.sin()]
        };
    }

    fn tick(&mut self, input: f32) -> f32 {
        let [a, b, c] = self.coefficients;
        let sample = c.mul_add(input, a.mul_add(self.history[0], -b * self.history[1]));
        self.history = [sample, self.history[0]];
        sample
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Silent,
    Held,
    Pedal,
    Damped,
}

#[derive(Default)]
struct Voice {
    stage: Stage,
    model: usize,
    pitch: u8,
    note_id: u64,
    channel: u8,
    peak: f32,
    velocity: f32,
    gain: f32,
    symmetry: f32,
    drive: f32,
    modes: [Mode; MODES],
    mode_count: usize,
    pulse: usize,
    pulse_at: usize,
    pulse_scale: f32,
    hammer_envelope: f32,
    hammer_decay: f32,
    hammer_gain: f32,
    hammer_filter: [f32; 4],
    release_envelope: f32,
    release_lowpass: f32,
    random: u32,
    fade: usize,
    control_count: usize,
    bend: f32,
    expression: Expression,
}

impl Voice {
    fn is_audible(&self) -> bool {
        self.stage != Stage::Silent && self.fade == 0
    }

    fn strike(
        &mut self,
        params: &Params,
        sample_rate: f64,
        model: usize,
        vel: f32,
        offsets: [f32; 3],
    ) {
        let p = f64::from(self.pitch);
        let random = |slot| key_rand(self.pitch, slot);
        let age = params.age;
        let stretch =
            f64::from(params.stretch) * 30.0 * (p - 60.0).signum() * ((p - 60.0) / 48.0).powi(2);
        let cents =
            f64::from(params.tune - 0.5) * 100.0 + stretch + f64::from(age * 12.0 * random(0));
        let fundamental = 440.0 * pitch_ratio(p - 69.0 + cents / 100.0);
        let hard = (params.hard + params.velhard * (vel - 0.55) * 1.2).clamp(0.0, 1.0);
        let contact = exp_map(1.0 - hard, 0.00035, 0.0065) * if model == 3 { 0.5 } else { 1.0 };
        let body = f64::from(params.body) * 2.0;
        let key_bright = f64::from(params.keybright - 0.5) * 3.0;
        let bright = exp_map(params.bright, 0.15, 4.0) * (key_bright * (p - 60.0) / 24.0).exp2();
        let decay = (6.5 * (-(p - 36.0) / 18.0).exp2()).clamp(0.3, 14.0)
            * exp_map(params.decay, 0.25, 4.0)
            * f64::from(1.0 + age * 0.35 * random(1))
            * [1.0, 1.0, 0.6, 0.45][model];
        let damp = exp_map(1.0 - params.damper, 0.025, 3.0) * if model == 3 { 0.5 } else { 1.0 };
        let stage_gain = 1.0 + age * 0.25 * random(2);
        let stage_sym = age * 0.15 * random(3);
        self.model = model;
        self.mode_count = 0;
        let mut add = |ratio: f64, amplitude: f64, time: f64| {
            let frequency = fundamental * ratio;
            if frequency < sample_rate * 0.45 && amplitude.abs() >= 1e-5 {
                let w = TAU * frequency / sample_rate;
                let time = decay * time;
                let ring = (-1.0 / (time * sample_rate)).exp() as f32;
                let damper = (-1.0 / (time.min(damp / ratio.sqrt()) * sample_rate)).exp() as f32;
                let m = &mut self.modes[self.mode_count];
                m.frequency = w as f32;
                m.gain = amplitude as f32;
                m.ring = ring.min(1.0 - f32::EPSILON * 0.5);
                m.damper = damper.min(m.ring);
                self.mode_count += 1;
            }
        };
        match model {
            0 | 1 => {
                let suitcase = model == 1;
                add(1.0, 1.0, 1.0);
                add(
                    1.0 + if suitcase { 0.45 } else { 0.35 } / fundamental,
                    if suitcase { 0.55 } else { 0.4 } * body,
                    1.7,
                );
                add(
                    if suitcase { 5.9 } else { 6.27 },
                    if suitcase { 0.16 } else { 0.22 } * bright,
                    0.16,
                );
                add(17.55, 0.06 * bright, 0.05);
                add(2.0, 0.04 * body, 0.4);
            }
            2 => {
                add(1.0, 0.6 + 0.4 * body, 1.0);
                add(6.27, 0.3 * bright, 0.2);
                add(17.55, 0.1 * bright, 0.07);
                add(3.0, 0.03 * bright, 0.25);
            }
            _ => {
                let pickup_pos = steps(params.pupos, 2.0);
                for h in 1..=MODES {
                    let k = h as f64;
                    let ratio = k * (1.0 + 0.00012 * k * k).sqrt();
                    if fundamental * ratio >= sample_rate * 0.45 {
                        break;
                    }
                    let phase = f64::from(h as f32 * PI);
                    let upper = (phase * 0.2).sin();
                    let lower = (phase * 0.34).sin();
                    let pickup = [upper, 0.6 * (upper + lower), lower][pickup_pos];
                    let mut gain =
                        (phase * 0.12).sin() / k * pickup * 3.0 * bright.powf(0.5 * k.log2());
                    if h <= 2 {
                        gain *= 0.5 + 0.5 * body;
                    }
                    add(
                        ratio,
                        gain,
                        1.0 / (1.0 + 0.012 * k * k * (1.6 - f64::from(params.bright))),
                    );
                }
            }
        }
        self.modes[self.mode_count..].fill(Mode::default());
        self.velocity = vel;
        self.pulse = ((contact * sample_rate) as usize).max(2);
        self.pulse_at = 0;
        self.pulse_scale = (std::f64::consts::PI / (2.0 * self.pulse as f64)) as f32;
        self.drive = 0.75 * vel.max(0.02).powf(0.9);
        self.gain = stage_gain;
        self.symmetry = stage_sym;
        self.random = hash(u32::from(self.pitch) * 977 + (vel * 127.0) as u32 * 31 + 5);
        self.hammer_envelope = 1.0;
        self.hammer_decay =
            (-1.0 / ((0.004 + 0.006 * f64::from(1.0 - hard)) * sample_rate)).exp() as f32;
        self.hammer_gain = vel * (1.0 + age);
        let frequency =
            (1500.0 * ((p - 60.0) / 24.0).exp2() * (0.5 + f64::from(hard))).min(sample_rate * 0.4);
        let g = (std::f64::consts::PI * frequency / sample_rate).tan() as f32;
        self.hammer_filter[0] = 1.0 / g.mul_add(g + 1.2, 1.0);
        self.hammer_filter[1] = g;
        self.stage = Stage::Held;
        self.expression = Expression::new(offsets);
        self.bend = f32::INFINITY;
        self.control_count = 0;
    }

    fn damp(&mut self) {
        self.stage = Stage::Damped;
        self.control_count = 0;
        self.bend = f32::INFINITY;
        self.release_envelope = self.release_envelope.max((self.velocity * 1.2).min(1.0));
    }

    fn noise(&mut self) -> f32 {
        self.random = self
            .random
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        (self.random >> 8) as f32 / 8_388_608.0 - 1.0
    }

    fn render(&mut self, output: &mut [f32], ctl: &VoiceControl) {
        let pickup = Pickup::new(ctl.distance, self.model);
        for sample in output {
            self.expression.tick(ctl.global, ctl.expression);
            if self.control_count == 0 {
                self.control_count = 32;
                let bend = self.expression.bend() as f32;
                if (bend - self.bend).abs() > 0.002 {
                    self.bend = bend;
                    let ratio = (bend / 12.0).exp2();
                    for mode in &mut self.modes[..self.mode_count] {
                        mode.retune(ratio, self.stage == Stage::Damped);
                    }
                }
            }
            self.control_count -= 1;
            let mut excitation = 0.0;
            if self.pulse_at < self.pulse {
                excitation = ((self.pulse_at as f32 + 0.5) * 2.0 * self.pulse_scale).sin()
                    * self.pulse_scale;
                self.pulse_at += 1;
            }
            let displacement: f32 = self.modes[..self.mode_count]
                .iter_mut()
                .map(|m| m.tick(excitation))
                .sum();
            let pressure = self.expression.pressure();
            let x = (displacement * self.drive * (1.0 + 0.6 * pressure)).clamp(-1.6, 1.6);
            let symmetry =
                (ctl.symmetry + self.symmetry + 0.4 * self.expression.slide()).clamp(-1.5, 1.5);
            let mut signal =
                pickup.tick(x, symmetry) * ctl.normalization * self.gain * (1.0 + 0.3 * pressure);
            if self.hammer_envelope > 1e-4 && ctl.noise > 0.0 {
                let noise = self.noise();
                let [a, g, i1, i2] = self.hammer_filter;
                // The cabinet magnifies rounding differences in the hammer filter.
                let v1 = a.mul_add(i1, (g * a) * (noise - i2));
                let v2 = g.mul_add(v1, i2);
                self.hammer_filter[2] = 2.0 * v1 - i1;
                self.hammer_filter[3] = 2.0 * v2 - i2;
                signal += v1 * self.hammer_envelope * self.hammer_gain * ctl.noise * 4.0;
                self.hammer_envelope *= self.hammer_decay;
            }
            if self.release_envelope > 1e-4 {
                let noise = self.noise();
                self.release_lowpass = ctl
                    .release_lowpass
                    .mul_add(noise - self.release_lowpass, self.release_lowpass);
                signal = (self.release_lowpass * self.release_envelope * ctl.release_noise)
                    .mul_add(6.0, signal);
                self.release_envelope *= ctl.release_decay;
            }
            if self.fade != 0 {
                signal *= self.fade as f32 * ctl.fade_gain;
                self.fade -= 1;
                if self.fade == 0 {
                    self.stage = Stage::Silent;
                    return;
                }
            }
            *sample = signal.mul_add(0.22, *sample);
            self.peak = (self.peak * 0.9995).max(signal.abs());
        }
        if self.peak < 3e-5 && self.pulse_at >= self.pulse && self.release_envelope < 1e-4 {
            self.stage = Stage::Silent;
        }
    }
}

struct VoiceControl {
    distance: f32,
    normalization: f32,
    symmetry: f32,
    noise: f32,
    release_noise: f32,
    release_lowpass: f32,
    release_decay: f32,
    expression: f32,
    global: [f32; 3],
    fade_gain: f32,
}

pub(crate) struct Keys {
    params: Params,
    voices: Box<[Voice]>,
    model: usize,
    voice_limit: usize,
    sample_rate: f64,
    fx: Effects,
    cc64: bool,
    pedal_down: bool,
    automation_tail: u64,
    last_note: i32,
    global: [f32; 3],
    fade_samples: usize,
    beat: f64,
    samples_per_beat: f64,
    playing: bool,
}

impl Keys {
    pub(crate) fn prepare(
        _doc: &ProjectDocument,
        _instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let mut values = PARAMETERS.map(|param| param.default);
        if let Some(bytes) = state {
            decode_params(bytes, &mut values, true)?;
        }
        let params = Params::read(values);
        let sr = sample_rate;
        Ok(Self {
            voices: (0..VOICES).map(|_| Voice::default()).collect(),
            model: steps(params.model, 3.0),
            voice_limit: authoring::VOICE_COUNTS[steps(params.voices, 3.0)],
            sample_rate: sr,
            fx: Effects::new(&params, sr),
            params,
            cc64: false,
            pedal_down: false,
            automation_tail: 0,
            last_note: -1,
            global: [0.0; 3],
            fade_samples: ((0.005 * sr) as usize).max(8),
            beat: 0.0,
            samples_per_beat: sr * 0.5,
            playing: false,
        })
    }

    fn release_tail(&self, range: impl Fn(usize, f32) -> [f32; 2]) -> u64 {
        let p = &self.params;
        release_frames(
            range(13, p.pedal)[1] >= 0.5,
            range(4, p.decay)[1],
            range(15, p.age)[1],
            range(11, p.damper)[0],
            self.sample_rate,
        )
    }

    fn note_on(&mut self, pitch: u8, velocity: f32, note_id: u64, channel: u8) {
        self.last_note = i32::from(pitch);
        let voices = &mut self.voices;
        let audible = |voice: &Voice| voice.is_audible();
        if let Some(voice) = voices
            .iter_mut()
            .find(|voice| audible(voice) && voice.pitch == pitch)
        {
            voice.note_id = note_id;
            voice.channel = channel;
            voice.strike(
                &self.params,
                self.sample_rate,
                self.model,
                velocity,
                self.global,
            );
            return;
        }
        if voices.iter().filter(|voice| audible(voice)).count() >= self.voice_limit
            && let Some(steal) = voices
                .iter_mut()
                .filter(|voice| audible(voice))
                .min_by(|a, b| {
                    (a.stage == Stage::Held)
                        .cmp(&(b.stage == Stage::Held))
                        .then_with(|| a.peak.total_cmp(&b.peak))
                })
        {
            steal.fade = self.fade_samples;
        }
        let index = voices
            .iter()
            .position(|v| v.stage == Stage::Silent)
            .unwrap_or_else(|| {
                voices
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.peak.total_cmp(&b.peak))
                    .map_or(0, |(i, _)| i)
            });
        let voice = &mut voices[index];
        *voice = Voice {
            pitch,
            channel,
            note_id,
            peak: velocity,
            ..Voice::default()
        };
        voice.strike(
            &self.params,
            self.sample_rate,
            self.model,
            velocity,
            self.global,
        );
    }

    fn note_off(&mut self, pitch: u8) {
        for voice in self
            .voices
            .iter_mut()
            .filter(|v| v.stage == Stage::Held && v.pitch == pitch)
        {
            if self.pedal_down {
                voice.stage = Stage::Pedal;
            } else {
                voice.damp();
            }
        }
    }
}

impl VoiceEngine for Keys {
    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        let Some(param) = PARAMETERS.get(index) else {
            return;
        };
        if !self.params.set(param.id, value) {
            return;
        }
        match param.id {
            "model" => self.model = steps(value, 3.),
            "voices" => self.voice_limit = authoring::VOICE_COUNTS[steps(value, 3.)],
            id => self.fx.set_control(id, &self.params),
        }
    }

    fn active_voices(&self) -> Option<usize> {
        Some(
            self.voices
                .iter()
                .filter(|voice| voice.is_audible())
                .count(),
        )
    }

    fn synth_scope(&self) -> Option<SynthScope> {
        let [mut active, mut held, mut sustained] = [0; 3];
        for voice in self.voices.iter().filter(|voice| voice.is_audible()) {
            active += 1;
            held += usize::from(voice.stage == Stage::Held);
            sustained += usize::from(voice.stage == Stage::Pedal);
        }
        Some(SynthScope::Keys([
            active as f32,
            self.voice_limit as f32,
            held as f32,
            sustained as f32,
            f32::from(self.pedal_down),
            self.fx.trem_phase as f32,
            self.fx.peaks[0],
            self.fx.peaks[1],
            self.last_note as f32,
        ]))
    }

    fn supports_lfo_preview(&self) -> bool {
        true
    }

    fn lfo_playback(&self, part: usize, lfo: usize) -> Option<LfoPlayback> {
        (part == 0 && lfo == 0).then_some(LfoPlayback {
            phase: self.fx.trem_phase as f32,
            ..LfoPlayback::default()
        })
    }

    fn event(&mut self, event: &MidiEvent) {
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                pitch,
                velocity: v,
                note_id,
            } if v > 0.0 && pitch < 128 => self.note_on(pitch, v, note_id, event.channel),
            MidiEventKind::NoteOff { pitch, .. }
            | MidiEventKind::NoteOn {
                pitch,
                velocity: 0.0,
                ..
            } => {
                self.note_off(pitch);
            }
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => self.cc64 = value >= 0.5,
            MidiEventKind::AllNotesOff => {
                for voice in &mut self.voices {
                    voice.stage = Stage::Silent;
                }
                self.cc64 = false;
                self.pedal_down = false;
                self.global = [0.0; 3];
                self.fx.clear_dc();
            }
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => self.global[0] = value * 2.0,
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.global[1] = value,
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.global[2] = value - 0.5,
            MidiEventKind::PolyPressure { pitch, value } => {
                for voice in self
                    .voices
                    .iter_mut()
                    .filter(|v| v.stage == Stage::Held && v.pitch == pitch)
                {
                    voice.expression.set(
                        ndms_midi::ExpressionDimension::Pressure,
                        velocity(value),
                        self.global,
                    );
                }
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => {
                for voice in self.voices.iter_mut().filter(|v| {
                    v.stage == Stage::Held
                        && v.pitch == pitch
                        && v.channel == event.channel
                        && (note_id == 0 || v.note_id == note_id)
                }) {
                    voice.expression.set(dimension, value, self.global);
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        let pedal = self.params.pedal >= 0.5 || self.cc64;
        if self.pedal_down && !pedal {
            for voice in self.voices.iter_mut().filter(|v| v.stage == Stage::Pedal) {
                voice.damp();
            }
        }
        self.pedal_down = pedal;
        let sr = self.sample_rate;
        let symmetry = (self.params.sym - 0.5) * 2.0;
        let pickup = Pickup::new(self.params.dist, self.model);
        let peak = (0..=60)
            .map(|i| pickup.tick(-1.0 + i as f32 / 30.0, symmetry).abs())
            .fold(0.0_f32, f32::max);
        let ctl = VoiceControl {
            distance: self.params.dist,
            normalization: if peak > 1e-6 { 1.0 / peak } else { 1.0 },
            symmetry,
            noise: db_map(self.params.noise) * 0.5,
            release_noise: db_map(self.params.relnoise) * 0.5,
            release_lowpass: 1.0 - (-std::f32::consts::TAU * 700.0 / sr as f32).exp(),
            release_decay: (-1.0 / (0.03 * sr)).exp() as f32,
            expression: expression_coeff(sr),
            global: self.global,
            fade_gain: 1.0 / self.fade_samples as f32,
        };
        for frames in output.chunks_mut(CHUNK) {
            let mut mono = [0.0; CHUNK];
            let mono = &mut mono[..frames.len()];
            for voice in self
                .voices
                .iter_mut()
                .filter(|voice| voice.stage != Stage::Silent)
            {
                voice.render(mono, &ctl);
            }
            self.fx
                .render(mono, frames, self.beat, self.samples_per_beat, self.playing);
            self.beat += frames.len() as f64 / self.samples_per_beat;
        }
    }

    fn reset(&mut self) {
        for voice in &mut self.voices {
            voice.stage = Stage::Silent;
        }
        self.cc64 = false;
        self.pedal_down = false;
        self.global = [0.0; 3];
        self.beat = 0.0;
        self.playing = false;
        self.fx.reset();
    }

    fn reserve_automation_tail(&mut self, range: &dyn Fn(&str, f32) -> [f32; 2]) {
        self.automation_tail = self.release_tail(|i, saved| range(PARAMETERS[i].id, saved));
    }

    fn tail_frames_with_automation(&self, bounds: &crate::AutomationBounds) -> u64 {
        self.release_tail(|i, saved| bounds.get(&i).copied().unwrap_or([saved; 2]))
    }

    fn tail_frames(&self) -> u64 {
        self.release_tail(|_, value| [value; 2])
            .max(self.automation_tail)
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if samples_per_beat.is_finite() && samples_per_beat >= 1.0 {
            self.samples_per_beat = samples_per_beat;
        }
    }

    fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        self.set_samples_per_beat(samples_per_beat);
        if beat.is_finite() {
            if playing && self.playing && (beat - self.beat).abs() * self.samples_per_beat > 2.0 {
                for voice in &mut self.voices {
                    voice.stage = Stage::Silent;
                }
                self.fx.reset();
            } else if playing && !self.playing {
                for voice in self.voices.iter_mut().filter(|v| v.stage != Stage::Held) {
                    voice.stage = Stage::Silent;
                }
                self.fx.reset();
            }
            self.beat = beat;
        }
        self.playing = playing;
    }

    /// Nota Keys.cpp 114-128: a loop wrap keeps the voices and the effects running.
    fn loop_to(&mut self, beat: f64) {
        self.beat = beat;
    }
}

pub(super) fn release_frames(pedal: bool, decay: f32, age: f32, damper: f32, rate: f64) -> u64 {
    let seconds = if pedal {
        // Longest undamped tone bar, with a conservative amplitude threshold.
        14.0 * exp_map(decay, 0.25, 4.0) * (1.0 + f64::from(age) * 0.35) * 1.7 * 14.0
    } else {
        exp_map(1.0 - damper, 0.025, 3.0) * 14.0
    };
    ((seconds + 1.0) * rate).ceil() as u64
}
