// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota devices/src/effects/shutter/Shutter.cpp and Shutter.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f32::consts::SQRT_2;
use std::f64::consts::PI;

use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor};

use super::{exp_map, parameter_index, parameters, steps};

const STEP_ONE: usize = 28;
const VIEW: usize = STEP_ONE + 32;
const DEFAULTS: [f32; VIEW + 1] = [
    0.457, 0.125, 0.175, 0.588, 0.63, 0.0, 0.5, 0.0, 0.301, 0.548, 0.0, 0.5, 0.0, 1.0, 0.0, 1.0,
    0.0, 0.5, 1.0, 1.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.5, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0,
    0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0,
    1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0,
];
const NAMES: [&str; STEP_ONE] = [
    "Threshold",
    "Return",
    "Attack",
    "Hold",
    "Release",
    "Floor",
    "Lookahead",
    "Flip",
    "Det HP",
    "Det LP",
    "Listen",
    "Shape",
    "Retrigger",
    "Det Filter",
    "Peak Hold",
    "External Key",
    "Pattern Target",
    "Pattern Rate",
    "Pattern Depth",
    "Pattern Sync",
    "Pattern Smooth",
    "Pattern Swing",
    "Pattern Steps",
    "Pattern Levels",
    "Pattern Retrig",
    "Pattern Gated",
    "Pattern Complexity",
    "Pattern Out",
];

pub(super) fn prepare(
    state: &DeviceState<'_>,
    rate: f64,
) -> Result<Box<dyn Processor>, EffectError> {
    let params = parameters(state, DEFAULTS)?;
    if params[24] >= 0.5 && steps(params[16], 2) != 0 {
        return Err(EffectError::Unsupported(
            "Shutter MIDI pattern retrigger".into(),
        ));
    }
    let mut delay = Vec::new();
    let delay_len = (rate * 0.006).round() as usize + 2;
    delay
        .try_reserve_exact(delay_len)
        .map_err(|_| EffectError::Invalid("Shutter delay buffer too large".into()))?;
    delay.resize(delay_len, [0.0; 2]);
    Ok(Box::new(Shutter {
        params,
        rate,
        delay,
        write: 0,
        quiet: 0,
        reduction: 0.0,
        gate: Gate::default(),
        filter_state: [[0.0; 2]; 2],
        pattern: Pattern::default(),
    }))
}

struct Shutter {
    params: [f32; VIEW + 1],
    rate: f64,
    delay: Vec<Frame>,
    write: usize,
    quiet: usize,
    reduction: f32,
    gate: Gate,
    filter_state: [[f32; 2]; 2],
    pattern: Pattern,
}

struct Gate {
    detector: f32,
    envelope: f32,
    hold: usize,
    open: bool,
    armed: bool,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            detector: 0.0,
            envelope: 0.0,
            hold: 0,
            open: false,
            armed: true,
        }
    }
}

struct Pattern {
    phase: f64,
    value: f32,
    next_beat: Option<f64>,
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            phase: 0.0,
            value: 1.0,
            next_beat: None,
        }
    }
}

struct Filter {
    a1: f32,
    a2: f32,
    a3: f32,
}

impl Filter {
    fn new(hz: f64, rate: f64) -> Self {
        let g = (PI * hz.min(rate * 0.45).max(5.0_f64.min(rate * 0.45)) / rate).tan() as f32;
        let a1 = 1.0 / (1.0 + g * (g + SQRT_2));
        let a2 = g * a1;
        Self { a1, a2, a3: g * a2 }
    }

    fn process(&self, input: f32, [ic1, ic2]: &mut [f32; 2], high: bool) -> f32 {
        let v3 = input - *ic2;
        let v1 = self.a1 * *ic1 + self.a2 * v3;
        let v2 = *ic2 + self.a2 * *ic1 + self.a3 * v3;
        *ic1 = 2.0 * v1 - *ic1;
        *ic2 = 2.0 * v2 - *ic2;
        if high { input - SQRT_2 * v1 - v2 } else { v2 }
    }
}

impl Shutter {
    fn lookahead(&self) -> usize {
        ([0.0, 0.001, 0.005][steps(self.params[6], 2)] * self.rate).round() as usize
    }
}

