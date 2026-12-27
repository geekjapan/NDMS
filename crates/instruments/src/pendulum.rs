// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from PendulumSynth.cpp and PendulumSynth.h at Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::f64::consts::TAU;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::dsp::{Key, Stage, Sustain, exp_map, pitch_ratio, rate, sin_phase_fast, steps};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, decode_params};

const BALLS: usize = 6;
const HELD: usize = 16;
const VOICES: usize = 24;
const SUSTAIN: f64 = 0.62;
const DIVISION: [f64; 5] = [4.0, 2.0, 1.0, 0.5, 0.25];
const SEED: u32 = 0x0123_4567;

const PARAMETERS: [Parameter; 26] = [
    Parameter {
        id: "balls",
        default: 0.4,
        units: "2–6 balls",
    },
    Parameter {
        id: "rate",
        default: 0.72,
        units: "−2 to +2 cycle rate",
    },
    Parameter {
        id: "sync",
        default: 1.0,
        units: "free, tempo",
    },
    Parameter {
        id: "division",
        default: 0.25,
        units: "4, 2, 1, 0.5, 0.25 beats",
    },
    Parameter {
        id: "freerate",
        default: 0.5,
        units: "0.1–4 s, exponential",
    },
    Parameter {
        id: "motion",
        default: 1.0 / 3.0,
        units: "linear, pendulum, ease, bounce",
    },
    Parameter {
        id: "quantize",
        default: 0.5,
        units: "off, 1/16, 1/8",
    },
    Parameter {
        id: "chordsort",
        default: 0.0,
        units: "ascending, descending",
    },
    Parameter {
        id: "spread",
        default: 0.25,
        units: "0–37% per ball",
    },
    Parameter {
        id: "notelen",
        default: 0.4,
        units: "0.05–1.5 s, exponential",
    },
    Parameter {
        id: "tone",
        default: 0.42,
        units: "300–12000 Hz, exponential",
    },
    Parameter {
        id: "attack",
        default: 0.14,
        units: "0.001–1 s, exponential",
    },
    Parameter {
        id: "release",
        default: 0.4,
        units: "0.02–3 s, exponential",
    },
    Parameter {
        id: "detune",
        default: 0.3,
        units: "0–14 cents",
    },
    Parameter {
        id: "volume",
        default: 0.8,
        units: "0–0.22 gain",
    },
    Parameter {
        id: "wave",
        default: 0.0,
        units: "keys, glass, saw, square, bell",
    },
    Parameter {
        id: "bright",
        default: 0.4,
        units: "0.3–1.3 partial gain",
    },
    Parameter {
        id: "fm",
        default: 0.0,
        units: "0–2.5 cycles",
    },
    Parameter {
        id: "decay",
        default: 0.45,
        units: "0.01–2 s, exponential",
    },
    Parameter {
        id: "panspread",
        default: 0.35,
        units: "0–1 stereo spread",
    },
    Parameter {
        id: "humanize",
        default: 0.2,
        units: "0–1 level and detune jitter",
    },
    Parameter {
        id: "hold",
        default: 0.0,
        units: "off, latch",
    },
    Parameter {
        id: "firstnote",
        default: 0.0,
        units: "continue, restart",
    },
    Parameter {
        id: "root",
        default: 0.0,
        units: "C–B",
    },
    Parameter {
        id: "scalemode",
        default: 0.0,
        units: "off, major, minor, dorian, mixolydian, minor pentatonic",
    },
    Parameter {
        id: "reset",
        default: 0.0,
        units: "momentary phase reset",
    },
];

pub(crate) const REGISTRATION: Registration = Registration {
    category: "instrument",
    kind: 8,
    slug: "pendulum",
    parameters: &PARAMETERS,
};

#[derive(Clone, Copy, Default)]
struct Voice {
    phase: [f64; 2],
    increment: [f64; 2],
    mod_phase: f64,
    mod_increment: f64,
    filter: [f64; 2],
    envelope: f32,
    gate: u64,
    stage: Stage,
    pan: [f32; 2],
    level: f32,
}

struct Ball {
    phase: f64,
    last_degree: Option<usize>,
}

