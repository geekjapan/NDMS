// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Crush.cpp and Crush.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Biquad, Coeff, DcBlock, Ramp, exp_map, parameter_index, random};
use crate::fast_math::tanh;
use crate::idle::{SleepGate, replay};
use crate::{DeviceState, EffectError, Frame, Fused, ProcessContext, Processor, db_gain};
use std::f64::consts::TAU;

mod observation;
use observation::Meter;

const DEFAULTS: [f32; 14] = [
    0.55, 0.35, 0.0, 0.15, 0.0, 0.0, 0.85, 1.0, 0.0, 0.5, 0.333, 0.0, 0.0, 0.0,
];
const NAMES: [&str; 14] = [
    "Bits",
    "Rate",
    "Mode",
    "Dither",
    "Jitter",
    "Noise Floor",
    "Post Filter",
    "Dry/Wet",
    "Anti-Alias",
    "Output",
    "Drive",
    "Auto Gain",
    "DC Filter",
    "View",
];

pub(super) struct Crush {
    params: [f32; 14],
    rate: f64,
    hold: Frame,
    phase: [f64; 2],
    period: [f64; 2],
    anti_alias: [[Biquad; 2]; 2],
    lowpass: Frame,
    dc: [DcBlock; 2],
    power: [f64; 2],
    compensation: f32,
    output: Ramp,
    gate: SleepGate,
    seed: u32,
    meter: Option<Meter>,
}

impl Crush {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        let params = state
            .parameters(DEFAULTS)?
            .map(|value| value.clamp(0.0, 1.0));
        Ok(Self::from_params(params, rate))
    }

    fn from_params(params: [f32; 14], rate: f64) -> Self {
        Self {
            params,
            rate,
            hold: [0.0; 2],
            phase: [1.0; 2],
            period: [1.0; 2],
            anti_alias: Default::default(),
            lowpass: [0.0; 2],
            dc: Default::default(),
            power: [0.0; 2],
            compensation: 1.0,
            output: Default::default(),
            gate: SleepGate::default(),
            seed: 0xDEAD_BEEF,
            meter: None,
        }
    }
}

fn shape(value: f32, mode: u8) -> f32 {
    match mode {
        1 => tanh(value * 1.5) / 0.905,
        2 => {
            let threshold = 0.7_f32;
            let mut folded = (value * 2.5 + threshold) % (4.0 * threshold);
            if folded < 0.0 {
                folded += 4.0 * threshold;
            }
            1.0 - (folded - 2.0 * threshold).abs() / threshold
        }
        _ => value,
    }
}

impl Processor for Crush {
    fn is_idle(&self) -> bool {
        self.gate.is_asleep()
    }

    fn reset(&mut self) {
        let meter = self.meter.take();
        *self = Self::from_params(self.params, self.rate);
        self.meter = meter;
        if let Some(meter) = &mut self.meter {
            meter.reset(true);
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Deferred)
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(14)
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        let Some(previous) = crate::swap_meter(self, previous, |effect| &mut effect.meter) else {
            return false;
        };
        if let Some(meter) = &previous.meter {
            for (index, value) in previous.params.into_iter().enumerate() {
                meter.set_parameter(index, value);
            }
        }
        true
    }

    fn enable_scope_sampling(&mut self) {
        self.meter
            .get_or_insert_with(|| Meter::new(self.rate, self.params));
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        self.meter.as_ref().map(Meter::layers)
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        if id != 0 {
            return false;
        }
        if let Some(meter) = &mut self.meter {
            meter.reset(false);
        }
        self.gate.stay_awake();
        true
    }

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let mode = ["Digital", "Analog", "Fold"][(p[2] * 2.0).round() as usize];
        let rate = exp_map(p[1], 500.0, self.rate * 0.48);
        let mut text = format!(
            "{mode} - {:.1} bit - rate {rate:.0} Hz (hold {:.1}) - drive {:+.1} dB - wet {:.0} %",
            1.0 + p[0] * 23.0,
            (self.rate / rate).max(1.0),
            -12.0 + p[10] * 36.0,
            p[7] * 100.0
        );
        for (name, amount) in ["dither", "jitter", "noise"]
            .into_iter()
            .zip(p[3..6].iter().copied())
        {
            if amount > 0.001 {
                let _ = write!(text, " - {name} {:.0} %", amount * 100.0);
            }
        }
        let _ = write!(
            text,
            " - post filter {:.0} Hz - output {:+.1} dB",
            exp_map(p[6], 200.0, 20000.0),
            (p[9] - 0.5) * 24.0
        );
        for (name, enabled) in [
            (" - anti-alias", p[8]),
            (" - auto gain", p[11]),
            (" - DC filter", p[12]),
        ] {
            if enabled >= 0.5 {
                text.push_str(name);
            }
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{level, scope};
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<32>(observer)?;
        let folds = if sc[18] == 2.0 {
            format!(" - {} folds", sc[17] as i32)
        } else {
            String::new()
        };
        Some(format!(
            "in {} dBFS peak / {} RMS - out {} dBFS peak / {} RMS - crest {:.1} dB - peaks since reset in {}, out {} - {:.1} bit ({:.0} levels, quantisation noise {:.0} dB) - {:.0} Hz of {:.0} (hold {:.1} samples, Nyquist {:.0} Hz) - added content (THD+N) {:.1} % - images above Nyquist {} dB - driven peak x{:.2}{folds} - auto gain {:+.1} dB - CPU {:.2} %",
            level(sc[0]),
            level(sc[2]),
            level(sc[1]),
            level(sc[3]),
            sc[4],
            level(sc[25]),
            level(sc[24]),
            sc[8],
            sc[9],
            sc[10],
            sc[6],
            sc[5],
            sc[7],
            sc[20],
            sc[11] * 100.0,
            level(sc[12]),
            sc[16],
            sc[13],
            sc[14] * 100.0
        ))
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
        if let Some(meter) = &self.meter {
            meter.set_parameter(index as usize, self.params[index as usize]);
        }
        self.gate.edited();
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
        let silent = crate::quiet_audio(frames);
        // Every noise source draws from the generator, so the device sleeps only without one.
        let steady = self.params[3..6] == [0.0; 3];
        if silent && steady && self.gate.sleeps() {
            self.gate.sleep();
            return;
        }
        let slept = self.gate.wake();
        if slept > 0 {
            let meter = self.meter.take();
            replay(slept, remaining, context, |silence, _, left| {
                self.run(silence, left);
            });
            self.meter = meter;
        }
        let (peak, feed) = self.run(frames, remaining);
        let quiet = silent && steady && peak <= 1e-5;
        self.gate.observe_silent_tail(!silent, quiet, feed, 4096);
    }
}

