// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's effects/auto_gain/AutoGain.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::PI;

use super::{Biquad, Delay, Param, PeakWindow, initial, param, parameter_index, retain};
use crate::fast_math::db_to_linear;
use crate::idle::{SleepGate, replay};
use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor, db_gain};

const PARAMS: [Param; 11] = [
    param("Target", 0.611, 0.0, 1.0),
    param("Scale", 0.5, 0.0, 1.0),
    param("Auto", 1.0, 0.0, 1.0),
    param("Trim", 0.5, 0.0, 1.0),
    param("Response", 1.0, 0.0, 1.0),
    param("Window", 0.841, 0.0, 1.0),
    param("Max Gain", 0.5, 0.0, 1.0),
    param("Safe", 1.0, 0.0, 1.0),
    param("Ceiling", 0.833, 0.0, 1.0),
    param("Gain", 0.5, 0.0, 1.0),
    param("View", 0.0, 0.0, 1.0),
];
const FLOOR: f64 = 1e-12;
const GATE: f64 = 1.172_465_304_582_296_4e-7;

#[derive(Default)]
struct Weighting {
    z: [[[f32; 2]; 2]; 2],
}

impl Weighting {
    fn energy(&mut self, coefficients: [Biquad; 2], frame: Frame) -> f64 {
        self.z
            .iter_mut()
            .zip(frame)
            .map(|(state, sample)| {
                let mut value = sample;
                for (state, coefficient) in state.iter_mut().zip(coefficients) {
                    value = coefficient.tick(state, value);
                }
                f64::from(value) * f64::from(value)
            })
            .sum()
    }
}

struct Level {
    weight: Weighting,
    momentary: f64,
    gated: [f64; 3],
    absolute: f64,
    primed: bool,
    signal_frames: usize,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            weight: Weighting::default(),
            momentary: FLOOR,
            gated: [FLOOR; 3],
            absolute: FLOOR,
            primed: false,
            signal_frames: 0,
        }
    }
}

fn true_peak(points: &mut [[f32; 3]; 2], frame: Frame) -> f32 {
    points
        .iter_mut()
        .zip(frame)
        .map(|(history, new)| {
            let [y0, y1, y2] = *history;
            *history = [y1, y2, new];
            let b = 0.5 * (y2 - y0);
            let d = 0.5 * (new - y1);
            [0.25, 0.5, 0.75]
                .into_iter()
                .fold(y1.abs().max(y2.abs()).max(new.abs()), |peak, t| {
                    let interpolated = y1
                        + t * (b + t
                            * ((3.0 * (y2 - y1) - 2.0 * b - d) + t * (2.0 * (y1 - y2) + b + d)));
                    peak.max(interpolated.abs())
                })
        })
        .fold(0.0, f32::max)
}

#[derive(Default)]
struct LevelMeter {
    output_weight: Weighting,
    output: [f64; 2],
    correlation: [f64; 3],
    input_short: f64,
    true_peak: f32,
    output_points: [[f32; 3]; 2],
    limiter_peak: f32,
    limiter_now: f32,
    /// The limiter's reduction, averaged like the loudness that it lowers.
    limiter_average: f32,
    silent: bool,
}

impl LevelMeter {
    fn new() -> Self {
        Self {
            correlation: [1.0e-7; 3],
            ..Self::default()
        }
    }
}

struct Limiter {
    delay: Delay,
    window: PeakWindow,
    points: [[f32; 3]; 2],
    envelope: f32,
    averages: Vec<f32>,
    average_sum: f64,
    index: usize,
    width: usize,
}

impl Limiter {
    fn new(capacity: usize) -> Self {
        Self {
            delay: Delay::new(capacity),
            window: PeakWindow::new(capacity, false),
            points: [[0.0; 3]; 2],
            envelope: 1.0,
            averages: vec![1.0; capacity],
            average_sum: 0.0,
            index: 0,
            width: 0,
        }
    }