pub(crate) struct Pendulum {
    rate: f64,
    spb: f64,
    ball_count: usize,
    rate_multiplier: f64,
    sync_beats: Option<f64>,
    free_seconds: f64,
    motion: usize,
    grid_beats: f64,
    grid_elapsed: f64,
    descending: bool,
    spread: f64,
    gate_frames: u64,
    filter: f64,
    attack: f32,
    decay: f32,
    release: f32,
    detune: [f64; 2],
    volume: f32,
    wave: usize,
    brightness: f64,
    fm: f64,
    pan: f64,
    humanize: f64,
    latch: bool,
    restart: bool,
    scale: u16,
    root: i32,
    reset_pending: bool,
    balls: [Ball; BALLS],
    voices: [Voice; VOICES],
    held: [u8; HELD],
    held_count: usize,
    physical_count: usize,
    sustain: Sustain,
    rng: u32,
}

impl Pendulum {
    pub(crate) fn prepare(
        _doc: &ProjectDocument,
        _instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: u32,
    ) -> Result<Self, InstrumentError> {
        let mut params = PARAMETERS.map(|parameter| parameter.default);
        if let Some(bytes) = state {
            decode_params(bytes, &mut params, true)?;
        }
        let [
            balls,
            speed,
            sync,
            division,
            free_rate,
            motion,
            quantize,
            sort,
            spread,
            note_len,
            tone,
            attack,
            release,
            detune,
            volume,
            wave,
            bright,
            fm,
            decay,
            pan,
            humanize,
            hold,
            first_note,
            root,
            scale,
            reset,
        ] = params;
        let sample_rate = f64::from(sample_rate);
        let cents = f64::from(detune) * 14.0;
        let scale_masks = [0x0FFF, 2741, 1453, 1709, 1717, 1193];
        Ok(Self {
            rate: sample_rate,
            spb: 22050.0,
            ball_count: 2 + steps(balls, 4.0),
            rate_multiplier: (f64::from(speed) - 0.5) * 4.0,
            sync_beats: (sync >= 0.5).then_some(DIVISION[steps(division, 4.0)]),
            free_seconds: exp_map(free_rate, 0.1, 4.0),
            motion: steps(motion, 3.0),
            grid_beats: [0.0, 0.25, 0.5][steps(quantize, 2.0)],
            grid_elapsed: 0.0,
            descending: sort >= 0.5,
            spread: f64::from(spread),
            gate_frames: ((exp_map(note_len, 0.05, 1.5) * sample_rate) as u64).max(1),
            filter: 1.0 - (-TAU * exp_map(tone, 300.0, 12000.0) / sample_rate).exp(),
            attack: rate(attack, 0.001, 1.0, sample_rate),
            decay: ((1.0 - SUSTAIN) / (exp_map(decay, 0.01, 2.0) * sample_rate)) as f32,
            release: rate(release, 0.02, 3.0, sample_rate),
            detune: [(cents / 1200.0).exp2(), (-cents / 1200.0).exp2()],
            volume: volume * 0.22,
            wave: steps(wave, 4.0),
            brightness: 0.3 + f64::from(bright),
            fm: f64::from(fm) * 2.5,
            pan: f64::from(pan),
            humanize: f64::from(humanize),
            latch: hold >= 0.5,
            restart: first_note >= 0.5,
            scale: scale_masks[steps(scale, 5.0)],
            root: steps(root, 11.0) as i32,
            reset_pending: reset >= 0.5,
            balls: initial_balls(),
            voices: [Voice::default(); VOICES],
            held: [0; HELD],
            held_count: 0,
            physical_count: 0,
            sustain: Sustain::default(),
            rng: SEED,
        })
    }

    fn note_on(&mut self, pitch: u8) {
        if self.latch && self.physical_count == 0 {
            self.held_count = 0;
        }
        self.physical_count = self.physical_count.saturating_add(1);
        if self.held[..self.held_count].contains(&pitch) {
            return;
        }
        if self.held_count == 0 && self.restart {
            self.balls = initial_balls();
        }
        if self.held_count < HELD {
            self.held[self.held_count] = pitch;
            self.held_count += 1;
            self.held[..self.held_count].sort_unstable();
        }
    }

    fn note_off(&mut self, pitch: u8) {
        self.physical_count = self.physical_count.saturating_sub(1);
        if self.latch {
            return;
        }
        if let Ok(index) = self.held[..self.held_count].binary_search(&pitch) {
            self.held.copy_within(index + 1..self.held_count, index);
            self.held_count -= 1;
        }
        if self.held_count == 0 {
            for ball in &mut self.balls {
                ball.last_degree = None;
            }
        }
    }

