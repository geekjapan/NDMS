// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Chamber at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod algo;
mod ir;
pub use ir::{
    ChamberIrPreview, encode_cut as encode_cut_chamber_ir, encode_user as encode_chamber_ir,
};
mod kernel;
mod rebuild;

use std::sync::Arc;

use super::{Ring, exp_map, finite, index, normalized, silent, tanh_precise};
use crate::idle::{SleepGate, replay};
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, ProcessContext, Processor};

const CHUNK: usize = 64;
const EMPTY_STATE: &[u8] = b"CHMB\x01\x00\x00\x00\x00\x00\x00\x00";
const DEFAULTS: [f32; 46] = [
    0.5,
    0.35,
    1.0,
    1.0,
    std::f32::consts::FRAC_1_SQRT_2,
    0.0,
    0.0,
    0.0,
    1.0,
    0.0,
    0.5,
    0.2,
    0.0,
    0.0,
    1.0,
    0.0,
    0.588,
    0.5,
    0.7,
    0.613,
    0.2,
    0.0,
    0.6,
    0.25,
    0.0,
    0.0,
    0.0,
    0.41,
    0.3,
    0.5,
    1.0,
    1.0,
    0.0,
    0.5,
    0.5,
    1.0,
    0.5,
    0.0,
    0.548,
    0.6666667,
    0.5,
    0.0,
    0.5,
    0.0,
    1.0,
    0.0,
];
const NAMES: [&str; 46] = [
    "Blend",
    "Dry/Wet",
    "Conv On",
    "Algo On",
    "Dry Level",
    "Routing",
    "IR",
    "IR Start",
    "IR Decay",
    "IR Attack",
    "IR Size",
    "Conv Predelay",
    "Conv Sync",
    "IR Reverse",
    "IR True Stereo",
    "Algo Mode",
    "Algo Decay",
    "Algo Size",
    "Algo Diffusion",
    "Algo Damping",
    "Algo Predelay",
    "Algo Sync",
    "Algo Low Decay",
    "Algo High Decay",
    "Freeze",
    "Freeze In",
    "Algo Vintage",
    "Mod Rate",
    "Mod Depth",
    "Shimmer Amount",
    "Shimmer Pitch",
    "Shimmer Feedback",
    "EQ Low Cut",
    "EQ Low Gain",
    "EQ High Shelf",
    "EQ High Cut",
    "EQ Position",
    "Duck Amount",
    "Duck Release",
    "Output",
    "Width",
    "Bass Mono",
    "Quality",
    "Wet Only",
    "Zero Latency",
    "View",
];
const DIVISIONS: [f64; 13] = [
    1.0 / 16.0,
    1.0 / 12.0,
    1.0 / 8.0,
    1.0 / 6.0,
    1.0 / 4.0,
    1.0 / 3.0,
    3.0 / 8.0,
    1.0 / 2.0,
    2.0 / 3.0,
    3.0 / 4.0,
    1.0,
    1.5,
    2.0,
];

pub(super) fn prepare(
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    let params = normalized(state, DEFAULTS)?;
    let rate = spec.sample_rate;
    let user_ir = ir::decode(state.bytes)?.map(Arc::new);
    let convolution = rebuild::Convolution::new(&params, rate, user_ir)?;
    Ok(Box::new(Chamber {
        params,
        preview_generation: 1,
        meter: None,
        binary_state: state
            .bytes
            .filter(|bytes| !bytes.is_empty())
            .unwrap_or(EMPTY_STATE)
            .to_vec(),
        rate,
        spb: rate * 0.5,
        convolution,
        algo: algo::Algo::new(rate),
        predelay: std::array::from_fn(|_| Predelay::new(rate)),
        eq: std::array::from_fn(|_| Biquad::default()),
        eq_params: None,
        mix: Mix::default(),
        algorithm_quiet: 0,
        tank: TankChunk::default(),
        gate: SleepGate::default(),
    }))
}

fn big_block(rate: f64) -> usize {
    if rate <= 50_000.0 {
        1024
    } else if rate <= 100_000.0 {
        2048
    } else {
        4096
    }
}

