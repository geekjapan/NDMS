// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota devices/src/effects/beat_repeat/BeatRepeat.cpp and BeatRepeat.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::PI;

use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor};

use super::{exp_map, parameter_index, parameters, steps};

const DEFAULTS: [f32; 21] = [
    0.6, 0.0, 0.4, 0.0, 1.0, 0.5, 0.5, 0.0, 0.5, 0.0, 0.0, 0.5, 0.5, 0.5, 1.0, 0.0, 0.0, 0.0, 0.5,
    0.0, 0.0,
];
const NAMES: [&str; 21] = [
    "Interval",
    "Offset",
    "Grid",
    "Variation",
    "Chance",
    "Gate",
    "Pitch",
    "Pitch Decay",
    "Volume",
    "Decay",
    "Filter On",
    "Filter Freq",
    "Filter Width",
    "Mode",
    "Mix",
    "Repeat",
    "Latch",
    "Triplet",
    "Filter Type",
    "Filter Narrow",
    "View",
];
const SEED: u32 = 0x2F6E10A3;

pub(super) fn prepare(
    state: &DeviceState<'_>,
    rate: f64,
) -> Result<Box<dyn Processor>, EffectError> {
    let params = parameters(state, DEFAULTS)?;
    let ring_len = (rate as usize * 6).next_power_of_two().max(32);
    let mut ring = Vec::new();
    ring.try_reserve_exact(ring_len)
        .map_err(|_| EffectError::Invalid("Beat Repeat capture buffer too large".into()))?;
    ring.resize(ring_len, [0.0; 2]);
    Ok(Box::new(BeatRepeat {
        params,
        rate,
        ring,
        write: 0,
        interval: None,
        meter_phase: 0.0,
        burst: None,
        manual: false,
        rng: SEED,
        crossfade: 0.0,
        gate_dry: 0.0,
        filter_state: [[0.0; 2]; 2],
    }))
}

struct BeatRepeat {
    params: [f32; 21],
    rate: f64,
    ring: Vec<Frame>,
    write: usize,
    interval: Option<f64>,
    meter_phase: f32,
    burst: Option<Burst>,
    manual: bool,
    rng: u32,
    crossfade: f32,
    gate_dry: f32,
    filter_state: [[f64; 2]; 2],
}

struct Burst {
    forced: bool,
    base: usize,
    slice: f64,
    gate: usize,
    elapsed: usize,
    pass: usize,
    phase: f64,
    speed: f64,
    gain: f64,
    filter: Option<RepeatFilter>,
}

struct RepeatFilter {
    mode: usize,
    g: f64,
    k: f64,
    a: f64,
}

impl BeatRepeat {
    fn random(&mut self) -> f32 {
        self.rng = self.rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.rng >> 8) as f32 / 16_777_216.0
    }

    fn start_burst(&mut self, interval: f64, spb: f64, forced: bool) {
        let grid = steps(self.params[2], 5);
        let triplet = grid >= 4 || self.params[17] >= 0.5;
        let grid = if grid >= 4 { grid - 3 } else { grid };
        let mut beats = [1.0, 0.5, 0.25, 0.125][grid] * if triplet { 2.0 / 3.0 } else { 1.0 };
        let variation = steps(self.params[3], 6) as i32;
        if variation > 0 {
            let displacement =
                (self.random() * (2 * variation + 1) as f32).floor() as i32 - variation;
            beats = (beats * 2.0_f64.powi(-displacement)).clamp(1.0 / 16.0, 2.0);
        }
        let slice = (beats * spb).clamp(16.0, (self.ring.len() - 5) as f64);
        let gate = (steps(self.params[5], 16) as f64 / 16.0 * interval * spb).max(slice) as usize;
        self.burst = Some(Burst {
            forced,
            base: self.write,
            slice,
            gate,
            elapsed: 0,
            pass: 1,
            phase: 0.0,
            speed: 1.0,
            gain: 1.0,
            filter: None,
        });
    }
}

impl Burst {
    fn advance_pass(&mut self, params: &[f32; 21], rate: f64) {
        self.pass += 1;
        let repeats = (self.pass - 2) as f64;
        let base = (f64::from(params[6]) - 0.5) * 24.0;
        let pitch = base - f64::from(params[7]) * 6.0 * repeats;
        self.speed = 2.0_f64.powf(pitch / 12.0);
        self.gain = (1.0 - f64::from(params[9]) * 0.55).powf((self.pass - 1) as f64);
        self.filter = (params[10] >= 0.5).then(|| {
            let mut octaves = 0.5 + f64::from(params[12]) * 3.0;
            let mut hz = exp_map(params[11], 50.0, 18000.0);
            if params[19] >= 0.5 {
                octaves *= 0.75_f64.powf(repeats);
                hz *= 2.0_f64.powf((pitch - base) / 12.0);
            }
            let width = 2.0_f64.powf(octaves.max(0.2));
            let mode = steps(params[18], 2);
            let q = width.sqrt() / (width - 1.0);
            let q = if mode == 1 { q } else { q.max(0.5) };
            let g = (PI * hz.clamp(20.0, 20000.0).min(rate * 0.45) / rate).tan();
            let k = 1.0 / q;
            RepeatFilter {
                mode,
                g,
                k,
                a: 1.0 / (1.0 + g * (g + k)),
            }
        });
    }
}