    fn trigger(&mut self, pitch: i32, pan: f32) {
        let jitter = 1.0 + (self.humanize * 0.4 * random_bipolar(&mut self.rng)) as f32;
        let pitch_jitter = 1.0 + self.humanize * 0.012 * random_bipolar(&mut self.rng);
        let index = self
            .voices
            .iter()
            .position(|voice| voice.stage == Stage::Off)
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.envelope.total_cmp(&b.envelope))
                    .expect("fixed voice pool")
                    .0
            });
        let frequency = 440.0 * pitch_ratio(f64::from(pitch - 69));
        let pan = (pan + 1.0) * 0.125;
        self.voices[index] = Voice {
            phase: [0.0, 0.5],
            increment: self
                .detune
                .map(|detune| frequency * detune * pitch_jitter / self.rate),
            mod_increment: frequency * 2.0 / self.rate,
            gate: self.gate_frames,
            stage: Stage::Attack,
            pan: [sin_phase_fast(pan + 0.25), sin_phase_fast(pan)],
            level: jitter.clamp(0.2, 1.6),
            ..Voice::default()
        };
    }

    fn stop(&mut self) {
        self.held_count = 0;
        self.physical_count = 0;
        self.voices.fill(Voice::default());
        self.sustain = Sustain::default();
        for ball in &mut self.balls {
            ball.last_degree = None;
        }
    }
}

impl VoiceEngine for Pendulum {
    fn active_voices(&self) -> Option<usize> {
        Some(
            self.voices
                .iter()
                .filter(|voice| voice.stage != Stage::Off)
                .count(),
        )
    }

    fn held_notes(&self, output: &mut [u8]) -> usize {
        crate::copy_held(&self.held[..self.held_count], output)
    }

    fn event(&mut self, event: &MidiEvent) {
        let channel = event.channel.min(15);
        let key = |id, pitch| Key { id, pitch, channel };
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                let key = key(note_id, pitch);
                if self.latch || !self.sustain.defer(key) {
                    self.note_off(pitch);
                }
            }
            MidiEventKind::NoteOn { pitch, .. } => {
                if self.sustain.take_for_pitch(pitch).is_some() {
                    self.note_off(pitch);
                }
                self.note_on(pitch);
            }
            MidiEventKind::ControlChange {
                controller: 64,
                value,
            } => {
                self.sustain.pedal(channel, value);
                while let Some(released) = self.sustain.release_next() {
                    self.note_off(released.pitch);
                }
            }
            MidiEventKind::ControlChange {
                controller: 120 | 123,
                ..
            }
            | MidiEventKind::AllNotesOff => self.stop(),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        if std::mem::take(&mut self.reset_pending) {
            self.balls = initial_balls();
        }
        let cycle = self
            .sync_beats
            .map_or(self.free_seconds * self.rate, |beats| beats * self.spb)
            .max(64.0);
        let base_rate = self.rate_multiplier / cycle;
        let increments: [f64; BALLS] =
            std::array::from_fn(|i| base_rate * (1.0 + self.spread * i as f64 * 0.37));
        let grid_frames = self.grid_beats * self.spb;
        for frame in output {
            let evaluate = if grid_frames > 0.0 {
                self.grid_elapsed += 1.0;
                if self.grid_elapsed >= grid_frames {
                    self.grid_elapsed -= grid_frames;
                    true
                } else {
                    false
                }
            } else {
                true
            };
            for (i, increment) in increments[..self.ball_count].iter().enumerate() {
                let ball = &mut self.balls[i];
                ball.phase += increment;
                ball.phase -= ball.phase.floor();
                if evaluate && self.held_count != 0 {
                    let pos = position(ball.phase, self.motion);
                    let degree = ((pos * self.held_count as f64) as usize).min(self.held_count - 1);
                    if ball.last_degree != Some(degree) {
                        ball.last_degree = Some(degree);
                        let index = if self.descending {
                            self.held_count - 1 - degree
                        } else {
                            degree
                        };
                        let pitch = scale_pitch(i32::from(self.held[index]), self.root, self.scale);
                        let pan = ((pos - 0.5) * 2.0 * self.pan).clamp(-1.0, 1.0);
                        self.trigger(pitch, pan as f32);
                    }
                }
            }

            let mut sum = [0.0; 2];
            for voice in &mut self.voices {
                if voice.stage == Stage::Off {
                    continue;
                }
                if voice.gate > 0 {
                    voice.gate -= 1;
                    match voice.stage {
                        Stage::Attack => {
                            voice.envelope += self.attack;
                            if voice.envelope >= 1.0 {
                                voice.envelope = 1.0;
                                voice.stage = Stage::Decay;
                            }
                        }
                        Stage::Decay => {
                            voice.envelope -= self.decay;
                            if f64::from(voice.envelope) <= SUSTAIN {
                                voice.envelope = SUSTAIN as f32;
                                voice.stage = Stage::Sustain;
                            }
                        }
                        _ => {}
                    }
                    if voice.gate == 0 {
                        voice.stage = Stage::Release;
                    }
                } else {
                    voice.envelope -= self.release;
                    if voice.envelope <= 0.0 {
                        voice.stage = Stage::Off;
                        continue;
                    }
                }
                let fm = if self.fm > 0.0 {
                    self.fm * (TAU * voice.mod_phase).sin()
                } else {
                    0.0
                };
                let phase = voice.mod_phase + voice.mod_increment;
                voice.mod_phase = phase - phase.floor();
                let gain = voice.envelope * voice.envelope * voice.level;
                for (channel, sum) in sum.iter_mut().enumerate() {
                    let sample = oscillator(self.wave, voice.phase[channel] + fm, self.brightness);
                    let phase = voice.phase[channel] + voice.increment[channel];
                    voice.phase[channel] = phase - phase.floor();
                    voice.filter[channel] += self.filter * (sample - voice.filter[channel]);
                    *sum += voice.filter[channel] as f32 * gain * voice.pan[channel];
                }
            }
            frame[0] += sum[0] * self.volume;
            frame[1] += sum[1] * self.volume;
        }
    }

    fn release_for_playback_seek(&mut self) {
        self.stop();
    }

    fn reset(&mut self) {
        self.stop();
        self.balls = initial_balls();
        self.grid_elapsed = 0.0;
        self.rng = SEED;
    }

    fn tail_frames(&self) -> u64 {
        let minimum_step = f64::from(self.release) - f64::from(f32::EPSILON) * 0.25;
        self.gate_frames
            .saturating_add(((1.0 / minimum_step.max(0.0)).ceil() as u64).saturating_add(1))
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if samples_per_beat.is_finite() && samples_per_beat > 0.0 {
            self.spb = samples_per_beat;
        }
    }
}

