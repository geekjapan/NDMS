// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Utility and TruePeakMeter.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::idle::DeviceCall;
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, ProcessContext, Processor, db_gain};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

mod observation;
use observation::Scope;

const GAIN: usize = 0;
const BALANCE: usize = 1;
const WIDTH: usize = 2;
const CHANNEL_MODE: usize = 3;
const MONO_FREQ: usize = 4;
const MONO_BELOW: usize = 5;
const MUTE: usize = 6;
const INVERT_L: usize = 7;
const INVERT_R: usize = 8;
const WIDTH_MODE: usize = 9;
const MONO_SLOPE: usize = 10;
const AUTO_MATCH: usize = 11;
const MATCH_TO: usize = 12;
const TARGET: usize = 13;
const METER: usize = 14;
const TP_LIMIT: usize = 15;
const TP_CEILING: usize = 16;
const DEFAULTS: [f32; 18] = [
    0.0, 0.0, 100.0, 0.0, 120.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -14.0, 0.0, 0.0, -1.0, 0.0,
];

pub(crate) fn prepare(
    _id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    let mut params = state.parameters(DEFAULTS)?;
    for (index, value) in params.iter_mut().enumerate() {
        *value = clamp_param(index, *value);
    }
    let rate = spec.sample_rate;
    let limiter = (params[TP_LIMIT] >= 0.5).then(|| Limiter::new(rate));
    Ok(Box::new(Utility {
        params,
        rate,
        smooth: (1.0 - (-1.0 / (0.005 * rate)).exp()) as f32,
        auto_smooth: (1.0 - (-1.0 / (0.03 * rate)).exp()) as f32,
        gains: None,
        crossover: Crossover::default(),
        meter: Meter::new(rate),
        limiter,
        quiet_seconds: 0.0,
        call: DeviceCall::default(),
        auto_target: 1.0,
        scope: None,
    }))
}

fn clamp_param(index: usize, value: f32) -> f32 {
    let (minimum, maximum) = match index {
        GAIN => (-24.0, 24.0),
        BALANCE => (-1.0, 1.0),
        WIDTH => (0.0, 400.0),
        CHANNEL_MODE => (0.0, 3.0),
        MONO_FREQ => (20.0, 2000.0),
        MONO_SLOPE | METER => (0.0, 2.0),
        TARGET => (-36.0, 0.0),
        TP_CEILING => (-6.0, 0.0),
        _ => (0.0, 1.0),
    };
    value.clamp(minimum, maximum)
}

/// One-shot Gain setting, kept bit-exact in audio-thread receipts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UtilityGain(u32);

impl UtilityGain {
    pub fn measured(reference: f32, before_gain: f32) -> Option<Self> {
        if !reference.is_finite()
            || !before_gain.is_finite()
            || reference <= -70.0
            || before_gain <= -70.0
        {
            return None;
        }
        Some(Self(clamp_param(GAIN, reference - before_gain).to_bits()))
    }

    pub fn db(self) -> f32 {
        f32::from_bits(self.0)
    }
}

struct Utility {
    params: [f32; 18],
    rate: f64,
    smooth: f32,
    auto_smooth: f32,
    gains: Option<[f32; 5]>,
    crossover: Crossover,
    meter: Meter,
    limiter: Option<Limiter>,
    quiet_seconds: f64,
    call: DeviceCall,
    /// The matched gain where the call began.
    auto_target: f32,
    scope: Option<Box<Scope>>,
}

impl Processor for Utility {
    fn is_idle(&self) -> bool {
        self.quiet_seconds > 4.0
    }

    fn latency_frames(&self) -> usize {
        self.limiter.as_ref().map_or(0, |_| LOOKAHEAD)
    }