    fn reset(&mut self, width: usize) {
        self.delay.reset();
        self.window.reset();
        self.points = [[0.0; 3]; 2];
        self.envelope = 1.0;
        self.averages.fill(1.0);
        self.average_sum = width as f64;
        self.index = 0;
        self.width = width;
    }

    /// Settle as after a long silence and pass `frames` of it through the delay.
    fn settle(&mut self, frames: usize) {
        self.delay.write_silence(frames);
        self.window.reset();
        self.envelope = 1.0;
        self.averages.fill(1.0);
        self.average_sum = self.width as f64;
        self.index = 0;
    }

    fn process(&mut self, frame: Frame, ceiling: f32, release: f32) -> Frame {
        let peak = true_peak(&mut self.points, frame);
        let gain = if peak > ceiling { ceiling / peak } else { 1.0 };
        let held = self.window.tick(gain, self.width);
        self.envelope = if held < self.envelope {
            held
        } else {
            self.envelope + (held - self.envelope) * release
        };
        self.average_sum += f64::from(self.envelope) - f64::from(self.averages[self.index]);
        self.averages[self.index] = self.envelope;
        self.index = (self.index + 1) % self.width;
        let gain = (self.average_sum / self.width as f64).min(1.0) as f32;
        self.delay
            .tick(frame, self.width + 1)
            .map(|s| (s * gain).clamp(-ceiling, ceiling))
    }
}

pub(super) struct AutoGain {
    /// The track that keys the device, for its text.
    key_source: Option<i64>,
    gate: SleepGate,
    /// The decaying levels where a sleeping call began.
    slept_from: [f64; 4],
    /// The hold gate, set once for each call from the last target.
    gate_energy: f64,
    rate: f64,
    params: [f32; PARAMS.len()],
    coefficients: [Biquad; 2],
    input: Level,
    reference: Level,
    correction: f32,
    current_target: f32,
    limiter: Limiter,
    meter: LevelMeter,
}

