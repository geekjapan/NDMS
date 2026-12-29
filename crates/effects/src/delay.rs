// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Delay at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod chamber;
pub use chamber::{ChamberIrPreview, encode_chamber_ir, encode_chamber_ir_pairs};
mod history;
mod reverb;
pub use reverb::reverb_comb_wrap_selftest;

use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, Fused, ProcessContext, Processor};

#[allow(clippy::approx_constant)] // The persisted preset uses a rounded dry trim.
const DEFAULTS: [f32; 25] = [
    1.0,
    0.35,
    0.35,
    2.0 / 7.0,
    2.0 / 7.0,
    0.0,
    0.38,
    0.0,
    0.0,
    0.3,
    0.15,
    0.0,
    0.3,
    0.5,
    0.70711,
    0.0,
    0.0,
    1.0,
    0.0,
    1.0,
    0.5,
    0.0,
    0.0,
    1.0,
    0.0,
];
const NAMES: [&str; 25] = [
    "Sync",
    "Time L",
    "Time R",
    "Div L",
    "Div R",
    "Link L/R",
    "Feedback",
    "Spread",
    "Ping-Pong",
    "Wow Rate",
    "Wow Depth",
    "Freeze",
    "Dry/Wet",
    "Output",
    "Dry Level",
    "Diffuse",
    "Low Cut",
    "High Cut",
    "Tape Mode",
    "Fade on Change",
    "Width",
    "Bass Mono",
    "Wet Only",
    "Latency Comp",
    "View",
];
const DIVISIONS: [f64; 8] = [0.25, 1.0 / 3.0, 0.5, 0.75, 2.0 / 3.0, 1.0, 1.5, 2.0];

pub(crate) fn prepare(
    id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    match id {
        "delay" => Ok(Box::new(Delay::new(state, spec)?)),
        "reverb" => reverb::prepare(state, spec),
        "chamber" => chamber::prepare(state, spec),
        _ => Err(EffectError::Unsupported(id.into())),
    }
}

struct Ring {
    data: Vec<f32>,
    write: usize,
}

impl Ring {
    fn new(size: usize) -> Self {
        Self {
            data: vec![0.0; size],
            write: 0,
        }
    }

    fn power_of_two(max_delay: usize) -> Self {
        Self::new((max_delay + 9).next_power_of_two().max(16))
    }

    fn clear(&mut self) {
        self.data.fill(0.0);
        self.write = 0;
    }

    fn push(&mut self, value: f32) {
        self.data[self.write] = value;
        self.write += 1;
        if self.write == self.data.len() {
            self.write = 0;
        }
    }

    fn advance_empty(&mut self, frames: usize) {
        let len = self.data.len();
        self.write = (self.write + frames % len) % len;
    }

    fn tap(&self, offset: isize) -> f32 {
        self.data[self.write.wrapping_sub(1).wrapping_add_signed(-offset) & (self.data.len() - 1)]
    }

    fn linear(&self, delay: f32) -> f32 {
        let index = delay as isize;
        let fraction = delay - index as f32;
        let a = self.tap(index);
        fraction.fma(self.tap(index + 1) - a, a)
    }

    fn read(&self, delay: f64) -> f32 {
        let size = self.data.len();
        let delay = delay.clamp(0.0, size as f64 - 2.0);
        let mut position = self.write as f64 - delay;
        if position < 0.0 {
            position += size as f64;
        }
        let i = position as usize;
        let fraction = (position - i as f64) as f32;
        let a = self.data[if i < size { i } else { 0 }];
        let b = self.data[if i + 1 < size { i + 1 } else { (i + 1) - size }];
        fraction.fma(b - a, a)
    }

    fn diffuse(&mut self, input: f32, gain: f32) -> f32 {
        let delayed = self.data[self.write];
        let value = finite(gain.fma(delayed, input));
        self.push(value);
        (-gain).fma(value, delayed)
    }
}

#[derive(Default)]
struct Sleep {
    quiet: u64,
    peak: f32,
    idle: bool,
}

impl Sleep {
    fn observe(&mut self, silent: bool, output: f32, feed: f32, frames: usize, flight: u64) {
        self.peak = if feed > self.peak {
            feed
        } else {
            self.peak * 0.90
        };
        if silent && output <= 1.0e-5 && self.peak <= 1.0e-5 {
            self.quiet = self.quiet.saturating_add(frames as u64);
            self.idle = self.quiet > flight + 16_384;
        } else {
            self.quiet = 0;
            self.idle = false;
        }
    }
}

