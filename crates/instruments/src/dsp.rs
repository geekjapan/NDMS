// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::f64::consts::PI;

use ndms_midi::ExpressionDimension;

pub const VOICES: usize = 16;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Key {
    pub id: u64,
    pub pitch: u8,
    pub channel: u8,
}

pub struct Held<const N: usize = VOICES> {
    keys: [Key; N],
    count: usize,
}

impl<const N: usize> Default for Held<N> {
    fn default() -> Self {
        Self {
            keys: [Key::default(); N],
            count: 0,
        }
    }
}

impl<const N: usize> Held<N> {
    pub fn push(&mut self, key: Key, replace_oldest: bool) {
        self.remove(key);
        if self.count == N && replace_oldest {
            self.keys.copy_within(1.., 0);
            self.count -= 1;
        }
        if self.count < N {
            self.keys[self.count] = key;
            self.count += 1;
        }
    }

    pub fn remove(&mut self, key: Key) -> bool {
        if let Some(index) = self.keys[..self.count].iter().position(|&held| held == key) {
            self.keys.copy_within(index + 1..self.count, index);
            self.count -= 1;
            return true;
        }
        false
    }

    pub fn contains(&self, key: Key) -> bool {
        self.keys[..self.count].contains(&key)
    }

    pub fn last(&self) -> Option<Key> {
        self.count.checked_sub(1).map(|index| self.keys[index])
    }

    pub fn keys(&self) -> &[Key] {
        &self.keys[..self.count]
    }
}

pub fn voice_slot<T>(voices: &[T], envelope: impl Fn(&T) -> Envelope) -> usize {
    let mut quietest = 0;
    for (index, voice) in voices.iter().enumerate() {
        let env = envelope(voice);
        if env.stage == Stage::Off {
            return index;
        }
        if env.level < envelope(&voices[quietest]).level {
            quietest = index;
        }
    }
    quietest
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    Attack,
    Decay,
    Sustain,
    Release,
    #[default]
    Off,
}

#[derive(Clone, Copy, Default)]
pub struct Envelope {
    pub stage: Stage,
    pub level: f32,
    previous: Stage,
    progress: f32,
    from: f32,
}

impl Envelope {
    pub fn start(&mut self) {
        self.stage = Stage::Attack;
        self.restart_shape();
    }

    pub(crate) fn restart_shape(&mut self) {
        self.previous = Stage::Off;
    }

    pub fn release(&mut self) {
        if self.stage != Stage::Off {
            self.stage = Stage::Release;
        }
    }

    pub fn playing(self) -> bool {
        !matches!(self.stage, Stage::Off | Stage::Release)
    }

    pub(crate) fn stage_progress(self, sustain: f32) -> f32 {
        let level = self.level;
        let progress = match self.stage {
            Stage::Attack => level,
            Stage::Decay if sustain < 1.0 => (1.0 - level) / (1.0 - sustain),
            Stage::Release => {
                if self.previous == Stage::Release && self.from > 0.0 {
                    1.0 - level / self.from
                } else {
                    1.0 - level
                }
            }
            Stage::Off => 0.0,
            _ => 1.0,
        };
        progress.clamp(0.0, 1.0)
    }

    pub fn tick(&mut self, params: &Adsr) {
        self.advance::<false>(params);
    }

    pub(crate) fn tick_tracked(&mut self, params: &Adsr) {
        self.advance::<true>(params);
    }

    pub(crate) fn trace(&mut self, sustain: f32) -> [f32; 2] {
        if self.stage == Stage::Off {
            return [4.0, 0.0];
        }
        if self.stage != self.previous {
            // Nota samples the origin at the first publication of an all-straight stage.
            self.previous = self.stage;
            self.from = self.level;
            self.progress = -1.0;
        }
        let progress = if self.progress >= 0.0 {
            self.progress
        } else {
            let (done, span) = match self.stage {
                Stage::Attack => (self.level - self.from, 1.0 - self.from),
                Stage::Decay => (self.from - self.level, self.from - sustain),
                Stage::Release => (self.from - self.level, self.from),
                Stage::Sustain | Stage::Off => return [self.stage as u8 as f32, 0.0],
            };
            if span > 1e-6 {
                (done / span).clamp(0.0, 1.0)
            } else {
                1.0
            }
        };
        [self.stage as u8 as f32, progress]
    }