fn build(
    params: &[f32; 46],
    rate: f64,
    user_ir: Option<Arc<ir::Source>>,
) -> Result<Box<rebuild::Prepared>, EffectError> {
    let choice = (params[6] * 16.0).round() as usize;
    let show = if choice < 16 {
        Some(ir::builtin(choice))
    } else {
        user_ir.as_deref()
    };
    let absent = ir::Source::silent(rate);
    let impulse = show.unwrap_or(&absent);
    let true_stereo = params[14] >= 0.5;
    use kernel::Path;
    let mono = true_stereo && impulse.channels.len() == 2;
    let (channels, paths) = match impulse.channels.len() {
        1 => (
            vec![0],
            vec![
                Path {
                    input: 0,
                    output: 0,
                    impulse: 0,
                },
                Path {
                    input: 1,
                    output: 1,
                    impulse: 0,
                },
            ],
        ),
        2 => (
            vec![0, 1],
            vec![
                Path {
                    input: 0,
                    output: 0,
                    impulse: 0,
                },
                Path {
                    input: usize::from(!mono),
                    output: 1,
                    impulse: 1,
                },
            ],
        ),
        4 if true_stereo => (
            vec![0, 1, 2, 3],
            vec![
                Path {
                    input: 0,
                    output: 0,
                    impulse: 0,
                },
                Path {
                    input: 0,
                    output: 1,
                    impulse: 1,
                },
                Path {
                    input: 1,
                    output: 0,
                    impulse: 2,
                },
                Path {
                    input: 1,
                    output: 1,
                    impulse: 3,
                },
            ],
        ),
        4 => (
            vec![0, 3],
            vec![
                Path {
                    input: 0,
                    output: 0,
                    impulse: 0,
                },
                Path {
                    input: 1,
                    output: 1,
                    impulse: 1,
                },
            ],
        ),
        _ => {
            return Err(EffectError::Unsupported(
                "Chamber three-channel impulse response".into(),
            ));
        }
    };
    if impulse.channels[0].len() < 4 {
        return Err(EffectError::Invalid(
            "Chamber impulse response has fewer than four frames".into(),
        ));
    }
    let grid = |index: usize| (params[index] * 4000.0).round() / 4000.0;
    let attack = grid(9);
    let quality = (params[42] * 2.0).round() as usize;
    let shape = ir::Shape {
        start: grid(7),
        end: grid(8),
        attack_ms: 500.0 * attack * attack,
        size: exp_map(grid(10), 0.5, 2.0) as f32,
        reverse: params[13] >= 0.5,
        max_seconds: [3.0, 6.0, 10.0][quality],
    };
    let response = if show.is_some() {
        ir::shape(impulse, &channels, &shape, rate)
    } else {
        Vec::new()
    };
    let result_wave = if response.is_empty() {
        None
    } else {
        let right = if response.len() == 4 {
            3
        } else {
            response.len() - 1
        };
        Some(channel_envelope(&[&response[0], &response[right]]))
    };
    let kernel = kernel::Kernel::new(&response, paths, mono, params[44] >= 0.5, big_block(rate));
    Ok(Box::new(rebuild::Prepared {
        kernel,
        key: rebuild::signature(params),
        waves: Arc::new(ChamberWaves {
            choice,
            user_ir,
            result_wave,
        }),
    }))
}

fn one_pole(hz: f64, rate: f64) -> f32 {
    (1.0 - (-std::f64::consts::TAU * hz.min(rate * 0.49).max(1.0) / rate).exp()) as f32
}

fn flush(sample: f32) -> f32 {
    if sample.abs() >= 1.0e-20 {
        finite(sample)
    } else {
        0.0
    }
}

fn cubic(previous: f32, current: f32, next: f32, after: f32, fraction: f32) -> f32 {
    let c1 = 0.5 * (next - previous);
    let c2 = (-2.5_f32).mul_add(current, previous) + 2.0 * next - 0.5 * after;
    let c3 = (0.5 * (after - previous)) + 1.5 * (current - next);
    c3.mul_add(fraction, c2)
        .mul_add(fraction, c1)
        .mul_add(fraction, current)
}

fn soft_clip(sample: f32) -> f32 {
    let magnitude = sample.abs();
    if magnitude <= 1.0 {
        sample
    } else {
        (1.0 + 0.6 * tanh_precise((magnitude - 1.0) / 0.6)).copysign(sample)
    }
}

fn linear_to_db(value: f32) -> f32 {
    let bits = value.to_bits();
    let exponent = ((bits >> 23) as i32 - 127) as f32;
    let mantissa = f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000) - 1.0;
    let poly = 0.04400469_f32
        .mul_add(mantissa, -0.19031903)
        .mul_add(mantissa, 0.41234422)
        .mul_add(mantissa, -0.70777017)
        .mul_add(mantissa, 1.4417403);
    6.0206 * mantissa.mul_add(poly, exponent)
}

