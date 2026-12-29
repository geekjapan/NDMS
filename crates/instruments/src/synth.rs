// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::f64::consts::{SQRT_2, TAU};

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Expression, FilterCoefficients, FilterState, Held, Key, Stage, VOICES, exp_map,
    expression_coeff, pitch_ratio, rate, steps, velocity, voice_slot,
};
use crate::{InstrumentError, Parameter, Registration, decode_params};

pub const PARAMETERS: [Parameter; 20] = [
    Parameter {
        id: "wave",
        default: 0.0,
        units: "saw, pulse, triangle, sine",
    },
    Parameter {
        id: "attack",
        default: 0.02,
        units: "0.001–2 s, exponential",
    },
    Parameter {
        id: "decay",
        default: 0.25,
        units: "0.002–2 s, exponential",
    },
    Parameter {
        id: "sustain",
        default: 0.7,
        units: "0–1 gain",
    },
    Parameter {
        id: "release",
        default: 0.2,
        units: "0.002–3 s, exponential",
    },
    Parameter {
        id: "cutoff",
        default: 0.62,
        units: "20–18000 Hz, exponential",
    },
    Parameter {
        id: "resonance",
        default: 0.12,
        units: "0–1 resonance",
    },
    Parameter {
        id: "gain",
        default: 0.8,
        units: "0–0.25 gain",
    },
    Parameter {
        id: "filtype",
        default: 1.0 / 3.0,
        units: "off, low-pass, high-pass, band-pass",
    },
    Parameter {
        id: "filenv",
        default: 0.5,
        units: "−4 to +4 octaves",
    },
    Parameter {
        id: "pulsewidth",
        default: 0.5,
        units: "5–95%",
    },
    Parameter {
        id: "detune",
        default: 0.5,
        units: "−50 to +50 cents",
    },
    Parameter {
        id: "octave",
        default: 0.5,
        units: "−2 to +2 octaves",
    },
    Parameter {
        id: "unison",
        default: 0.0,
        units: "1, 2, 4, or 7 oscillators",
    },
    Parameter {
        id: "spread",
        default: 0.35,
        units: "0–1 stereo spread",
    },
    Parameter {
        id: "glide",
        default: 0.0,
        units: "0–2 s, squared",
    },
    Parameter {
        id: "velamp",
        default: 1.0,
        units: "0–1 velocity to gain",
    },
    Parameter {
        id: "pan",
        default: 0.5,
        units: "left to right",
    },
    Parameter {
        id: "voicemode",
        default: 0.0,
        units: "poly, mono, legato",
    },
    Parameter {
        id: "view",
        default: 1.0,
        units: "large, small (editor only)",
    },
];

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 0,
    slug: "synth",
    parameters: &PARAMETERS,
};

const OSCILLATORS: usize = 7;

#[derive(Clone, Copy, Default)]
struct Voice {
    key: Key,
    frequency: f64,
    target: f64,
    phase: [f64; OSCILLATORS],
    velocity: f32,
    env: Envelope,
    filter: FilterState,
    right_filter: Option<FilterState>,
    expression: Expression,
}

#[derive(Clone, Copy, Default)]
struct Oscillator {
    ratio: f64,
    pan: [f64; 2],
}

pub struct Synth {
    sample_rate: f64,
    wave: usize,
    env: Adsr,
    cutoff: f64,
    resonance: f64,
    gain: f32,
    filter: usize,
    filter_env: f32,
    pulse_width: f64,
    tuning: f64,
    unison: usize,
    detune: f32,
    spread: f32,
    oscillators: [Oscillator; OSCILLATORS],
    unison_norm: f64,
    glide: f64,
    velocity_gain: f32,
    pan: [f64; 2],
    mode: usize,
    expression_coeff: f32,
    voices: [Voice; VOICES],
    held: Held,
    pending: [Option<Key>; VOICES],
    pedal: u16,
    global: [f32; 3],
}