impl AutoGain {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        Ok(Self {
            key_source: None,
            gate: SleepGate::default(),
            slept_from: [0.0; 4],
            gate_energy: 0.0,
            rate,
            params: initial(state, &PARAMS)?,
            coefficients: k_weighting(rate),
            input: Level::default(),
            reference: Level::default(),
            correction: 0.0,
            current_target: -14.0,
            limiter: Limiter::new((rate * 0.020).ceil() as usize + 5),
            meter: LevelMeter::new(),
        })
    }

    fn decaying_levels(&mut self) -> [&mut f64; 4] {
        let [output, output_short] = &mut self.meter.output;
        [
            &mut self.input.momentary,
            &mut self.meter.input_short,
            output,
            output_short,
        ]
    }

    /// Nota's idle skip. The correction holds, the limiter settles and the levels decay.
    fn sleep(&mut self, frames: usize) {
        let [momentary, short] =
            [0.4, 3.0].map(|time| f64::from((1.0 - retain(self.rate, time)) as f32));
        let decays = [momentary, short, momentary, short];
        for (level, decay) in self.decaying_levels().into_iter().zip(decays) {
            *level *= (1.0 - decay).powf(frames as f64);
        }
        self.limiter.settle(frames);
        self.meter.silent = self.input.momentary < self.gate_energy
            || self.input.primed && self.input.momentary < self.input.absolute * 0.01;
        self.meter.true_peak = 0.0;
    }

    fn run(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let [
            target,
            scale,
            auto,
            trim,
            response,
            window,
            max,
            _,
            ceiling,
            gain,
            _view,
        ] = self.params;
        let target = -36.0 + f64::from(target) * 36.0;
        let scale = (scale * 2.0).round() as usize;
        let trim = (trim - 0.5) * 24.0;
        let limit = max * 24.0;
        let ceiling = db_gain(-6.0 + ceiling * 6.0);
        let manual = ((gain - 0.5) * 48.0).clamp(-limit, limit);
        let fast = response < 0.5;
        let window = 0.4 * 25.0_f64.powf(f64::from(window));
        let coef = |time: f64| (1.0 - retain(self.rate, time)) as f32;
        let glide = coef(if fast { window * 0.25 } else { window });
        let release = coef(if fast { 0.06 } else { 0.2 });
        let manual_glide = coef(0.02);
        let [momentary, short, integrated] = [0.4, 3.0, 12.0].map(|t| f64::from(coef(t)));
        let measured = [momentary, short, integrated][scale];
        let prime = (0.4 * self.rate) as usize;
        let key = context
            .sidechain
            .filter(|key| key.frames.len() >= frames.len());
        if key.is_none() {
            self.reference.primed = false;
        }
        let width = self.latency_frames().saturating_sub(1);
        let correlation = 1.0 - retain(self.rate, 0.4);
        let peak_decay = retain(self.rate, 1.0) as f32;
        if width != self.limiter.width {
            self.limiter.reset(width);
        }

        for (index, frame) in frames.iter_mut().enumerate() {
            let input = &mut self.input;
            let energy = input.weight.energy(self.coefficients, *frame);
            input.momentary += (energy - input.momentary) * momentary;
            let audible = input.momentary >= self.gate_energy;
            if audible && input.primed {
                input.absolute += (input.momentary - input.absolute) * integrated;
            }
            let silent = !audible || (input.primed && input.momentary < input.absolute * 0.01);
            if !silent {
                if !input.primed {
                    input.signal_frames += 1;
                    if input.signal_frames >= prime {
                        input.gated = [input.momentary; 3];
                        input.absolute = input.momentary;
                        input.primed = true;
                    }
                } else {
                    input.gated[0] += (energy - input.gated[0]) * momentary;
                    input.gated[1] += (energy - input.gated[1]) * short;
                    if input.momentary > input.absolute * 0.1 {
                        input.gated[2] += (input.momentary - input.gated[2]) * integrated;
                    }
                }
            } else if !audible {
                input.signal_frames = 0;
            }

            let mut reference_target = target;
            if let Some(key) = key {
                let reference = &mut self.reference;
                let energy = reference
                    .weight
                    .energy(self.coefficients, key.frames[index]);
                reference.momentary += (energy - reference.momentary) * momentary;
                if reference.momentary > GATE {
                    if !reference.primed {
                        reference.signal_frames += 1;
                        if reference.signal_frames >= prime {
                            reference.gated[0] = reference.momentary;
                            reference.primed = true;
                        }
                    } else {
                        reference.gated[0] += (energy - reference.gated[0]) * measured;
                    }
                } else {
                    reference.signal_frames = 0;
                }
                if reference.primed {
                    reference_target = f64::from(lufs(reference.gated[0]));
                }
            }
            self.current_target = reference_target as f32;
            if auto < 0.5 {
                self.correction += (manual - self.correction) * manual_glide;
            } else if input.primed && !silent && (key.is_none() || self.reference.primed) {
                let desired = (reference_target - f64::from(lufs(input.gated[scale])))
                    .clamp(-f64::from(limit), f64::from(limit));
                self.correction += (desired - f64::from(self.correction)) as f32 * glide;
            }
            self.correction = self.correction.clamp(-limit, limit);
            let gain = db_to_linear(self.correction + trim);
            let corrected = frame.map(|sample| sample * gain);
            *frame = if width != 0 {
                self.limiter.process(corrected, ceiling, release)
            } else {
                corrected
            };
            {
                let meter = &mut self.meter;
                meter.input_short += (energy - meter.input_short) * short;
                let energy = meter.output_weight.energy(self.coefficients, *frame);
                meter.output[0] += (energy - meter.output[0]) * momentary;
                meter.output[1] += (energy - meter.output[1]) * short;
                let [left, right] = frame.map(f64::from);
                for (stat, target) in
                    meter
                        .correlation
                        .iter_mut()
                        .zip([left * left, right * right, left * right])
                {
                    *stat += (target - *stat) * correlation;
                }
                let peak = true_peak(&mut meter.output_points, *frame);
                meter.true_peak = peak.max(meter.true_peak * 0.9995);
                let limiter_gain = if width > 0 {
                    (self.limiter.average_sum / self.limiter.width as f64) as f32
                } else {
                    1.0
                };
                let reduction = -20.0 * limiter_gain.clamp(1e-6, 1.0).log10();
                meter.limiter_now = reduction;
                meter.limiter_average += (reduction - meter.limiter_average) * measured as f32;
                meter.limiter_peak = reduction.max(meter.limiter_peak * peak_decay);
                meter.silent = silent;
            }
        }
    }
}