fn db_to_linear(db: f32) -> f32 {
    let exponent = db * 0.1660964;
    let whole = exponent.floor();
    let fraction = exponent - whole;
    let poly = 0.00015404_f32
        .mul_add(fraction, 0.00133336)
        .mul_add(fraction, 0.00961813)
        .mul_add(fraction, 0.05550411)
        .mul_add(fraction, 0.2402265)
        .mul_add(fraction, std::f32::consts::LN_2)
        .mul_add(fraction, 1.0);
    poly * f32::from_bits(((whole as i32 + 127) as u32) << 23)
}

#[derive(Default)]
struct Biquad {
    coefficients: Option<[f32; 5]>,
    z: [Frame; 2],
}

impl Biquad {
    fn tick(&mut self, mut sample: Frame) -> Frame {
        if let Some([b0, b1, b2, a1, a2]) = self.coefficients {
            for (value, state) in sample.iter_mut().zip(&mut self.z) {
                let input = *value;
                let output = b0.mul_add(input, state[0]);
                state[0] = flush((-a1).mul_add(output, b1 * input) + state[1]);
                state[1] = flush((-a2).mul_add(output, b2 * input));
                *value = output;
            }
        }
        sample
    }

    fn update(&mut self, coefficients: Option<[f64; 6]>) {
        let was_active = self.coefficients.is_some();
        self.coefficients = coefficients
            .map(|[b0, b1, b2, a0, a1, a2]| [b0, b1, b2, a1, a2].map(|value| (value / a0) as f32));
        if !was_active {
            self.z = [[0.0; 2]; 2];
        }
    }
}

#[allow(clippy::approx_constant)] // Nota rounds the Butterworth Q to four decimal places.
fn cut(hz: f64, rate: f64, high_pass: bool) -> [f64; 6] {
    let (sin, cos) = (std::f64::consts::TAU * hz.min(rate * 0.45) / rate).sin_cos();
    let alpha = sin / (2.0 * 0.7071);
    let gain = if high_pass { 1.0 + cos } else { 1.0 - cos };
    [
        gain * 0.5,
        if high_pass { -gain } else { gain },
        gain * 0.5,
        1.0 + alpha,
        -2.0 * cos,
        1.0 - alpha,
    ]
}

fn shelf(hz: f64, db: f64, rate: f64, high: bool) -> [f64; 6] {
    let (sin, cos) = (std::f64::consts::TAU * hz.min(rate * 0.45) / rate).sin_cos();
    let gain = 10.0_f64.powf(db / 40.0);
    let x = gain + 1.0;
    let y = gain - 1.0;
    let z = gain.sqrt() * sin * std::f64::consts::SQRT_2;
    if high {
        [
            gain * (x + y * cos + z),
            -2.0 * gain * (y + x * cos),
            gain * (x + y * cos - z),
            x - y * cos + z,
            2.0 * (y - x * cos),
            x - y * cos - z,
        ]
    } else {
        [
            gain * (x - y * cos + z),
            2.0 * gain * (y - x * cos),
            // Nota's sign for `y * cos`, not the textbook shelf's. It lifts the lows far beyond `db`.
            gain * (x + y * cos - z),
            x + y * cos + z,
            -2.0 * (y + x * cos),
            x + y * cos - z,
        ]
    }
}

struct Predelay {
    lines: [Ring; 2],
    current: f32,
}

impl Predelay {
    fn new(rate: f64) -> Self {
        Self {
            lines: std::array::from_fn(|_| Ring::power_of_two((2.6 * rate) as usize + 8)),
            current: -1.0,
        }
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(Ring::clear);
        self.current = -1.0;
    }

    fn tick(&mut self, frame: Frame, target: f32, glide: f32) -> Frame {
        if self.current < 0.0 {
            self.current = target;
        }
        self.current = glide.mul_add(target - self.current, self.current);
        for (line, input) in self.lines.iter_mut().zip(frame) {
            line.push(input);
        }
        self.lines.each_ref().map(|line| line.linear(self.current))
    }

    fn target(value: f32, sync: bool, spb: f64, rate: f64) -> f32 {
        let value64 = f64::from(value);
        let samples = if sync {
            DIVISIONS[(value * 12.0).round() as usize] * spb
        } else {
            0.5 * value64 * value64 * rate
        };
        samples.min(2.5 * rate) as f32
    }
}

