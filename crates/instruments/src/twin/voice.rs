// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Voice DSP from Nota ea4778c2d0b1048340542d955fdaec28642636e7, TwinVoice and TwinVoices.

use std::f32::consts::{FRAC_PI_4, PI};

use crate::dsp::{Expression, Key, exp2_fast, tanh_precise};
use crate::pentad::dsp::{Oscillator, Rng, Shape, hash32, prewarp};

use super::effects::FxControls;

pub(super) const CONTROL: usize = 32;
pub(super) const VOICES: usize = 12;
const FILTER_HANG: u16 = 256;

#[derive(Clone, Copy)]
pub(super) struct OscParams {
    pub semitones: f32,
    pub shape: f32,
    pub duty: f32,
    pub metal: f32,
    pub level: f32,
    pub balance: f32,
}

#[derive(Clone, Copy)]
pub(super) struct EnvParams {
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    pub velocity: f32,
    pub curve: f32,
    pub shape: [f32; 3],
    pub looping: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Stage {
    #[default]
    Idle,
    Delay,
    Attack,
    Decay,
    Sustain,
    Release,
}

// The segment an envelope entered last, which outlives the stage (`EnvShapeState::last`).
const ATTACK: usize = 0;
const DECAY: usize = 1;
const SUSTAIN: usize = 2;
const RELEASE: usize = 3;
const OFF: usize = 4;

pub(super) struct Env {
    stage: Stage,
    pub(super) level: f32,
    delay: u32,
    segment: usize,
    from: f32,
    /// Negative while a straight segment runs, as in Nota's shared step.
    progress: f32,
    attack_target: f32,
    sustain: f32,
    native: bool,
    coeffs: [f32; 3],
    rates: [f32; 3],
    bends: [f32; 3],
    looping: bool,
}

impl Default for Env {
    fn default() -> Self {
        Self {
            stage: Stage::Idle,
            level: 0.0,
            delay: 0,
            segment: OFF,
            from: 0.0,
            progress: 0.0,
            attack_target: 1.3,
            sustain: 1.0,
            native: true,
            coeffs: [1.0; 3],
            rates: [1.0; 3],
            bends: [0.0; 3],
            looping: false,
        }
    }
}

impl Env {
    /// The stage and progress the envelope graphs show (`Env::teleStage`, `Env::progress`).
    pub(super) fn scope(&self) -> [f32; 2] {
        let stage = match self.stage {
            Stage::Attack => ATTACK,
            Stage::Decay if !self.settled() => DECAY,
            Stage::Decay | Stage::Sustain => SUSTAIN,
            Stage::Release => RELEASE,
            Stage::Delay | Stage::Idle => OFF,
        };
        [stage as f32, self.progress()]
    }

    fn settled(&self) -> bool {
        self.segment == SUSTAIN || (self.level - self.sustain).abs() < 1e-3
    }

