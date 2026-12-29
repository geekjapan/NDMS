// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from PendulumSynth.cpp and PendulumSynth.h at Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::f64::consts::TAU;

use ndms_effects::DeviceAction;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_transport::{MeterMap, MeterMarker};
use serde_json::Value;

use crate::dsp::{Key, Stage, Sustain, pitch_ratio, rate, sin_phase_fast, steps};
use crate::units::pendulum::{
    ATTACK, DECAY, DETUNE_CENTS, FREE_SECONDS, NOTE_SECONDS, RELEASE, TONE_HZ, VOICES,
};
use crate::{InstrumentError, Parameter, Registration, VoiceEngine, decode_params};

mod observation;

use observation::{BarSteps, Clock, Generated, HISTORY};
pub use observation::{
    PENDULUM_RESET_PHASE, PENDULUM_SCOPE_VALUES, PendulumBall, PendulumBar, PendulumSnapshot,
    PendulumSwing, PendulumWall,
};

const BALLS: usize = 6;
const HELD: usize = 16;
const IDLE_SAMPLES: usize = 16_384;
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
    pitch: Option<i32>,
    frames_since_note: usize,
}

#[derive(Default)]
struct Controls {
    ball_count: usize,
    rate_multiplier: f64,
    sync: bool,
    sync_beats: f64,
    free_seconds: f64,
    motion: usize,
    grid_beats: f64,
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
}