struct Mix {
    conv_active: bool,
    algo_active: bool,
    conv: f32,
    algo: f32,
    feed: f32,
    wet: f32,
    dry: f32,
    /// Output gain at the end of the current chunk, held for the whole chunk.
    output: f32,
    width: f32,
    duck_env: f32,
    duck_gain: f32,
    bass: Frame,
}

impl Default for Mix {
    fn default() -> Self {
        Self {
            conv_active: true,
            algo_active: true,
            conv: 0.0,
            algo: 0.0,
            feed: 1.0,
            wet: 0.0,
            dry: 1.0,
            output: 1.0,
            width: 1.0,
            duck_env: 0.0,
            duck_gain: 1.0,
            bass: [0.0; 2],
        }
    }
}

struct Chamber {
    params: [f32; 46],
    binary_state: Vec<u8>,
    preview_generation: u32,
    meter: Option<[f32; 4]>,
    rate: f64,
    spb: f64,
    convolution: rebuild::Convolution,
    algo: algo::Algo,
    predelay: [Predelay; 2],
    eq: [Biquad; 4],
    eq_params: Option<[f32; 4]>,
    mix: Mix,
    algorithm_quiet: usize,
    tank: TankChunk,
    gate: SleepGate,
}

impl Chamber {
    fn update_eq(&mut self) {
        let params: [f32; 4] = self.params[32..36].try_into().unwrap();
        if self.eq_params == Some(params) {
            return;
        }
        self.eq_params = Some(params);
        let [low_cut, low_shelf, high_shelf, high_cut] = params;
        let low = exp_map(low_cut, 20.0, 2000.0);
        let high = exp_map(high_cut, 1000.0, 20_000.0);
        let low_db = (f64::from(low_shelf) - 0.5) * 36.0;
        let high_db = (f64::from(high_shelf) - 0.5) * 36.0;
        for (filter, coefficients) in self.eq.iter_mut().zip([
            (low_cut > 0.001).then(|| cut(low, self.rate, true)),
            (low_db.abs() > 0.05).then(|| shelf((low * 2.0).max(250.0), low_db, self.rate, false)),
            (high_db.abs() > 0.05)
                .then(|| shelf((high * 0.5).min(4000.0), high_db, self.rate, true)),
            (high_cut < 0.999 && high < self.rate * 0.45).then(|| cut(high, self.rate, false)),
        ]) {
            filter.update(coefficients);
        }
    }