    fn reset(&mut self) {
        self.gains = None;
        self.crossover = Crossover::default();
        self.meter.reset();
        if let Some(scope) = &mut self.scope {
            scope.reset();
        }
        if let Some(limiter) = &mut self.limiter {
            limiter.reset();
        }
        self.quiet_seconds = 0.0;
        self.call = DeviceCall::default();
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let channel = ["Stereo", "Left", "Right", "Swap"][p[CHANNEL_MODE].round() as usize];
        let width = if p[WIDTH_MODE] >= 0.5 { "M/S" } else { "L/R" };
        let mut text = format!("{channel} - {width} width {:.0} %", p[WIDTH]);
        if p[MONO_BELOW] >= 0.5 {
            let _ = write!(
                text,
                " - mono below {:.0} Hz ({} dB/oct)",
                p[MONO_FREQ],
                [6, 12, 24][p[MONO_SLOPE].round() as usize]
            );
        }
        if p[BALANCE].abs() > 0.005 {
            let side = if p[BALANCE] < 0.0 { "L" } else { "R" };
            let _ = write!(text, " - balance {side} {:.0} %", p[BALANCE].abs() * 100.0);
        }
        for (parameter, label) in [
            (INVERT_L, " - phase L inverted"),
            (INVERT_R, " - phase R inverted"),
            (MUTE, " - muted"),
        ] {
            if p[parameter] >= 0.5 {
                text.push_str(label);
            }
        }
        let _ = write!(text, " - gain {:+.1} dB", p[GAIN]);
        if p[AUTO_MATCH] >= 0.5 {
            let mode = p[METER].round() as usize;
            let [name, unit] = [["LUFS-S", "LUFS"], ["Peak", "dBFS"], ["RMS", "dBFS"]][mode];
            if p[MATCH_TO] >= 0.5 {
                let _ = write!(text, " - auto match to {:.1} {unit} ({name})", p[TARGET]);
            } else {
                let _ = write!(text, " - auto match to the input ({name})");
            }
        }
        if p[TP_LIMIT] >= 0.5 {
            let _ = write!(text, " - true-peak limit {:.1} dBTP", p[TP_CEILING]);
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        if id != 1 {
            return self.device_text(id);
        }
        let sc = crate::device_text::scope::<48>(observer)?;
        let kind = ["LUFS-S", "Peak", "RMS"][self.params[METER].round() as usize];
        let delta = if sc[16] > -119.0 && sc[17] > -119.0 {
            sc[17] - sc[16]
        } else {
            0.0
        };
        let balance = if sc[20].abs() < 0.25 {
            "L=R".into()
        } else {
            format!(
                "{} +{:.1} dB",
                if sc[20] > 0.0 { "L" } else { "R" },
                sc[20].abs()
            )
        };
        Some(format!(
            "in {:.1} LUFS-S / {:.1} dBFS peak / {:.1} dBFS RMS - out {:.1} LUFS-S / {:.1} dBFS peak / {:.1} dBFS RMS - true peak {:.1} dBTP - {kind} delta {delta:+.1} dB - correlation {:+.2} - width {:.0} % - balance {balance} - auto match {:+.1} dB - limiter {:.1} dB",
            sc[5],
            sc[9],
            sc[7],
            sc[6],
            sc[10],
            sc[8],
            sc[11],
            sc[4],
            sc[21],
            sc[14],
            sc[15] + 0.0
        ))
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Deferred)
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(2)
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        let Some(previous) = (previous as &mut dyn std::any::Any).downcast_mut::<Self>() else {
            return false;
        };
        std::mem::swap(&mut self.scope, &mut previous.scope);
        if let Some(scope) = &previous.scope {
            for (index, value) in previous.params.into_iter().enumerate() {
                scope.set_parameter(index, value);
            }
        }
        true
    }

    fn enable_scope_sampling(&mut self) {
        self.scope
            .get_or_insert_with(|| Box::new(Scope::new(self.rate, self.params)));
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        self.scope.as_deref().map(Scope::layers)
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count() && index as usize != TP_LIMIT
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        let index = index as usize;
        let value = clamp_param(index, value);
        if self.params[index] != value {
            self.params[index] = value;
            if let Some(scope) = &self.scope {
                scope.set_parameter(index, value);
            }
        }
        self.quiet_seconds = 0.0;
    }

    fn utility_gain_match(&self) -> Option<UtilityGain> {
        let mode = self.params[METER].round() as usize;
        let reference = if self.params[MATCH_TO] >= 0.5 {
            self.params[TARGET]
        } else {
            self.meter.level(0, mode, 30)
        };
        UtilityGain::measured(reference, self.meter.level(1, mode, 30))
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        match id {
            0 => {
                if let Some(gain) = self.utility_gain_match() {
                    self.set_parameter(GAIN as u32, gain.db());
                }
            }
            1 => {
                self.meter.clear_windows();
                if let Some(scope) = &mut self.scope {
                    scope.reset();
                }
            }
            _ => return false,
        }
        self.quiet_seconds = 0.0;
        true
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.call.announce(frames);
    }

