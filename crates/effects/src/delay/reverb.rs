// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Reverb at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{
    Ring, exp_map, finite,
    history::{EchoMeter, LENGTHS},
    index, normalized, one_pole, silent, sin_phase,
};
use crate::idle::{SleepGate, replay};
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, Fused, ProcessContext, Processor};

#[allow(clippy::approx_constant)] // The persisted preset uses a rounded dry trim.
const DEFAULTS: [f32; 22] = [
    0.55, 0.5, 0.1, 0.6, 0.6, 0.0, 0.85, 0.6, 0.3, 0.25, 0.0, 0.0, 0.3, 0.5, 0.70711, 1.0, 1.0,
    0.0, 0.0, 0.0, 1.0, 0.0,
];
const NAMES: [&str; 22] = [
    "Decay",
    "HF Damp",
    "Pre-Delay",
    "Size",
    "Diffusion",
    "Low Cut",
    "High Cut",
    "Width",
    "Mod Rate",
    "Mod Depth",
    "Algorithm",
    "Freeze",
    "Dry/Wet",
    "Output",
    "Dry Level",
    "Early Refl",
    "Mod on Tail",
    "Vintage",
    "Bass Mono",
    "Wet Only",
    "Latency Comp",
    "View",
];
const COMB: [f32; 8] = [
    1116.0, 1188.0, 1277.0, 1356.0, 1422.0, 1491.0, 1557.0, 1617.0,
];
const ALLPASS: [f64; 4] = [556.0, 441.0, 341.0, 225.0];
const DIFFUSION: [f64; 4] = [0.00083, 0.00121, 0.00211, 0.00297];
const EARLY_MS: [f64; 8] = [7.3, 11.9, 16.1, 23.4, 29.7, 37.9, 47.3, 61.1];
const EARLY_GAIN: [f32; 8] = [1.0, 0.78, 0.86, 0.62, 0.66, 0.5, 0.42, 0.34];

pub(super) fn prepare(
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    let params = normalized(state, DEFAULTS)?;
    let rate = spec.sample_rate;
    let scale = rate / 44100.0;
    let diffusion = DIFFUSION.map(|seconds| ((rate * seconds) as usize).max(1));
    Ok(Box::new(Reverb {
        params,
        control: Control::new(params, rate, diffusion.iter().sum()),
        rate,
        phase: 0.0,
        span: -1.0,
        combs: std::array::from_fn(|_| {
            COMB.map(|length| Comb {
                ring: Ring::new((f64::from(length) * scale * f64::from(1.6_f32)) as usize + 4),
                store: 0.0,
            })
        }),
        allpasses: std::array::from_fn(|channel| {
            ALLPASS.map(|length| Ring::new(((length + 23.0 * channel as f64) * scale) as usize + 2))
        }),
        diffusion: diffusion.map(Ring::new),
        pre: std::array::from_fn(|_| Ring::new((rate * 0.34) as usize + 4)),
        hp: [0.0; 2],
        previous: [0.0; 2],
        lp: [0.0; 2],
        vintage_lp: 0.0,
        mono: 0.0,
        gate: SleepGate::default(),
        call_phase: 0.0,
        meter: None,
    }))
}

struct Comb {
    ring: Ring,
    store: f32,
}

impl Comb {
    fn process(&mut self, input: f32, delay: f32, feedback: f32, damping: f32) -> f32 {
        let size = self.ring.data.len();
        let mut position = self.ring.write as f32 - delay.clamp(1.0, size as f32 - 2.0);
        if position < 0.0 {
            position += size as f32;
        }
        let i = position as usize;
        let fraction = position - i as f32;
        let a = self.ring.data[if i < size { i } else { 0 }];
        let b = self.ring.data[if i + 1 < size { i + 1 } else { i + 1 - size }];
        let output = fraction.fma(b - a, a);
        self.store = finite(output.fma(1.0 - damping, self.store * damping));
        self.ring.push(finite(self.store.fma(feedback, input)));
        finite(output)
    }
}

/// Exercises the production comb read when floating-point wrapping rounds to the line length.
pub fn reverb_comb_wrap_selftest() -> bool {
    let mut tested = 0;
    for size in [1000, 1500, 2000, 2500, 3000, 4000] {
        for write in [2, 100, size / 2, size - 3] {
            let head = write as f32;
            let delay = head.next_up();
            let position = (head - delay) + size as f32;
            if position as usize != size {
                continue;
            }
            let mut comb = Comb {
                ring: Ring::new(size),
                store: 0.0,
            };
            comb.ring.data[0] = 1.0;
            comb.ring.write = write;
            if comb.process(0.0, delay, 0.0, 0.0) != 1.0 {
                return false;
            }
            tested += 1;
        }
    }
    tested > 0
}