    fn progress(&self) -> f32 {
        if !self.native && self.progress >= 0.0 {
            return self.progress;
        }
        let (done, span) = match self.segment {
            ATTACK => (self.level - self.from, 1.0 - self.from),
            DECAY | SUSTAIN => (self.from - self.level, self.from - self.sustain),
            RELEASE => (self.from - self.level, self.from),
            _ => return 0.0,
        };
        let floor = if self.segment == ATTACK { 0.0 } else { 1e-6 };
        if span > floor {
            (done / span).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    fn configure(&mut self, params: &EnvParams, drift: f32, rate: f64) {
        let [decay_bend, release_bend, exp] = params.shape;
        let native = exp >= 0.5 && decay_bend == 0.5 && release_bend == 0.5;
        if self.native && !native {
            self.progress = self.progress();
        }
        if !self.native && native && !matches!(self.stage, Stage::Idle | Stage::Delay) {
            // The shared step starts a segment on its first sample. The RC one expects it started.
            let segment = match self.stage {
                Stage::Attack => ATTACK,
                Stage::Release => RELEASE,
                _ if self.segment == SUSTAIN => SUSTAIN,
                _ => DECAY,
            };
            if segment != self.segment {
                self.enter(segment);
            }
            if segment == SUSTAIN {
                self.stage = Stage::Sustain;
            }
        }
        self.native = native;
        let base = if exp >= 0.5 { 0.6 } else { 0.0 };
        let bend = |value: f32| ((value - 0.5) * 2.0 + base).clamp(-1.0, 1.0);
        self.bends = [base, bend(decay_bend), bend(release_bend)];
        let [attack, decay, release] = [
            f64::from(params.attack * drift).max(1e-5),
            f64::from(params.decay * drift).max(1e-4),
            f64::from(params.release * drift).max(1e-4),
        ];
        let over = 0.02 + 3.0 * (1.0 - params.curve) * (1.0 - params.curve);
        let tau = attack / ((1.0 + f64::from(over)) / f64::from(over)).ln();
        self.attack_target = 1.0 + over;
        self.coeffs = [
            (1.0 - (-1.0 / (tau * rate)).exp()) as f32,
            (1.0 - (-6.9 / (decay * rate)).exp()) as f32,
            (1.0 - (-6.9 / (release * rate)).exp()) as f32,
        ];
        self.rates = [attack, decay, release].map(|seconds| (1.0 / (seconds * rate)) as f32);
        self.sustain = params.sustain;
        self.looping = params.looping;
    }

    fn enter(&mut self, segment: usize) {
        self.segment = segment;
        self.progress = 0.0;
        self.from = self.level;
    }

    pub(super) fn release(&mut self) {
        if self.stage == Stage::Idle {
            return;
        }
        if self.stage != Stage::Release || self.segment != RELEASE {
            self.enter(RELEASE);
        }
        self.stage = Stage::Release;
    }

    fn trigger(&mut self, delay: u32) {
        self.delay = delay;
        self.stage = if delay > 0 {
            Stage::Delay
        } else {
            Stage::Attack
        };
        self.enter(ATTACK);
    }

    fn restart_loop(&mut self) {
        if self.looping && (self.level - self.sustain).abs() < 1e-3 {
            self.stage = Stage::Attack;
            self.enter(ATTACK);
        }
    }

    /// Moves a bent or straight segment by one sample and tells whether it arrived.
    fn advance(&mut self, bend: usize, target: f32) -> bool {
        let rate = self.rates[bend];
        let bend = self.bends[bend];
        if bend == 0.0 {
            let up = self.segment == ATTACK;
            self.level += if up { rate } else { -rate };
            let done = if up {
                self.level >= target
            } else {
                self.level <= target
            };
            self.progress = if done { 1.0 } else { -1.0 };
            if done {
                self.level = target;
            }
            return done;
        }
        if self.progress < 0.0 {
            self.from = self.level;
            self.progress = 0.0;
        }
        let span = if self.segment == ATTACK {
            target - self.from
        } else {
            self.from - target
        };
        if span > 1e-6 {
            self.progress += rate / span;
            if self.progress < 1.0 {
                let exponent = 1.0 + 4.0 * bend.abs();
                let amount = if bend > 0.0 {
                    1.0 - (1.0 - self.progress).powf(exponent)
                } else {
                    self.progress.powf(exponent)
                };
                self.level = self.from + (target - self.from) * amount;
                return false;
            }
        }
        self.level = target;
        true
    }

    /// Nota's shared shaped step (`advanceRcEnv` away from its native shape).
    fn tick_shaped(&mut self) {
        let decaying = matches!(self.stage, Stage::Decay | Stage::Sustain);
        if decaying && self.level <= self.sustain + 1e-3 {
            self.segment = SUSTAIN;
        }
        let segment = match self.stage {
            Stage::Attack => ATTACK,
            Stage::Release => RELEASE,
            _ if self.segment == SUSTAIN => SUSTAIN,
            _ => DECAY,
        };
        if segment != self.segment {
            self.enter(segment);
        }
        match segment {
            ATTACK => {
                if self.advance(0, 1.0) {
                    self.stage = Stage::Decay;
                }
            }
            RELEASE => {
                if self.advance(2, 0.0) {
                    self.stage = Stage::Idle;
                }
            }
            _ => {
                self.stage = Stage::Decay;
                if segment == SUSTAIN || self.advance(1, self.sustain) {
                    self.segment = SUSTAIN;
                    self.level += (self.sustain - self.level) * self.coeffs[1];
                    if self.looping {
                        self.stage = Stage::Attack;
                        self.enter(ATTACK);
                    }
                }
            }
        }
    }

    fn tick(&mut self) -> f32 {
        match self.stage {
            Stage::Idle => {}
            Stage::Delay => {
                self.delay -= 1;
                if self.delay == 0 {
                    self.stage = Stage::Attack;
                }
            }
            _ if !self.native => self.tick_shaped(),
            Stage::Attack => {
                self.level += (self.attack_target - self.level) * self.coeffs[0];
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                    self.enter(DECAY);
                    self.restart_loop();
                }
            }
            Stage::Decay | Stage::Sustain => {
                self.level += (self.sustain - self.level) * self.coeffs[1];
                self.restart_loop();
            }
            Stage::Release => {
                self.level -= self.level * self.coeffs[2];
                if self.level < 3e-5 {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        self.level
    }
}

#[derive(Clone, Copy)]
pub(super) struct LfoParams {
    pub hz: f32,
    pub amount: f32,
    pub fade: f32,
    pub shape: usize,
    pub global: bool,
    pub retrigger: bool,
    pub symmetry: f32,
    pub curve: f32,
}

pub(super) struct Lfo {
    pub phase: f64,
    pub value: f32,
    pub fade: f32,
    /// Added to a voice's fade per sample. Set when its note starts.
    fade_step: f32,
    last: f32,
    next: f32,
    rng: Rng,
}

impl Lfo {
    pub fn new(seed: u32) -> Self {
        Self {
            phase: 0.0,
            value: 0.0,
            fade: 1.0,
            fade_step: 0.0,
            last: 0.0,
            next: 0.0,
            rng: Rng::seeded(seed),
        }
    }

    pub fn playback(&self) -> crate::LfoPlayback {
        crate::LfoPlayback {
            phase: self.phase as f32,
            value: self.value,
            previous: self.last,
            next: self.next,
        }
    }

    pub fn restore_endpoints(&mut self, playback: crate::LfoPlayback) {
        self.last = playback.previous;
        self.next = playback.next;
    }

    pub fn step(&mut self, rate: f64, samples: usize, params: LfoParams) -> f32 {
        self.phase += f64::from(params.hz) / rate * samples as f64;
        if self.phase >= 1.0 {
            self.phase = self.phase.fract();
            self.last = self.next;
            self.next = self.rng.bipolar();
        }
        let phase = self.phase as f32;
        let value = match params.shape {
            0 => {
                let x = if phase < 0.25 {
                    4.0 * phase
                } else if phase < 0.75 {
                    2.0 - 4.0 * phase
                } else {
                    4.0 * phase - 4.0
                };
                let x = x * (2.0 - x.abs());
                x * (0.775 + 0.225 * x.abs())
            }
            1 if params.symmetry == 0.5 => {
                if phase < 0.5 {
                    4.0 * phase - 1.0
                } else {
                    3.0 - 4.0 * phase
                }
            }
            1 => {
                if phase < params.symmetry {
                    2.0 * phase / params.symmetry - 1.0
                } else {
                    1.0 - 2.0 * (phase - params.symmetry) / (1.0 - params.symmetry)
                }
            }
            2 => 1.0 - 2.0 * phase,
            3 => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            4 => self.next,
            _ => self.last + (self.next - self.last) * (phase * phase * (3.0 - 2.0 * phase)),
        };
        self.value = if params.curve == 1.0 {
            value
        } else {
            value.abs().powf(params.curve).copysign(value)
        };
        self.value
    }

    /// A part's shared LFO follows its Fade control while it fades in.
    pub fn fade_shared(&mut self, rate: f64, params: LfoParams) {
        self.fade = if params.global && params.fade > 0.0 {
            (self.fade + (CONTROL as f64 / (f64::from(params.fade) * rate)) as f32).min(1.0)
        } else {
            1.0
        };
    }

    fn start_fade(&mut self, rate: f64, seconds: f32) {
        (self.fade, self.fade_step) = if seconds > 0.0 {
            (0.0, (1.0 / (f64::from(seconds) * rate)) as f32)
        } else {
            (1.0, 0.0)
        };
    }

    pub fn fade_in(&mut self, samples: usize) {
        if self.fade < 1.0 {
            self.fade = (self.fade + self.fade_step * samples as f32).min(1.0);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Controls {
    pub fx: FxControls,
    pub oscs: [OscParams; 2],
    pub sync: bool,
    pub osc_two_low: bool,
    pub fm21: f32,
    pub fm_filter: f32,
    pub noise: [f32; 3],
    pub mm: [f32; 5],
    pub ladder: [f32; 4],
    pub ladder_12: bool,
    pub route: f32,
    pub brute: f32,
    pub drive: f32,
    pub envs: [EnvParams; 3],
    pub mod_delay: f32,
    pub lfos: [LfoParams; 3],
    pub vibrato: f32,
    pub matrix_vibrato: f32,
    pub drift: f32,
    pub detune: f32,
    pub spread: f32,
    pub spread_mode: usize,
    pub mode: usize,
    pub glide: f32,
    pub glide_legato: bool,
    pub octave: f32,
    pub gain: f32,
    pub pan: f32,
}

#[derive(Clone, Copy, Default)]
struct Ramp {
    current: f32,
    step: f32,
}

impl Ramp {
    fn target(&mut self, target: f32, snap: bool) {
        if snap {
            self.current = target;
        }
        self.step = (target - self.current) * (1.0 / CONTROL as f32);
    }

    fn tick(&mut self) -> f32 {
        self.current += self.step;
        self.current
    }
}

#[derive(Default)]
struct Multimode {
    state: [f32; 2],
}

impl Multimode {
    fn tick(&mut self, input: f32, g: f32, resonance: f32, mode: f32) -> f32 {
        let k = 2.0 - 2.04 * resonance;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let input = input / (1.0 + 0.25 * input.abs());
        let v3 = input - self.state[1];
        let v1 = a1 * self.state[0] + a2 * v3;
        let v2 = self.state[1] + a2 * self.state[0] + a3 * v3;
        let state = 2.0 * v1 - self.state[0];
        self.state[0] = state / (1.0 + state * state * (1.0 / 16.0)).sqrt();
        self.state[1] = 2.0 * v2 - self.state[1];
        let high = input - k * v1 - v2;
        let mode = mode * 3.0;
        if mode < 1.0 {
            (1.0 - mode) * v2 + (mode * 1.6) * v1
        } else if mode < 2.0 {
            let t = mode - 1.0;
            ((1.0 - t) * 1.6) * v1 + t * high
        } else {
            (mode - 2.0) * v2 + high
        }
    }
}

#[derive(Default)]
struct Ladder {
    state: [f64; 4],
}

impl Ladder {
    fn coefficients(hz: f32, resonance: f32, rate: f64) -> (f64, f64) {
        const F: [f64; 12] = [
            0.0, 0.0088, 0.026, 0.085, 0.162, 0.298, 0.438, 0.507, 0.618, 0.654, 0.757, 0.829,
        ];
        const G: [f64; 12] = [
            4.56, 4.21, 4.16, 4.39, 4.82, 5.88, 7.73, 9.17, 13.08, 15.1, 7.29, 3.98,
        ];
        let pole = (f64::from(hz) * 1.35).min(rate * 0.45);
        let f = (1.0
            - f64::from(exp2_fast(
                (-std::f64::consts::TAU * std::f64::consts::LOG2_E * pole / rate) as f32,
            )))
        .clamp(0.0, 0.995);
        let critical = if f >= F[11] {
            G[11]
        } else {
            let index = F[1..].partition_point(|&point| f > point) + 1;
            let t = (f - F[index - 1]) / (F[index] - F[index - 1]);
            G[index - 1] + (G[index] - G[index - 1]) * t
        };
        (f, f64::from(resonance) * critical * 1.04)
    }

    fn tick(&mut self, input: f32, f: f64, feedback: f64, resonance: f32, slope_12: bool) -> f32 {
        let saturate = |sample: f64| f64::from(tanh_precise(sample as f32));
        let mut sample = f64::from(input) - feedback * saturate(self.state[3]);
        for pole in &mut self.state {
            *pole += f * (saturate(sample) - saturate(*pole));
            sample = *pole;
        }
        (self.state[if slope_12 { 1 } else { 3 }] * (1.0 + f64::from(resonance) * 0.7)) as f32
    }
}

#[derive(Default)]
struct Drive {
    previous: f64,
    integral: f64,
}

impl Drive {
    fn tick(&mut self, sample: f32, amount: f32) -> f32 {
        let sample = f64::from(sample * (1.0 + 6.0 * amount) * 0.6);
        let square = sample * sample;
        let integral = if sample.abs() >= 1.5 {
            sample.abs() - 0.5625
        } else {
            0.5 * square - square * square / 27.0
        };
        let difference = sample - self.previous;
        let output = if difference.abs() > 1e-5 {
            (integral - self.integral) / difference
        } else {
            let midpoint = 0.5 * (sample + self.previous);
            if midpoint.abs() >= 1.5 {
                midpoint.signum()
            } else {
                midpoint - (4.0 / 27.0) * midpoint * midpoint * midpoint
            }
        };
        self.previous = sample;
        self.integral = integral;
        output as f32 * (1.0 / 0.6) / (1.0 + 1.5 * amount)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Note {
    pub part: usize,
    pub key: Key,
    pub velocity: f32,
    pub stack: usize,
    pub stack_len: usize,
    pub glide: bool,
    pub expressions: [Option<f32>; 3],
    pub sequence: bool,
}

#[derive(Clone, Copy)]
pub(super) struct VoiceFrame {
    pub rate: f64,
    pub oversampling: usize,
    pub expression_coeff: f32,
    pub mod_wheel: f32,
}

pub(super) struct Voice {
    pub part: usize,
    pub active: bool,
    pub gate: bool,
    pub note: Key,
    pub order: u64,
    pub pending: Option<Note>,
    pub fade: usize,
    pub expr: Expression,
    pub release_velocity: f32,
    pub sequence: bool,
    pub velocity: f32,
    pub random: f32,
    pub envs: [Env; 3],
    pub lfos: [Lfo; 3],
    pub controls: Controls,
    /// The voice sounds values of its own because a per-note route moves something. They come
    /// with the part's wheel, pressure and slide of the same interval.
    pub own: Option<[f32; 3]>,
    /// What per-note routes add to the part's Morph.
    pub morph_shift: f32,
    pitch: f32,
    pitch_target: f32,
    pitched: bool,
    glide: f32,
    oscs: [Oscillator; 2],
    rng: Rng,
    noise_rng: Rng,
    noise_lp: f32,
    previous_osc_two: f32,
    fold_x: [f64; 2],
    fold_y: [f32; 2],
    mm: Multimode,
    /// Resonance and mode as of the last `configure`.
    mm_shape: [f32; 2],
    ladder: Ladder,
    drive: Drive,
    feedback: f32,
    filter_idle: [u16; 2],
    drift_pitch: [f32; 2],
    drift_cutoff: f32,
    drift_env: f32,
    drift_walk: f32,
    drift_target: f32,
    drift_remaining: i64,
    pitch_ramp: [Ramp; 2],
    velocity_ramp: [Ramp; 2],
    duty_ramp: [Ramp; 2],
    wave_ramp: [Ramp; 2],
    metal_ramp: [Ramp; 2],
    cutoff_ramp: [Ramp; 2],
    noise_ramp: Ramp,
    gain_ramp: Ramp,
    detune_ramp: Ramp,
    pan_ramp: [Ramp; 2],
    stack_position: f32,
    stack_length: usize,
    pan_position: f32,
}

impl Voice {
    pub fn new(index: usize, controls: Controls) -> Self {
        let index = index as u32;
        let mut rng = Rng::seeded(hash32(
            0x7717 ^ hash32(index.wrapping_mul(0x9e37_79b9).wrapping_add(1)),
        ));
        let lfos = std::array::from_fn(|_| Lfo::new(rng.next()));
        let oscs = std::array::from_fn(|_| Oscillator::new(rng.uniform()));
        let drift_remaining = i64::from(1 + rng.next() % 4096);
        let mut statics = Rng::seeded(hash32(
            0x7717u32
                .wrapping_mul(2_654_435_761)
                .wrapping_add(hash32(index + 17)),
        ));
        let drift_pitch = std::array::from_fn(|_| statics.bipolar());
        let drift_cutoff = statics.bipolar();
        let drift_env = statics.bipolar();
        Self {
            part: 0,
            active: false,
            gate: false,
            note: Key::default(),
            order: 0,
            pending: None,
            fade: 0,
            expr: Expression::default(),
            release_velocity: 0.0,
            sequence: false,
            velocity: 0.8,
            random: 0.0,
            envs: std::array::from_fn(|_| Env::default()),
            lfos,
            controls,
            own: None,
            morph_shift: 0.0,
            pitch: 60.0,
            pitch_target: 60.0,
            pitched: false,
            glide: 1.0,
            oscs,
            rng,
            noise_rng: Rng::seeded(hash32(index + 0x51_ed27) | 1),
            noise_lp: 0.0,
            previous_osc_two: 0.0,
            fold_x: [0.0; 2],
            fold_y: [0.0; 2],
            mm: Multimode::default(),
            mm_shape: [controls.mm[1], controls.mm[2]],
            ladder: Ladder::default(),
            drive: Drive::default(),
            feedback: 0.0,
            filter_idle: [0; 2],
            drift_pitch,
            drift_cutoff,
            drift_env,
            drift_walk: 0.0,
            drift_target: 0.0,
            drift_remaining,
            pitch_ramp: [Ramp::default(); 2],
            velocity_ramp: [Ramp::default(); 2],
            duty_ramp: [Ramp::default(); 2],
            wave_ramp: [Ramp::default(); 2],
            metal_ramp: [Ramp::default(); 2],
            cutoff_ramp: [Ramp::default(); 2],
            noise_ramp: Ramp::default(),
            gain_ramp: Ramp::default(),
            detune_ramp: Ramp::default(),
            pan_ramp: [Ramp::default(); 2],
            stack_position: 0.0,
            stack_length: 1,
            pan_position: 0.0,
        }
    }

    pub fn tune(&mut self, key: Key, glide: bool) {
        self.note = key;
        self.pitch_target = f32::from(key.pitch);
        if !self.pitched || !glide {
            self.pitch = self.pitch_target;
        }
        self.pitched = true;
    }

    pub fn start(
        &mut self,
        index: usize,
        note: Note,
        order: u64,
        controls: Controls,
        rate: f64,
        global: [f32; 3],
    ) {
        if !self.active {
            for osc in &mut self.oscs {
                osc.wake_twin(self.rng.uniform());
            }
            self.previous_osc_two = 0.0;
            self.fold_x = [0.0; 2];
            self.fold_y = [0.0; 2];
            self.noise_lp = 0.0;
            self.mm = Multimode::default();
            self.ladder = Ladder::default();
            self.drive = Drive::default();
            self.feedback = 0.0;
        }
        self.pending = None;
        self.fade = 0;
        self.part = note.part;
        self.active = true;
        self.gate = true;
        self.velocity = note.velocity;
        self.sequence = note.sequence;
        self.release_velocity = 0.0;
        self.order = order;
        self.tune(note.key, note.glide);
        self.stack_length = note.stack_len;
        self.stack_position = if note.stack_len > 1 {
            2.0 * note.stack as f32 / (note.stack_len - 1) as f32 - 1.0
        } else {
            0.0
        };
        self.pan_position = if note.stack_len > 1 {
            self.stack_position
        } else if controls.spread_mode == 1 {
            ((f32::from(note.key.pitch) - 60.0) / 30.0).clamp(-1.0, 1.0)
        } else {
            ((index * 7) % VOICES) as f32 / (VOICES - 1) as f32 * 2.0 - 1.0
        };
        self.expr = Expression::new(global);
        for (dimension, value) in [
            ndms_midi::ExpressionDimension::Pitch,
            ndms_midi::ExpressionDimension::Pressure,
            ndms_midi::ExpressionDimension::Timbre,
        ]
        .into_iter()
        .zip(note.expressions)
        {
            if let Some(value) = value {
                self.expr.set(dimension, value, global);
            }
        }
        self.random = self.rng.bipolar();
        for (lfo, params) in self.lfos.iter_mut().zip(controls.lfos) {
            if params.retrigger && !params.global {
                lfo.phase = 0.0;
            }
            lfo.start_fade(rate, params.fade);
        }
        // The matrix weighs in at the next control interval. Until then a reused voice keeps
        // the values it ended with, except those the ramps snap to.
        let last = self.own.map(|_| self.controls);
        self.configure(controls, rate, true);
        self.controls = last.unwrap_or(controls);
        self.envs[0].trigger(0);
        self.envs[1].trigger(0);
        self.envs[2].trigger((f64::from(controls.mod_delay) * rate) as u32);
    }

    pub fn release(&mut self, velocity: f32) {
        self.gate = false;
        self.release_velocity = velocity;
        for env in &mut self.envs {
            env.release();
        }
    }

    pub fn configure(&mut self, controls: Controls, rate: f64, snap: bool) {
        self.controls = controls;
        self.drift_remaining -= CONTROL as i64;
        if self.drift_remaining <= 0 {
            self.drift_target = self.rng.bipolar();
            self.drift_remaining = (rate * (0.4 + 1.6 * f64::from(self.rng.uniform()))) as i64;
        }
        self.drift_walk += (self.drift_target - self.drift_walk) * 0.02;
        let env_drift = 1.0 + controls.drift * 0.2 * self.drift_env;
        for (index, (env, params)) in self.envs.iter_mut().zip(&controls.envs).enumerate() {
            env.configure(params, if index < 2 { env_drift } else { 1.0 }, rate);
        }
        self.glide = if controls.glide > 0.0 {
            (1.0 - (-4.6 / (f64::from(controls.glide) * rate)).exp()) as f32
        } else {
            1.0
        };
        for (index, osc) in controls.oscs.into_iter().enumerate() {
            let pitch = osc.semitones
                + controls.octave
                + controls.drift * (0.08 * self.drift_pitch[index] + 0.03 * self.drift_walk);
            self.pitch_ramp[index].target(pitch, snap);
            self.velocity_ramp[index].target(osc.level, snap);
            self.duty_ramp[index].target(osc.duty, snap);
            self.wave_ramp[index].target(osc.shape, snap);
            self.metal_ramp[index].target(osc.metal, snap);
        }
        self.mm_shape = [controls.mm[1], controls.mm[2]];
        let cutoff = controls.drift * 0.15 * self.drift_cutoff;
        self.cutoff_ramp[0].target(controls.mm[0] + cutoff, snap);
        self.cutoff_ramp[1].target(controls.ladder[0] + cutoff, snap);
        self.noise_ramp.target(controls.noise[0], snap);
        self.gain_ramp
            .target(controls.gain * (self.stack_length as f32).powf(-0.4), snap);
        self.detune_ramp
            .target(self.stack_position * controls.detune * 0.5, snap);
        let angle = ((self.pan_position * controls.spread + controls.pan).clamp(-1.0, 1.0) + 1.0)
            * FRAC_PI_4;
        self.pan_ramp[0].target(angle.cos(), snap);
        self.pan_ramp[1].target(angle.sin(), snap);
    }

    /// Silence a voice that has faded out.
    pub fn end(&mut self) {
        self.active = false;
        self.gate = false;
        self.envs = std::array::from_fn(|_| Env::default());
    }

    pub fn tick(
        &mut self,
        frame: VoiceFrame,
        global: [f32; 3],
        fade: f32,
        lfo: f32,
    ) -> [[f32; 2]; 2] {
        let VoiceFrame {
            rate,
            oversampling,
            expression_coeff,
            mod_wheel,
        } = frame;
        let controls = self.controls;
        let mut frames = [[0.0; 2]; 2];
        self.pitch += (self.pitch_target - self.pitch) * self.glide;
        self.expr.tick(global, expression_coeff);
        let filter_env = self.envs[0].tick();
        let amp = self.envs[1].tick();
        self.envs[2].tick();
        if self.envs[1].stage == Stage::Idle && self.fade == 0 {
            self.active = false;
            self.gate = false;
            return frames;
        }
        let lfo_params = controls.lfos[0];
        let vibrato = (controls.vibrato * mod_wheel + controls.matrix_vibrato) * lfo_params.amount;
        let lfo = if lfo_params.global {
            lfo
        } else {
            self.lfos[0].step(rate, 1, lfo_params)
        };
        let vibrato = lfo * self.lfos[0].fade * vibrato;
        self.lfos[0].fade_in(1);
        let key = self.pitch + self.detune_ramp.tick() + self.expr.bend() as f32;
        let pitch = [
            key + self.pitch_ramp[0].tick() + vibrato,
            (if controls.osc_two_low {
                24.0
            } else {
                key + vibrato
            }) + self.pitch_ramp[1].tick(),
        ];
        let os_rate = rate * oversampling as f64;
        let inverse_os_rate = 1.0 / os_rate;
        let dt = pitch.map(|note| {
            (440.0 * f64::from(exp2_fast((note - 69.0) * (1.0 / 12.0))) * inverse_os_rate).min(0.45)
        });
        let keytrack = (key - 60.0) * (1.0 / 12.0);
        let filter_velocity = 1.0 - controls.envs[0].velocity * (1.0 - self.velocity);
        let [_mm_cutoff, fed_resonance, _, mm_key, mm_depth] = controls.mm;
        let [mm_resonance, mm_mode] = self.mm_shape;
        let [_ld_cutoff, ld_resonance, ld_key, ld_depth] = controls.ladder;
        let mm_oct = self.cutoff_ramp[0].tick()
            + mm_key * keytrack
            + filter_env * mm_depth * filter_velocity;
        let ld_oct = self.cutoff_ramp[1].tick()
            + ld_key * keytrack
            + filter_env * ld_depth * filter_velocity;
        let mm_prewarp = |oct: f32| {
            let hz = exp2_fast(oct.clamp(3.3, 14.6))
                .clamp(10.0_f32.min(os_rate as f32 * 0.45), os_rate as f32 * 0.45);
            prewarp(PI * hz / os_rate as f32)
        };
        let mm_g = mm_prewarp(mm_oct);
        let (ld_f, ld_fb) =
            Ladder::coefficients(exp2_fast(ld_oct.clamp(3.3, 14.6)), ld_resonance, os_rate);
        let levels = self.velocity_ramp.each_mut().map(Ramp::tick);
        let duty = self.duty_ramp.each_mut().map(Ramp::tick);
        let shapes = self.wave_ramp.each_mut().map(|ramp| {
            let wave = ramp.tick().clamp(0.0, 1.0);
            Shape {
                triangle: (1.0 - 2.0 * wave).max(0.0),
                saw: 1.0 - (2.0 * wave - 1.0).abs(),
                pulse: 0.6 * (2.0 * wave - 1.0).max(0.0),
            }
        });
        let metal = std::array::from_fn::<_, 2, _>(|index| {
            self.metal_ramp[index].tick() * shapes[index].triangle
        });
        let noise = self.noise_ramp.tick();
        let mm_mix: [f32; 2] =
            std::array::from_fn(|i| levels[i] * (1.0 - controls.oscs[i].balance));
        let ld_mix: [f32; 2] = std::array::from_fn(|i| levels[i] * controls.oscs[i].balance);
        let nm = noise * (1.0 - controls.noise[2]);
        let nl = noise * controls.noise[2];
        let noise_coeff = exp2_fast(-controls.noise[1] * 7.0);
        let noise_gain = 1.0 + controls.noise[1] * 2.5;
        let amp = amp
            * (1.0 - controls.envs[1].velocity * (1.0 - self.velocity))
            * self.gain_ramp.tick()
            * fade;
        let pan = self.pan_ramp.each_mut().map(Ramp::tick);
        let osc_one = levels[0] != 0.0 || controls.sync;
        let osc_two = levels[1] != 0.0 || controls.fm21 != 0.0 || controls.fm_filter != 0.0;
        let mm_fed =
            mm_mix != [0.0; 2] || nm != 0.0 || controls.brute != 0.0 || fed_resonance >= 0.5;
        let mm_on = mm_fed || self.filter_idle[0] < FILTER_HANG;
        let ld_fed = ld_mix != [0.0; 2]
            || nl != 0.0
            || controls.brute != 0.0
            || ld_resonance >= 0.5
            || (mm_on && controls.route < 1.0);
        let ld_on = ld_fed || self.filter_idle[1] < FILTER_HANG;
        for frame in &mut frames[..oversampling] {
            let step = if controls.fm21 == 0.0 {
                dt[0]
            } else {
                (dt[0] * f64::from(exp2_fast(controls.fm21 * self.previous_osc_two))).min(0.45)
            };
            let (one, wrap) = if osc_one {
                self.oscs[0].tick_twin(step, duty[0], shapes[0], None)
            } else {
                (0.0, None)
            };
            let two = if osc_two {
                self.oscs[1]
                    .tick_twin(
                        dt[1],
                        duty[1],
                        shapes[1],
                        if controls.sync { wrap } else { None },
                    )
                    .0
            } else {
                0.0
            };
            let [one, two] = std::array::from_fn(|i| {
                let wave = [one, two][i];
                if metal[i] == 0.0 {
                    self.fold_x[i] = f64::from(wave);
                    return wave;
                }
                let a = std::f32::consts::FRAC_PI_2 * (1.0 + 3.0 * metal[i]);
                let integral = (1.0 - (a * wave).cos()) / a;
                let difference = f64::from(wave) - self.fold_x[i];
                let folded = if difference.abs() > 1e-5 {
                    (f64::from(integral - self.fold_y[i]) / difference) as f32
                } else {
                    (a * 0.5 * (wave + self.fold_x[i] as f32)).sin()
                };
                self.fold_x[i] = f64::from(wave);
                self.fold_y[i] = integral;
                wave + metal[i] * (folded - wave)
            });
            self.previous_osc_two = two;
            let white = self.noise_rng.bipolar();
            self.noise_lp += noise_coeff * (white - self.noise_lp);
            let noise = self.noise_lp * noise_gain;
            let feedback = 1.5 * self.feedback;
            let floor = controls.brute * 0.9 * (feedback / (1.0 + feedback.abs())) + 1e-5 * white;
            let mut mm = 0.0;
            if mm_on {
                let input = mm_mix[0] * one + mm_mix[1] * two + nm * noise + floor;
                let g = if controls.fm_filter == 0.0 {
                    mm_g
                } else {
                    mm_prewarp(mm_oct + controls.fm_filter * two)
                };
                mm = self.mm.tick(input, g, mm_resonance, mm_mode);
                if mm_fed || mm.abs() > 1e-4 {
                    self.filter_idle[0] = 0;
                } else {
                    self.filter_idle[0] += 1;
                    if self.filter_idle[0] >= FILTER_HANG {
                        self.mm = Multimode::default();
                    }
                }
            }
            let mut ladder = 0.0;
            if ld_on {
                let input = ld_mix[0] * one
                    + ld_mix[1] * two
                    + nl * noise
                    + floor
                    + (1.0 - controls.route) * mm;
                ladder = self
                    .ladder
                    .tick(input, ld_f, ld_fb, ld_resonance, controls.ladder_12);
                if ld_fed || ladder.abs() > 1e-4 {
                    self.filter_idle[1] = 0;
                } else {
                    self.filter_idle[1] += 1;
                    if self.filter_idle[1] >= FILTER_HANG {
                        self.ladder = Ladder::default();
                    }
                }
            }
            let mut output = ladder + controls.route * mm;
            self.feedback = output;
            if controls.drive > 0.0 {
                output = self.drive.tick(output, controls.drive);
            }
            if output.is_finite() {
                *frame = pan.map(|gain| output * amp * gain);
            } else {
                self.mm = Multimode::default();
                self.ladder = Ladder::default();
                self.drive = Drive::default();
                self.feedback = 0.0;
            }
        }
        frames
    }
}

trait TwinOscillator {
    fn wake_twin(&mut self, offset: f32);
    fn tick_twin(
        &mut self,
        step: f64,
        duty: f32,
        shape: Shape,
        sync: Option<f32>,
    ) -> (f32, Option<f32>);
}

impl TwinOscillator for Oscillator {
    fn wake_twin(&mut self, offset: f32) {
        self.phase = (self.phase + f64::from(offset)).fract();
        self.high = true;
        self.residual = Default::default();
    }

    fn tick_twin(
        &mut self,
        step: f64,
        duty: f32,
        shape: Shape,
        sync: Option<f32>,
    ) -> (f32, Option<f32>) {
        let smooth = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        let pulse = shape.pulse * (smooth((duty - 0.02) / 0.03) * smooth((0.98 - duty) / 0.03));
        let inverse = (1.0 / step) as f32;
        let slope = 8.0 * step as f32 * shape.triangle;
        let triangle = |phase: f32| {
            if phase < 0.5 {
                4.0 * phase - 1.0
            } else {
                3.0 - 4.0 * phase
            }
        };
        let (before, wrap) = if let Some(distance) = sync {
            let before = self.phase;
            self.advance(
                step * f64::from(1.0 - distance),
                distance,
                inverse,
                duty,
                shape.saw,
                pulse,
            );
            let at_reset = self.phase as f32;
            if slope != 0.0 && before < 0.5 && at_reset >= 0.5 {
                self.residual
                    .band_limit_corner(distance + (at_reset - 0.5) * inverse, -slope);
            }
            self.residual
                .band_limit_edge(distance, -2.0 * at_reset * shape.saw);
            if !self.high && duty > 0.0 {
                self.residual.band_limit_edge(distance, 2.0 * pulse);
            }
            self.high = duty > 0.0;
            if slope != 0.0 {
                self.residual
                    .band_limit_edge(distance, (-1.0 - triangle(at_reset)) * shape.triangle);
                if at_reset >= 0.5 {
                    self.residual.band_limit_corner(distance, slope);
                }
            }
            self.phase = 0.0;
            self.advance(
                step * f64::from(distance),
                0.0,
                inverse,
                duty,
                shape.saw,
                pulse,
            );
            (0.0, None)
        } else {
            let before = self.phase;
            let wrap = self.advance(step, 0.0, inverse, duty, shape.saw, pulse);
            (before, wrap)
        };
        let phase = self.phase as f32;
        if slope != 0.0 {
            if let Some(distance) = wrap {
                if before < 0.5 {
                    self.residual
                        .band_limit_corner((0.5 + phase) * inverse, -slope);
                }
                self.residual.band_limit_corner(distance, slope);
                if phase >= 0.5 {
                    self.residual
                        .band_limit_corner((phase - 0.5) * inverse, -slope);
                }
            } else if before < 0.5 && phase >= 0.5 {
                self.residual
                    .band_limit_corner((phase - 0.5) * inverse, -slope);
            }
        }
        let comparator = if self.high { 1.0 } else { -1.0 };
        let naive = shape.saw * (2.0 * phase - 1.0)
            + shape.triangle * triangle(phase)
            + pulse * (comparator - (2.0 * duty - 1.0));
        (self.residual.tick(naive), wrap)
    }
}