pub(crate) struct Pendulum {
    rate: f64,
    meter: MeterMap,
    scene_meter: Option<MeterMarker>,
    clock: Clock,
    /// The clock of the last block that was not asleep.
    shown: Clock,
    steps: BarSteps,
    controls: Controls,
    reset_pending: bool,
    quiet_samples: usize,
    grid_elapsed: f64,
    history: [Option<Generated>; HISTORY],
    last_pitch: Option<i32>,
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
        doc: &ProjectDocument,
        _instrument: &Value,
        state: Option<&[u8]>,
        sample_rate: f64,
    ) -> Result<Self, InstrumentError> {
        let mut params = PARAMETERS.map(|parameter| parameter.default);
        if let Some(bytes) = state {
            decode_params(bytes, &mut params, true)?;
        }
        let mut pendulum = Self {
            rate: sample_rate,
            // The meter only labels the readout. The transport reports a broken one.
            meter: MeterMap::from_manifest(doc.manifest()).unwrap_or_default(),
            scene_meter: None,
            clock: Clock::default(),
            shown: Clock::default(),
            steps: BarSteps::default(),
            controls: Controls::default(),
            reset_pending: false,
            quiet_samples: 0,
            grid_elapsed: 0.0,
            history: [None; HISTORY],
            last_pitch: None,
            balls: initial_balls(),
            voices: [Voice::default(); VOICES],
            held: [0; HELD],
            held_count: 0,
            physical_count: 0,
            sustain: Sustain::default(),
            rng: SEED,
        };
        for (index, value) in params.into_iter().enumerate() {
            pendulum.set_parameter(index, value);
        }
        Ok(pendulum)
    }

    fn set_parameter(&mut self, index: usize, value: f32) {
        let controls = &mut self.controls;
        let normalized = f64::from(value);
        let on = value >= 0.5;
        match index {
            0 => controls.ball_count = 2 + steps(value, 4.0),
            1 => controls.rate_multiplier = (normalized - 0.5) * 4.0,
            2 => controls.sync = on,
            3 => controls.sync_beats = DIVISION[steps(value, 4.0)],
            4 => controls.free_seconds = FREE_SECONDS.display(normalized),
            5 => controls.motion = steps(value, 3.0),
            6 => controls.grid_beats = [0.0, 0.25, 0.5][steps(value, 2.0)],
            7 => controls.descending = on,
            8 => controls.spread = normalized,
            9 => controls.gate_frames = gate_frames(value, self.rate),
            10 => controls.filter = 1.0 - (-TAU * TONE_HZ.display(normalized) / self.rate).exp(),
            11 => controls.attack = rate(value, ATTACK.0, ATTACK.1, self.rate),
            12 => controls.release = rate(value, RELEASE.0, RELEASE.1, self.rate),
            13 => {
                let cents = normalized * DETUNE_CENTS;
                controls.detune = [(cents / 1200.0).exp2(), (-cents / 1200.0).exp2()];
            }
            14 => controls.volume = value * 0.22,
            15 => controls.wave = steps(value, 4.0),
            16 => controls.brightness = 0.3 + normalized,
            17 => controls.fm = normalized * 2.5,
            18 => {
                controls.decay = ((1.0 - SUSTAIN) / (DECAY.display(normalized) * self.rate)) as f32
            }
            19 => controls.pan = normalized,
            20 => controls.humanize = normalized,
            21 => controls.latch = on,
            22 => controls.restart = on,
            23 => controls.root = steps(value, 11.0) as i32,
            24 => controls.scale = [0x0FFF, 2741, 1453, 1709, 1717, 1193][steps(value, 5.0)],
            25 => self.reset_pending = on,
            _ => return,
        }
        self.quiet_samples = 0;
    }

    fn cycle_frames(&self, samples_per_beat: f64) -> f64 {
        if self.controls.sync {
            self.controls.sync_beats * samples_per_beat
        } else {
            self.controls.free_seconds * self.rate
        }
        .max(64.0)
    }

    fn ball_spread(&self, index: usize) -> f64 {
        1.0 + self.controls.spread * index as f64 * 0.37
    }

    fn note_on(&mut self, pitch: u8) {
        self.quiet_samples = 0;
        if self.controls.latch && self.physical_count == 0 {
            self.held_count = 0;
        }
        self.physical_count = self.physical_count.saturating_add(1);
        if self.held[..self.held_count].contains(&pitch) {
            return;
        }
        if self.held_count == 0 && self.controls.restart {
            self.balls = initial_balls();
        }
        if self.held_count < HELD {
            self.held[self.held_count] = pitch;
            self.held_count += 1;
            self.held[..self.held_count].sort_unstable();
        }
    }

    fn note_off(&mut self, pitch: u8) {
        self.quiet_samples = 0;
        self.physical_count = self.physical_count.saturating_sub(1);
        if self.controls.latch {
            return;
        }
        if let Ok(index) = self.held[..self.held_count].binary_search(&pitch) {
            self.held.copy_within(index + 1..self.held_count, index);
            self.held_count -= 1;
        }
        if self.held_count == 0 {
            for ball in &mut self.balls {
                ball.last_degree = None;
                ball.pitch = None;
            }
        }
    }

    fn trigger(&mut self, pitch: i32, pan: f32) {
        let jitter = 1.0 + (self.controls.humanize * 0.4 * random_bipolar(&mut self.rng)) as f32;
        let pitch_jitter = 1.0 + self.controls.humanize * 0.012 * random_bipolar(&mut self.rng);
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
                .controls
                .detune
                .map(|detune| frequency * detune * pitch_jitter / self.rate),
            mod_increment: frequency * 2.0 / self.rate,
            gate: self.controls.gate_frames,
            stage: Stage::Attack,
            pan: [sin_phase_fast(pan + 0.25), sin_phase_fast(pan)],
            level: jitter.clamp(0.2, 1.6),
            ..Voice::default()
        };
    }

    fn stop(&mut self) {
        self.quiet_samples = 0;
        self.held_count = 0;
        self.physical_count = 0;
        self.voices.fill(Voice::default());
        self.sustain = Sustain::default();
        for ball in &mut self.balls {
            ball.last_degree = None;
            ball.pitch = None;
        }
    }
}

pub(super) fn gate_frames(value: f32, sample_rate: f64) -> u64 {
    ((NOTE_SECONDS.display(f64::from(value)) * sample_rate) as u64).max(1)
}