struct Control {
    freeze: bool,
    early: bool,
    mod_tail: bool,
    vintage: bool,
    mono_on: bool,
    rt60: f64,
    effective_pre: f64,
    mod_inc: f64,
    early_samples: [f64; 8],
    feedback: [f32; 8],
    damping: f32,
    span_target: f32,
    diffusor_gain: f32,
    allpass_gain: f32,
    mod_depth: f32,
    hp: f32,
    lp: f32,
    vintage_lp: f32,
    mono: f32,
    mix: f32,
    dry: f32,
    output: f32,
    width: f32,
}

impl Control {
    fn new(p: [f32; 22], rate: f64, diffusion_samples: usize) -> Self {
        let scale = rate / 44100.0;
        let freeze = p[11] >= 0.5;
        let vintage = p[17] >= 0.5;
        let wet_only = p[19] >= 0.5;
        let algorithm = (p[10] * 3.0).round() as usize;
        let span_target = (0.55_f32 + p[3] * (1.6 - 0.55)) * [1.0, 0.62, 0.82, 0.9][algorithm];
        let rt60 = exp_map(p[0], 0.2, 12.0);
        let mix = if wet_only { 1.0 } else { p[12] };
        let pre = f64::from(p[2] * 200.0) * 0.001 * rate;
        let effective_pre = if p[20] >= 0.5 {
            (pre - diffusion_samples as f64).max(0.0)
        } else {
            pre
        };
        let early_scale = [1.0, 0.45, 0.28, 0.7][algorithm] * (0.5 + f64::from(p[3]) * 0.8);
        let hp = (-std::f64::consts::TAU * exp_map(p[5], 20.0, 1000.0) / rate).exp() as f32;
        let lp =
            (1.0 - (-std::f64::consts::TAU * exp_map(p[6], 1000.0, 20_000.0) / rate).exp()) as f32;
        Self {
            freeze,
            early: p[15] >= 0.5 && !freeze,
            mod_tail: p[16] >= 0.5,
            vintage,
            mono_on: p[18] > 0.001,
            rt60,
            effective_pre,
            mod_inc: f64::from(exp_map(p[8], 0.05, 5.0) as f32) / rate,
            early_samples: EARLY_MS.map(|ms| (ms * early_scale * 0.001 * rate).min(rate * 0.11)),
            feedback: COMB.map(|length| {
                let loop_seconds = f64::from(length) * scale * f64::from(span_target) / rate;
                if freeze {
                    1.0
                } else {
                    10.0_f64.powf(-3.0 * loop_seconds / rt60).min(0.995) as f32
                }
            }),
            damping: if freeze { 0.0 } else { p[1] * 0.4 },
            span_target,
            diffusor_gain: (0.25 + p[4] * 0.45 + if algorithm == 2 { 0.1 } else { 0.0 }).min(0.75),
            allpass_gain: 0.4 + p[4] * 0.35,
            mod_depth: p[9] * if vintage { 18.0 } else { 12.0 } * scale as f32,
            hp,
            lp,
            vintage_lp: one_pole(7000.0, rate),
            mono: one_pole(exp_map(p[18], 30.0, 500.0), rate),
            mix,
            dry: (1.0 - mix) * (2.0 * p[14] * p[14]),
            output: p[13] * 2.0,
            width: p[7].fma(1.8, 0.2),
        }
    }
}

struct Reverb {
    params: [f32; 22],
    control: Control,
    rate: f64,
    phase: f64,
    span: f32,
    combs: [[Comb; 8]; 2],
    allpasses: [[Ring; 4]; 2],
    diffusion: [Ring; 4],
    pre: [Ring; 2],
    hp: Frame,
    previous: Frame,
    lp: Frame,
    vintage_lp: f32,
    mono: f32,
    gate: SleepGate,
    /// Modulation phase at the start of the current call.
    call_phase: f64,
    meter: Option<EchoMeter>,
}

impl Reverb {
    fn rings(&mut self) -> impl Iterator<Item = &mut Ring> {
        self.combs
            .iter_mut()
            .flatten()
            .map(|comb| &mut comb.ring)
            .chain(self.allpasses.iter_mut().flatten())
            .chain(&mut self.diffusion)
            .chain(&mut self.pre)
    }

