// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from PhysicalSynth.cpp and PhysicalSynth.h at Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::f64::consts::TAU;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{
    Adsr, Envelope, Expression, FilterCoefficients, FilterState, Key, Stage, Sustain, exp_map,
    expression_coeff, pitch_ratio, steps, subtractive_env, velocity, xorshift32,
};
use crate::units::physical::{CONTACT, DECAY, MODES, NOISE_HZ, NOTE_OFF, TUNE_SEMITONES, VOICES};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, decode_params};

const SEED: u32 = 0x2545_F491;
/// The smallest release gain that is rendered.
const RELEASE_FLOOR: f32 = 1e-10;
/// Four meters, two banks of ratio, amplitude and ring rows, and the noise contour.
pub const PHYSICAL_SCOPE_VALUES: usize = 4 + 6 * MODES + 2;

const PARAMETERS: [Parameter; 41] = [
    Parameter {
        id: "malletvol",
        default: 0.85,
        units: "0–1 gain",
    },
    Parameter {
        id: "malletstiff",
        default: 0.45,
        units: "10–0.4 ms contact, exponential",
    },
    Parameter {
        id: "malletnoise",
        default: 0.1,
        units: "0–1 noise",
    },
    Parameter {
        id: "malletcolor",
        default: 0.4,
        units: "dark to bright",
    },
    Parameter {
        id: "noisevol",
        default: 0.0,
        units: "0–1 gain",
    },
    Parameter {
        id: "noiseenv",
        default: 0.5,
        units: "−3 to +3 octaves",
    },
    Parameter {
        id: "noisetype",
        default: 0.0,
        units: "low-pass, band-pass, high-pass",
    },
    Parameter {
        id: "noisefreq",
        default: 0.5,
        units: "60–12000 Hz, exponential",
    },
    Parameter {
        id: "noisereso",
        default: 0.2,
        units: "0–1 resonance",
    },
    Parameter {
        id: "noisea",
        default: 0.0,
        units: "0.001–2 s, exponential",
    },
    Parameter {
        id: "noised",
        default: 0.3,
        units: "0.002–4 s, exponential",
    },
    Parameter {
        id: "noises",
        default: 0.0,
        units: "0–1 gain",
    },
    Parameter {
        id: "noiser",
        default: 0.25,
        units: "0.002–5 s, exponential",
    },
    Parameter {
        id: "r1type",
        default: 0.2,
        units: "beam, marimba, string, membrane, plate, pipe",
    },
    Parameter {
        id: "r1decay",
        default: 0.5,
        units: "0.04–18 s, exponential",
    },
    Parameter {
        id: "r1material",
        default: 0.5,
        units: "metal to damped",
    },
    Parameter {
        id: "r1bright",
        default: 0.6,
        units: "dark to bright",
    },
    Parameter {
        id: "r1inharm",
        default: 0.0,
        units: "0–4% stretch per partial",
    },
    Parameter {
        id: "r1ratio",
        default: 0.5,
        units: "0.5–1.5 spacing exponent",
    },
    Parameter {
        id: "r1hit",
        default: 0.25,
        units: "strike position",
    },
    Parameter {
        id: "r1tune",
        default: 0.5,
        units: "−2 to +2 octaves",
    },
    Parameter {
        id: "r2on",
        default: 0.0,
        units: "off, on",
    },
    Parameter {
        id: "r2type",
        default: 0.0,
        units: "beam, marimba, string, membrane, plate, pipe",
    },
    Parameter {
        id: "r2decay",
        default: 0.5,
        units: "0.04–18 s, exponential",
    },
    Parameter {
        id: "r2material",
        default: 0.5,
        units: "metal to damped",
    },
    Parameter {
        id: "r2bright",
        default: 0.5,
        units: "dark to bright",
    },
    Parameter {
        id: "r2inharm",
        default: 0.0,
        units: "0–4% stretch per partial",
    },
    Parameter {
        id: "r2ratio",
        default: 0.5,
        units: "0.5–1.5 spacing exponent",
    },
    Parameter {
        id: "r2hit",
        default: 0.3,
        units: "strike position",
    },
    Parameter {
        id: "r2tune",
        default: 0.5,
        units: "−2 to +2 octaves",
    },
    Parameter {
        id: "structure",
        default: 1.0,
        units: "serial, parallel",
    },
    Parameter {
        id: "tune",
        default: 0.5,
        units: "−24 to +24 semitones",
    },
    Parameter {
        id: "fine",
        default: 0.5,
        units: "−100 to +100 cents",
    },
    Parameter {
        id: "noteoff",
        default: 0.3,
        units: "4–0.006 s, exponential",
    },
    Parameter {
        id: "pan",
        default: 0.5,
        units: "left to right",
    },
    Parameter {
        id: "volume",
        default: 0.8,
        units: "0–0.4 gain",
    },
    Parameter {
        id: "mono",
        default: 0.0,
        units: "poly, mono",
    },
    Parameter {
        id: "resmix",
        default: 0.5,
        units: "resonator 1 to 2",
    },
    Parameter {
        id: "noisedcurve",
        default: 0.5,
        units: "−1 to +1 bend",
    },
    Parameter {
        id: "noisercurve",
        default: 0.5,
        units: "−1 to +1 bend",
    },
    Parameter {
        id: "noiseenvexp",
        default: 0.0,
        units: "linear, exponential",
    },
];

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 2,
    slug: "physical",
    parameters: &PARAMETERS,
};