    /// Process a span that begins at `position` in its call.
    fn run(&mut self, frames: &mut [Frame], mut position: usize, call_end: usize) -> Block {
        let ends = position + frames.len() == call_end;
        let rate = self.rate;
        let p = self.params;
        let freeze = p[24] >= 0.5;
        let conv_on = p[2] >= 0.5;
        let algo_on = p[3] >= 0.5;
        let wet_only = p[43] >= 0.5;
        let serial = p[5] >= 0.5;
        let eq_position = (p[36] * 2.0).round() as usize;
        let out_gain = 10.0_f32.powf((-24.0 + 36.0 * p[39]) / 20.0);
        let width = p[40] * 2.0;
        let mono = if p[41] > 0.001 {
            one_pole(exp_map(p[41], 30.0, 500.0), rate)
        } else {
            0.0
        };
        let duck = p[37] * 24.0;
        let duck_release = (-1.0 / (exp_map(p[38], 20.0, 2000.0) * 0.001 * rate)).exp() as f32;
        let duck_attack = (-1.0 / (0.003 * rate)).exp() as f32;
        let conv_gain = if conv_on { (1.0 - p[0]).sqrt() } else { 0.0 };
        let algo_gain = if algo_on { p[0].sqrt() } else { 0.0 };
        let angle = p[1] * std::f32::consts::FRAC_PI_2;
        let wet_mix = if wet_only { 1.0 } else { angle.sin() };
        let dry_mix = if wet_only {
            0.0
        } else {
            angle.cos() * (2.0 * p[4] * p[4])
        };
        let smooth = (1.0 - (-1.0 / (0.015 * rate)).exp()) as f32;
        let glide = (1.0 - (-1.0 / (0.03 * rate)).exp()) as f32;
        let conv_pre = (Predelay::target(p[11], p[12] >= 0.5, self.spb, rate)
            - self.convolution.current.kernel.latency as f32)
            .max(0.0);
        let algo_pre = Predelay::target(p[20], p[21] >= 0.5, self.spb, rate);
        let control = algo::Control::new(&p);
        self.update_eq();

        let mix = &mut self.mix;
        if conv_on && !mix.conv_active {
            mix.conv_active = true;
            self.convolution.reset();
        }
        if algo_on && !mix.algo_active {
            mix.algo_active = true;
            self.algo.reset(false);
        }
        let mut output_peak = 0.0_f32;
        let mut meter = [0.0_f32; 4];
        let decay = (-(frames.len() as f64) / (0.3 * rate)).exp() as f32;
        let mut feed_peak = 0.0_f32;
        let feed_target: f32 = if freeze && p[25] < 0.5 { 0.0 } else { 1.0 };
        let mut rest = &mut *frames;
        while !rest.is_empty() {
            let chunk = (CHUNK - position % CHUNK).min(call_end - position);
            if position.is_multiple_of(CHUNK) {
                for _ in 0..chunk {
                    mix.output = smooth.mul_add(out_gain - mix.output, mix.output);
                }
            }
            let passed = position % CHUNK;
            if passed == 0 {
                self.tank = TankChunk::default();
                self.algo.start_chunk();
            }
            let taken = chunk.min(rest.len());
            let (frames, after) = std::mem::take(&mut rest).split_at_mut(taken);
            rest = after;
            position += frames.len();
            let mut conv = [[0.0; 2]; CHUNK];
            let mut algo = [[0.0; 2]; CHUNK];
            let mut algo_input = 0.0_f32;
            for (i, frame) in frames.iter_mut().enumerate() {
                *frame = frame.map(finite);
                let peak = frame[0].abs().max(frame[1].abs());
                if self.meter.is_some() {
                    meter[3] = meter[3].max(peak);
                }
                let detector_coeff = if peak > mix.duck_env {
                    duck_attack
                } else {
                    duck_release
                };
                mix.duck_env = detector_coeff.mul_add(mix.duck_env - peak, peak);
                mix.feed = smooth.mul_add(feed_target - mix.feed, mix.feed);
                let mut feed = frame.map(|sample| sample * mix.feed);
                feed_peak = feed_peak.max(feed[0].abs()).max(feed[1].abs());
                if eq_position == 0 {
                    feed = equalize(&mut self.eq, feed);
                }
                if mix.conv_active {
                    let input = self.predelay[0].tick(feed, conv_pre, glide);
                    conv[i] = self.convolution.tick(input);
                }
                if mix.algo_active {
                    let input = if serial && mix.conv_active {
                        conv[i]
                    } else {
                        feed
                    };
                    algo[i] = self.predelay[1].tick(input, algo_pre, glide);
                    algo_input = algo_input.max(algo[i][0].abs()).max(algo[i][1].abs());
                }
            }
            let tank = &mut self.tank;
            tank.input = tank.input.max(algo_input);
            if mix.algo_active && (tank.input > 0.0 || freeze || self.algorithm_quiet < 4096) {
                let mut silence = [[0.0; 2]; CHUNK];
                let skipped = std::mem::take(&mut tank.skipped);
                self.algo.process(&mut silence[..skipped], &control);
                self.algo.process(&mut algo[..frames.len()], &control);
                tank.output = algo[..frames.len()]
                    .iter()
                    .flatten()
                    .fold(tank.output, |peak, &sample| peak.max(sample.abs()));
                if taken == chunk {
                    self.algo.end_chunk();
                    if tank.input == 0.0 && tank.output < 1.0e-7 {
                        self.algorithm_quiet += passed + chunk;
                    } else {
                        self.algorithm_quiet = 0;
                    }
                    if self.algorithm_quiet >= 4096 {
                        self.algo.reset(false);
                    }
                }
            } else {
                tank.skipped += frames.len();
            }
            // Chamber measures the whole chunk before smoothing its target gain per sample.
            let duck_target = if duck > 0.01 {
                let db = linear_to_db(mix.duck_env.max(1.0e-6));
                db_to_linear(-duck * ((db + 42.0) / 30.0).clamp(0.0, 1.0))
            } else {
                1.0
            };
            for (i, frame) in frames.iter_mut().enumerate() {
                mix.conv = smooth.mul_add(conv_gain - mix.conv, mix.conv);
                mix.algo = smooth.mul_add(algo_gain - mix.algo, mix.algo);
                let mut wet: Frame = std::array::from_fn(|channel| {
                    conv[i][channel].mul_add(mix.conv, algo[i][channel] * mix.algo)
                });
                if eq_position == 1 {
                    wet = equalize(&mut self.eq, wet);
                }
                let mid = 0.5 * (wet[0] + wet[1]);
                mix.width = smooth.mul_add(width - mix.width, mix.width);
                let mut side = 0.5 * (wet[0] - wet[1]) * mix.width;
                if mono > 0.0 {
                    mix.bass[0] = mono.mul_add(side - mix.bass[0], mix.bass[0]);
                    mix.bass[1] = mono.mul_add(mix.bass[0] - mix.bass[1], mix.bass[1]);
                    side -= mix.bass[1];
                }
                mix.duck_gain = smooth.mul_add(duck_target - mix.duck_gain, mix.duck_gain);
                mix.wet = smooth.mul_add(wet_mix - mix.wet, mix.wet);
                mix.dry = smooth.mul_add(dry_mix - mix.dry, mix.dry);
                let mut result = [mid + side, mid - side];
                for (sample, dry) in result.iter_mut().zip(*frame) {
                    let wet = soft_clip(*sample * mix.duck_gain) * mix.wet;
                    if self.meter.is_some() {
                        meter[0] = meter[0].max(wet.abs());
                    }
                    *sample = dry.mul_add(mix.dry, wet);
                }
                if eq_position == 2 {
                    result = equalize(&mut self.eq, result);
                }
                *frame = result;
            }
            for frame in frames {
                *frame = frame.map(|sample| finite(sample * mix.output));
                output_peak = output_peak.max(frame[0].abs()).max(frame[1].abs());
                if self.meter.is_some() {
                    meter[1] = meter[1].max(frame[0].abs());
                    meter[2] = meter[2].max(frame[1].abs());
                }
            }
        }

        if let Some(held) = &mut self.meter {
            for (held, peak) in held.iter_mut().zip(meter) {
                *held = peak.max(*held * decay);
            }
        }
        if ends && !conv_on && mix.conv_active && mix.conv < 1.0e-4 {
            mix.conv_active = false;
            mix.conv = 0.0;
            self.convolution.reset();
        }
        if ends && !algo_on && mix.algo_active && mix.algo < 1.0e-4 {
            mix.algo_active = false;
            mix.algo = 0.0;
            self.algo.reset(false);
        }
        // Chamber.cpp allows a large convolution block and half a second for
        // the FDN, even with zero-latency convolution.
        let flight = f64::from(
            self.predelay[0]
                .current
                .max(self.predelay[1].current)
                .max(0.0),
        ) + big_block(rate) as f64
            + 0.5 * rate;
        Block {
            output_peak,
            feed_peak,
            flight: flight as usize,
        }
    }
}