fn unison_oscillators(unison: usize, detune: f32, spread: f32) -> [Oscillator; OSCILLATORS] {
    let mut oscillators = [Oscillator::default(); OSCILLATORS];
    for (index, oscillator) in oscillators[..unison].iter_mut().enumerate() {
        let t = if unison == 1 {
            1.0
        } else {
            2.0 * index as f64 / (unison - 1) as f64 - 1.0
        };
        let cents = (f64::from(detune) - 0.5) * 100.0;
        let position = if unison == 1 {
            0.0
        } else {
            t * f64::from(spread)
        };
        *oscillator = Oscillator {
            ratio: 2.0_f64.powf(cents * t / 1200.0),
            pan: [
                (0.5 * (1.0 - position)).sqrt(),
                (0.5 * (1.0 + position)).sqrt(),
            ],
        };
    }

    oscillators
}

fn pan_gains(pan: f32) -> [f64; 2] {
    let position = 2.0 * (f64::from(pan) - 0.5);
    [
        (0.5 * (1.0 - position)).sqrt() * SQRT_2,
        (0.5 * (1.0 + position)).sqrt() * SQRT_2,
    ]
}

fn glide_coefficient(glide: f32, sample_rate: f64) -> f64 {
    let glide = f64::from(glide);
    if glide <= 1e-4 {
        0.0
    } else {
        1.0 - (-1.0 / (glide * glide * 0.5 * sample_rate)).exp()
    }
}

impl Synth {
    pub fn prepare(
        _: &ProjectDocument,
        _: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let mut values = PARAMETERS.map(|parameter| parameter.default);
        if let Some(state) = state {
            decode_params(state, &mut values, true)?;
        }
        let [
            wave,
            attack,
            decay,
            sustain,
            release,
            cutoff,
            resonance,
            gain,
            filter,
            filter_env,
            pulse_width,
            detune,
            octave,
            unison,
            spread,
            glide,
            velocity_gain,
            pan,
            voice_mode,
            _,
        ] = values;

        let unison = [1, 2, 4, 7][steps(unison, 3.0)];
        let oscillators = unison_oscillators(unison, detune, spread);
        Ok(Self {
            sample_rate,
            wave: steps(wave, 3.0),
            env: Adsr {
                attack: rate(attack, 0.001, 2.0, sample_rate),
                decay: rate(decay, 0.002, 2.0, sample_rate),
                sustain,
                release: rate(release, 0.002, 3.0, sample_rate),
                bends: [0.0; 3],
            },
            cutoff: exp_map(cutoff, 20.0, 18000.0),
            resonance: f64::from(resonance),
            gain,
            filter: steps(filter, 3.0),
            filter_env: (filter_env - 0.5) * 2.0,
            pulse_width: 0.05 + f64::from(pulse_width) * 0.90,
            tuning: 2.0_f64.powf(f64::from(((octave - 0.5) * 4.0).round())),
            unison,
            oscillators,
            detune,
            spread,
            unison_norm: 1.0 / (unison as f64).sqrt(),
            glide: glide_coefficient(glide, sample_rate),
            velocity_gain,
            pan: pan_gains(pan),
            mode: steps(voice_mode, 2.0),
            expression_coeff: expression_coeff(sample_rate),
            voices: [Voice::default(); VOICES],
            held: Held::default(),
            pending: [None; VOICES],
            pedal: 0,
            global: [0.0; 3],
        })
    }
}