#[derive(Clone, Copy, Default)]
struct Mode {
    feedback: [f64; 2],
    input: [f64; 2],
    history: [f64; 2],
    angle: f64,
    radius: f64,
    amplitude: f64,
}

#[derive(Default)]
struct Bank {
    modes: [Mode; MODES],
    bow_gain: f32,
}

struct Body {
    ratios: [f64; MODES],
    ring: [f64; MODES],
    amplitude: [f64; MODES],
    tuning: f64,
}

impl Body {
    fn new(
        [
            kind,
            decay,
            material,
            bright,
            inharmonic,
            spacing,
            hit,
            tuning,
        ]: [f32; 8],
    ) -> Self {
        let kind = steps(kind, 5.0);
        let decay = DECAY.display(f64::from(decay));
        let material = exp_map(material, 1.0, 0.45);
        let brightness = exp_map(bright, 0.55, 1.0);
        let stretch = f64::from(inharmonic) * 0.04;
        let spacing = 0.5 + f64::from(spacing);
        let hit = std::f64::consts::PI * (0.02 + 0.96 * f64::from(hit));
        Self {
            ratios: std::array::from_fn(|i| {
                (partial_ratio(kind, i) * (1.0 + stretch * i as f64)).powf(spacing)
            }),
            ring: std::array::from_fn(|i| (decay * material.powi(i as i32)).max(0.01)),
            amplitude: std::array::from_fn(|i| {
                brightness.powi(i as i32) * (0.3 + 0.7 * ((i + 1) as f64 * hit).sin().abs())
            }),
            tuning: ((f64::from(tuning) - 0.5) * 4.0).exp2(),
        }
    }

    fn strike(&self, frequency: f64, rate: f64) -> Bank {
        let fundamental = frequency * self.tuning;
        let mut bank = Bank::default();
        for (i, mode) in bank.modes.iter_mut().enumerate() {
            let frequency = fundamental * self.ratios[i];
            if frequency >= rate * 0.49 {
                continue;
            }
            let radius = (-1.0 / (self.ring[i] * rate)).exp();
            let angle = TAU * frequency / rate;
            let amplitude = self.amplitude[i];
            *mode = Mode {
                feedback: [2.0 * radius * angle.cos(), radius * radius],
                input: [
                    amplitude * angle.sin(),
                    amplitude * (1.0 - radius) * 2.0 * angle.sin(),
                ],
                history: [0.0; 2],
                angle,
                radius,
                amplitude,
            };
            if i == 0 {
                bank.bow_gain = (2.0 * (1.0 - radius).sqrt()) as f32;
            }
        }
        bank
    }
}