fn equalize(filters: &mut [Biquad; 4], mut sample: Frame) -> Frame {
    for filter in filters {
        sample = filter.tick(sample);
    }
    sample
}

struct ChamberWaves {
    choice: usize,
    user_ir: Option<Arc<ir::Source>>,
    result_wave: Option<[f32; 512]>,
}

impl ChamberWaves {
    fn source(&self) -> Option<&ir::Source> {
        if self.choice < 16 {
            Some(ir::builtin(self.choice))
        } else {
            self.user_ir.as_deref()
        }
    }

    fn read(&self, layer: i32, output: &mut [f32]) -> usize {
        if layer == 2 {
            let Some(wave) = &self.result_wave else {
                return 0;
            };
            envelope(output, wave.len(), |frame| wave[frame]);
        } else {
            let Some(source) = self.source() else {
                return 0;
            };
            source_envelope(
                output,
                layer,
                [source.channels.len(), source.channels[0].len()],
                |channel, frame| source.channels[channel][frame].abs(),
            );
        }
        output.len()
    }
}

/// The source waves of Chamber::layerWave: the first channel on the left, the second of a pair or
/// the last of four on the right, each against its own peak.
fn source_envelope(
    output: &mut [f32],
    layer: i32,
    [channels, frames]: [usize; 2],
    level: impl Fn(usize, usize) -> f32,
) {
    let channel = match channels {
        _ if layer <= 0 => 0,
        4.. => 3,
        2..=3 => 1,
        _ => 0,
    };
    let peak = (0..frames)
        .map(|frame| level(channel, frame))
        .fold(1e-9, f32::max);
    envelope(output, frames, |frame| level(channel, frame));
    output.iter_mut().for_each(|column| *column /= peak);
}