    fn process(&mut self, frames: &mut [Frame], _context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        let p = self.params;
        let muted = p[MUTE] >= 0.5;
        let auto_on = p[AUTO_MATCH] >= 0.5;
        if !auto_on {
            self.meter.auto_db = 0.0;
        }
        self.call.enter(frames.len());
        if self.call.starts() {
            self.auto_target = db_gain(self.meter.auto_db);
        }
        let auto_target = self.auto_target;
        let width = p[WIDTH] * 0.01;
        let mid_gain = if p[WIDTH_MODE] >= 0.5 {
            (2.0 - width).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let side_gain = if p[WIDTH_MODE] >= 0.5 {
            width.min(1.0)
        } else {
            width
        };
        let target = [
            if muted { 0.0 } else { db_gain(p[GAIN]) },
            1.0 - p[BALANCE].max(0.0),
            1.0 + p[BALANCE].min(0.0),
            mid_gain,
            side_gain,
        ];
        let mode = p[CHANNEL_MODE].round() as u8;
        let mono = p[MONO_BELOW] >= 0.5;
        self.crossover
            .configure(self.rate, p[MONO_FREQ], p[MONO_SLOPE].round() as u8);
        let polarity =
            [p[INVERT_L], p[INVERT_R]].map(|value| if value >= 0.5 { -1.0 } else { 1.0 });
        let ceiling = db_gain(p[TP_CEILING]);
        let silent = frames.iter().flatten().all(|value| value.abs() <= 1.0e-5);
        if silent && self.is_idle() {
            self.gains = Some(target);
            self.meter.smoothed_gain = Some(auto_target);
            if let Some(limiter) = &mut self.limiter {
                limiter.reset();
            }
            return;
        }
        let gains = self.gains.get_or_insert(target);
        // An update can turn negative zero into positive zero even when the targets compare equal.
        let smooth_gains = gains.iter().zip(target).any(|(&gain, target)| {
            gain.to_bits() != target.to_bits() || gain.to_bits() == (-0.0_f32).to_bits()
        });
        let smooth_auto_gain = self
            .meter
            .smoothed_gain
            .is_some_and(|gain| gain != auto_target);
        let mut peak = 0.0_f32;
        if let Some(scope) = &mut self.scope {
            scope.begin();
        }
        for frame in frames.iter_mut() {
            let [left, right] = match mode {
                1 => [frame[0]; 2],
                2 => [frame[1]; 2],
                3 => [frame[1], frame[0]],
                _ => *frame,
            };
            if smooth_gains {
                for (gain, target) in gains.iter_mut().zip(target) {
                    *gain += (target - *gain) * self.smooth;
                }
                // Rounding can stall the mute fade once its gain is subnormal.
                if muted && gains[0].is_subnormal() {
                    gains[0] = 0.0;
                }
            }
            let auto_gain = self.meter.smoothed_gain.get_or_insert(auto_target);
            if smooth_auto_gain {
                *auto_gain += (auto_target - *auto_gain) * self.auto_smooth;
            }
            let applied_gain = gains[0] * *auto_gain;
            let mid = 0.5 * (left + right) * gains[3];
            let side = 0.5 * (left - right);
            let side = if mono { self.crossover.run(side) } else { side } * gains[4];
            let output = [
                (mid + side) * gains[1] * polarity[0] * applied_gain,
                (mid - side) * gains[2] * polarity[1] * applied_gain,
            ];
            let (output, limiting) = self
                .limiter
                .as_mut()
                .map_or((output, 1.0), |limiter| limiter.run(output, ceiling));
            let block = self
                .meter
                .measure(*frame, output, applied_gain, limiting, &p);
            if let Some(scope) = &mut self.scope {
                scope.sample(*frame, output, limiting);
                if let Some([input, output]) = block {
                    scope.complete(input, output, &self.meter);
                }
            }
            *frame = output;
            peak = peak.max(output[0].abs()).max(output[1].abs());
        }
        if let Some(scope) = &mut self.scope {
            scope.end(frames.len(), &self.meter, &p);
        }
        self.quiet_seconds = if silent && peak <= 1.0e-5 {
            self.quiet_seconds + frames.len() as f64 / self.rate
        } else {
            0.0
        };
    }
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self {
            b: b.map(|b| (b / a[0]) as f32),
            a: [(a[1] / a[0]) as f32, (a[2] / a[0]) as f32],
            z: [0.0; 2],
        }
    }

