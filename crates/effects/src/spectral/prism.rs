// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Prism and scalar FastMath.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::parameter_index;
use crate::idle::{SleepGate, replay};
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, ProcessContext, Processor};
use std::f32::consts::SQRT_2;
use std::f64::consts::PI;

const DEFAULTS: [f32; 53] = [
    1.0,
    0.5,
    0.0,
    318.0 / 1000.0,
    0.693,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    1.0,
    0.7,
    0.5,
    0.6618,
    0.5767,
    0.5,
    0.0,
    0.5,
    0.6214,
    0.7124,
    0.6401,
    0.5,
    0.25,
    0.0,
    0.7,
    0.5,
    0.5752,
    0.5317,
    0.5,
    0.0,
    0.5,
    0.6214,
    0.7124,
    0.6401,
    0.5,
    0.25,
    0.0,
    0.7,
    0.5,
    0.4886,
    0.4683,
    0.5,
    0.0,
    0.5,
    0.6214,
    0.7124,
    0.6401,
    0.5,
    0.25,
    0.0,
    0.0,
];

const NAMES: [&str; 53] = [
    "Amount",
    "Output",
    "Bands",
    "Crossover Low",
    "Crossover High",
    "Detect",
    "Lookahead",
    "Auto Makeup",
    "Soft Clip",
    "SC Listen",
    "Solo",
    "Peak Hold",
    "Mix",
    "Low Above Thresh",
    "Low Above Ratio",
    "Low Attack",
    "Low Release",
    "Low Gain",
    "Low Below On",
    "Low Below Thresh",
    "Low Below Ratio",
    "Low Below Attack",
    "Low Below Release",
    "Low Floor",
    "Low Knee",
    "Low Auto Release",
    "Mid Above Thresh",
    "Mid Above Ratio",
    "Mid Attack",
    "Mid Release",
    "Mid Gain",
    "Mid Below On",
    "Mid Below Thresh",
    "Mid Below Ratio",
    "Mid Below Attack",
    "Mid Below Release",
    "Mid Floor",
    "Mid Knee",
    "Mid Auto Release",
    "High Above Thresh",
    "High Above Ratio",
    "High Attack",
    "High Release",
    "High Gain",
    "High Below On",
    "High Below Thresh",
    "High Below Ratio",
    "High Below Attack",
    "High Below Release",
    "High Floor",
    "High Knee",
    "High Auto Release",
    "View",
];

#[derive(Clone, Copy)]
struct Crossover {
    a1: f32,
    a2: f32,
    a3: f32,
}

impl Crossover {
    fn at(hz: f32, rate: f64) -> Self {
        let hz = f64::from(hz).clamp(10.0_f64.min(rate * 0.45), rate * 0.45);
        let g = (PI * hz / rate).tan();
        let a1 = (1.0 / (1.0 + g * (g + f64::from(SQRT_2)))) as f32;
        let a2 = (g * f64::from(a1)) as f32;
        let a3 = (g * f64::from(a2)) as f32;
        Self { a1, a2, a3 }
    }
}

#[derive(Clone, Copy, Default)]
struct Section {
    ic1: f64,
    ic2: f64,
}

impl Section {
    fn split(&mut self, x: f32, c: Crossover) -> [f32; 3] {
        let v3 = f64::from(x) - self.ic2;
        let band = f64::from(c.a1) * self.ic1 + f64::from(c.a2) * v3;
        let low = self.ic2 + f64::from(c.a2) * self.ic1 + f64::from(c.a3) * v3;
        self.ic1 = 2.0 * band - self.ic1;
        self.ic2 = 2.0 * low - self.ic2;
        let high = f64::from(x) - f64::from(SQRT_2) * band - low;
        [low as f32, band as f32, high as f32]
    }
}

#[derive(Clone, Copy, Default)]
struct Splitter {
    first: [Section; 3],
    second: [Section; 4],
}

impl Splitter {
    fn run(&mut self, x: f32, bands: usize, [lo, hi]: [Crossover; 2]) -> [f32; 3] {
        if bands == 1 {
            return [0.0, x, 0.0];
        }
        let [low, band, _] = self.first[0].split(x, lo);
        let high = x - SQRT_2 * band - low;
        let low = self.first[1].split(low, lo)[0];
        let rest = self.first[2].split(high, lo)[2];
        if bands == 2 {
            return [low, rest, 0.0];
        }
        let allpass = low - 2.0 * SQRT_2 * self.second[0].split(low, hi)[1];
        let [mid, band, _] = self.second[1].split(rest, hi);
        let high = rest - SQRT_2 * band - mid;
        [
            allpass,
            self.second[2].split(mid, hi)[0],
            self.second[3].split(high, hi)[2],
        ]
    }
}