fn envelope(output: &mut [f32], frames: usize, sample: impl Fn(usize) -> f32) {
    let count = output.len();
    for (index, sample_out) in output.iter_mut().enumerate() {
        let a = (frames as u64 * index as u64 / count as u64) as usize;
        let z = (frames as u64 * (index + 1) as u64 / count as u64) as usize;
        *sample_out = (a..z.max(a + 1)).map(&sample).fold(0.0, f32::max);
    }
}

fn channel_envelope(channels: &[&[f32]]) -> [f32; 512] {
    let mut output = [0.0; 512];
    envelope(&mut output, channels[0].len(), |frame| {
        channels
            .iter()
            .map(|channel| channel[frame].abs())
            .fold(0.0, f32::max)
    });
    let peak = output.iter().copied().fold(1e-12, f32::max);
    output.map(|value| value / peak)
}

impl Processor for Chamber {
    fn continue_morph_from(&mut self, previous: &mut dyn Processor) -> bool {
        let Some(old) = (previous as &mut dyn std::any::Any).downcast_mut::<Self>() else {
            return false;
        };
        if !self.convolution.can_accept_graph() {
            return false;
        }
        // Keep the new state, worker and observer. Carry the tank, pre-delay,
        // filters and gain ramps through the edit along with the convolution.
        std::mem::swap(self, old);
        std::mem::swap(&mut self.params, &mut old.params);
        std::mem::swap(&mut self.binary_state, &mut old.binary_state);
        std::mem::swap(&mut self.meter, &mut old.meter);
        std::mem::swap(&mut self.convolution, &mut old.convolution);
        if self.mix.conv_active && !self.gate.is_asleep() {
            self.convolution.continue_from(&mut old.convolution);
        }
        self.preview_generation = (self.preview_generation + 1) % 1_000_000;
        self.gate.stay_awake();
        true
    }

    fn prepare_offline_span(&mut self, span: &mut usize) {
        self.convolution.prepare_offline_span(self.rate, span);
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if self.supports_parameter(index) && value.is_finite() {
            let value = value.clamp(0.0, 1.0);
            if matches!(index, 15..=19 | 22..=24 | 26..=31) && self.params[index as usize] != value
            {
                self.preview_generation = (self.preview_generation + 1) % 1_000_000;
            }
            self.params[index as usize] = value;
            if matches!(index, 6..=10 | 13 | 14 | 42 | 44) {
                self.convolution.request(&self.params);
            }
            self.gate.stay_awake();
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Fixed(22))
    }