    pub(crate) fn rc_trace(&mut self, sustain: f32) -> [f32; 2] {
        if self.stage != Stage::Sustain
            && !(self.stage == Stage::Decay && (self.level - sustain).abs() < 1e-3)
        {
            return self.trace(sustain);
        }
        // The RC decay keeps approaching sustain. Preserve its origin when the dot reaches Held.
        if !matches!(self.previous, Stage::Decay | Stage::Sustain) {
            self.from = self.level;
        }
        self.previous = Stage::Sustain;
        self.progress = -1.;
        let span = self.from - sustain;
        let progress = if span > 1e-6 {
            ((self.from - self.level) / span).clamp(0., 1.)
        } else {
            1.
        };
        [2., progress]
    }

    fn advance<const TRACK: bool>(&mut self, params: &Adsr) {
        let (target, rate, bend, next) = match self.stage {
            Stage::Attack => (1.0, params.attack, params.bends[0], Stage::Decay),
            Stage::Decay => (
                params.sustain,
                -params.decay,
                params.bends[1],
                Stage::Sustain,
            ),
            Stage::Release => (0.0, -params.release, params.bends[2], Stage::Off),
            Stage::Off | Stage::Sustain => return,
        };
        if bend == 0.0 {
            if TRACK && self.stage != self.previous && params.bends != [0.0; 3] {
                self.previous = self.stage;
                self.from = self.level;
            }
            if TRACK {
                // A bend reintroduced after a straight span starts at the current level.
                self.progress = -1.0;
            }
            self.level += rate;
            if (rate > 0.0 && self.level >= target) || (rate < 0.0 && self.level <= target) {
                self.level = target;
                self.stage = next;
            }
        } else {
            if self.stage != self.previous || (TRACK && self.progress < 0.0) {
                self.previous = self.stage;
                self.progress = 0.0;
                self.from = self.level;
            }
            let distance = if rate > 0.0 {
                target - self.from
            } else {
                self.from - target
            };
            if distance > 1e-6 {
                self.progress += rate.abs() / distance;
                if self.progress < 1.0 {
                    let exponent = 1.0 + 4.0 * bend.abs();
                    let progress = if bend > 0.0 {
                        1.0 - (1.0 - self.progress).powf(exponent)
                    } else {
                        self.progress.powf(exponent)
                    };
                    self.level = if self.stage == Stage::Release {
                        // Match EnvShape.h's rounding before the signal modulates other operators.
                        self.from * (1.0 - progress)
                    } else {
                        self.from + (target - self.from) * progress
                    };
                    return;
                }
            }
            self.level = target;
            self.stage = next;
        }
    }
}

pub struct Adsr {
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    pub bends: [f32; 3],
}

impl Adsr {
    pub fn set_subtractive(&mut self, stage: usize, value: f32, sample_rate: f64) {
        match stage {
            0 => self.attack = rate(value, 0.001, 2.0, sample_rate),
            1 => self.decay = rate(value, 0.002, 4.0, sample_rate),
            2 => self.sustain = value,
            3 => self.release = rate(value, 0.002, 5.0, sample_rate),
            4 | 5 => self.bends[stage - 3] = ((value - 0.5) * 2.0 + self.bends[0]).clamp(-1.0, 1.0),
            _ => {}
        }
    }

    pub fn set_sample_stage(&mut self, stage: usize, value: f32, sr: f64) {
        match stage {
            0 => self.attack = rate(value, 0.0005, 4., sr),
            1 => self.decay = rate(value, 0.002, 6., sr),
            2 => self.sustain = value,
            3 => self.release = rate(value, 0.002, 6., sr),
            4 | 5 => self.set_subtractive(stage, value, sr),
            _ => {}
        }
    }
    pub fn tail_frames(&self) -> u64 {
        release_frames(self.release)
    }
}

/// Only a straight release discards the progress of a tracked envelope.
/// The adjacent exponential switch moves the straight point from 0.5 to 0.2.
pub(crate) fn can_restart_release(
    index: usize,
    bounds: &crate::AutomationBounds,
    curve: usize,
    [saved_curve, saved_exp]: [f32; 2],
) -> bool {
    if index != curve && index != curve + 1 {
        return false;
    }
    let [lo, hi] = bounds.get(&curve).copied().unwrap_or([saved_curve; 2]);
    let [a, b] = bounds.get(&(curve + 1)).copied().unwrap_or([saved_exp; 2]);
    if index == curve && lo == hi || index != curve && (a >= 0.5) == (b >= 0.5) {
        return false;
    }
    [a, b].into_iter().any(|exp| {
        let offset = if exp >= 0.5 { 0.6 } else { 0. };
        let bend = |v: f32| (v - 0.5) * 2. + offset;
        bend(lo) <= 0. && bend(hi) >= 0.
    })
}