impl Synth {
    fn note_on(&mut self, key: Key, vel: f32) {
        for index in 0..self.pending.len() {
            if self.pending[index].is_some_and(|pending| pending.pitch == key.pitch) {
                let pending = self.pending[index].take().unwrap();
                self.note_off(pending);
            }
        }
        let target = 440.0 * pitch_ratio(f64::from(key.pitch) - 69.0);
        let had_held = self.held.last().is_some();
        self.held.push(key, false);
        let index = if self.mode == 0 {
            voice_slot(&self.voices, |voice| voice.env)
        } else {
            0
        };
        let voice = &mut self.voices[index];
        if self.mode == 0
            && voice.env.stage != Stage::Off
            && let Some(slot) = self
                .pending
                .iter_mut()
                .find(|slot| **slot == Some(voice.key))
        {
            *slot = None;
        }
        let fresh = self.mode == 0 || !voice.env.playing();
        if fresh {
            *voice = Voice {
                phase: std::array::from_fn(|index| index as f64 * 0.13),
                frequency: target,
                ..Voice::default()
            };
        } else if self.glide == 0.0 {
            voice.frequency = target;
        }
        if fresh || self.mode != 2 || !had_held {
            voice.env.start();
        }
        voice.target = target;
        voice.key = key;
        voice.velocity = vel;
        voice.expression = Expression::new(self.global);
    }

    fn note_off(&mut self, key: Key) {
        self.held.remove(key);
        // A key struck in poly mode may still own a voice after switching to mono.
        for voice in &mut self.voices[usize::from(self.mode != 0)..] {
            if voice.key == key && voice.env.playing() {
                voice.env.release();
            }
        }
        if self.mode != 0 {
            if let Some(top) = self.held.last() {
                let voice = &mut self.voices[0];
                voice.key = top;
                voice.target = 440.0 * pitch_ratio(f64::from(top.pitch) - 69.0);
                if self.glide == 0.0 {
                    voice.frequency = voice.target;
                }
            } else if self.voices[0].env.playing() {
                self.voices[0].env.release();
            }
        }
    }

    fn render_steady_single<const SUSTAIN: bool>(&mut self, index: usize, output: &mut [[f32; 2]]) {
        let voice = &mut self.voices[index];
        // The first tick clears the fresh-note flag even when expression is settled.
        voice.expression.tick(self.global, self.expression_coeff);
        let bend = voice.expression.bend();
        let bend_multiplier = if bend == 0.0 { 1.0 } else { pitch_ratio(bend) };
        let oscillator = self.oscillators[0];
        let step =
            (voice.frequency * self.tuning * bend_multiplier / self.sample_rate) * oscillator.ratio;
        let pressure = f64::from(voice.expression.pressure());
        let velocity = f64::from((1.0 - self.velocity_gain) + self.velocity_gain * voice.velocity);
        let amplitude = velocity * (1.0 + 0.5 * pressure);
        let coefficients = if self.filter > 0 {
            let octaves = f64::from(voice.expression.slide()) * 2.0 + pressure * 2.0;
            let cutoff = (self.cutoff * 2.0_f64.powf(octaves)).clamp(20.0, 20000.0);
            FilterCoefficients::new(cutoff, self.sample_rate, 2.0 - 1.94 * self.resonance)
        } else {
            FilterCoefficients::default()
        };

        let mut phase = voice.phase[0];
        let sustained_gain = f64::from(voice.env.level) * amplitude * f64::from(self.gain) * 0.25;
        for output in output {
            if !SUSTAIN {
                voice.env.tick(&self.env);
                if voice.env.stage == Stage::Off {
                    break;
                }
            }
            let value = sample(self.wave, phase, self.pulse_width);
            phase += step;
            if phase >= 1.0 {
                phase -= phase.floor();
            }
            let mut signal = 0.0 + value * oscillator.pan[0];
            if self.filter > 0 {
                signal = coefficients.tick(&mut voice.filter, signal, self.filter);
            }
            let gain = if SUSTAIN {
                sustained_gain
            } else {
                f64::from(voice.env.level) * amplitude * f64::from(self.gain) * 0.25
            };
            let sample = signal * gain;
            output[0] += (sample * self.pan[0]) as f32;
            output[1] += (sample * self.pan[1]) as f32;
        }
        voice.phase[0] = phase;
    }