    fn run(&mut self, input: f32) -> f32 {
        let output = self.b[0] * input + self.z[0];
        self.z[0] = self.b[1] * input - self.a[0] * output + self.z[1];
        self.z[1] = self.b[2] * input - self.a[1] * output;
        output
    }
}

#[derive(Default)]
struct Crossover {
    frequency: f32,
    slope: u8,
    low: f32,
    coefficient: f32,
    high_passes: [Biquad; 2],
}

impl Crossover {
    fn configure(&mut self, rate: f64, frequency: f32, slope: u8) {
        if self.frequency == frequency && self.slope == slope {
            return;
        }
        let reset = self.slope != slope;
        self.slope = slope;
        self.frequency = frequency;
        let omega = 2.0 * PI * f64::from(frequency).min(rate * 0.49) / rate;
        self.coefficient = (1.0 - (-omega).exp()) as f32;
        let (sin, cos) = omega.sin_cos();
        let alpha = sin / (2.0 * FRAC_1_SQRT_2);
        let b0 = (1.0 + cos) * 0.5;
        let filter = Biquad::new([b0, -2.0 * b0, b0], [1.0 + alpha, -2.0 * cos, 1.0 - alpha]);
        for section in &mut self.high_passes {
            let history = if reset { [0.0; 2] } else { section.z };
            *section = Biquad {
                z: history,
                ..filter
            };
        }
        if reset {
            self.low = 0.0;
        }
    }

    fn run(&mut self, side: f32) -> f32 {
        match self.slope {
            1 => self.high_passes[0].run(side),
            2 => {
                let first = self.high_passes[0].run(side);
                self.high_passes[1].run(first)
            }
            _ => {
                self.low += self.coefficient * (side - self.low);
                side - self.low
            }
        }
    }
}

const LOOKAHEAD: usize = 16;
const PROTECTION: u64 = 32;

struct Limiter {
    coefficients: [[f32; LOOKAHEAD]; 3],
    history: [Frame; LOOKAHEAD],
    guard: [(u64, f32); 64],
    head: usize,
    len: usize,
    peak: f32,
    sample: u64,
    release: f32,
    smoothed: [[f32; 4]; 2],
}

impl Limiter {
    fn new(rate: f64) -> Self {
        let coefficients = std::array::from_fn(|phase| {
            let fraction = (phase + 1) as f64 * 0.25;
            let weights = std::array::from_fn(|tap| {
                let u = tap as f64 - 7.0 - fraction;
                let sinc = (PI * u).sin() / (PI * u);
                sinc * 0.5 * (1.0 + (PI * u / 8.5).cos())
            });
            let sum = weights.iter().sum::<f64>();
            weights.map(|weight| (f64::from(weight as f32) / sum) as f32)
        });
        Self {
            coefficients,
            history: [[0.0; 2]; LOOKAHEAD],
            guard: [(0, 0.0); 64],
            head: 0,
            len: 0,
            peak: 0.0,
            sample: 0,
            release: (-1.0 / (0.08 * rate)).exp() as f32,
            smoothed: [[1.0; 4]; 2],
        }
    }

    fn reset(&mut self) {
        self.history.fill([0.0; 2]);
        self.head = 0;
        self.len = 0;
        self.peak = 0.0;
        self.sample = 0;
        self.smoothed = [[1.0; 4]; 2];
    }