impl Crush {
    /// Returns the peaks of the output and of the crushed path.
    fn run(&mut self, frames: &mut [Frame], ramp: usize) -> (f32, f32) {
        let [
            bit_knob,
            rate_knob,
            mode,
            dither,
            jitter,
            noise,
            filter,
            wet,
            aa,
            output,
            drive,
            auto,
            dc,
            _,
        ] = self.params;
        // One rounding here moves every quantisation step at high bit depths.
        let scale = 2.0_f32.powf(bit_knob.fma(23.0, 1.0)) - 1.0;
        let inverse = scale.recip();
        let target = exp_map(rate_knob, 500.0, self.rate * 0.48);
        let increment = target / self.rate;
        let filt = 1.0 - (-TAU * exp_map(filter, 200.0, 20000.0) / self.rate).exp() as f32;
        let dith = dither * 0.5 * inverse;
        let noise = noise * 0.003;
        let dc_pole = (-TAU * 10.0 / self.rate).exp() as f32;
        let rms = 1.0 - (-1.0 / (0.300 * self.rate)).exp();
        let slew = (1.0 - (-1.0 / (0.050 * self.rate)).exp()) as f32;
        let output_gain = db_gain((output - 0.5) * 24.0);
        // Match Nota's fused drive mapping at half-step quantization boundaries.
        let drive_gain = 10.0_f32.powf(drive.fma(36.0, -12.0) / 20.0);
        let mode = (mode * 2.0).round() as u8;
        let aa_coefficients = [0.541_196_10, 1.306_562_96]
            .map(|q| Coeff::pass(self.rate, (target * 0.45).min(self.rate * 0.45), q, false));
        self.output.begin(output_gain, ramp);
        let mut peak = 0.0_f32;
        let mut feed = 0.0_f32;
        if let Some(meter) = &mut self.meter {
            meter.begin();
        }
        for frame in frames.iter_mut() {
            let dry = *frame;
            for (c, dry_sample) in dry.into_iter().enumerate() {
                let mut input = dry_sample * drive_gain;
                if aa >= 0.5 {
                    for (filter, coefficient) in self.anti_alias[c].iter_mut().zip(aa_coefficients)
                    {
                        input = filter.run(input, coefficient);
                    }
                }
                self.phase[c] += increment;
                if self.phase[c] >= self.period[c] {
                    self.phase[c] -= self.period[c];
                    self.hold[c] = input;
                    self.period[c] = if jitter > 0.0 {
                        1.0 + f64::from((random(&mut self.seed) * 2.0 - 1.0) * jitter * 0.5)
                    } else {
                        1.0
                    };
                }
            }
            let mut value = self.hold;
            if dith > 0.0 {
                for sample in &mut value {
                    let noise = random(&mut self.seed) - random(&mut self.seed);
                    *sample = noise.fma(dith, *sample);
                }
            }
            for (c, sample) in value.iter_mut().enumerate() {
                *sample = (shape(*sample, mode) * scale).round() * inverse;
                if noise > 0.0 {
                    *sample = (random(&mut self.seed) * 2.0 - 1.0).fma(noise, *sample);
                }
                self.lowpass[c] = filt.fma(*sample - self.lowpass[c], self.lowpass[c]);
                *sample = self.lowpass[c];
                if dc >= 0.5 {
                    *sample = self.dc[c].run(*sample, dc_pole);
                }
                feed = feed.max(sample.abs());
            }
            if let Some(meter) = &mut self.meter {
                meter.sample(dry, drive_gain, value);
            }
            for (sample, dry) in value.iter_mut().zip(dry) {
                *sample = dry.fma(1.0 - wet, *sample * wet);
            }
            for (power, [left, right]) in self.power.iter_mut().zip([dry, value]) {
                let squares =
                    f64::from(left) * f64::from(left) + f64::from(right) * f64::from(right);
                *power = rms.fma(0.5 * squares - *power, *power);
            }
            let desired = if auto < 0.5 {
                1.0
            } else if self.power[0] > 1e-9 && self.power[1] > 1e-12 {
                (self.power[0] / self.power[1]).sqrt().clamp(0.063, 15.85) as f32
            } else {
                self.compensation
            };
            self.compensation = slew.fma(desired - self.compensation, self.compensation);
            let output = self.compensation * self.output.next();
            *frame = value.map(|sample| {
                let sample = sample * output;
                peak = peak.max(sample.abs());
                sample
            });
        }
        if let Some(meter) = &mut self.meter {
            meter.end(
                frames.len(),
                peak,
                drive_gain,
                self.power,
                self.compensation,
            );
        }
        (peak, feed)
    }
}