/// The tuned frequency ratio, struck amplitude, and ring time (seconds) of each partial.
/// Bank settings are normalized and ordered as type, decay, material, brightness,
/// inharmonicity, ratio, hit position, and tune.
pub fn physical_partials(values: [f32; 8]) -> [[f32; 3]; MODES] {
    let body = Body::new(values);
    std::array::from_fn(|i| {
        [
            (body.ratios[i] * body.tuning) as f32,
            body.amplitude[i] as f32,
            body.ring[i] as f32,
        ]
    })
}

#[cfg(test)]
#[test]
fn physical_partials_follow_the_tuned_modal_body() {
    let [fundamental, second, ..] = physical_partials([0.2, 0.5, 1.0, 1.0, 0.5, 0.5, 0.5, 0.75]);
    assert!((fundamental[0] - 2.0).abs() < 1e-6);
    assert!((second[0] - 8.12736).abs() < 1e-5);
    assert!((fundamental[1] - 1.0).abs() < 1e-6);
    assert!((second[1] - 0.3).abs() < 1e-6);
    assert!((second[2] - 0.38183767).abs() < 1e-6);
}

impl Bank {
    fn retune(&mut self, pitch: f64, damping: f64) {
        let limit = std::f64::consts::PI * 0.98;
        for mode in &mut self.modes {
            if mode.amplitude == 0.0 {
                continue;
            }
            let angle = mode.angle * pitch;
            let radius = mode.radius.powf(damping);
            mode.feedback = if angle < limit {
                [2.0 * radius * angle.cos(), radius * radius]
            } else {
                [0.0; 2]
            };
            mode.input[1] = mode.amplitude * (1.0 - radius) * 2.0 * angle.min(limit).sin();
        }
    }

    fn tick(&mut self, input: f32, serial: bool) -> f32 {
        let mut sum = 0.0;
        let input = f64::from(input);
        for mode in &mut self.modes {
            let [previous, older] = mode.history;
            let [a1, a2] = mode.feedback;
            let sample = mode.input[usize::from(serial)] * input + a1 * previous - a2 * older;
            mode.history = [sample, previous];
            sum += sample;
        }
        sum as f32
    }
}