    fn run(&mut self, frame: Frame, ceiling: f32) -> (Frame, f32) {
        let index = self.sample as usize & (LOOKAHEAD - 1);
        let delayed = std::mem::replace(&mut self.history[index], frame);
        let mut peak = frame[0].abs().max(frame[1].abs());
        let oldest = index + 1;
        let center = self.history[(oldest + 7) & (LOOKAHEAD - 1)];
        peak = peak.max(center[0].abs()).max(center[1].abs());
        for coefficients in &self.coefficients {
            let mut reconstructed = [0.0_f32; 2];
            for (tap, coef) in coefficients.iter().enumerate() {
                let samples = self.history[(oldest + tap) & (LOOKAHEAD - 1)];
                reconstructed[0] += coef * samples[0];
                reconstructed[1] += coef * samples[1];
            }
            peak = peak.max(reconstructed[0].abs()).max(reconstructed[1].abs());
        }
        while self.len > 0 && self.sample.wrapping_sub(self.guard[self.head].0) > PROTECTION {
            self.head = (self.head + 1) & 63;
            self.len -= 1;
        }
        while self.len > 0 && self.guard[(self.head + self.len - 1) & 63].1 <= peak {
            self.len -= 1;
        }
        self.guard[(self.head + self.len) & 63] = (self.sample, peak);
        self.len += 1;
        self.peak = self.guard[self.head].1.max(self.peak * self.release);
        self.smoothed[0][index & 3] = if self.peak > ceiling {
            ceiling / self.peak
        } else {
            1.0
        };
        self.smoothed[1][index & 3] = self.smoothed[0].iter().sum::<f32>() * 0.25;
        let gain = self.smoothed[1].iter().sum::<f32>() * 0.25;
        self.sample = self.sample.wrapping_add(1);
        (
            delayed.map(|value| (value * gain).clamp(-ceiling, ceiling)),
            gain,
        )
    }
}

#[derive(Clone, Copy, Default)]
struct Level {
    weighted: f64,
    energy: f64,
    peak: f32,
}

struct Meter {
    input_filters: [[Biquad; 2]; 2],
    output_filters: [[Biquad; 2]; 2],
    shared_weighting: bool,
    input: Level,
    output: Level,
    history: [[Level; 2]; 30],
    frames: usize,
    block_frames: usize,
    write: usize,
    fill: usize,
    gain_squared: f64,
    minimum_limit: f32,
    auto_db: f32,
    smoothed_gain: Option<f32>,
}

