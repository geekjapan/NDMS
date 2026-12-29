// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7,
// modules/devices/src/effects and DSP primitives.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod auto_gain;
pub(crate) use auto_gain::{WindowLoudness, live_text as level_text};
pub(crate) mod ceiling;
mod compressor;
mod dynamic_eq;

use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, Processor};

pub(crate) fn prepare(
    id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    if id == "dynamic-eq" {
        crate::eq::validate_annotations(state)?;
    } else {
        state.reject_bytes()?;
    }
    let rate = spec.sample_rate;
    match id {
        "compressor" => Ok(Box::new(compressor::Compressor::new(state, rate)?)),
        "ceiling" => Ok(Box::new(ceiling::Ceiling::new(state, rate)?)),
        "auto-gain" => Ok(Box::new(auto_gain::AutoGain::new(state, rate)?)),
        "dynamic-eq" => Ok(Box::new(dynamic_eq::DynamicEq::new(state, rate)?)),
        _ => Err(EffectError::Unsupported(id.into())),
    }
}

struct Param {
    name: &'static str,
    default: f32,
    min: f32,
    max: f32,
}

const fn param(name: &'static str, default: f32, min: f32, max: f32) -> Param {
    Param {
        name,
        default,
        min,
        max,
    }
}

impl Param {
    fn clamp(&self, value: f32) -> f32 {
        value.clamp(self.min, self.max)
    }
}

fn initial<const N: usize>(
    state: &DeviceState<'_>,
    specs: &[Param; N],
) -> Result<[f32; N], EffectError> {
    let defaults = std::array::from_fn(|index| specs[index].default);
    let mut values = state.parameters(defaults)?;
    for (value, spec) in values.iter_mut().zip(specs) {
        *value = spec.clamp(*value);
    }
    Ok(values)
}

fn parameter_index(specs: &[Param], key: &str) -> Option<u32> {
    specs
        .iter()
        .position(|spec| spec.name == key)
        .map(|index| index as u32)
}

fn retain(rate: f64, seconds: f64) -> f64 {
    (-1.0 / (rate * seconds)).exp()
}

fn follow(value: f32, target: f32, retain: f64) -> f32 {
    (retain * f64::from(value) + (1.0 - retain) * f64::from(target)) as f32
}

fn fast_gain(db: f32) -> f32 {
    fast_exp2(db * 0.166_096_4)
}

fn fast_exp2(x: f32) -> f32 {
    let x = x.clamp(-60.0, 60.0);
    let whole = x.floor();
    let f = x - whole;
    let p = 1.0
        + f * (std::f32::consts::LN_2
            + f * (0.240_226_5
                + f * (0.055_504_11 + f * (0.009_618_13 + f * (0.001_333_36 + f * 0.000_154_04)))));
    p * f32::from_bits(((whole as i32 + 127) as u32) << 23)
}

struct Delay {
    frames: Vec<Frame>,
    write: usize,
}

impl Delay {
    fn new(capacity: usize) -> Self {
        Self {
            frames: vec![[0.0; 2]; capacity],
            write: 0,
        }
    }

    fn reset(&mut self) {
        self.frames.fill([0.0; 2]);
        self.write = 0;
    }

    fn write_silence(&mut self, count: usize) {
        let len = self.frames.len();
        let count_to_clear = count.min(len);
        let first = count_to_clear.min(len - self.write);
        self.frames[self.write..self.write + first].fill([0.0; 2]);
        self.frames[..count_to_clear - first].fill([0.0; 2]);
        self.write = (self.write + count % len) % len;
    }

    fn tick(&mut self, frame: Frame, delay: usize) -> Frame {
        let len = self.frames.len();
        self.frames[self.write] = frame;
        let read = if self.write >= delay {
            self.write - delay
        } else {
            len - (delay - self.write)
        };
        let output = self.frames[read];
        self.write += 1;
        if self.write == len {
            self.write = 0;
        }
        output
    }
}

#[derive(Default)]
struct Ramp {
    value: Option<f32>,
    target: f32,
    increment: f32,
    remaining: usize,
}

impl Ramp {
    /// `frames` may outlast this call; the next call then continues the same ramp.
    fn begin(&mut self, target: f32, frames: usize) {
        if self.remaining != 0 && target == self.target {
            return;
        }
        let value = *self.value.get_or_insert(target);
        self.target = target;
        let delta = target - value;
        self.remaining = if delta.abs() <= 1e-6 * target.abs().max(1.0) {
            0
        } else {
            frames.min(crate::RAMP_FRAMES)
        };
        self.increment = if self.remaining != 0 {
            delta / self.remaining as f32
        } else {
            0.0
        };
    }

    fn advance(&mut self, frames: usize) {
        for _ in 0..frames.min(self.remaining) {
            self.tick();
        }
    }

    fn tick(&mut self) -> f32 {
        self.remaining = self.remaining.saturating_sub(1);
        let value = if self.remaining != 0 {
            self.value.unwrap_or(self.target) + self.increment
        } else {
            self.target
        };
        self.value = Some(value);
        value
    }
}

#[derive(Clone, Copy, Default)]
struct SvfState(f64, f64);

#[derive(Clone, Copy)]
struct Svf {
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
}

impl Svf {
    fn process(self, state: &mut SvfState, input: f64) -> (f64, f64, f64) {
        let v3 = input - state.1;
        let v1 = self.a1 * state.0 + self.a2 * v3;
        let v2 = state.1 + self.a2 * state.0 + self.a3 * v3;
        state.0 = 2.0 * v1 - state.0;
        state.1 = 2.0 * v2 - state.1;
        (v2, v1, input - self.k * v1 - v2)
    }
}

struct PeakWindow {
    entries: Vec<(u64, f32)>,
    head: usize,
    len: usize,
    sample: u64,
    maximum: bool,
}

impl PeakWindow {
    fn new(capacity: usize, maximum: bool) -> Self {
        Self {
            entries: vec![(0, 0.0); capacity],
            head: 0,
            len: 0,
            sample: 0,
            maximum,
        }
    }

    fn reset(&mut self) {
        self.head = 0;
        self.len = 0;
        self.sample = 0;
    }

    fn tick(&mut self, value: f32, width: usize) -> f32 {
        let capacity = self.entries.len();
        while self.len != 0 && self.sample - self.entries[self.head].0 >= width as u64 {
            self.head = (self.head + 1) % capacity;
            self.len -= 1;
        }
        while self.len != 0 {
            let back = self.entries[(self.head + self.len - 1) % capacity].1;
            if (self.maximum && back > value) || (!self.maximum && back < value) {
                break;
            }
            self.len -= 1;
        }
        self.entries[(self.head + self.len) % capacity] = (self.sample, value);
        self.len += 1;
        self.sample += 1;
        self.entries[self.head].1
    }
}

#[derive(Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
}

impl Biquad {
    fn tick(self, state: &mut [f32; 2], x: f32) -> f32 {
        let y = self.b[0] * x + state[0];
        state[0] = self.b[1] * x - self.a[0] * y + state[1];
        state[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}