fn initial_balls() -> [Ball; BALLS] {
    std::array::from_fn(|i| Ball {
        phase: i as f64 / BALLS as f64,
        last_degree: None,
    })
}

fn random_bipolar(rng: &mut u32) -> f64 {
    *rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
    f64::from(*rng >> 8) / 8388608.0 - 1.0
}

fn scale_pitch(pitch: i32, root: i32, mask: u16) -> i32 {
    let in_scale = |pitch: i32| mask & (1 << (pitch - root).rem_euclid(12)) != 0;
    if !in_scale(pitch) {
        for offset in 1..12 {
            if in_scale(pitch - offset) {
                return pitch - offset;
            }
            if in_scale(pitch + offset) {
                return pitch + offset;
            }
        }
    }
    pitch
}

fn position(phase: f64, motion: usize) -> f64 {
    let triangle = 1.0 - 2.0 * (phase - 0.5).abs();
    match motion {
        1 => 0.5 - 0.5 * (TAU * phase).cos(),
        2 => triangle * triangle * (3.0 - 2.0 * triangle),
        3 => {
            let edge = 1.0 - triangle;
            (1.0 - edge * edge + 0.06 * (TAU * 3.0 * triangle).sin() * edge).clamp(0.0, 1.0)
        }
        _ => triangle,
    }
}

fn oscillator(wave: usize, phase: f64, upper: f64) -> f64 {
    let sine = |ratio: f64| f64::from(sin_phase_fast((ratio * phase) as f32));
    match wave {
        1 => {
            (sine(1.0)
                + upper * 0.9 * sine(3.0)
                + upper * 0.55 * sine(5.0)
                + upper * 0.30 * sine(7.0))
                / (1.0 + upper * 1.75)
        }
        2 => (2.0 * (phase - phase.floor()) - 1.0) * 0.7,
        3 => {
            let square = if phase - phase.floor() < 0.5 {
                0.55
            } else {
                -0.55
            };
            square + 0.28 * upper * sine(3.0)
        }
        4 => {
            (sine(1.0)
                + upper * 0.8 * sine(2.76)
                + upper * 0.5 * sine(5.40)
                + upper * 0.28 * sine(8.93))
                / (1.0 + upper * 1.6)
        }
        _ => {
            (sine(1.0) + upper * 0.5 * sine(2.0) + upper * 0.22 * sine(3.0)) / (1.0 + upper * 0.72)
        }
    }
}