#[derive(Clone, Copy)]
struct Dynamics {
    threshold: f32,
    slope: f32,
    attack: f32,
    release: f32,
}

struct BandConfig {
    above: Dynamics,
    below: Dynamics,
    slow_attack: f32,
    fast_release: f32,
    slow_release: f32,
    gain: f32,
    floor: f32,
    knee: f32,
    below_on: bool,
    auto_release: bool,
}

impl BandConfig {
    fn new(params: &[f32], amount: f32, auto_makeup: bool, rate: f64) -> Self {
        let attack_ms = |value: f32| 0.1 * f64::from(fast_exp2(value * fast_log2(3000.0)));
        let release_ms = |value: f32| 5.0 * f64::from(fast_exp2(value * fast_log2(600.0)));
        let coefficient = |ms: f64| (-1.0 / (ms * 0.001 * rate)).exp() as f32;
        let threshold = (-60.0 + 60.0 * f64::from(params[0])) as f32;
        let slope = params[1] * amount;
        let atk = attack_ms(params[2]);
        let rel = release_ms(params[3]);
        let below_on = params[5] >= 0.5;
        Self {
            above: Dynamics {
                threshold,
                slope,
                attack: coefficient(atk),
                release: coefficient(rel),
            },
            below: Dynamics {
                threshold: (-80.0 + 80.0 * f64::from(params[6])) as f32,
                slope: if below_on {
                    (4.0_f64.powf((f64::from(params[7]) - 0.5) * 2.0) - 1.0) as f32 * amount
                } else {
                    0.0
                },
                attack: coefficient(attack_ms(params[8])),
                release: coefficient(release_ms(params[9])),
            },
            slow_attack: coefficient((atk * 4.0).max(60.0)),
            fast_release: coefficient(rel * 0.4),
            slow_release: coefficient(rel * 2.5),
            gain: (params[4] - 0.5) * 48.0
                + if auto_makeup {
                    0.5 * slope * -threshold
                } else {
                    0.0
                },
            floor: params[10] * 48.0,
            knee: params[11] * 24.0,
            below_on,
            auto_release: params[12] >= 0.5,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Band {
    mean_square: f32,
    above_envelope: f32,
    slow_envelope: f32,
    below_envelope: f32,
    above_threshold: f32,
    above_slope: f32,
    below_threshold: f32,
    below_slope: f32,
    gain: f32,
    level: f32,
}

fn envelope(value: f32, prior: f32, attack: f32, release: f32) -> f32 {
    value + if value > prior { attack } else { release } * (prior - value)
}

fn knee(level: f32, width: f32) -> f32 {
    if width > 0.01 && level.abs() <= width * 0.5 {
        let offset = level + 0.5 * width;
        offset * offset / (2.0 * width)
    } else {
        level.max(0.0)
    }
}

fn fast_exp2(x: f32) -> f32 {
    let x = x.clamp(-60.0, 60.0);
    let integer = x.floor();
    let f = x - integer;
    let p = 1.0
        + f * (std::f32::consts::LN_2
            + f * (0.240_226_5
                + f * (0.055_504_11 + f * (0.009_618_13 + f * (0.001_333_36 + f * 0.000_154_04)))));
    p * f32::from_bits(((integer as i32 + 127) as u32) << 23)
}

fn fast_log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let exponent = (bits >> 23) as i32 - 127;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000) - 1.0;
    let p = m
        * (1.441_740_3
            + m * (-0.707_770_17 + m * (0.412_344_22 + m * (-0.190_319_03 + m * 0.044_004_69))));
    exponent as f32 + p
}

fn gain(db: f32) -> f32 {
    fast_exp2(db * 0.166_096_4)
}

impl Band {
    fn update(
        &mut self,
        key: Frame,
        rms: Option<f32>,
        config: &BandConfig,
        smooth: f32,
    ) -> (f32, f32) {
        let [left, right] = key;
        let rectified = if let Some(coef) = rms {
            self.mean_square =
                coef * self.mean_square + (1.0 - coef) * 0.5 * (left * left + right * right);
            self.mean_square.sqrt()
        } else {
            left.abs().max(right.abs())
        };
        let release = if config.auto_release {
            config.fast_release
        } else {
            config.above.release
        };
        self.above_envelope =
            envelope(rectified, self.above_envelope, config.above.attack, release);
        self.slow_envelope = if config.auto_release {
            envelope(
                rectified,
                self.slow_envelope,
                config.slow_attack,
                config.slow_release,
            )
        } else {
            self.above_envelope
        };
        self.below_envelope = envelope(
            rectified,
            self.below_envelope,
            config.below.attack,
            config.below.release,
        );
        self.above_threshold += smooth * (config.above.threshold - self.above_threshold);
        self.above_slope += smooth * (config.above.slope - self.above_slope);
        self.below_threshold += smooth * (config.below.threshold - self.below_threshold);
        self.below_slope += smooth * (config.below.slope - self.below_slope);
        self.gain += smooth * (config.gain - self.gain);
        let level = 6.020_6 * fast_log2(self.above_envelope.max(self.slow_envelope).max(1.0e-6));
        self.level = level;
        let mut dynamic_gain = -self.above_slope * knee(level - self.above_threshold, config.knee);
        if config.below_on || self.below_slope.abs() > 1.0e-5 {
            let level = 6.020_6 * fast_log2(self.below_envelope.max(1.0e-6));
            let below = -self.below_slope * knee(self.below_threshold - level, config.knee);
            dynamic_gain += below.clamp(-config.floor, config.floor);
        }
        (gain(dynamic_gain + self.gain), dynamic_gain)
    }
}

fn crossover_hz(param: f32) -> f64 {
    20.0 * f64::from(fast_exp2(param * fast_log2(1000.0)))
}

struct Prism {
    params: [f32; 53],
    rate: f64,
    splitters: [Splitter; 3],
    bands: [Band; 3],
    delay: Vec<[Frame; 3]>,
    write: usize,
    control: usize,
    xovers: [f32; 2],
    mix: f32,
    output: f32,
    gate: SleepGate,
    reduction: [f32; 3],
    meter: Option<PrismMeter>,
}

struct PrismMeter {
    peaks: [f32; 3],
    boost: [f32; 3],
    clip: f32,
    sc: bool,
    trace: [f32; 3],
    trace_count: usize,
    wave: crate::observation::WaveWriter<8>,
}

impl PrismMeter {
    fn new() -> Self {
        Self {
            peaks: [0.0; 3],
            boost: [0.0; 3],
            clip: 0.0,
            sc: false,
            trace: [0.0; 3],
            trace_count: 0,
            wave: crate::observation::WaveWriter::new([2048, 2048, 256, 256, 256, 256, 256, 256]),
        }
    }
}

pub(super) fn prepare(
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let rate = spec.sample_rate;
    let mut result = Prism {
        params: state
            .parameters(DEFAULTS)?
            .map(|value| value.clamp(0.0, 1.0)),
        rate,
        splitters: Default::default(),
        bands: Default::default(),
        delay: vec![[[0.0; 2]; 3]; (rate * 0.0105) as usize + 2],
        write: 0,
        control: 0,
        xovers: [0.0; 2],
        mix: 1.0,
        output: 1.0,
        gate: SleepGate::default(),
        reduction: [0.0; 3],
        meter: None,
    };
    result.reset();
    Ok(Box::new(result))
}

impl Prism {
    fn band_configs(&self, makeup: bool) -> [BandConfig; 3] {
        std::array::from_fn(|band| {
            BandConfig::new(
                &self.params[13 + band * 13..],
                self.params[0],
                makeup,
                self.rate,
            )
        })
    }