impl Processor for Shutter {
    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        self.reduction = 0.0;
        let p = &self.params;
        let threshold_db = -70.0 + p[0] * 70.0;
        let threshold = db_gain(threshold_db);
        let hysteresis = db_gain(threshold_db - p[1] * 24.0);
        let attack = exp_map(p[2], 0.01, 100.0) as f32;
        let hold = exp_map(p[3], 0.1, 500.0) as f32;
        let release = exp_map(p[4], 1.0, 2000.0) as f32;
        let floor = if p[5] <= 0.001 {
            0.0
        } else {
            db_gain(-70.0 + p[5] * 70.0)
        };
        let lookahead = self.lookahead();
        let flip = p[7] >= 0.5;
        let listen = p[10] >= 0.5;
        let shape = steps(p[11], 2);
        let trigger = p[12] >= 0.5;
        let filtered = p[13] >= 0.5;
        let detector_attack = pole(0.05, self.rate);
        let detector_release = pole(if p[14] >= 0.5 { 40.0 } else { 3.0 }, self.rate);
        let envelope_attack = pole(attack, self.rate);
        let envelope_release = pole(release, self.rate);
        let attack_step = (1.0 / (f64::from(attack) * 0.001 * self.rate).max(1.0)) as f32;
        let release_step = (1.0 / (f64::from(release) * 0.001 * self.rate).max(1.0)) as f32;
        let hold = (f64::from(hold) * 0.001 * self.rate).round() as usize;
        let hp = Filter::new(exp_map(p[8], 20.0, 2000.0), self.rate);
        let lp = Filter::new(exp_map(p[9], 200.0, 20000.0), self.rate);

        let sidechain = context
            .sidechain
            .filter(|key| p[15] >= 0.5 && key.frames.len() >= frames.len());
        let sidechain_gain = sidechain.map_or(1.0, |key| db_gain(key.gain_db));

        let pattern_target = steps(p[16], 2);
        let pattern = pattern_target != 0;
        let pattern_rate = steps(p[17], 4);
        let depth = p[18];
        let locked = p[19] >= 0.5;
        let smooth = p[20] * 0.5;
        let swing = p[21] * 0.75 * 0.5;
        let step_count = [8, 16, 32][steps(p[22], 2)];
        let levels = [4.0, 8.0, 16.0][steps(p[23], 2)];
        let gated = p[25] >= 0.5;
        let mut step_values = [0.0; 32];
        for (i, step) in step_values[..step_count].iter_mut().enumerate() {
            *step = (p[STEP_ONE + i] * levels).round() / levels;
        }
        let bar = if context.beats_per_bar.is_finite() && context.beats_per_bar > 0.0 {
            context.beats_per_bar
        } else {
            4.0
        };
        let beats = [1.0, 2.0, bar, 2.0 * bar, 4.0 * bar][pattern_rate];
        let spb = self.rate * 60.0 / context.bpm.max(1.0);
        let phase_increment = [4.0, 2.0, 1.0, 0.5, 0.25][pattern_rate] / self.rate;
        let pattern_pole = pole(1.0, self.rate);
        if pattern
            && !locked
            && self
                .pattern
                .next_beat
                .is_none_or(|beat| (context.beat - beat).abs() * spb > 2.0)
        {
            let cycles = (context.beat * spb - lookahead as f64) * phase_increment;
            self.pattern.phase = cycles - cycles.floor();
        }
        self.pattern.next_beat = Some(context.beat + frames.len() as f64 / spb);
        let output_beat = context.beat - lookahead as f64 / spb;

        let quiet_limit = 16_384 + self.delay.len();
        let silent =
            is_silent(frames) && sidechain.is_none_or(|key| is_silent(&key.frames[..frames.len()]));
        if silent && self.quiet > quiet_limit {
            if pattern {
                if locked {
                    let cycles =
                        (output_beat + frames.len().saturating_sub(1) as f64 / spb) / beats;
                    self.pattern.phase = cycles - cycles.floor();
                } else {
                    self.pattern.phase += phase_increment * frames.len() as f64;
                    self.pattern.phase -= self.pattern.phase.floor();
                }
            }
            self.gate.detector *= f64::from(detector_release).powf(frames.len() as f64) as f32;
            self.gate.envelope = if shape == 1 {
                self.gate.envelope * f64::from(envelope_release).powf(frames.len() as f64) as f32
            } else {
                (self.gate.envelope - release_step * frames.len() as f32).max(0.0)
            };
            return;
        }