impl VoiceEngine for Pendulum {
    fn set_automated_parameter(&mut self, index: usize, value: f32) {
        self.set_parameter(index, value);
    }

    fn action_filter(&self) -> Option<fn(u32, i32) -> bool> {
        Some(|id, index| id == PENDULUM_RESET_PHASE as u32 && index == 0)
    }

    fn apply_action(&mut self, _action: DeviceAction) {
        self.quiet_samples = 0;
        self.reset_pending = true;
    }

    fn needs_stopped_idle_render(&self) -> bool {
        self.quiet_samples <= IDLE_SAMPLES
    }

    fn wake_from_idle(&mut self) {
        self.quiet_samples = 0;
    }

    fn synth_scope(&self) -> Option<crate::SynthScope> {
        Some(crate::SynthScope::Pendulum)
    }

    fn pendulum_scope(&self) -> [f32; PENDULUM_SCOPE_VALUES] {
        self.scope_values()
    }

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
        match event.kind.with_normalized_controller() {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => {
                let key = key(note_id, pitch);
                if self.controls.latch || !self.sustain.defer(key) {
                    self.note_off(pitch);
                }
            }
            MidiEventKind::NoteOn { pitch, .. } => {
                if self.sustain.take_for_pitch(pitch).is_some() {
                    self.note_off(pitch);
                }
                self.note_on(pitch);
            }
            MidiEventKind::Controller {
                controller: 64,
                value,
                ..
            } => {
                self.sustain.pedal(channel, value);
                while let Some(released) = self.sustain.release_next() {
                    self.note_off(released.pitch);
                }
            }
            MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            }
            | MidiEventKind::AllNotesOff => self.stop(),
            _ => {}
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        if self.quiet_samples > IDLE_SAMPLES {
            return;
        }
        if std::mem::take(&mut self.reset_pending) {
            self.balls = initial_balls();
        }
        let base_rate = self.controls.rate_multiplier / self.cycle_frames(self.clock.spb);
        let increments: [f64; BALLS] = std::array::from_fn(|i| base_rate * self.ball_spread(i));
        let grid_frames = self.controls.grid_beats * self.clock.spb;
        let beats_per_sample = self.clock.spb.recip();
        let frames = output.len();
        for ball in &mut self.balls {
            ball.frames_since_note = ball.frames_since_note.saturating_add(frames);
        }
        let mut peak = 0.0_f32;
        for (offset, frame) in output.iter_mut().enumerate() {
            // Nota adds up single frames, which decides the step of a note on a grid line.
            self.clock.beat += beats_per_sample;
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
            for (i, increment) in increments[..self.controls.ball_count].iter().enumerate() {
                let ball = &mut self.balls[i];
                ball.phase += increment;
                ball.phase -= ball.phase.floor();
                if evaluate && self.held_count != 0 {
                    let pos = position(ball.phase, self.controls.motion);
                    let degree = ((pos * self.held_count as f64) as usize).min(self.held_count - 1);
                    if ball.last_degree != Some(degree) {
                        ball.last_degree = Some(degree);
                        let index = if self.controls.descending {
                            self.held_count - 1 - degree
                        } else {
                            degree
                        };
                        let pitch = scale_pitch(
                            i32::from(self.held[index]),
                            self.controls.root,
                            self.controls.scale,
                        );
                        let pan = ((pos - 0.5) * 2.0 * self.controls.pan).clamp(-1.0, 1.0);
                        ball.pitch = Some(pitch);
                        ball.frames_since_note = frames - offset - 1;
                        self.last_pitch = Some(pitch);
                        Generated::record(&mut self.history, self.clock.beat, pitch);
                        self.steps.record(&self.clock, pitch);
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
                            voice.envelope += self.controls.attack;
                            if voice.envelope >= 1.0 {
                                voice.envelope = 1.0;
                                voice.stage = Stage::Decay;
                            }
                        }
                        Stage::Decay => {
                            voice.envelope -= self.controls.decay;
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
                    voice.envelope -= self.controls.release;
                    if voice.envelope <= 0.0 {
                        voice.stage = Stage::Off;
                        continue;
                    }
                }
                let fm = if self.controls.fm > 0.0 {
                    self.controls.fm * (TAU * voice.mod_phase).sin()
                } else {
                    0.0
                };
                let phase = voice.mod_phase + voice.mod_increment;
                voice.mod_phase = phase - phase.floor();
                let gain = voice.envelope * voice.envelope * voice.level;
                for (channel, sum) in sum.iter_mut().enumerate() {
                    let sample = oscillator(
                        self.controls.wave,
                        voice.phase[channel] + fm,
                        self.controls.brightness,
                    );
                    let phase = voice.phase[channel] + voice.increment[channel];
                    voice.phase[channel] = phase - phase.floor();
                    voice.filter[channel] +=
                        self.controls.filter * (sample - voice.filter[channel]);
                    *sum += voice.filter[channel] as f32 * gain * voice.pan[channel];
                }
            }
            for (out, sample) in frame.iter_mut().zip(sum) {
                let value = sample * self.controls.volume;
                peak = peak.max(value.abs());
                *out += value;
            }
        }
        self.shown = self.clock;
        // A held or latched chord may generate the next note without another event.
        if self.held_count != 0 || peak > 1e-5 || self.voices.iter().any(|v| v.stage != Stage::Off)
        {
            self.quiet_samples = 0;
        } else {
            self.quiet_samples += output.len();
        }
    }