    fn coefficients(&self) -> [Crossover; 2] {
        self.xovers
            .map(|value| Crossover::at(value.exp(), self.rate))
    }

    fn run(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        self.reduction = [0.0; 3];
        let p = self.params;
        let count = 3 - (p[2] * 2.0).round() as usize;
        let active = [count >= 2, true, count >= 3];
        let solo = ((p[10] * 3.0).round() as usize)
            .checked_sub(1)
            .filter(|&band| active[band]);
        let sc = context
            .sidechain
            .filter(|key| key.frames.len() >= frames.len());
        let sc_gain = sc.map_or(1.0, |key| 10.0_f32.powf(key.gain_db / 20.0));
        let latency = self.latency_frames();
        let delay_len = self.delay.len();

        if let Some(meter) = &mut self.meter {
            meter.boost = [0.0; 3];
            meter.clip = 0.0;
            meter.sc = sc.is_some();
            meter.wave.begin();
        }
        let mut peaks = [0.0_f32; 3];
        let trace_divisor = (self.rate * 0.006).round().max(1.0) as usize;
        let config = self.band_configs(p[7] >= 0.5);
        let smooth = (1.0 - (-1.0 / (0.015 * self.rate)).exp()) as f32;
        let x_smooth = (1.0 - (-16.0 / (0.020 * self.rate)).exp()) as f32;
        let rms = (p[5] >= 0.5).then(|| (-1.0 / (0.010 * self.rate)).exp() as f32);
        let output = gain((p[1] - 0.5) * 48.0);
        let mut low = (crossover_hz(p[3]) as f32).clamp(30.0, 12_000.0);
        let mut high = (crossover_hz(p[4]) as f32).clamp(40.0, 16_000.0);
        if high < low * 1.26 {
            high = (low * 1.26).min(16_000.0);
            low = low.min(high / 1.26);
        }
        let targets = [low.ln(), high.ln()];
        let mut c = self.coefficients();
        for (index, frame) in frames.iter_mut().enumerate() {
            if self.control == 0 {
                self.control = 16;
                for (value, target) in self.xovers.iter_mut().zip(targets) {
                    *value += x_smooth * (target - *value);
                }
                c = self.coefficients();
            }
            self.control -= 1;
            let input_frame = *frame;
            let l = self.splitters[0].run(frame[0], count, c);
            let r = self.splitters[1].run(frame[1], count, c);
            let key = sc.map(|key| {
                let [l, r] = key.frames[index];
                self.splitters[2].run((l + r) * 0.5 * sc_gain, count, c)
            });
            let mut wet = [0.0; 2];
            let mut dry = [0.0; 2];
            let mut listen = [0.0; 2];
            let read = (self.write + delay_len - latency) % delay_len;
            for band in 0..3 {
                if !active[band] {
                    continue;
                }
                let input = [l[band], r[band]];
                let key = key.map_or(input, |key| [key[band]; 2]);
                let (gain, dynamic) = self.bands[band].update(key, rms, &config[band], smooth);
                self.reduction[band] = self.reduction[band].max(-dynamic);
                if let Some(meter) = &mut self.meter {
                    meter.boost[band] = meter.boost[band].max(dynamic);
                    meter.trace[band] = meter.trace[band].max(input[0].abs()).max(input[1].abs());
                }
                self.delay[self.write][band] = input;
                let delayed = self.delay[read][band];
                if solo.is_none_or(|selected| selected == band) {
                    for channel in 0..2 {
                        wet[channel] += delayed[channel] * gain;
                        dry[channel] += delayed[channel];
                        listen[channel] += key[channel];
                    }
                }
            }
            self.write = (self.write + 1) % delay_len;
            self.output += smooth * (output - self.output);
            if p[9] < 0.5 {
                self.mix += smooth * (p[12] - self.mix);
            }
            for channel in 0..2 {
                let value = if p[9] >= 0.5 {
                    listen[channel]
                } else {
                    dry[channel] + self.mix * (wet[channel] - dry[channel])
                } * self.output;
                let ceiling = 0.966_050_86;
                let threshold = 0.75 * ceiling;
                frame[channel] = if p[8] >= 0.5 && value.abs() > threshold {
                    (threshold
                        + (ceiling - threshold)
                            * ((value.abs() - threshold) / (ceiling - threshold)).tanh())
                    .copysign(value)
                } else {
                    value
                };
                if let Some(meter) = &mut self.meter {
                    peaks[channel] = peaks[channel].max(frame[channel].abs());
                    if value.abs() > frame[channel].abs() {
                        meter.clip = meter
                            .clip
                            .max(20.0 * (value.abs() / frame[channel].abs()).log10());
                    }
                }
            }
            if let Some(meter) = &mut self.meter {
                peaks[2] = peaks[2].max(input_frame[0].abs()).max(input_frame[1].abs());
                meter.wave.push(0, (input_frame[0] + input_frame[1]) * 0.5);
                meter.wave.push(1, (frame[0] + frame[1]) * 0.5);
                meter.trace_count += 1;
                if meter.trace_count == trace_divisor {
                    meter.trace_count = 0;
                    for (index, band) in self.bands.iter().enumerate() {
                        meter.wave.push(
                            2 + index * 2,
                            if active[index] {
                                meter.trace[index]
                            } else {
                                0.0
                            },
                        );
                        meter.wave.push(
                            3 + index * 2,
                            if active[index] {
                                band.above_envelope.max(band.slow_envelope)
                            } else {
                                0.0
                            },
                        );
                    }
                    meter.trace = [0.0; 3];
                }
            }
        }
        if let Some(meter) = &mut self.meter {
            let decay = (-(frames.len() as f64) / (0.3 * self.rate)).exp() as f32;
            for (held, peak) in meter.peaks.iter_mut().zip(peaks) {
                *held = peak.max(*held * decay);
            }
            meter.wave.end();
        }
        for (band, active) in self.bands.iter_mut().zip(active) {
            if !active {
                band.level = -120.0;
                band.above_envelope = 0.0;
                band.slow_envelope = 0.0;
                band.below_envelope = 0.0;
                band.mean_square = 0.0;
            }
        }
    }
}

impl Processor for Prism {
    fn is_idle(&self) -> bool {
        self.gate.is_asleep()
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
        let silent = crate::quiet_audio(frames)
            && context.sidechain.is_none_or(|key| {
                key.frames.len() < frames.len() || crate::quiet_audio(&key.frames[..frames.len()])
            });
        if silent && self.gate.sleeps() {
            self.reduction = [0.0; 3];
            for _ in frames {
                self.delay[self.write] = [[0.0; 2]; 3];
                self.write = (self.write + 1) % self.delay.len();
            }
            self.gate.sleep();
            return;
        }
        let slept = self.gate.wake();
        if slept > 0 {
            let meter = self.meter.take();
            replay(slept, remaining, context, |silence, context, _| {
                self.run(silence, context);
            });
            self.meter = meter;
        }
        self.run(frames, context);
        self.gate.observe(silent && crate::quiet_audio(frames));
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Fixed(20))
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        crate::swap_meter(self, previous, |effect| &mut effect.meter).is_some()
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert_with(PrismMeter::new);
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        Some(self.meter.as_ref()?.wave.readback())
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(12)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.meter else { return };
        output[..3].copy_from_slice(&self.reduction);
        output[3..6].copy_from_slice(&meter.boost);
        output[6..9].copy_from_slice(&self.bands.each_ref().map(|band| band.level));
        output[9..12].copy_from_slice(&meter.peaks);
        output[13..].copy_from_slice(&[
            self.rate as f32,
            self.latency_frames() as f32,
            f32::from(u8::from(meter.sc)),
            meter.clip,
            3.0 - (self.params[2] * 2.0).round(),
            self.xovers[0].exp(),
            self.xovers[1].exp(),
        ]);
    }