impl RepeatFilter {
    fn run(&self, input: f32, [ic1, ic2]: &mut [f64; 2]) -> f32 {
        let v3 = f64::from(input) - *ic2;
        let v1 = self.a * *ic1 + self.a * self.g * v3;
        let v2 = *ic2 + self.g * v1;
        *ic1 = 2.0 * v1 - *ic1;
        *ic2 = 2.0 * v2 - *ic2;
        match self.mode {
            0 => v2 as f32,
            1 => (self.k * v1) as f32,
            _ => (f64::from(input) - self.k * v1 - v2) as f32,
        }
    }
}

impl Processor for BeatRepeat {
    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let bar = if context.beats_per_bar.is_finite() && context.beats_per_bar > 0.0 {
            context.beats_per_bar
        } else {
            4.0
        };
        let interval = [0.5, 1.0, 2.0, bar, 2.0 * bar, 4.0 * bar][steps(self.params[0], 5)];
        let offset = (steps(self.params[1], 16) % 16) as f64 / 16.0 * interval;
        let chance = self.params[4];
        let mode = steps(self.params[13], 2);
        let mix = self.params[14];
        let hold = self.params[15] >= 0.5;
        let volume = 10.0_f32.powf((self.params[8] - 0.5) * 24.0 / 20.0);
        let crossfade_step = (1.0 / (0.003 * self.rate).max(1.0)) as f32;
        let fade = (0.0015 * self.rate).max(8.0);
        let spb = self.rate * 60.0 / context.bpm.max(1.0);
        let mask = self.ring.len() - 1;

        for (i, frame) in frames.iter_mut().enumerate() {
            self.ring[self.write] = *frame;
            let beat = context.beat + i as f64 / spb;
            let relative = (beat - offset) / interval;
            let index = relative.floor();
            if relative.is_finite() {
                self.meter_phase = (relative - index) as f32;
            }
            if self.interval.is_some_and(|previous| index > previous)
                && !hold
                && chance > 0.0
                && self.random() < chance
            {
                self.start_burst(interval, spb, false);
            }
            self.interval = Some(index);

            if std::mem::take(&mut self.manual) {
                self.start_burst(interval, spb, false);
            }

            if hold {
                if self.burst.is_none() {
                    self.start_burst(interval, spb, true);
                }
                if let Some(burst) = &mut self.burst {
                    burst.forced = true;
                }
            } else if self.burst.as_ref().is_some_and(|burst| burst.forced) {
                self.burst = None;
            }

            let mut wet = [0.0; 2];
            let mut repeating = false;
            if let Some(burst) = &mut self.burst {
                if burst.pass == 1 {
                    if burst.elapsed + 1 >= burst.slice as usize {
                        burst.advance_pass(&self.params, self.rate);
                    }
                } else {
                    repeating = true;
                    let position = burst.base as f64 + burst.phase;
                    let first = position as usize & mask;
                    let second = (first + 1) & mask;
                    let fraction = position.fract();
                    let edge = (burst.phase / fade)
                        .min((burst.slice - burst.phase) / fade)
                        .clamp(0.0, 1.0);
                    let gain = (burst.gain * edge) as f32 * volume;
                    for (channel, output) in wet.iter_mut().enumerate() {
                        let sample = (f64::from(self.ring[first][channel]) * (1.0 - fraction)
                            + f64::from(self.ring[second][channel]) * fraction)
                            as f32;
                        *output = burst.filter.as_ref().map_or(sample, |filter| {
                            filter.run(sample, &mut self.filter_state[channel])
                        }) * gain;
                    }
                    burst.phase += burst.speed;
                    if burst.phase >= burst.slice {
                        burst.phase -= burst.slice;
                        burst.advance_pass(&self.params, self.rate);
                    }
                }
                if !burst.forced {
                    burst.elapsed += 1;
                    if burst.elapsed >= burst.gate {
                        self.burst = None;
                    }
                } else if burst.pass == 1 {
                    burst.elapsed += 1;
                }
            }
            self.crossfade = fade_toward(self.crossfade, repeating, crossfade_step);
            let dry_gain = match mode {
                0 => 1.0,
                1 => 1.0 - self.crossfade,
                _ => {
                    let capturing = self.burst.as_ref().is_some_and(|burst| burst.pass == 1);
                    self.gate_dry = fade_toward(self.gate_dry, capturing, crossfade_step);
                    self.gate_dry
                }
            };
            for (dry, wet) in frame.iter_mut().zip(wet) {
                *dry = *dry * (1.0 - mix) + (*dry * dry_gain + wet) * mix;
            }
            self.write = (self.write + 1) & mask;
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::GainOnly)
    }

    fn observed_gain(&self) -> f32 {
        self.meter_phase
    }

    fn reset(&mut self) {
        self.ring.fill([0.0; 2]);
        self.write = 0;
        self.interval = None;
        self.meter_phase = 0.0;
        self.burst = None;
        self.manual = false;
        self.rng = SEED;
        self.crossfade = 0.0;
        self.gate_dry = 0.0;
        self.filter_state = [[0.0; 2]; 2];
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        match id {
            0 => {
                self.burst = None;
                self.crossfade = 0.0;
                self.filter_state = [[0.0; 2]; 2];
            }
            1 => self.manual = true,
            _ => return false,
        }
        true
    }

    fn tail_frames(&self) -> u64 {
        self.burst.as_ref().map_or(0, |burst| {
            if burst.forced {
                self.ring.len() as u64
            } else {
                (burst.gate - burst.elapsed) as u64
            }
        })
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
    }
}

fn fade_toward(value: f32, active: bool, step: f32) -> f32 {
    if active {
        (value + step).min(1.0)
    } else {
        (value - step).max(0.0)
    }
}