    fn release_for_playback_seek(&mut self) {
        self.stop();
        self.history.fill(None);
        self.last_pitch = None;
    }

    fn reset(&mut self) {
        self.release_for_playback_seek();
        self.reset_pending = false;
        self.balls = initial_balls();
        self.grid_elapsed = 0.0;
        self.rng = SEED;
    }

    fn tail_frames(&self) -> u64 {
        self.tail_frames_with_automation(&crate::AutomationBounds::new())
    }

    fn tail_frames_with_automation(&self, bounds: &crate::AutomationBounds) -> u64 {
        // A strike keeps its gate even if the release lane peaks later.
        let gate = bounds
            .get(&9)
            .map_or(self.controls.gate_frames, |v| gate_frames(v[1], self.rate));
        let release = bounds.get(&12).map_or(self.controls.release, |v| {
            rate(v[1], RELEASE.0, RELEASE.1, self.rate)
        });
        gate.saturating_add(crate::dsp::release_frames(release))
    }

    fn set_transport(&mut self, beat: f64, samples_per_beat: f64, playing: bool) {
        self.set_samples_per_beat(samples_per_beat);
        self.clock.playing = playing;
        if beat.is_finite() {
            // A scene sets the base signature and markers lead it (Transport.cpp:73-83).
            let scene = self.scene_meter.filter(|_| !self.meter.has_markers());
            let song = || self.meter.at_beat(beat + 1e-10).marker;
            self.clock.set_meter(scene.unwrap_or_else(song));
        }
        if playing && beat.is_finite() {
            if beat < self.clock.beat - 2.0 / self.clock.spb {
                self.history.fill(None);
                self.last_pitch = None;
            }
            self.clock.beat = beat;
        }
    }

    fn set_scene_meter(&mut self, meter: Option<MeterMarker>) {
        self.scene_meter = meter;
    }

    fn set_samples_per_beat(&mut self, samples_per_beat: f64) {
        if samples_per_beat.is_finite() && samples_per_beat > 0.0 {
            self.clock.spb = samples_per_beat;
        }
    }
}

fn initial_balls() -> [Ball; BALLS] {
    std::array::from_fn(|i| Ball {
        phase: observation::start_phase(i),
        last_degree: None,
        pitch: None,
        frames_since_note: usize::MAX,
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