    fn key_up(&mut self, key: Key) {
        if self.pedal != 0
            && let Some(slot) = self.pending.iter_mut().find(|slot| slot.is_none())
        {
            *slot = Some(key);
        } else {
            self.note_off(key);
        }
    }
}

impl crate::VoiceEngine for Synth {
    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        match index {
            0 => self.wave = steps(value, 3.),
            1 => self.env.attack = rate(value, 0.001, 2.0, self.sample_rate),
            2 => self.env.decay = rate(value, 0.002, 2.0, self.sample_rate),
            3 => self.env.sustain = value,
            4 => self.env.release = rate(value, 0.002, 3.0, self.sample_rate),
            5 => self.cutoff = exp_map(value, 20.0, 18000.0),
            6 => self.resonance = value.into(),
            7 => self.gain = value,
            8 => self.filter = steps(value, 3.),
            9 => self.filter_env = (value - 0.5) * 2.0,
            10 => self.pulse_width = 0.05 + f64::from(value) * 0.90,
            12 => self.tuning = 2.0_f64.powf(f64::from(((value - 0.5) * 4.0).round())),
            11 | 13 | 14 => {
                match index {
                    11 => self.detune = value,
                    13 => {
                        self.unison = [1, 2, 4, 7][steps(value, 3.)];
                        self.unison_norm = 1. / (self.unison as f64).sqrt();
                    }
                    _ => self.spread = value,
                }
                self.oscillators = unison_oscillators(self.unison, self.detune, self.spread);
            }
            15 => self.glide = glide_coefficient(value, self.sample_rate),
            16 => self.velocity_gain = value,
            17 => self.pan = pan_gains(value),
            18 => self.mode = steps(value, 2.),
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.voices.fill(Voice::default());
        self.held = Held::default();
        self.pending.fill(None);
        self.pedal = 0;
        self.global = [0.0; 3];
    }

    fn tail_frames(&self) -> u64 {
        self.env.tail_frames()
    }