    fn kill_tail(&mut self) {
        self.rings().for_each(|ring| ring.data.fill(0.0));
        for comb in self.combs.iter_mut().flatten() {
            comb.store = 0.0;
        }
        self.hp = [0.0; 2];
        self.previous = [0.0; 2];
        self.lp = [0.0; 2];
        self.vintage_lp = 0.0;
        self.mono = 0.0;
        self.gate.edited();
    }
}

impl Processor for Reverb {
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
            let value = value.clamp(0.0, 1.0);
            if value != *parameter {
                *parameter = value;
                let diffusion = self.diffusion.iter().map(|ring| ring.data.len()).sum();
                self.control = Control::new(self.params, self.rate, diffusion);
            }
            self.gate.edited();
        }
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        match id {
            0 => self.kill_tail(),
            1 => self.reset(),
            _ => return false,
        }
        true
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::CompleteHistory {
            header: 11,
            lengths: &LENGTHS,
        })
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        crate::swap_meter(self, previous, |effect| &mut effect.meter).is_some()
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert_with(|| EchoMeter::new(self.rate));
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(3)
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        Some(self.meter.as_ref()?.readback())
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let [wet, left, right] = self.meter.as_ref().map_or([0.0; 3], |meter| meter.peaks);
        let delay = self
            .diffusion
            .iter()
            .map(|line| line.data.len())
            .sum::<usize>();
        output.copy_from_slice(&[
            wet,
            left,
            right,
            0.0,
            self.rate as f32,
            self.latency_frames() as f32,
            self.control.rt60 as f32,
            (self.control.effective_pre * 1000.0 / self.rate) as f32,
            delay as f32,
            f32::from(u8::from(self.control.freeze)),
            f32::from(u8::from(self.control.early)),
        ]);
    }

    fn device_text(&self, id: i32) -> Option<String> {
        if id != 0 {
            return None;
        }
        let p = self.params;
        let name = ["Hall", "Room", "Plate", "Chamber"][(p[10] * 3.0).round() as usize];
        if self.control.freeze {
            return Some(format!(
                "Freeze: {name} tail held, input muted - damp {:.0} % - mix {:.0} %",
                p[1] * 100.0,
                p[12] * 100.0
            ));
        }
        let early = if p[15] >= 0.5 {
            " - early reflections"
        } else {
            ""
        };
        let vintage = if p[17] >= 0.5 { " - vintage" } else { "" };
        Some(format!(
            "{name} - RT60 {:.2} s - pre {:.0} ms - diffuse {:.0} % - mix {:.0} %{early}{vintage}",
            self.control.rt60,
            p[2] * 200.0,
            p[4] * 100.0,
            self.control.mix * 100.0
        ))
    }

    fn reset(&mut self) {
        if let Some(meter) = &mut self.meter {
            meter.reset();
        }
        self.kill_tail();
        self.rings().for_each(|ring| ring.write = 0);
        self.phase = 0.0;
        self.span = -1.0;
        self.gate = SleepGate::default();
    }

    fn is_idle(&self) -> bool {
        !self.control.freeze && self.gate.is_asleep()
    }

    fn tail_frames(&self) -> u64 {
        if self.control.freeze {
            return u64::MAX;
        }
        ((self.control.rt60 * 2.0 + 0.6) * self.rate).ceil() as u64 + 16_384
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
            self.call_phase = self.phase;
        }
        if self.span < 0.0 {
            self.span = self.control.span_target;
        }
        let freeze = self.control.freeze;
        let in_silent = silent(frames);
        if in_silent && !freeze && self.gate.sleeps() {
            self.phase = (self.phase + self.control.mod_inc * frames.len() as f64).fract();
            if let Some(meter) = &mut self.meter {
                meter.silence(frames.len(), self.rate);
            }
            self.gate.sleep();
            return;
        }
        let slept = self.gate.wake();
        if slept > 0 {
            let meter = self.meter.take();
            self.phase = self.call_phase;
            replay(slept, remaining, context, |silence, _, _| {
                self.run(silence);
            });
            self.meter = meter;
        }
        let (output_peak, feed_peak) = self.run(frames);
        let flight = self.pre[0].data.len() as f64
            + 1617.0 * self.rate / 44100.0 * f64::from(self.control.span_target)
            + 2000.0;
        self.gate.observe_tail(
            in_silent && !freeze && output_peak <= 1.0e-5,
            feed_peak,
            flight as usize,
        );
    }
}