    /// The convolution owns its readers, so its tail moves as it does for an edit.
    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        self.continue_morph_from(previous)
            && crate::swap_meter(self, previous, |effect| effect).is_some()
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert([0.0; 4]);
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        Some(self.convolution.layers())
    }

    fn has_pending_update(&self) -> bool {
        self.convolution.pending() || self.convolution.count() > 1
    }

    fn wait_for_update(&self) {
        self.convolution.wait_for_build();
    }

    fn is_idle(&self) -> bool {
        // Pad auditions stop calling process entirely once every insert sleeps.
        self.gate.is_asleep() && self.params[24] < 0.5 && !self.has_pending_update()
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(5)
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let [wet, left, right, input] = self.meter.unwrap_or([0.0; 4]);
        let (seconds, rate, channels) =
            self.convolution
                .current
                .waves
                .source()
                .map_or((0.0, 0.0, 0.0), |source| {
                    (
                        source.channels[0].len() as f64 / source.rate,
                        source.rate,
                        source.channels.len() as f64,
                    )
                });
        let kernel_seconds = self.convolution.current.kernel.length as f64 / self.rate;
        output.copy_from_slice(&[
            wet,
            wet,
            left,
            right,
            -20.0 * self.mix.duck_gain.max(1e-6).log10(),
            0.0,
            self.convolution.current.kernel.latency as f32,
            self.rate as f32,
            u8::from(self.convolution.pending()) as f32,
            seconds as f32,
            rate as f32,
            channels as f32,
            kernel_seconds as f32,
            (self.rate * 60.0 / self.spb) as f32,
            f32::from(u8::from(self.params[24] >= 0.5)),
            big_block(self.rate) as f32,
            f32::from(u8::from(self.convolution.current.waves.user_ir.is_some())),
            input,
            self.convolution.count() as f32,
            kernel_seconds as f32,
            algo::Control::new(&self.params).preview_seconds() as f32,
            self.preview_generation as f32,
        ]);
    }

    fn read_layer_wave(&self, layer: i32, output: &mut [f32]) -> usize {
        match layer {
            3 => {
                if output.is_empty() {
                    return 0;
                }
                let rate = 16_000.0;
                let control = algo::Control::new(&self.params);
                let frames = (control.preview_seconds() * rate) as usize;
                let mut preview = algo::Algo::new(rate);
                preview.reset(true);
                let mut pcm = vec![[0.0; 2]; frames];
                pcm[0] = [1.0; 2];
                for chunk in pcm.chunks_mut(256) {
                    preview.start_chunk();
                    preview.process(chunk, &control);
                    preview.end_chunk();
                }
                let mut wave = [0.0; 512];
                envelope(&mut wave, frames, |index| {
                    pcm[index][0].abs().max(pcm[index][1].abs())
                });
                let peak = wave.iter().copied().fold(1e-12, f32::max);
                envelope(output, wave.len(), |frame| wave[frame] * peak.recip());
            }
            _ => return self.convolution.selected().waves.read(layer, output),
        }
        output.len()
    }

    fn device_text(&self, id: i32) -> Option<String> {
        let choice = (self.params[6] * 16.0).round() as usize;
        let user = self
            .convolution
            .selected()
            .waves
            .user_ir
            .as_ref()
            .map(|ir| ir.name.as_str());
        let item = ir::info(choice);
        match id {
            0 => Some(
                item.map(|(name, _)| name)
                    .or(user)
                    .unwrap_or("User IR — none loaded")
                    .into(),
            ),
            1 => Some(item.map_or("USER", |(_, category)| category).into()),
            2 => Some(user.unwrap_or_default().into()),
            10 => Some(ir::catalog()),
            _ => None,
        }
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        Some(self.binary_state.clone())
    }

    fn reset(&mut self) {
        if let Some(meter) = &mut self.meter {
            *meter = [0.0; 4];
        }
        self.spb = self.rate * 0.5;
        self.convolution.reset();
        self.algo.reset(true);
        self.predelay.iter_mut().for_each(Predelay::reset);
        self.eq
            .iter_mut()
            .for_each(|filter| filter.z = [[0.0; 2]; 2]);
        self.mix = Mix::default();
        self.algorithm_quiet = 0;
        self.gate = SleepGate::default();
    }

    fn tail_frames(&self) -> u64 {
        let p = self.params;
        if p[24] >= 0.5 && p[3] >= 0.5 {
            return u64::MAX;
        }
        let predelay = |value, sync: f32| {
            if sync >= 0.5 {
                2.5 * self.rate
            } else {
                0.5 * self.rate * f64::from(value) * f64::from(value)
            }
        };
        let conv = if p[2] >= 0.5 || self.mix.conv > 0.0 {
            predelay(p[11], p[12]) + self.convolution.tail_frames() as f64
        } else {
            0.0
        };
        let algo = if p[3] >= 0.5 || self.mix.algo > 0.0 {
            predelay(p[20], p[21]) + algo::Control::new(&p).tail_seconds() * self.rate
        } else {
            0.0
        };
        let total = if p[5] >= 0.5 {
            conv + algo
        } else {
            conv.max(algo)
        };
        (total + self.rate * 0.15).ceil() as u64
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
        if context.bpm.is_finite() && context.bpm > 0.0 {
            self.spb = (self.rate * 60.0 / context.bpm).max(1.0);
        }
        if self
            .convolution
            .install(self.mix.conv_active && !self.gate.is_asleep())
        {
            self.preview_generation = (self.preview_generation + 1) % 1_000_000;
        }
        let silent = silent(frames) && self.params[24] < 0.5;
        if silent && self.gate.sleeps() {
            self.gate.sleep();
            return;
        }
        let position = self.gate.call.offset();
        let call_end = position + remaining;
        let slept = self.gate.wake();
        if slept > 0 {
            let meter = self.meter.take();
            replay(slept, remaining, context, |silence, _, left| {
                self.run(silence, call_end - left, call_end);
            });
            self.meter = meter;
        }
        let block = self.run(frames, position, call_end);
        self.gate.observe_tail(
            silent && block.output_peak <= 1e-5,
            block.feed_peak,
            block.flight,
        );
    }
}

/// The chunk of a native call that the reverb tank is in. A span can end inside the chunk, but
/// the tank stops and starts with whole chunks.
#[derive(Default)]
struct TankChunk {
    input: f32,
    output: f32,
    skipped: usize,
}

struct Block {
    output_peak: f32,
    feed_peak: f32,
    flight: usize,
}