    fn event(&mut self, event: &MidiEvent) {
        let channel = event.channel.min(15);
        let key = |id, pitch| Key { id, pitch, channel };
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => self.key_up(key(note_id, pitch)),
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => self.note_on(key(note_id, pitch), velocity),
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
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                let channel = 1_u16 << channel;
                if value >= 0.5 {
                    self.pedal |= channel;
                } else {
                    self.pedal &= !channel;
                    if self.pedal == 0 {
                        for pending in std::mem::replace(&mut self.pending, [None; VOICES])
                            .into_iter()
                            .flatten()
                        {
                            self.note_off(pending);
                        }
                    }
                }
            }
            MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            }
            | MidiEventKind::AllNotesOff => self.reset(),
            MidiEventKind::PolyPressure { pitch, value } => {
                for voice in &mut self.voices {
                    if voice.key.channel == channel
                        && voice.key.pitch == pitch
                        && voice.env.playing()
                    {
                        voice.expression.set(
                            ExpressionDimension::Pressure,
                            velocity(value),
                            self.global,
                        );
                    }
                }
            }
            MidiEventKind::Expression {
                note_id,
                pitch,
                dimension,
                value,
            } => {
                for voice in &mut self.voices {
                    if voice.key == key(note_id, pitch) && voice.env.playing() {
                        voice.expression.set(dimension, value, self.global);
                    }
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        if output.is_empty() {
            return;
        }
        if self.unison == 1 && self.filter_env == 0.0 {
            let Some(first) = self.voices.iter().position(|v| v.env.stage != Stage::Off) else {
                return;
            };
            if self.voices[first..].iter().all(|voice| {
                voice.env.stage == Stage::Off
                    || (voice.right_filter.is_none()
                        && voice.frequency == voice.target
                        && voice.expression.is_settled(self.global))
            }) {
                for index in first..self.voices.len() {
                    match self.voices[index].env.stage {
                        Stage::Off => {}
                        Stage::Sustain => self.render_steady_single::<true>(index, output),
                        _ => self.render_steady_single::<false>(index, output),
                    }
                }
                return;
            }
        }
        for voice in &mut self.voices {
            if voice.env.stage == Stage::Off {
                continue;
            }
            // Both channels share the same history until the first stereo block.
            if self.filter > 0 && self.unison > 1 && self.spread > 0.0 {
                voice.right_filter.get_or_insert(voice.filter);
            }
            let mut coefficients = FilterCoefficients::default();
            let mut coefficient_age = 0;
            let mut coefficient_expr = 0.0;
            let mut bend_at = 0.0;
            let mut bend_multiplier = 1.0;
            let velocity =
                f64::from((1.0 - self.velocity_gain) + self.velocity_gain * voice.velocity);
            for (frame, output) in output.iter_mut().enumerate() {
                voice.expression.tick(self.global, self.expression_coeff);
                if voice.expression.bend() != bend_at {
                    bend_at = voice.expression.bend();
                    bend_multiplier = pitch_ratio(bend_at);
                }
                voice.env.tick(&self.env);
                if voice.env.stage == Stage::Off {
                    break;
                }
                if voice.frequency != voice.target {
                    voice.frequency += (voice.target - voice.frequency) * self.glide;
                    if self.glide == 0. || (voice.target - voice.frequency).abs() < 1e-4 {
                        voice.frequency = voice.target;
                    }
                }

                let step = voice.frequency * self.tuning * bend_multiplier / self.sample_rate;
                let mut signal = [0.0; 2];
                for (phase, oscillator) in voice.phase[..self.unison]
                    .iter_mut()
                    .zip(&self.oscillators[..self.unison])
                {
                    let value = sample(self.wave, *phase, self.pulse_width);
                    *phase += step * oscillator.ratio;
                    if *phase >= 1.0 {
                        *phase -= phase.floor();
                    }
                    for (sample, pan) in signal.iter_mut().zip(oscillator.pan) {
                        *sample += value * pan;
                    }
                }
                for sample in &mut signal {
                    *sample *= self.unison_norm;
                }

                let pressure = f64::from(voice.expression.pressure());
                if self.filter > 0 {
                    let expression = f64::from(voice.expression.slide()) * 2.0 + pressure * 2.0;
                    let moving =
                        self.filter_env != 0.0 || (expression - coefficient_expr).abs() > 0.01;
                    if moving {
                        coefficient_age -= 1;
                    }
                    if frame == 0 || (moving && coefficient_age <= 0) {
                        let octaves =
                            f64::from(self.filter_env * voice.env.level) * 4.0 + expression;
                        let cutoff = (self.cutoff * 2.0_f64.powf(octaves)).clamp(20.0, 20000.0);
                        let resonance = 2.0 - 1.94 * self.resonance;
                        coefficients = FilterCoefficients::new(cutoff, self.sample_rate, resonance);
                        coefficient_age = 16;
                        coefficient_expr = expression;
                    }
                    signal[0] = coefficients.tick(&mut voice.filter, signal[0], self.filter);
                    signal[1] = if let Some(right) = &mut voice.right_filter {
                        coefficients.tick(right, signal[1], self.filter)
                    } else {
                        signal[0]
                    };
                }

                let gain = f64::from(voice.env.level)
                    * (velocity * (1.0 + 0.5 * pressure))
                    * f64::from(self.gain)
                    * 0.25;
                for channel in 0..2 {
                    output[channel] += (signal[channel] * gain * self.pan[channel]) as f32;
                }
            }
        }
    }
}

fn sample(wave: usize, phase: f64, pulse_width: f64) -> f64 {
    match wave {
        1 => {
            if phase < pulse_width {
                1.0
            } else {
                -1.0
            }
        }
        2 => 4.0 * (phase - 0.5).abs() - 1.0,
        3 => (TAU * phase).sin(),
        _ => 2.0 * phase - 1.0,
    }
}