impl Meter {
    fn new(rate: f64) -> Self {
        let k = (PI * 1_681.974_450_955_533_f64.min(rate * 0.45) / rate).tan();
        let k2 = k * k;
        let q = k / 0.707_175_236_955_419_6;
        let vh = 10.0_f64.powf(3.999_843_853_973_347 / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let shelf = Biquad::new(
            [vh + vb * q + k2, 2.0 * (k2 - vh), vh - vb * q + k2],
            [1.0 + q + k2, 2.0 * (k2 - 1.0), 1.0 - q + k2],
        );
        let k = (PI * 38.135_470_876_024_44_f64.min(rate * 0.45) / rate).tan();
        let k2 = k * k;
        let q = k / 0.500_327_037_323_877_3;
        let pass = Biquad::new(
            [1.0, -2.0, 1.0],
            [1.0 + q + k2, 2.0 * (k2 - 1.0), 1.0 - q + k2],
        );
        Self {
            input_filters: [[shelf, pass]; 2],
            output_filters: [[shelf, pass]; 2],
            shared_weighting: true,
            input: Level::default(),
            output: Level::default(),
            history: [[Level::default(); 2]; 30],
            frames: 0,
            block_frames: ((rate * 0.1).round() as usize).max(1),
            write: 0,
            fill: 0,
            gain_squared: 0.0,
            minimum_limit: 1.0,
            auto_db: 0.0,
            smoothed_gain: None,
        }
    }

    fn reset(&mut self) {
        for filters in self
            .input_filters
            .iter_mut()
            .chain(&mut self.output_filters)
        {
            for filter in filters {
                filter.z = [0.0; 2];
            }
        }
        self.shared_weighting = true;
        self.clear_windows();
        self.smoothed_gain = None;
    }

    fn clear_windows(&mut self) {
        self.input = Level::default();
        self.output = Level::default();
        self.frames = 0;
        self.write = 0;
        self.fill = 0;
        self.gain_squared = 0.0;
        self.minimum_limit = 1.0;
        self.auto_db = 0.0;
    }

    fn k_weight(&mut self, input: Frame, output: Frame) -> [Frame; 2] {
        if self.shared_weighting {
            let other = [input[1], output[0], output[1]];
            if other.map(f32::to_bits) == [input[0].to_bits(); 3] {
                let [shelf, pass] = &mut self.input_filters[0];
                return [[pass.run(shelf.run(input[0])); 2]; 2];
            }
            // An IIR retains its history after the samples diverge.
            self.input_filters[1] = self.input_filters[0];
            self.output_filters = self.input_filters;
            self.shared_weighting = false;
        }
        [
            (input, &mut self.input_filters),
            (output, &mut self.output_filters),
        ]
        .map(|(frame, filters)| {
            std::array::from_fn(|ch| {
                let [shelf, pass] = &mut filters[ch];
                pass.run(shelf.run(frame[ch]))
            })
        })
    }

    fn measure(
        &mut self,
        input: Frame,
        output: Frame,
        gain: f32,
        limiting: f32,
        params: &[f32; 18],
    ) -> Option<[Level; 2]> {
        let [weighted_input, weighted_output] = self.k_weight(input, output);
        for (samples, weighted, level) in [
            (input, weighted_input, &mut self.input),
            (output, weighted_output, &mut self.output),
        ] {
            for (sample, weighted) in samples.into_iter().zip(weighted) {
                let weighted = f64::from(weighted);
                level.weighted += weighted * weighted;
                level.energy += f64::from(sample) * f64::from(sample);
                level.peak = level.peak.max(sample.abs());
            }
        }
        self.gain_squared += f64::from(gain) * f64::from(gain);
        self.minimum_limit = self.minimum_limit.min(limiting);
        self.frames += 1;
        if self.frames != self.block_frames {
            return None;
        }
        let count = self.frames as f64;
        let mut pre = Level::default();
        let gain_squared = self.gain_squared / count;
        if gain_squared > 1e-10 {
            pre.weighted = self.output.weighted / (count * gain_squared);
            pre.energy = self.output.energy / (2.0 * count * gain_squared);
            pre.peak = self.output.peak / gain_squared.sqrt() as f32;
        }
        self.input.weighted /= count;
        self.input.energy /= 2.0 * count;
        let actual = [
            self.input,
            Level {
                weighted: self.output.weighted / count,
                energy: self.output.energy / (2.0 * count),
                peak: self.output.peak,
            },
        ];
        self.history[self.write] = [self.input, pre];
        self.fill = (self.fill + 1).min(self.history.len());
        self.write = (self.write + 1) % self.history.len();
        if params[AUTO_MATCH] >= 0.5 && params[MUTE] < 0.5 {
            let mode = params[METER].round() as usize;
            let blocks = [4, 10, 3][mode];
            let reference = if params[MATCH_TO] >= 0.5 {
                params[TARGET]
            } else {
                self.level(0, mode, blocks)
            };
            let pre = self.level(1, mode, blocks);
            if reference > -70.0 && pre > -70.0 {
                let mut target = (reference - (pre + params[GAIN])).clamp(-24.0, 24.0);
                if self.minimum_limit < db_gain(-0.5) {
                    target = target.min(self.auto_db);
                }
                self.auto_db += (target - self.auto_db) * (1.0 - (-0.1_f32 / 1.5).exp());
            }
        }
        self.input = Level::default();
        self.output = Level::default();
        self.frames = 0;
        self.gain_squared = 0.0;
        self.minimum_limit = 1.0;
        Some(actual)
    }

    fn level(&self, channel: usize, mode: usize, blocks: usize) -> f32 {
        let count = blocks.min(self.fill);
        if count == 0 {
            return -120.0;
        }
        let len = self.history.len();
        let history =
            (0..count).map(|offset| self.history[(self.write + len - 1 - offset) % len][channel]);
        if mode == 1 {
            let peak = history.map(|level| level.peak).fold(0.0, f32::max);
            return (20.0 * peak.log10()).max(-120.0);
        }
        let mean = history
            .map(|level| {
                if mode == 0 {
                    level.weighted
                } else {
                    level.energy
                }
            })
            .sum::<f64>()
            / count as f64;
        let correction = if mode == 0 { 0.691 } else { 0.0 };
        (10.0 * mean.log10() - correction).max(-120.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighting_matches_independent_channels_when_input_and_output_diverge() {
        let mut meter = Meter::new(48_000.0);
        let mut independent = Meter::new(48_000.0);
        for amplitude in [2.0, f32::MIN_POSITIVE, f32::from_bits(1)] {
            meter.reset();
            independent.reset();
            independent.shared_weighting = false;
            for n in 0..181 {
                let sample = amplitude * ((n * 17 % 29) as f32 / 17.0 - 1.0);
                let input = [sample; 2];
                let output = if (23..45).contains(&n) {
                    [sample * 0.25, sample * 0.5]
                } else {
                    input
                };
                let bits = |frame: Frame| frame.map(f32::to_bits);
                assert_eq!(
                    meter.k_weight(input, output).map(bits),
                    independent.k_weight(input, output).map(bits),
                    "sample {n}"
                );
            }
        }
    }
}