use crate::quiet_audio as silent;

fn index(names: &[&str], key: &str) -> Option<u32> {
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(key))
        .map(|i| i as u32)
}

fn normalized<const N: usize>(
    state: &DeviceState<'_>,
    defaults: [f32; N],
) -> Result<[f32; N], EffectError> {
    let values = state.parameters(defaults)?;
    if values.iter().any(|value| !value.is_finite()) {
        return Err(EffectError::Invalid(
            "non-finite time effect parameter".into(),
        ));
    }
    Ok(values.map(|value| value.clamp(0.0, 1.0)))
}

fn finite(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

fn exp_map(value: f32, low: f64, high: f64) -> f64 {
    low * (high / low).powf(f64::from(value))
}

fn one_pole(hz: f64, rate: f64) -> f32 {
    (1.0 - (-std::f64::consts::TAU * hz.min(rate * 0.45).max(5.0) / rate).exp()) as f32
}

fn sin_phase(phase: f32) -> f32 {
    // Use the f32 values of the pinned FastMath polynomial coefficients.
    let phase = phase - phase.floor() - 0.5;
    let square = phase * phase;
    -phase
        * square.fma(
            square.fma((-57.133_476_f32).fma(square, 78.333_176), -41.13684),
            6.279744,
        )
}

fn tanh_precise(x: f32) -> f32 {
    if x.abs() >= 4.2 {
        return x.signum();
    }
    let square = x * x;
    let numerator = x * square.fma(square.fma(square + 378.0, 17_325.0), 135_135.0);
    let denominator = square.fma(
        square.fma(28.0_f32.fma(square, 3150.0), 62_370.0),
        135_135.0,
    );
    numerator / denominator
}

fn loop_count(feedback: f64) -> f64 {
    if feedback == 0.0 {
        1.0
    } else {
        1.0 + (1.0e-6_f64.ln() / feedback.ln()).ceil()
    }
}

struct Delay {
    params: [f32; 25],
    rate: f64,
    spb: f64,
    phase: f64,
    current: [f64; 2],
    previous: [f64; 2],
    fade_frames: usize,
    fade_position: usize,
    lines: [Ring; 2],
    diffusion: [[Ring; 2]; 2],
    hp: Frame,
    lp: Frame,
    tape: Frame,
    mono: f32,
    sleep: Sleep,
    empty_loop: bool,
    meter: Option<history::EchoMeter>,
}

impl Delay {
    fn new(state: &DeviceState<'_>, spec: DspPrepareSpec) -> Result<Self, EffectError> {
        state.reject_bytes()?;
        let params = normalized(state, DEFAULTS)?;
        let rate = spec.sample_rate;
        let need = (rate * 2.0) as usize + (rate * 0.12) as usize + 4;
        let fade_frames = ((rate * 0.030) as usize).max(64);
        Ok(Self {
            params,
            rate,
            spb: 0.0,
            phase: 0.0,
            current: [0.0; 2],
            previous: [0.0; 2],
            fade_frames,
            fade_position: fade_frames,
            lines: std::array::from_fn(|_| Ring::power_of_two(need)),
            diffusion: [[0.00201, 0.00343], [0.00229, 0.00387]]
                .map(|pair| pair.map(|seconds| Ring::new(((rate * seconds) as usize).max(1)))),
            hp: [0.0; 2],
            lp: [0.0; 2],
            tape: [0.0; 2],
            mono: 0.0,
            sleep: Sleep::default(),
            empty_loop: true,
            meter: None,
        })
    }

    fn clear_loop(&mut self) {
        self.lines.iter_mut().for_each(Ring::clear);
        for ring in self.diffusion.iter_mut().flatten() {
            ring.data.fill(0.0);
        }
        self.hp = [0.0; 2];
        self.lp = [0.0; 2];
        self.tape = [0.0; 2];
        self.mono = 0.0;
        self.sleep = Sleep::default();
        self.empty_loop = true;
    }

    fn diffusion_delay(&self) -> usize {
        self.diffusion[0].iter().map(|ring| ring.data.len()).sum()
    }

    fn target(&self, spb: f64) -> [f64; 2] {
        let samples = |channel: usize| {
            if self.params[0] >= 0.5 && spb > 0.0 {
                DIVISIONS[(self.params[3 + channel] * 7.0).round() as usize] * spb
            } else {
                (f64::from(self.params[1 + channel]) * 2000.0).max(1.0) * 0.001 * self.rate
            }
        };
        let left = samples(0);
        let right = if self.params[5] >= 0.5 {
            left
        } else {
            samples(1)
        };
        let comp = if self.params[23] >= 0.5 {
            self.diffusion_delay() as f64
        } else {
            0.0
        };
        [
            left,
            right + f64::from(self.params[7] * 50.0) * 0.001 * self.rate,
        ]
        .map(|delay| (delay - comp).clamp(1.0, self.lines[0].data.len() as f64 - 3.0))
    }
}

impl Processor for Delay {
    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Some(parameter) = self
            .params
            .get_mut(index as usize)
            .filter(|_| value.is_finite())
        {
            *parameter = value.clamp(0.0, 1.0);
            self.sleep = Sleep::default();
        }
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        match id {
            0 => self.clear_loop(),
            1 => {
                let spb = self.spb;
                self.reset();
                self.spb = spb;
            }
            _ => return false,
        }
        true
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::CompleteHistory {
            header: 11,
            lengths: &history::LENGTHS,
        })
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        let Some(previous) = (previous as &mut dyn std::any::Any).downcast_mut::<Self>() else {
            return false;
        };
        std::mem::swap(&mut self.meter, &mut previous.meter);
        true
    }

    fn enable_scope_sampling(&mut self) {
        self.meter
            .get_or_insert_with(|| history::EchoMeter::new(self.rate));
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(3)
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        Some(self.meter.as_ref()?.readback())
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let [wet, left, right] = self.meter.as_ref().map_or([0.0; 3], |meter| meter.peaks);
        let [ms_left, ms_right] = self
            .current
            .map(|delay| (delay * 1000.0 / self.rate) as f32);
        output.copy_from_slice(&[
            wet,
            left,
            right,
            0.0,
            self.rate as f32,
            if self.spb > 0.0 {
                (self.rate * 60.0 / self.spb) as f32
            } else {
                0.0
            },
            self.diffusion_delay() as f32,
            f32::from(u8::from(self.params[11] >= 0.5)),
            ms_left,
            ms_right,
            self.latency_frames() as f32,
        ]);
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        if id != 0 {
            return None;
        }
        let p = self.params;
        let (clocked, [left, right], frozen) = match crate::device_text::scope::<11>(observer) {
            Some(sc) => (
                sc[5] > 0.,
                [f64::from(sc[8]), f64::from(sc[9])],
                sc[7] >= 0.5,
            ),
            None => (
                self.spb > 0.,
                self.current.map(|delay| delay * 1000.0 / self.rate),
                p[11] >= 0.5,
            ),
        };
        let ping = if p[8] >= 0.5 { " - ping-pong" } else { "" };
        let feedback = p[6] * 100.0;
        let mix = p[12] * 100.0;
        if frozen {
            return Some(format!(
                "Freeze: loop held, input muted - {left:.0} ms / {right:.0} ms - mix {mix:.0} %"
            ));
        }
        if p[0] >= 0.5 && clocked {
            let names = ["1/16", "1/8T", "1/8", "1/8.", "1/4T", "1/4", "1/4.", "1/2"];
            let left = (p[3] * 7.0).round() as usize;
            let right = if p[5] >= 0.5 {
                left
            } else {
                (p[4] * 7.0).round() as usize
            };
            return Some(format!(
                "Sync {} / {}{ping} - feedback {feedback:.0} % - mix {mix:.0} %",
                names[left], names[right]
            ));
        }
        Some(format!(
            "Free {left:.0} ms / {right:.0} ms{ping} - feedback {feedback:.0} % - mix {mix:.0} %"
        ))
    }

    fn reset(&mut self) {
        if let Some(meter) = &mut self.meter {
            meter.reset();
        }
        self.clear_loop();
        for ring in self.diffusion.iter_mut().flatten() {
            ring.write = 0;
        }
        self.phase = 0.0;
        self.current = [0.0; 2];
        self.previous = [0.0; 2];
        self.fade_position = self.fade_frames;
        self.spb = 0.0;
    }

    fn is_idle(&self) -> bool {
        self.params[11] < 0.5 && self.sleep.idle
    }

    fn tail_frames(&self) -> u64 {
        if self.params[11] >= 0.5 {
            return u64::MAX;
        }
        let capacity = self.lines[0].data.len() as f64;
        let delay = if self.params[0] >= 0.5 {
            capacity
        } else {
            let target = self.target(0.0);
            target
                .into_iter()
                .chain(self.current)
                .chain(self.previous)
                .fold(1.0_f64, f64::max)
        };
        let diffusion = self
            .diffusion
            .iter()
            .flatten()
            .map(|ring| ring.data.len())
            .max()
            .unwrap_or(1) as f64;
        let diffusion_tail = diffusion * 2.0 * loop_count(0.62 * f64::from(self.params[15]));
        let filter_tail = self.rate * 0.15;
        ((delay + diffusion_tail + filter_tail) * loop_count(f64::from(self.params[6].min(0.98))))
            .ceil() as u64
    }

    fn prepare_offline_span(&mut self, _span: &mut usize) {
        if let Some(meter) = &mut self.meter {
            meter.prepare_offline_span();
        }
    }

    fn advance_offline_history(&mut self, frames: usize) {
        if let Some(meter) = &mut self.meter {
            meter.prepare_offline_span();
            meter.silence(frames, self.rate);
        }
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        if context.bpm.is_finite() && context.bpm > 0.0 {
            self.spb = self.rate * 60.0 / context.bpm;
        }
        let p = self.params;
        let ping = p[8] >= 0.5;
        let freeze = p[11] >= 0.5;
        let tape = p[18] >= 0.5;
        let fade = p[19] >= 0.5;
        let wet_only = p[22] >= 0.5;
        let feedback = if freeze { 1.0 } else { p[6].min(0.98) };
        let mix = if wet_only { 1.0 } else { p[12] };
        let dry = (1.0 - mix) * (2.0 * p[14] * p[14]);
        let output = p[13] * 2.0;
        let width = p[20] * 2.0;
        let target = self.target(self.spb);
        if self.current[0] == 0.0 {
            self.current = target;
            self.previous = target;
        }
        if fade {
            if self.fade_position == self.fade_frames
                && self
                    .current
                    .iter()
                    .zip(target)
                    .any(|(current, target)| (target - current).abs() > 0.5)
            {
                self.previous = self.current;
                self.current = target;
                self.fade_position = 0;
            }
        } else {
            self.fade_position = self.fade_frames;
        }

        let phase_inc = exp_map(p[9], 0.05, 8.0) / self.rate;
        let wow_depth = p[10] * if tape { 12.0 } else { 6.0 } * (self.rate / 44100.0) as f32;
        let in_silent = silent(frames);
        if in_silent && !freeze && self.sleep.idle {
            self.phase = (self.phase + phase_inc * frames.len() as f64).fract();
            if let Some(meter) = &mut self.meter {
                meter.silence(frames.len(), self.rate);
            }
            return;
        }

        // Before the first input (or after clearing), the rings and all filter
        // memories contain zeros. Advance the clocks without interpolating zeros.
        if self.empty_loop
            && !freeze
            && self.phase < 1.0
            && phase_inc <= 1.0
            && (fade || self.current == target)
            && frames
                .iter()
                .all(|frame| frame[0].to_bits() | frame[1].to_bits() == 0)
        {
            for _ in 0..frames.len() {
                self.phase += phase_inc;
                if self.phase >= 1.0 {
                    self.phase -= 1.0;
                }
            }
            self.fade_position = self
                .fade_position
                .saturating_add(frames.len())
                .min(self.fade_frames);
            for ring in self
                .lines
                .iter_mut()
                .chain(self.diffusion.iter_mut().flatten())
            {
                ring.advance_empty(frames.len());
            }
            if output.is_sign_negative() {
                frames.fill([-0.0; 2]);
            }
            if let Some(meter) = &mut self.meter {
                meter.push_silence(frames.len(), self.rate);
            }
            let flight =
                self.current[0].max(self.current[1]).ceil() as u64 + self.diffusion_delay() as u64;
            self.sleep.observe(true, 0.0, 0.0, frames.len(), flight);
            return;
        }
        self.empty_loop = false;

        let hp = one_pole(exp_map(p[16], 20.0, 2000.0), self.rate);
        let lp = one_pole(exp_map(p[17], 200.0, 20_000.0), self.rate);
        let tape_coefficient = one_pole(8000.0, self.rate);
        let drive = 1.0 + 2.0 * p[6];
        let inverse_drive = tanh_precise(drive).recip();
        let diffusion_gain = (0.62 * f64::from(p[15])) as f32;
        let mono_coefficient = one_pole(exp_map(p[21], 30.0, 500.0), self.rate);
        let mut output_peak = 0.0_f32;
        let mut feed_peak = 0.0_f32;

        if let Some(meter) = &mut self.meter {
            meter.begin(frames.len(), self.rate);
        }
        for frame in frames.iter_mut() {
            if fade {
                self.fade_position = (self.fade_position + 1).min(self.fade_frames);
            } else {
                for (tap, target) in self.current.iter_mut().zip(target) {
                    *tap += (target - *tap).clamp(-0.06, 0.06);
                }
            }
            let wobble = f64::from(sin_phase(self.phase as f32) * wow_depth);
            self.phase += phase_inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            let modulation = [wobble, -wobble];
            let taps: Frame = std::array::from_fn(|channel| {
                let read = |delay| {
                    self.lines[channel].linear(
                        ((delay + modulation[channel]) as f32 - 1.0)
                            .clamp(0.0, (self.lines[channel].data.len() - 1) as f32),
                    )
                };
                let current = read(self.current[channel]);
                if self.fade_position == self.fade_frames {
                    current
                } else {
                    let blend = self.fade_position as f32 / self.fade_frames as f32;
                    (1.0 - blend).fma(read(self.previous[channel]), current * blend)
                }
            });
            let input = frame.map(finite);
            let feedback_taps = if ping { [taps[1], taps[0]] } else { taps };
            for channel in 0..2 {
                let mut feed = if freeze {
                    feedback_taps[channel]
                } else {
                    input[channel] + feedback_taps[channel] * feedback
                };
                if !freeze {
                    if p[16] > 0.001 {
                        self.hp[channel] = hp.fma(feed - self.hp[channel], self.hp[channel]);
                        feed -= self.hp[channel];
                    }
                    if p[17] < 0.999 {
                        self.lp[channel] = lp.fma(feed - self.lp[channel], self.lp[channel]);
                        feed = self.lp[channel];
                    }
                    if tape {
                        self.tape[channel] =
                            tape_coefficient.fma(feed - self.tape[channel], self.tape[channel]);
                        feed = tanh_precise(self.tape[channel] * drive) * inverse_drive;
                    }
                }
                for diffuser in &mut self.diffusion[channel] {
                    feed = diffuser.diffuse(feed, diffusion_gain);
                }
                feed = finite(feed);
                feed_peak = feed_peak.max(feed.abs());
                self.lines[channel].push(feed);
            }
            let wet = if width != 1.0 || p[21] > 0.001 {
                let mid = (taps[0] + taps[1]) * 0.5;
                let mut side = (taps[0] - taps[1]) * 0.5 * width;
                if p[21] > 0.001 {
                    self.mono = mono_coefficient.fma(side - self.mono, self.mono);
                    side -= self.mono;
                }
                [mid + side, mid - side]
            } else {
                taps
            };
            for channel in 0..2 {
                frame[channel] = finite(dry.fma(input[channel], mix * wet[channel]) * output);
                output_peak = output_peak.max(frame[channel].abs());
            }
            if let Some(meter) = &mut self.meter {
                meter.push(input, wet, *frame, (wet[0] + wet[1]) * 0.5, mix);
            }
        }
        if let Some(meter) = &mut self.meter {
            meter.end();
        }
        let flight =
            self.current[0].max(self.current[1]).ceil() as u64 + self.diffusion_delay() as u64;
        self.sleep.observe(
            in_silent && !freeze,
            output_peak,
            feed_peak,
            frames.len(),
            flight,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(id: &str, frames: &mut [Frame], overrides: &[(u32, f32)]) {
        let mut effect = prepare(
            id,
            &DeviceState {
                params: &[],
                bytes: None,
            },
            DspPrepareSpec {
                sample_rate: 48_000.0,
                max_block: 128,
            },
        )
        .unwrap();
        for &(index, value) in overrides {
            effect.set_parameter(index, value);
        }
        for (index, block) in frames.chunks_mut(128).enumerate() {
            let start = index * 128;
            effect.process(
                block,
                ProcessContext {
                    start_frame: start as u64,
                    beat: start as f64 / 24_000.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
        }
    }

    #[test]
    fn empty_loop_keeps_meter_history_and_resumes_after_automation_and_clear() {
        let make = || {
            let mut delay = Delay::new(
                &DeviceState {
                    params: &[],
                    bytes: None,
                },
                DspPrepareSpec {
                    sample_rate: 8_000.0,
                    max_block: 512,
                },
            )
            .unwrap();
            delay.enable_scope_sampling();
            delay
        };
        let mut reference = make();
        let mut optimized = make();
        let mut start = 0;
        for index in 0..83 {
            let bpm = if index < 7 { 120.0 } else { 180.0 };
            for delay in [&mut reference, &mut optimized] {
                if index == 7 {
                    delay.set_parameter(9, 1.0);
                    delay.set_parameter(15, 0.45);
                    delay.set_parameter(18, 1.0);
                }
                if index == 65 {
                    assert!(delay.device_action(0, 0, 0.0));
                }
                if index == 66 {
                    delay.set_parameter(13, -0.0);
                }
                if index == 69 {
                    delay.set_parameter(13, 0.5);
                    delay.set_parameter(19, 0.0);
                }
            }
            reference.empty_loop = false;
            let mut expected = vec![[0.0; 2]; 512 - (index * 17) % 113];
            if index == 52 {
                assert!(reference.is_idle() && optimized.is_idle());
            }
            if index == 52 || index == 71 {
                expected[0] = [0.375, -0.25];
            }
            let mut actual = expected.clone();
            let context = ProcessContext {
                start_frame: start,
                beat: start as f64 / 4_000.0,
                bpm,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            };
            reference.process(&mut expected, context);
            optimized.process(&mut actual, context);
            let bits = |f: &Frame| f.map(f32::to_bits);
            assert!(
                actual.iter().map(bits).eq(expected.iter().map(bits)),
                "block {index}"
            );
            assert_eq!(optimized.is_idle(), reference.is_idle());
            let before = reference.observed_layers().unwrap();
            let after = optimized.observed_layers().unwrap();
            for (layer, len) in history::LENGTHS.into_iter().enumerate() {
                let mut a = vec![0.0; len];
                let mut b = vec![0.0; len];
                assert_eq!(before.read(layer as i32, &mut a), len);
                assert_eq!(after.read(layer as i32, &mut b), len);
                assert!(
                    a.into_iter()
                        .map(f32::to_bits)
                        .eq(b.into_iter().map(f32::to_bits))
                );
            }
            start += actual.len() as u64;
        }
    }

    #[test]
    fn empty_loop_keeps_wow_readback_at_extreme_fractional_rate() {
        let rate = f64::from(f32::MIN_POSITIVE);
        let mut delay = Delay::new(
            &DeviceState {
                params: &[],
                bytes: None,
            },
            DspPrepareSpec {
                sample_rate: rate,
                max_block: 64,
            },
        )
        .unwrap();
        delay.set_parameter(9, 1.0);
        delay.enable_scope_sampling();
        let mut frames = [[0.0; 2]; 64];
        delay.process(
            &mut frames,
            ProcessContext {
                start_frame: 0,
                beat: 0.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        assert_eq!(frames, [[0.0; 2]; 64]);
        // The legacy f32 WOW phase overflows at this supported rate.
        let mut wet = [0.0; history::LENGTHS[2]];
        let count = delay.observed_layers().unwrap().read(2, &mut wet);
        assert_eq!(count, wet.len());
        assert!(wet[count - 1].is_nan());
    }

    #[test]
    fn wow_keeps_the_reference_fractional_echo_position() {
        let mut frames = vec![[0.0; 2]; 18_577];
        frames[6_576][0] = 1.0;
        render("delay", &mut frames, &[(12, 1.0)]);
        // The original LFO selects a fractional tap of 531/1024 at frame 18,576.
        assert_eq!(frames[18_576], [493.0 / 1024.0, 0.0]);
    }

    #[test]
    fn echo_feedback_rounds_before_mixing_with_new_input() {
        let mut frames = vec![[0.0; 2]; 24_001];
        frames[0][0] = 0.31;
        frames[12_000][0] = 0.21;
        render("delay", &mut frames, &[(10, 0.0), (12, 1.0)]);
        assert_eq!(frames[24_000], [0.327_799_98, 0.0]);
    }

    #[test]
    fn reverb_width_preserves_the_early_reflection_gain() {
        let mut frames = [[0.0; 2]; 344];
        frames[0][0] = 1.0;
        render("reverb", &mut frames, &[(2, 0.0), (12, 1.0)]);
        assert_eq!(frames[343], [0.085_934_64, 0.020_400_617]);
    }
}