    fn observed_gain(&self) -> f32 {
        self.reduction.into_iter().fold(0.0, f32::max)
    }

    fn reset(&mut self) {
        self.reduction = [0.0; 3];
        if let Some(meter) = &mut self.meter {
            meter.peaks = [0.0; 3];
            meter.boost = [0.0; 3];
            meter.clip = 0.0;
            meter.sc = false;
            meter.trace = [0.0; 3];
            meter.trace_count = 0;
            meter.wave.reset();
        }
        self.splitters = Default::default();
        let config = self.band_configs(false);
        self.bands = std::array::from_fn(|i| Band {
            above_threshold: config[i].above.threshold,
            below_threshold: config[i].below.threshold,
            gain: config[i].gain,
            level: -120.0,
            ..Band::default()
        });
        self.delay.fill([[0.0; 2]; 3]);
        self.write = 0;
        self.control = 0;
        self.gate = SleepGate::default();
        self.xovers = [
            crossover_hz(self.params[3]).ln() as f32,
            crossover_hz(self.params[4]).ln() as f32,
        ];
        self.mix = self.params[12];
        self.output = 1.0;
    }

    fn latency_frames(&self) -> usize {
        (f64::from(self.params[6]) * 0.010 * self.rate).round() as usize
    }

    fn tail_frames(&self) -> u64 {
        self.latency_frames() as u64 + u64::from((self.rate * 0.5) as u32)
    }

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Some(parameter) = self.params.get_mut(index as usize) {
            *parameter = value.clamp(0.0, 1.0);
            self.gate.stay_awake();
        }
    }
}

#[cfg(test)]
mod tests;