/// The live line of the device for parameters and meters read together.
pub(crate) fn live_text(params: &[f32; 11], t: &[f32; 21]) -> String {
    use crate::device_text::level;
    let scale = ["momentary 400 ms", "short-term 3 s", "integrated (gated)"]
        [(params[1] * 2.0).round() as usize];
    let state = if t[18] < 0.5 {
        "waiting for signal"
    } else if t[15] > 0.5 {
        "input silent, holding"
    } else if params[2] < 0.5 {
        "manual"
    } else if t[14] > 1.5 {
        "held at -max gain"
    } else if t[14] > 0.5 {
        "held at +max gain"
    } else if t[19].abs() < 1.0 {
        "on target"
    } else {
        "tracking"
    };
    format!(
        "{state} - in {} LUFS ({scale}), momentary {}, short {} - out {} LUFS, momentary {}, short {} - target {} - delta {:+.1} LU - correction {:+.1} dB, applied {:+.1} dB (wanted {:+.1}) - limiter {:.1} dB (held {:.1}) - true peak {} dBTP - correlation {:+.2} - latency {:.0} smp",
        level(t[9]),
        level(t[2]),
        level(t[0]),
        level(t[10]),
        level(t[11]),
        level(t[1]),
        level(t[3]),
        t[19],
        t[12],
        t[4],
        t[8],
        // Adding zero drops the sign of -0.
        t[13].max(0.0) + 0.0,
        t[20].max(0.0) + 0.0,
        level(t[5]),
        t[6],
        t[16]
    )
}

impl Processor for AutoGain {
    fn set_key_source(&mut self, track: Option<i64>) {
        self.key_source = track;
    }

    fn is_idle(&self) -> bool {
        self.gate.is_asleep()
            && self.meter.silent
            && self.input.momentary < GATE
            && self.meter.output[0] < GATE
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let scale = ["momentary 400 ms", "short-term 3 s", "integrated (gated)"]
            [(p[1] * 2.0).round() as usize];
        let mut text = match self.key_source {
            Some(track) => format!("target = the reference track ({track})"),
            None => format!("target {:.1} LUFS", -36.0 + p[0] * 36.0),
        };
        let _ = write!(text, " - {scale}");
        let fast = p[4] < 0.5;
        if p[2] >= 0.5 {
            let speed = if fast { "fast" } else { "slow" };
            let glide = 0.4 * 25.0_f64.powf(f64::from(p[5])) * if fast { 0.25 } else { 1.0 };
            let _ = write!(text, " - auto ({speed}, glide {glide:.1} s)");
        } else {
            let _ = write!(text, " - manual gain {:+.1} dB", (p[9] - 0.5) * 48.0);
        }
        let _ = write!(text, " - max gain {:.0} dB", p[6] * 24.0);
        let trim = (p[3] - 0.5) * 24.0;
        if trim.abs() > 0.05 {
            let _ = write!(text, " - trim {trim:+.1} dB");
        }
        if p[7] >= 0.5 {
            let _ = write!(
                text,
                " - true-peak safe {:.1} dBTP, look-ahead {} ms",
                -6.0 + p[8] * 6.0,
                if fast { 5 } else { 20 }
            );
        } else {
            text.push_str(" - true-peak safe off");
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::scope;
        if id != 1 {
            return self.device_text(id);
        }
        scope::<21>(observer).map(|scope| live_text(&self.params, &scope))
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.gate.call.announce(frames);
    }

    fn skip_silence(&mut self, frames: usize) {
        self.gate.skip(frames);
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let remaining = self.gate.enter(frames.len());
        if self.gate.call.starts() {
            let limit = f64::from(self.params[6] * 24.0);
            let gate_lufs = (f64::from(self.current_target) - limit - 12.0).max(-70.0);
            self.gate_energy = 10.0_f64.powf((gate_lufs + 0.691) / 10.0);
        }
        let silent = crate::quiet_audio(frames)
            && context.sidechain.is_none_or(|key| {
                key.frames.len() < frames.len() || crate::quiet_audio(&key.frames[..frames.len()])
            });
        if silent && self.gate.sleeps() {
            if self.gate.call.starts() {
                self.slept_from = self.decaying_levels().map(|level| *level);
            }
            self.sleep(frames.len());
            self.gate.sleep();
            return;
        }
        let slept = self.gate.wake();
        if slept > 0 {
            let start = self.slept_from;
            for (level, start) in self.decaying_levels().into_iter().zip(start) {
                *level = start;
            }
            replay(slept, remaining, context, |silence, context, _| {
                self.run(silence, context);
            });
        }
        self.run(frames, context);
        self.gate.observe(silent && crate::quiet_audio(frames));
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Truncated(21))
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        if id != 0 {
            return false;
        }
        if self.input.momentary > GATE {
            self.input.gated = [self.input.momentary; 3];
            self.input.absolute = self.input.momentary;
            self.input.primed = true;
        }
        if self.reference.momentary > GATE {
            self.reference.gated[0] = self.reference.momentary;
            self.reference.primed = true;
        }
        true
    }