impl Reverb {
    /// Returns the peaks of the output and of the signal that entered the tank.
    fn run(&mut self, frames: &mut [Frame]) -> (f32, f32) {
        let c = &self.control;
        let scale = (self.rate / 44100.0) as f32;
        let input_gain = if c.freeze { 0.0 } else { 0.015 };
        let mut output_peak = 0.0_f32;
        let mut feed_peak = 0.0_f32;
        if let Some(meter) = &mut self.meter {
            meter.begin(frames.len(), self.rate);
        }
        for frame in frames.iter_mut() {
            let dry = frame.map(finite);
            self.span = (c.span_target - self.span).fma(0.002, self.span);
            for (ring, sample) in self.pre.iter_mut().zip(dry) {
                ring.data[ring.write] = sample;
            }
            let lfo = sin_phase(self.phase as f32);
            self.phase += c.mod_inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            let (comb_mod, pre_mod) = if c.mod_tail {
                (lfo * c.mod_depth, 0.0)
            } else {
                (0.0, f64::from(lfo.fma(0.5, 0.5) * c.mod_depth))
            };
            let pre_delay = c.effective_pre + pre_mod;
            let mut feed = (self.pre[0].read(pre_delay) + self.pre[1].read(pre_delay)) * input_gain;
            if c.vintage {
                self.vintage_lp = finite(c.vintage_lp.fma(feed - self.vintage_lp, self.vintage_lp));
                feed = self.vintage_lp;
            }
            for line in &mut self.diffusion {
                feed = line.diffuse(feed, c.diffusor_gain);
            }
            feed_peak = feed_peak.max(feed.abs());

            let mut wet = [0.0; 2];
            for (channel, sample) in wet.iter_mut().enumerate() {
                let modulation = if channel == 0 { comb_mod } else { -comb_mod };
                for (k, comb) in self.combs[channel].iter_mut().enumerate() {
                    let delay = COMB[k] * scale * self.span;
                    *sample += comb.process(feed, delay + modulation, c.feedback[k], c.damping);
                }
                for allpass in &mut self.allpasses[channel] {
                    let delayed = finite(allpass.data[allpass.write]);
                    let input = finite(*sample);
                    allpass.push(finite(delayed.fma(c.allpass_gain, input)));
                    *sample = finite(delayed - input);
                }
            }

            if c.early {
                let mut reflections = [0.0; 2];
                for (k, delay) in c.early_samples.iter().enumerate() {
                    let delay = pre_delay + delay;
                    let reflection = (self.pre[0].read(delay) + self.pre[1].read(delay))
                        * 0.5
                        * EARLY_GAIN[k]
                        * 0.32;
                    reflections[k & 1] += reflection;
                    reflections[1 - (k & 1)] = reflection.fma(0.35, reflections[1 - (k & 1)]);
                }
                wet[0] += reflections[0];
                wet[1] += reflections[1];
            }
            for channel in 0..2 {
                self.pre[channel].push(dry[channel]);
                self.hp[channel] =
                    finite(c.hp * (self.hp[channel] + wet[channel] - self.previous[channel]));
                self.previous[channel] = finite(wet[channel]);
                self.lp[channel] =
                    finite(c.lp.fma(self.hp[channel] - self.lp[channel], self.lp[channel]));
            }

            let mid = (self.lp[0] + self.lp[1]) * 0.5;
            let mut side = (self.lp[0] - self.lp[1]) * 0.5 * c.width;
            if c.mono_on {
                self.mono = finite(c.mono.fma(side - self.mono, self.mono));
                side -= self.mono;
            }
            let mut wet_frame = [mid + side, mid - side];
            for (channel, wet) in wet_frame.iter_mut().enumerate() {
                *wet = finite(*wet * c.mix);
                if wet.abs() > 1.2 {
                    *wet = wet.signum() * (1.2 + (wet.abs() - 1.2).tanh());
                }
                if c.vintage {
                    *wet = (*wet * 2048.0).round() / 2048.0;
                }
                frame[channel] = finite(dry[channel].fma(c.dry, *wet) * c.output);
                output_peak = output_peak.max(frame[channel].abs());
            }
            if let Some(meter) = &mut self.meter {
                meter.push(dry, wet_frame, *frame, mid, 1.0);
            }
        }
        if let Some(meter) = &mut self.meter {
            meter.end();
        }
        (output_peak, feed_peak)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comb_damping_rounds_the_stored_contribution_first() {
        let mut comb = Comb {
            ring: Ring::new(4),
            store: 0.0,
        };
        let echoes = [0.125, 0.0625, 0.0, 0.0].map(|input| comb.process(input, 1.0, 1.0, 0.2));
        assert_eq!(echoes, [0.0, 0.125, 0.1625, 0.15]);
    }
}