fn partial_ratio(kind: usize, index: usize) -> f64 {
    const BEAM: [f64; MODES] = [
        1.0, 2.7565, 5.4039, 8.9330, 13.3443, 18.6379, 24.8137, 31.8718, 39.8122, 48.6349, 58.3399,
        68.9272, 80.3968, 92.7487, 105.983, 120.099,
    ];
    const MARIMBA: [f64; MODES] = [
        1.0, 3.984, 9.531, 17.65, 28.10, 41.0, 56.4, 74.3, 94.7, 117.6, 143.0, 170.9, 201.3, 234.2,
        269.6, 307.5,
    ];
    const MEMBRANE: [f64; MODES] = [
        1.0, 1.5933, 2.1355, 2.2954, 2.6531, 2.9173, 3.1555, 3.5001, 3.5985, 3.6521, 3.8452,
        4.0602, 4.1057, 4.2323, 4.6018, 4.8321,
    ];
    match kind {
        0 => BEAM[index],
        1 => MARIMBA[index],
        2 => (index + 1) as f64,
        3 => MEMBRANE[index],
        4 => ((index + 1) as f64).sqrt(),
        _ => (2 * index + 1) as f64,
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Strike {
    #[default]
    Silent,
    Held,
    Released,
    Choked,
}

#[derive(Default)]
struct Voice {
    key: Key,
    strike: Strike,
    velocity: f32,
    peak: f32,
    release: f32,
    mallet: f32,
    mallet_lp: f32,
    mallet_cut: f32,
    mallet_decay: f32,
    first: bool,
    burst: Envelope,
    noise_filter: FilterState,
    banks: [Bank; 2],
    expression: Expression,
    retune_age: u8,
    tuned: [f32; 2],
    bow_lp: f32,
}

pub(crate) struct Physical {
    rate: f64,
    params: [f32; PARAMETERS.len()],
    bodies: [Option<Body>; 2],
    pan: [f32; 2],
    release: f32,
    choke: f32,
    burst: Adsr,
    noise_env_depth: f64,
    noise_mode: usize,
    noise_cutoff: f64,
    noise_resonance: f64,
    expression: [f32; 3],
    expression_coeff: f32,
    voices: [Voice; VOICES],
    last_voice: Option<usize>,
    fundamental: f32,
    peak: f32,
    noise_trace: [f32; 2],
    sustain: Sustain,
    rng: u32,
}

impl Physical {
    pub(crate) fn prepare(
        _doc: &ProjectDocument,
        _instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let mut params = PARAMETERS.map(|parameter| parameter.default);
        if let Some(bytes) = state {
            decode_params(bytes, &mut params, true)?;
        }
        let rate = sample_rate;
        let angle = params[34] * std::f32::consts::FRAC_PI_2;
        Ok(Self {
            rate,
            params,
            bodies: [None, None],
            last_voice: None,
            fundamental: 0.,
            peak: 0.,
            noise_trace: [4., 0.],
            pan: [angle.cos(), angle.sin()],
            release: release_coefficient(params[33], rate),
            choke: coefficient(0.004, rate),
            burst: subtractive_env(
                [params[9], params[10], params[11], params[12]],
                [params[38], params[39], params[40]],
                rate,
            ),
            noise_env_depth: f64::from((params[5] - 0.5) * 2.0) * 3.0,
            noise_mode: [1, 3, 2][steps(params[6], 2.0)],
            noise_cutoff: NOISE_HZ.display(f64::from(params[7])),
            noise_resonance: (2.0 - 1.9 * f64::from(params[8])).clamp(0.05, 2.0),
            expression: [0.0; 3],
            expression_coeff: expression_coeff(rate),
            voices: std::array::from_fn(|_| Voice::default()),
            sustain: Sustain::default(),
            rng: SEED,
        })
    }

    fn note_on(&mut self, key: Key, velocity: f32) {
        if velocity.is_nan() {
            return;
        }
        let velocity = velocity.clamp(0.0, 1.0);
        if let Some(released) = self.sustain.take_for_pitch(key.pitch) {
            self.release(released);
        }
        self.sustain.forget(key);
        if self.params[36] >= 0.5 {
            for voice in &mut self.voices {
                if voice.strike != Strike::Silent {
                    voice.strike = Strike::Choked;
                }
            }
        }
        let index = self
            .voices
            .iter()
            .position(|voice| voice.strike == Strike::Silent)
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.peak.total_cmp(&b.peak))
                    .expect("fixed voice pool")
                    .0
            });
        let p = &self.params;
        let tune = f64::from(p[31] - 0.5) * (2. * TUNE_SEMITONES) + f64::from((p[32] - 0.5) * 2.0);
        let fundamental = 440.0 * pitch_ratio(f64::from(key.pitch) - 69.0 + tune);
        self.last_voice = Some(index);
        self.fundamental = fundamental as f32;
        let contact = CONTACT.display(f64::from(1. - p[1])) * self.rate;
        let mut strike = |index: usize, base: usize| {
            self.bodies[index]
                .get_or_insert_with(|| Body::new(std::array::from_fn(|i| p[base + i])))
                .strike(fundamental, self.rate)
        };
        let mut burst = Envelope::default();
        if p[4] > 0.0001 {
            burst.start();
        }
        self.voices[index] = Voice {
            key,
            strike: Strike::Held,
            velocity,
            peak: velocity,
            release: 1.0,
            mallet: f32::from(p[0] > 0.0001),
            mallet_cut: (0.05 + 0.9 * p[1]).clamp(0.02, 0.999),
            mallet_decay: (-1.0 / contact.max(1.0)).exp() as f32,
            first: true,
            burst,
            banks: [
                strike(0, 13),
                if p[21] >= 0.5 {
                    strike(1, 22)
                } else {
                    Bank::default()
                },
            ],
            expression: Expression::new(self.expression),
            ..Voice::default()
        };
    }

    fn release(&mut self, key: Key) {
        for voice in &mut self.voices {
            if voice.key == key && voice.strike == Strike::Held {
                voice.strike = Strike::Released;
            }
        }
    }

    fn stop(&mut self) {
        for voice in &mut self.voices {
            voice.strike = Strike::Silent;
        }
        self.last_voice = None;
        self.noise_trace = [4., 0.];
        self.sustain = Sustain::default();
        self.expression = [0.0; 3];
    }
}