    fn level_measurement(&self) -> Option<crate::LevelMeasurement> {
        if !self.input.primed {
            return None;
        }
        let mut scope = [0.0; 21];
        self.observed_scope(&mut scope);
        Some(crate::LevelMeasurement::new(self.params, scope))
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let meter = &self.meter;
        let p = self.params;
        let scale = (p[1] * 2.0).round() as usize;
        let trim = (p[3] - 0.5) * 24.0;
        let max = p[6] * 24.0;
        let measured = if self.input.primed {
            lufs(self.input.gated[scale])
        } else {
            -120.0
        };
        let applied = self.correction + trim - meter.limiter_now;
        let output_level = if self.input.primed {
            measured + self.correction + trim - meter.limiter_average
        } else {
            -120.0
        };
        let wanted = self.current_target - measured;
        let [ll, rr, lr] = meter.correlation;
        let corr = (lr / (ll * rr).max(1e-12).sqrt()).clamp(-1.0, 1.0);
        let clamp = if p[2] < 0.5 {
            0.0
        } else if wanted > max {
            1.0
        } else if wanted < -max {
            2.0
        } else {
            0.0
        };
        output.copy_from_slice(&[
            lufs(meter.input_short),
            lufs(meter.output[1]),
            lufs(self.input.momentary),
            self.current_target,
            applied,
            20.0 * meter.true_peak.max(1e-6).log10(),
            corr as f32,
            if self.reference.primed {
                lufs(self.reference.gated[0])
            } else {
                -120.0
            },
            wanted.clamp(-max, max) + trim,
            measured,
            output_level,
            lufs(meter.output[0]),
            self.correction,
            meter.limiter_now,
            clamp,
            f32::from(u8::from(meter.silent)),
            self.latency_frames() as f32,
            self.rate as f32,
            f32::from(u8::from(self.input.primed)),
            if self.input.primed {
                output_level - self.current_target
            } else {
                0.0
            },
            meter.limiter_peak,
        ]);
    }

    fn reset(&mut self) {
        self.gate = SleepGate::default();
        self.meter = LevelMeter::new();
        self.input = Level::default();
        self.reference = Level::default();
        self.correction = 0.0;
        self.current_target = -14.0;
        self.limiter.reset(0);
    }