        let mut peak = 0.0_f32;
        for (i, frame) in frames.iter_mut().enumerate() {
            if pattern {
                if locked {
                    let cycles = (output_beat + i as f64 / spb) / beats;
                    self.pattern.phase = cycles - cycles.floor();
                }
                let value = pattern_value(
                    &step_values[..step_count],
                    (self.pattern.phase * step_count as f64) as f32,
                    smooth,
                    swing,
                );
                self.pattern.value = value + pattern_pole * (self.pattern.value - value);
                if !locked {
                    self.pattern.phase += phase_increment;
                    self.pattern.phase -= self.pattern.phase.floor();
                }
            }
            let mut key = sidechain.map_or(0.5 * (frame[0] + frame[1]), |key| {
                0.5 * (key.frames[i][0] * sidechain_gain + key.frames[i][1] * sidechain_gain)
            });
            if filtered {
                key = hp.process(key, &mut self.filter_state[0], true);
                key = lp.process(key, &mut self.filter_state[1], false);
            }
            let detector = key.abs();
            let gate = &mut self.gate;
            let detector_pole = if detector > gate.detector {
                detector_attack
            } else {
                detector_release
            };
            gate.detector = detector + detector_pole * (gate.detector - detector);
            let above = gate.detector > threshold;
            let below = gate.detector < hysteresis;
            if trigger {
                if above && gate.armed {
                    gate.open = true;
                    gate.hold = hold;
                    gate.armed = false;
                }
                if below {
                    gate.armed = true;
                }
                if gate.open {
                    gate.open = gate.hold > 0;
                    gate.hold = gate.hold.saturating_sub(1);
                }
            } else {
                gate.armed = true;
                if above {
                    gate.open = true;
                    gate.hold = hold;
                } else if below {
                    gate.open &= gate.hold > 0;
                    gate.hold = gate.hold.saturating_sub(1);
                }
            }
            let target = if gate.open { 1.0 } else { 0.0 };
            let opening = target > gate.envelope;
            gate.envelope = if shape == 1 {
                target
                    + if opening {
                        envelope_attack
                    } else {
                        envelope_release
                    } * (gate.envelope - target)
            } else if opening {
                (gate.envelope + attack_step).min(target)
            } else {
                (gate.envelope - release_step).max(target)
            };
            let envelope = if shape == 2 {
                let closed = 1.0 - gate.envelope;
                1.0 - closed * closed * closed
            } else {
                gate.envelope
            };
            let mut gain = if flip {
                1.0 - (1.0 - floor) * envelope
            } else {
                floor + (1.0 - floor) * envelope
            };
            if pattern_target == 1 {
                let pattern_gain = 1.0 - depth * (1.0 - self.pattern.value);
                gain = if gated {
                    gain * pattern_gain
                } else {
                    pattern_gain
                };
            }

            if gain < 0.999 {
                self.reduction = self.reduction.max(-20.0 * gain.max(1e-5).log10());
            }
            self.delay[self.write] = *frame;
            let read = (self.write + self.delay.len() - lookahead) % self.delay.len();
            self.write = (self.write + 1) % self.delay.len();
            *frame = if listen {
                [key; 2]
            } else {
                self.delay[read].map(|sample| sample * gain)
            };
            peak = peak.max(frame[0].abs()).max(frame[1].abs());
        }
        if silent
            && peak <= 1.0e-5
            && !self.gate.open
            && self.gate.envelope <= 1.0e-4
            && self.gate.detector <= hysteresis
        {
            self.quiet = self.quiet.saturating_add(frames.len()).min(quiet_limit + 1);
        } else {
            self.quiet = 0;
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::GainOnly)
    }

    fn observed_gain(&self) -> f32 {
        self.reduction
    }

    fn reset(&mut self) {
        self.reduction = 0.0;
        self.delay.fill([0.0; 2]);
        self.write = 0;
        self.quiet = 0;
        self.gate = Gate::default();
        self.filter_state = [[0.0; 2]; 2];
        self.pattern = Pattern::default();
    }

    fn latency_frames(&self) -> usize {
        self.lookahead()
    }

    fn tail_frames(&self) -> u64 {
        self.delay.len() as u64
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        if key.eq_ignore_ascii_case("View") {
            return Some(VIEW as u32);
        }
        if let Some(step) = key
            .strip_prefix("Step ")
            .or_else(|| key.strip_prefix("step "))
            && let Ok(step) = step.parse::<u32>()
            && (1..=32).contains(&step)
        {
            return Some(STEP_ONE as u32 + step - 1);
        }
        parameter_index(&NAMES, key)
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count()
            && !matches!(index, 24 | 27)
            && (index != 16 || self.params[24] < 0.5)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if self.supports_parameter(index) {
            self.params[index as usize] = value.clamp(0.0, 1.0);
            self.quiet = 0;
        }
    }
}

fn is_silent(frames: &[Frame]) -> bool {
    frames.iter().flatten().all(|sample| sample.abs() <= 1.0e-5)
}

fn pole(ms: f32, rate: f64) -> f32 {
    (-1.0 / (f64::from(ms.max(0.01)) * 0.001 * rate)).exp() as f32
}

fn db_gain(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

fn pattern_value(values: &[f32], position: f32, smooth: f32, swing: f32) -> f32 {
    let mut index = (position as usize).min(values.len() - 1);
    let mut elapsed = position - index as f32;
    if index % 2 == 1 {
        if elapsed < swing {
            index -= 1;
            elapsed += 1.0;
        } else {
            elapsed -= swing;
        }
    }
    let current = values[index];
    if smooth <= 1.0e-4 || elapsed >= smooth {
        return current;
    }
    let previous = values[(index + values.len() - 1) % values.len()];
    previous + (current - previous) * (elapsed / smooth)
}