pub(crate) fn release_frames(release: f32) -> u64 {
    // Near a level of 1, rounding a subtraction can lose half of one f32 step.
    let minimum_step = (f64::from(release) - f64::from(f32::EPSILON) * 0.25).max(0.0);
    ((1.0 / minimum_step).ceil() as u64).saturating_add(1)
}

pub fn exp_map(value: f32, lo: f64, hi: f64) -> f64 {
    lo * (hi / lo).powf(f64::from(value))
}

pub fn rate(value: f32, lo: f64, hi: f64, sample_rate: f64) -> f32 {
    (1.0 / (exp_map(value, lo, hi) * sample_rate)) as f32
}

pub fn steps(value: f32, max: f32) -> usize {
    (value * max).round() as usize
}

pub fn pitch_ratio(semitones: f64) -> f64 {
    2.0_f64.powf(semitones / 12.0)
}

pub fn expression_coeff(sample_rate: f64) -> f32 {
    (1.0 - (-1.0 / (0.003 * sample_rate)).exp()) as f32
}

#[derive(Clone, Copy)]
pub struct Expression {
    target: [f32; 3],
    current: [f32; 3],
    fresh: bool,
}

impl Default for Expression {
    fn default() -> Self {
        Self::new([0.0; 3])
    }
}

impl Expression {
    pub fn new(global: [f32; 3]) -> Self {
        let target = [0.0, 0.0, 0.5];
        let current = std::array::from_fn(|index| target[index] + global[index]);
        Self {
            target,
            current,
            fresh: true,
        }
    }

    pub fn set(&mut self, dim: ExpressionDimension, value: f32, global: [f32; 3]) {
        let index = match dim {
            ExpressionDimension::Pitch => 0,
            ExpressionDimension::Pressure => 1,
            ExpressionDimension::Timbre => 2,
        };
        if value.is_finite() {
            let value = if index == 0 {
                value.clamp(-128.0, 128.0)
            } else {
                value.clamp(0.0, 1.0)
            };
            self.target[index] = value;
            if self.fresh {
                self.current[index] = value + global[index];
            }
        }
    }

    pub fn tick(&mut self, global: [f32; 3], coeff: f32) {
        self.fresh = false;
        for (i, add) in global.into_iter().enumerate() {
            self.current[i] += (self.target[i] + add - self.current[i]) * coeff;
        }
    }

    // A tick can still change negative zero to positive zero.
    pub fn is_settled(&self, global: [f32; 3]) -> bool {
        self.current
            .into_iter()
            .zip(self.target.into_iter().zip(global))
            .all(|(current, (target, add))| {
                current.to_bits() != (-0.0_f32).to_bits() && current == target + add
            })
    }

    pub fn bend(self) -> f64 {
        self.current[0].into()
    }

    pub fn pressure(self) -> f32 {
        self.current[1].clamp(0.0, 1.0)
    }

    pub fn slide(self) -> f32 {
        self.current[2].clamp(0.0, 1.0) * 2.0 - 1.0
    }
}

pub fn wheel(value: u16) -> f32 {
    ((f32::from(value) - 8192.0) / 8192.0).clamp(-1.0, 1.0)
}

pub fn velocity(value: u8) -> f32 {
    f32::from(value.min(127)) / 127.0
}

#[derive(Clone, Copy, Default)]
pub struct FilterState {
    one: f64,
    two: f64,
}

#[derive(Clone, Copy, Default)]
pub struct FilterCoefficients {
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
}

impl FilterCoefficients {
    pub fn new(hz: f64, sample_rate: f64, k: f64) -> Self {
        let g = (PI * hz.min(sample_rate * 0.49) / sample_rate).tan();
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Self {
            a1,
            a2,
            a3: g * a2,
            k,
        }
    }

    pub fn tick(self, filter: &mut FilterState, sample: f64, mode: usize) -> f64 {
        let v3 = sample - filter.two;
        let v1 = self.a1 * filter.one + self.a2 * v3;
        let v2 = filter.two + self.a2 * filter.one + self.a3 * v3;
        filter.one = 2.0 * v1 - filter.one;
        filter.two = 2.0 * v2 - filter.two;
        match mode {
            2 => sample - self.k * v1 - v2,
            3 => v1,
            4 => sample - self.k * v1,
            _ => v2,
        }
    }
}