    fn parameter_count(&self) -> u32 {
        PARAMS.len() as u32
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        let index = index as usize;
        if let Some(spec) = PARAMS.get(index) {
            self.params[index] = spec.clamp(value);
            self.gate.stay_awake();
        }
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count()
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&PARAMS, key)
    }

    fn latency_frames(&self) -> usize {
        if self.params[7] < 0.5 {
            return 0;
        }
        let seconds = if self.params[4] < 0.5 { 0.005 } else { 0.020 };
        ((seconds * self.rate).round() as usize).max(1) + 1
    }
}

/// Momentary (400 ms) K-weighted loudness as Nota's Lens measures it (Lens.cpp kFilter):
/// both stages run in double precision and each filtered sample is rounded to f32.
pub(crate) struct WindowLoudness {
    coeff: [[f64; 5]; 2],
    /// Transposed direct form II state for each channel and stage.
    state: [[[f64; 2]; 2]; 2],
    energies: [f64; 50],
    block: usize,
    count: usize,
    cursor: usize,
    energy: f64,
    sum: f64,
}

impl WindowLoudness {
    pub(crate) fn new(rate: f64) -> Self {
        Self {
            coeff: k_weighting_coefficients(rate),
            state: Default::default(),
            energies: [0.0; 50],
            block: (rate * 0.008).round().max(64.0) as usize,
            count: 0,
            cursor: 0,
            energy: 0.0,
            sum: 0.0,
        }
    }

    pub(crate) fn observe(&mut self, frame: Frame) {
        let mut energy = 0.0;
        for (state, sample) in self.state.iter_mut().zip(frame) {
            let mut value = f64::from(sample);
            for (&[b0, b1, b2, a1, a2], [s1, s2]) in self.coeff.iter().zip(state) {
                let output = b0 * value + *s1;
                *s1 = b1 * value - a1 * output + *s2;
                *s2 = b2 * value - a2 * output;
                value = output;
            }
            let filtered = f64::from(value as f32);
            energy += filtered * filtered;
        }
        self.energy += energy;
        self.count += 1;
        if self.count >= self.block {
            self.energies[self.cursor] = self.energy / (2 * self.count) as f64;
            // Adding the window afresh leaves no residue from earlier, louder blocks.
            self.sum = self.energies.iter().sum();
            self.cursor = (self.cursor + 1) % self.energies.len();
            self.count = 0;
            self.energy = 0.0;
        }
    }

    pub(crate) fn value(&self) -> f32 {
        let energy = self.sum / self.energies.len() as f64;
        if energy > 1e-12 {
            (-0.691 + 10.0 * energy.log10()) as f32
        } else {
            -120.0
        }
    }
}

fn lufs(energy: f64) -> f32 {
    if energy > 1e-10 {
        (-0.691 + 10.0 * energy.log10()) as f32
    } else {
        -120.0
    }
}

fn k_weighting(rate: f64) -> [Biquad; 2] {
    k_weighting_coefficients(rate).map(|[b0, b1, b2, a1, a2]| Biquad {
        b: [b0 as f32, b1 as f32, b2 as f32],
        a: [a1 as f32, a2 as f32],
    })
}

/// The shelf and high-pass stages as `[b0, b1, b2, a1, a2]`.
fn k_weighting_coefficients(rate: f64) -> [[f64; 5]; 2] {
    let k = (PI * 1_681.974_450_955_533_f64.min(rate * 0.49) / rate).tan();
    let q = 0.707_175_236_955_419_6;
    let vh = 10.0_f64.powf(3.999_843_853_973_347 / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    let shelf = [
        vh + vb * k / q + k * k,
        2.0 * (k * k - vh),
        vh - vb * k / q + k * k,
        2.0 * (k * k - 1.0),
        1.0 - k / q + k * k,
    ]
    .map(|x| x / a0);
    let k = (PI * 38.135_470_876_024_44_f64.min(rate * 0.49) / rate).tan();
    let q = 0.500_327_037_323_877_3;
    let a0 = 1.0 + k / q + k * k;
    let highpass = [1.0, -2.0, 1.0, 2.0 * (k * k - 1.0), 1.0 - k / q + k * k].map(|x| x / a0);
    [shelf, highpass]
}