// Expand the resonators on the reader thread. Only the two banks of eight controls,
// the four meters and the noise contour need to cross the audio thread boundary.
pub(super) fn read_scope(values: [f32; 22], output: &mut [f32]) -> usize {
    let mut scope = [0.; PHYSICAL_SCOPE_VALUES];
    let count = output.len().min(scope.len());
    scope[..4].copy_from_slice(&values[..4]);
    for (bank, row) in values[4..20]
        .chunks_exact(8)
        .zip(scope[4..100].chunks_exact_mut(3 * MODES))
    {
        let partials = physical_partials(bank.try_into().unwrap());
        for (i, [ratio, amplitude, ring]) in partials.into_iter().enumerate() {
            row[i] = ratio;
            row[MODES + i] = amplitude;
            row[2 * MODES + i] = ring;
        }
    }
    scope[100..].copy_from_slice(&values[20..]);
    output[..count].copy_from_slice(&scope[..count]);
    count
}

impl VoiceEngine for Physical {
    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        let Some(current) = self.params.get_mut(index) else {
            return;
        };
        if *current == value {
            return;
        }
        *current = value;
        match index {
            5 => self.noise_env_depth = f64::from((value - 0.5) * 2.) * 3.,
            6 => self.noise_mode = [1, 3, 2][steps(value, 2.0)],
            7 => self.noise_cutoff = NOISE_HZ.display(f64::from(value)),
            8 => self.noise_resonance = (2. - 1.9 * f64::from(value)).clamp(0.05, 2.),
            9..=12 => self.burst.set_subtractive(index - 9, value, self.rate),
            13..=20 => self.bodies[0] = None,
            22..=29 => self.bodies[1] = None,
            33 => self.release = release_coefficient(value, self.rate),
            34 => {
                let angle = value * std::f32::consts::FRAC_PI_2;
                self.pan = [angle.cos(), angle.sin()];
            }
            38 | 39 => self.burst.set_subtractive(index - 34, value, self.rate),
            40 => {
                self.burst.bends[0] = if value >= 0.5 { 0.6 } else { 0. };
                self.burst.set_subtractive(4, self.params[38], self.rate);
                self.burst.set_subtractive(5, self.params[39], self.rate);
            }
            _ => {}
        }
    }

    fn synth_scope(&self) -> Option<crate::SynthScope> {
        let mut values = [0.; 22];
        values[0] = self
            .voices
            .iter()
            .filter(|voice| matches!(voice.strike, Strike::Held | Strike::Released))
            .count() as f32;
        values[1] = f32::from(self.params[36] >= 0.5);
        values[2] = self.fundamental;
        values[3] = self.peak;
        values[4..12].copy_from_slice(&self.params[13..21]);
        values[12..20].copy_from_slice(&self.params[22..30]);
        values[20..].copy_from_slice(&self.noise_trace);
        Some(crate::SynthScope::Physical(values))
    }

    fn active_voices(&self) -> Option<usize> {
        Some(
            self.voices
                .iter()
                .filter(|voice| voice.strike != Strike::Silent)
                .count(),
        )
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
            | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                let key = key(note_id, pitch);
                if !self.sustain.defer(key) {
                    self.release(key);
                }
            }
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => self.note_on(key(note_id, pitch), velocity),
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                // Instrument has already combined the pedal sources across channels.
                self.sustain.pedal(0, value);
                while let Some(released) = self.sustain.release_next() {
                    self.release(released);
                }
            }
            MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            }
            | MidiEventKind::AllNotesOff => self.stop(),
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => self.expression[0] = value * 2.0,
            MidiEventKind::Controller {
                controller: 129,
                value,
                ..
            } => self.expression[1] = value,
            MidiEventKind::Controller {
                controller: 74,
                value,
                ..
            } => self.expression[2] = value - 0.5,
            MidiEventKind::PolyPressure { pitch, value } => {
                for voice in &mut self.voices {
                    if voice.strike == Strike::Held
                        && voice.key.pitch == pitch
                        && voice.key.channel == channel
                    {
                        voice.expression.set(
                            ExpressionDimension::Pressure,
                            velocity(value),
                            self.expression,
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
                    if voice.strike == Strike::Held && voice.key == key(note_id, pitch) {
                        voice.expression.set(dimension, value, self.expression);
                    }
                }
            }
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        let p = &self.params;
        let [mallet_gain, _, mallet_noise, mallet_color, noise_volume, ..] = *p;
        let second_body = p[21] >= 0.5;
        let serial = p[30] < 0.5;
        let mix = [
            (2.0 * (1.0 - p[37])).min(1.0),
            (2.0 * p[37]).min(1.0) * if serial { 4.0 } else { 1.0 },
        ];
        let rng = &mut self.rng;
        let mut noise = || xorshift32(rng) * 2.0 - 1.0;
        let nyquist = self.rate * 0.49;

        let fall = (-(output.len() as f64) / (0.3 * self.rate)).exp() as f32;
        let mut peak = self.peak * fall;
        for frame in output {
            let mut mono = 0.0;
            for voice in &mut self.voices {
                if voice.strike == Strike::Silent {
                    continue;
                }
                voice
                    .expression
                    .tick(self.expression, self.expression_coeff);
                if voice.retune_age == 0 {
                    voice.retune_age = 32;
                    let bend = voice.expression.bend() as f32;
                    let slide = voice.expression.slide();
                    let [previous_bend, previous_slide] = voice.tuned;
                    if (bend - previous_bend).abs() > 0.002
                        || (slide - previous_slide).abs() > 0.004
                    {
                        voice.tuned = [bend, slide];
                        let pitch = (f64::from(bend) / 12.0).exp2();
                        let damping = (-f64::from(slide)).exp2();
                        voice.banks[0].retune(pitch, damping);
                        if second_body {
                            voice.banks[1].retune(pitch, damping);
                        }
                    }
                }
                voice.retune_age -= 1;
                let mut exciter = 0.0;
                if voice.mallet >= 1e-4 {
                    let raw = f32::from(voice.first) + mallet_noise * noise();
                    voice.first = false;
                    voice.mallet_lp += voice.mallet_cut * (raw - voice.mallet_lp);
                    let strike = voice.mallet_lp + mallet_color * (raw - voice.mallet_lp);
                    exciter += strike * voice.mallet * mallet_gain;
                    voice.mallet *= voice.mallet_decay;
                }
                if voice.burst.stage != Stage::Off {
                    voice.burst.tick_tracked(&self.burst);
                    if voice.burst.stage == Stage::Sustain && self.burst.sustain <= 1e-4 {
                        voice.burst = Envelope::default();
                    }
                    let cutoff = (self.noise_cutoff
                        * (self.noise_env_depth * f64::from(voice.burst.level)).exp2())
                    .max(20.0)
                    .min(nyquist);
                    let filter = FilterCoefficients::new(cutoff, self.rate, self.noise_resonance);
                    let sample =
                        filter.tick(&mut voice.noise_filter, f64::from(noise()), self.noise_mode)
                            as f32;
                    exciter += sample * voice.burst.level * noise_volume;
                }
                let pressure = voice.expression.pressure();
                if pressure > 1e-4 {
                    voice.bow_lp += 0.15 * (noise() - voice.bow_lp);
                    exciter += voice.bow_lp * pressure * pressure * voice.banks[0].bow_gain;
                }

                // A damped voice is silent, but it keeps its place and its noise until the
                // peak follower rings out, as in PhysicalSynth.cpp:311-330.
                let damped = voice.strike == Strike::Released && voice.release < RELEASE_FLOOR;
                let mut sample = if damped {
                    0.0
                } else {
                    let first = voice.banks[0].tick(exciter, false);
                    if second_body {
                        let input = if serial { first } else { exciter };
                        mix[0] * first + mix[1] * voice.banks[1].tick(input, serial)
                    } else {
                        first
                    }
                };
                match voice.strike {
                    Strike::Choked => {
                        sample *= voice.release;
                        voice.release *= self.choke;
                        if voice.release < 1e-4 {
                            voice.strike = Strike::Silent;
                            continue;
                        }
                    }
                    Strike::Released if !damped => {
                        sample *= voice.release;
                        voice.release *= self.release;
                    }
                    _ => {}
                }
                let sample = sample * voice.velocity * (1.0 + 0.5 * pressure);
                mono += sample;
                voice.peak = (voice.peak * 0.99997).max(sample.abs());
                if voice.peak < 8e-5
                    && voice.mallet < 1e-4
                    && voice.burst.stage == Stage::Off
                    && (voice.strike == Strike::Released || pressure <= 1e-4)
                {
                    voice.strike = Strike::Silent;
                }
            }
            let sample = mono * p[35] * 0.4;
            peak = peak.max(sample.abs());
            frame[0] += sample * self.pan[0];
            frame[1] += sample * self.pan[1];
        }
        self.peak = peak;
        self.noise_trace = self
            .last_voice
            .map(|index| &mut self.voices[index])
            .filter(|voice| voice.strike != Strike::Silent)
            .map_or([4., 0.], |voice| voice.burst.trace(self.burst.sustain));
    }

    fn release_for_playback_seek(&mut self) {
        self.stop();
    }

    fn reset(&mut self) {
        self.stop();
        self.peak = 0.;
        self.fundamental = 0.;
        self.rng = SEED;
    }

    fn tail_frames(&self) -> u64 {
        release_frames(self.release)
    }

    fn tail_frames_with_automation(&self, bounds: &crate::AutomationBounds) -> u64 {
        let release = bounds.get(&33).map_or(self.release, |range| {
            release_coefficient(range[0], self.rate)
        });
        release_frames(release)
    }
}

fn coefficient(seconds: f64, rate: f64) -> f32 {
    ((-1.0 / (seconds * rate)).exp() as f32).min(1.0f32.next_down())
}

fn release_coefficient(off: f32, rate: f64) -> f32 {
    coefficient(NOTE_OFF.display(f64::from(1.0 - off)), rate)
}

pub(super) fn longest_release(rate: f64) -> u64 {
    release_frames(release_coefficient(0., rate))
}

fn release_frames(release: f32) -> u64 {
    // The noise exciter may sustain after note-off. Bound the tail using the smallest
    // release gain that is rendered and allow for one rounding error per multiply.
    let coefficient = f64::from(release) + f64::from(f32::EPSILON) * 0.5;
    let coefficient = coefficient.min(f64::from(1.0f32.next_down()));
    ((f64::from(RELEASE_FLOOR).ln() / coefficient.ln()).ceil() as u64).saturating_add(2)
}