#[derive(Default)]
pub struct Sustain {
    held: u16,
    released_keys: [Option<Key>; 32],
}

impl Sustain {
    pub fn pedal(&mut self, channel: u8, value: u8) {
        let mask = 1 << channel.min(15);
        if value >= 64 {
            self.held |= mask;
        } else {
            self.held &= !mask;
        }
    }

    pub fn defer(&mut self, key: Key) -> bool {
        if self.held == 0 {
            return false;
        }
        if self.released_keys.contains(&Some(key)) {
            return true;
        }
        if let Some(slot) = self.released_keys.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(key);
            return true;
        }
        false
    }

    pub fn take_for_pitch(&mut self, pitch: u8) -> Option<Key> {
        self.released_keys
            .iter_mut()
            .find(|slot| slot.is_some_and(|key| key.pitch == pitch))?
            .take()
    }

    pub fn forget(&mut self, key: Key) {
        if let Some(slot) = self
            .released_keys
            .iter_mut()
            .find(|slot| **slot == Some(key))
        {
            *slot = None;
        }
    }

    pub fn release_next(&mut self) -> Option<Key> {
        if self.held == 0 {
            self.released_keys
                .iter_mut()
                .find(|slot| slot.is_some())?
                .take()
        } else {
            None
        }
    }
}

pub fn subtractive_env(
    [attack, decay, sustain, release]: [f32; 4],
    [decay_curve, release_curve, exponential]: [f32; 3],
    sample_rate: f64,
) -> Adsr {
    let bend = if exponential >= 0.5 { 0.6 } else { 0.0 };
    Adsr {
        attack: rate(attack, 0.001, 2.0, sample_rate),
        decay: rate(decay, 0.002, 4.0, sample_rate),
        sustain,
        release: rate(release, 0.002, 5.0, sample_rate),
        bends: [
            bend,
            ((decay_curve - 0.5) * 2.0 + bend).clamp(-1.0, 1.0),
            ((release_curve - 0.5) * 2.0 + bend).clamp(-1.0, 1.0),
        ],
    }
}

pub fn glide(value: f32, sample_rate: f64) -> f64 {
    if value > 0.001 {
        1.0 - (-1.0 / (exp_map(value, 0.005, 0.6) * sample_rate)).exp()
    } else {
        1.0
    }
}

pub fn exp2_fast(value: f32) -> f32 {
    let value = value.clamp(-60.0, 60.0);
    let integer = value.floor();
    let f = value - integer;
    let polynomial = 1.0
        + f * (std::f32::consts::LN_2
            + f * (0.240_226_5
                + f * (0.05550411 + f * (0.00961813 + f * (0.00133336 + f * 0.00015404)))));
    polynomial * f32::from_bits(((integer as i32 + 127) as u32) << 23)
}

pub fn sin_phase_fast(value: f32) -> f32 {
    let phase = value - value.floor() - 0.5;
    let squared = phase * phase;
    -phase * (6.279744 + squared * (-41.136_84 + squared * (78.333_176 - 57.133_476 * squared)))
}

pub fn tanh_precise(value: f32) -> f32 {
    if value.abs() >= 4.2 {
        return value.signum();
    }
    let squared = value * value;
    let num = value * (135135.0 + squared * (17325.0 + squared * (378.0 + squared)));
    let den = 135135.0 + squared * (62370.0 + squared * (3150.0 + 28.0 * squared));
    num / den
}

pub fn poly_blep(t: f64, delay: f64) -> f64 {
    if delay <= 0.0 {
        return 0.0;
    }
    if t < delay {
        let x = t / delay;
        x + x - x * x - 1.0
    } else if t > 1.0 - delay {
        let x = (t - 1.0) / delay;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

pub fn phase_wrap(value: f64) -> f64 {
    if value >= 1.0 {
        value - value.floor()
    } else {
        value
    }
}

pub fn xorshift32(state: &mut u32) -> f32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    (*state & 0xff_ffff) as f32 / 16_777_216.0
}

pub fn note_frequency(pitch: u8) -> f64 {
    440.0 * pitch_ratio(f64::from(pitch) - 69.0)
}

#[test]
fn fast_sine_matches_nota_across_phase_wrap() {
    // FastMath.h at ea4778c2. Flux samples this approximation for drift and Motion.
    assert_eq!(
        [0.99, 0.0, 0.01].map(sin_phase_fast),
        [-0.06259209, -0.0006766319, 0.06259209]
    );
}
