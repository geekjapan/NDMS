// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Amp.cpp and Amp.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::oversample::Oversampler;
use super::{Biquad, Coeff, DcBlock, Ramp, exp_map, match_loudness, parameter_index};
use crate::fast_math::tanh;
use crate::idle::{SleepGate, replay};
use crate::{DeviceState, EffectError, Frame, Fused, ProcessContext, Processor, db_gain};
use std::f64::consts::TAU;

mod observation;
use observation::Meter;

const DEFAULTS: [f32; 24] = [
    2.0, 3.0, 5.0, 5.0, 5.0, 5.0, 5.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5119, 0.4732, 0.0, 0.0,
    1.0, 0.0, 0.0, 0.0, 0.0, 0.0,
];
const NAMES: [&str; 24] = [
    "Model",
    "Gain",
    "Bass",
    "Middle",
    "Treble",
    "Presence",
    "Output",
    "Mix",
    "Cab On",
    "Cabinet",
    "Mic",
    "Axis",
    "Gate",
    "Oversampling",
    "Mid Freq",
    "Mic Distance",
    "Mic Position",
    "Low Cut",
    "High Cut",
    "Even Only",
    "Auto Comp",
    "Bright",
    "Deep",
    "View",
];
const MAX: [f32; 24] = [
    6.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 1.0, 1.0, 4.0, 2.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
    1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
];

struct Model {
    drive: f32,
    bias: f32,
    stages: usize,
    pre_hp: f64,
    cab_hp: f32,
    cab_lp: f32,
}

const MODELS: [Model; 7] = [
    Model {
        drive: 1.5,
        bias: 0.00,
        stages: 1,
        pre_hp: 20.0,
        cab_hp: 70.0,
        cab_lp: 7000.0,
    },
    Model {
        drive: 3.0,
        bias: 0.05,
        stages: 1,
        pre_hp: 30.0,
        cab_hp: 75.0,
        cab_lp: 6500.0,
    },
    Model {
        drive: 6.0,
        bias: 0.10,
        stages: 1,
        pre_hp: 45.0,
        cab_hp: 80.0,
        cab_lp: 6000.0,
    },
    Model {
        drive: 12.0,
        bias: 0.15,
        stages: 2,
        pre_hp: 70.0,
        cab_hp: 85.0,
        cab_lp: 5200.0,
    },
    Model {
        drive: 22.0,
        bias: 0.20,
        stages: 2,
        pre_hp: 95.0,
        cab_hp: 90.0,
        cab_lp: 5000.0,
    },
    Model {
        drive: 40.0,
        bias: 0.28,
        stages: 3,
        pre_hp: 120.0,
        cab_hp: 95.0,
        cab_lp: 4500.0,
    },
    Model {
        drive: 4.0,
        bias: 0.0,
        stages: 1,
        pre_hp: 20.0,
        cab_hp: 40.0,
        cab_lp: 3800.0,
    },
];

fn shaper(p: [f32; 24], model: &'static Model) -> (impl Fn(f32) -> f32 + Copy, f32, f32) {
    let gain = p[1] / 10.0;
    let drive = model.drive * (gain * gain).fma(3.0, 0.35);
    let even = p[19] >= 0.5;
    let makeup = if even {
        1.0
    } else {
        (1.6 / drive.max(0.001).sqrt()).clamp(0.2, 2.5)
    };
    let even_amount = gain.fma(1.4, 0.4);
    let bias_dc = model.bias.tanh();
    let shape = move |input| {
        if even {
            let pre = input * drive * 0.5;
            let harmonic = (tanh(pre + 0.6) + tanh(0.6 - pre)).fma(0.5, -0.537_049_6);
            (-harmonic).fma(even_amount, input)
        } else {
            let mut sample = tanh(input.fma(drive, model.bias));
            for _ in 1..model.stages {
                sample = tanh(sample * 2.0);
            }
            sample - bias_dc
        }
    };
    (shape, makeup, drive)
}

struct Chain {
    filters: [Coeff; 16],
    lowpass: f64,
    highpass: f64,
}

pub(super) struct Amp {
    params: [f32; 24],
    rate: f64,
    filters: [[Biquad; 16]; 2],
    os: Oversampler,
    dc: [DcBlock; 2],
    gate_envelope: Frame,
    gate_gain: Frame,
    power: [f64; 2],
    compensation: f32,
    output: Ramp,
    gate: SleepGate,
    mix: Ramp,
    meter: Option<Meter>,
}

impl Amp {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        let mut params = state.parameters(DEFAULTS)?;
        for (value, max) in params.iter_mut().zip(MAX) {
            *value = value.clamp(0.0, max);
        }
        Ok(Self::from_params(params, rate))
    }

    fn from_params(params: [f32; 24], rate: f64) -> Self {
        Self {
            params,
            rate,
            filters: Default::default(),
            os: Default::default(),
            dc: Default::default(),
            gate_envelope: [0.0; 2],
            gate_gain: [1.0; 2],
            power: [0.0; 2],
            compensation: 1.0,
            output: Default::default(),
            gate: SleepGate::default(),
            mix: Default::default(),
            meter: None,
        }
    }

    fn coefficients(p: [f32; 24], rate: f64, model: &Model) -> Chain {
        let cab = p[9].round() as usize;
        let mic = p[10].round() as usize;
        let axis = f64::from(p[11]);
        let g = f64::from(p[1] / 10.0);
        let hp = |f| Coeff::pass(rate, f, 0.707, true);
        let lp = |f| Coeff::pass(rate, f, 0.707, false);
        let shelf = |f, db, high| Coeff::shelf(rate, f, db, high);
        let peak = |f, db, q| Coeff::peak(rate, f, db, q);
        let cab_lp =
            f64::from(model.cab_lp * [1.0, 0.9, 1.0, 1.15, 0.72][cab] * [1.0, 1.28, 0.8][mic]);
        let cab_hp = f64::from(model.cab_hp * [1.0, 1.10, 1.0, 0.90, 0.70][cab]);
        let halvings = (5.0 / exp_map(p[15], 1.0, 30.0).max(1.0)).log2();
        let cab_lp = (cab_lp * (1.0 - axis * 0.45)).max(800.0).min(rate * 0.45);
        let filters = [
            hp(model.pre_hp),
            shelf(
                2500.0,
                if p[21] >= 0.5 {
                    6.0 * (1.0 - 0.7 * g)
                } else {
                    0.0
                },
                true,
            ),
            shelf(110.0, f64::from((p[2] - 5.0) / 5.0 * 12.0), false),
            peak(
                exp_map(p[14], 200.0, 2000.0),
                f64::from((p[3] - 5.0) / 5.0 * 10.0),
                0.70,
            ),
            shelf(3000.0, f64::from((p[4] - 5.0) / 5.0 * 12.0), true),
            shelf(4500.0, f64::from((p[5] - 5.0) / 5.0 * 8.0), true),
            peak(85.0, if p[22] >= 0.5 { 5.0 } else { 0.0 }, 0.9),
            hp(cab_hp),
            lp(cab_lp),
            peak(
                [100.0, 125.0, 105.0, 90.0, 70.0][cab],
                [0.0, 2.0, 3.0, 4.5, 4.0][cab],
                1.4,
            ),
            peak(
                [2500.0, 2200.0, 2600.0, 2900.0, 1800.0][cab],
                [0.0, 3.0, 3.0, 4.0, 2.0][cab] * (1.0 - 0.6 * axis),
                1.0,
            ),
            shelf(
                150.0,
                ([2.0, 0.8, 3.0][mic] * halvings).clamp(-6.0, 9.0),
                false,
            ),
            shelf(5000.0, halvings.min(0.0) * 2.0, true),
            shelf(
                3000.0,
                (if p[16] >= 0.5 { -4.5 } else { 0.0 }) - 6.0 * axis,
                true,
            ),
            if p[17] > 0.005 {
                hp(exp_map(p[17], 20.0, 300.0))
            } else {
                Coeff::default()
            },
            if p[18] < 0.995 {
                lp(exp_map(p[18], 2000.0, 20000.0))
            } else {
                Coeff::default()
            },
        ];
        Chain {
            filters,
            lowpass: cab_lp,
            highpass: cab_hp,
        }
    }
}

impl Processor for Amp {
    fn is_idle(&self) -> bool {
        self.gate.is_asleep()
    }

    fn reset(&mut self) {
        let meter = self.meter.take();
        *self = Self::from_params(self.params, self.rate);
        self.meter = meter;
        if let Some(meter) = &mut self.meter {
            meter.reset();
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Deferred)
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(2)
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

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use crate::device_text::frequency;
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let model =
            ["Clean", "Boost", "Blues", "Rock", "Lead", "Heavy", "Bass"][p[0].round() as usize];
        let mid = frequency(exp_map(p[14], 200.0, 2000.0));
        let mut text = format!(
            "{model} - gain {:.1} - bass {:.1} / mid {:.1} @ {mid} / treble {:.1} / presence {:.1}",
            p[1], p[2], p[3], p[4], p[5]
        );
        for (parameter, label) in [
            (21, " - bright"),
            (22, " - deep"),
            (19, " - even harmonics only"),
        ] {
            if p[parameter] >= 0.5 {
                text.push_str(label);
            }
        }
        if p[8] >= 0.5 {
            let cab = [
                "Match",
                "1x12 Open",
                "2x12 Combo",
                "4x12 Closed",
                "1x15 Bass",
            ][p[9].round() as usize];
            let mic = ["dynamic", "condenser", "ribbon"][p[10].round() as usize];
            let axis = if p[11] <= 0.005 {
                "on-axis".into()
            } else {
                format!("{:.0} % off-axis", (p[11] * 100.0).round())
            };
            let position = if p[16] >= 0.5 { "edge" } else { "cap" };
            let _ = write!(
                text,
                " - cab {cab}, {mic} mic {:.0} cm, {axis}, {position}",
                exp_map(p[15], 1.0, 30.0)
            );
        } else {
            text.push_str(" - no cabinet");
        }
        if p[17] > 0.005 {
            let _ = write!(
                text,
                " - low cut {}",
                frequency(exp_map(p[17], 20.0, 300.0))
            );
        }
        if p[18] < 0.995 {
            let _ = write!(
                text,
                " - high cut {}",
                frequency(exp_map(p[18], 2000.0, 20000.0))
            );
        }
        if p[12] > 0.001 {
            let _ = write!(text, " - gate {:.0} dB", -75.0 + p[12] * 55.0);
        }
        let os = ["off", "2x", "4x", "8x"][(p[13] * 3.0).round() as usize];
        let _ = write!(
            text,
            " - mix {:.0} % - out {:+.1} dB - OS {os}",
            p[7] * 100.0,
            (p[6] - 5.0) / 5.0 * 12.0
        );
        if p[20] >= 0.5 {
            text.push_str(" - auto-comp");
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{peak_db, scope};
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<32>(observer)?;
        let gate = if self.params[12] <= 0.001 {
            "off"
        } else if sc[14] > 0.5 {
            "open"
        } else {
            "closed"
        };
        let os = ["off", "2x", "4x", "8x"][(self.params[13] * 3.0).round() as usize];
        Some(format!(
            "in {:.1} dB - out {:.1} dB - THD {:.1} % at {:.1} dBFS (2nd {:.0} dB, 3rd {:.0} dB) - aliasing {:.0} dB at {os} OS - drive {:.1} - gate {gate} - comp {:+.1} dB - cab {:+.1} dB at 4 kHz vs on-axis",
            peak_db(sc[0]),
            peak_db(sc[1]),
            sc[4] * 100.0,
            peak_db(sc[12]),
            sc[6],
            sc[7],
            sc[15],
            sc[16],
            sc[13],
            sc[19]
        ))
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        let i = index as usize;
        self.params[i] = value.clamp(0.0, MAX[i]);
        if let Some(meter) = &self.meter {
            meter.set_parameter(i, self.params[i]);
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
        if silent && self.gate.sleeps() {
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
        self.gate.observe_tail(silent && peak <= 1e-5, feed, 512);
    }
}

impl Amp {
    /// Returns the peaks of the output and of the wet path.
    fn run(&mut self, frames: &mut [Frame], ramp: usize) -> (f32, f32) {
        let p = self.params;
        let model = &MODELS[p[0].round() as usize];
        let coefficients = Self::coefficients(p, self.rate, model).filters;
        let (shape, makeup, _) = shaper(p, model);
        let threshold = if p[12] > 0.001 {
            db_gain(p[12].fma(55.0, -75.0))
        } else {
            0.0
        };
        let pole = (-TAU * 8.0 / self.rate).exp() as f32;
        let rms = (-1.0 / (0.3 * self.rate)).exp();
        let comp = (-1.0 / (0.05 * self.rate)).exp() as f32;
        self.os.set((p[13] * 3.0).round() as usize);
        self.output.begin(db_gain((p[6] - 5.0) / 5.0 * 12.0), ramp);
        self.mix.begin(p[7], ramp);
        let mut peak = 0.0_f32;
        let mut feed = 0.0_f32;
        let mut input_peak = 0.0_f32;
        let mut gate_sum = 0.0_f32;
        for frame in frames.iter_mut() {
            let dry = *frame;
            let pre = std::array::from_fn(|c| {
                let high = self.filters[c][0].run(dry[c], coefficients[0]);
                self.filters[c][1].run(high, coefficients[1])
            });
            let mut wet = self.os.run(pre, |samples| samples.map(shape));
            for (c, sample) in wet.iter_mut().enumerate() {
                let dc = &mut self.dc[c];
                let input = *sample;
                *sample = pole.fma(dc.output, input - dc.input);
                dc.input = input;
                dc.output = *sample;
                for (i, coefficient) in coefficients.iter().copied().enumerate().skip(2) {
                    if p[8] >= 0.5 || !(7..14).contains(&i) {
                        *sample = self.filters[c][i].run(*sample, coefficient);
                    }
                }
                *sample *= makeup;
                feed = feed.max(sample.abs());
            }
            if p[20] >= 0.5 {
                match_loudness(
                    &mut self.power,
                    &mut self.compensation,
                    [dry, wet],
                    rms,
                    comp,
                );
            } else if self.compensation != 1.0 {
                self.compensation = 1.0;
                self.power = [0.0; 2];
            }
            let output = self.output.next();
            let mix = self.mix.next();
            for c in 0..2 {
                if threshold > 0.0 {
                    let level = dry[c].abs();
                    let envelope = &mut self.gate_envelope[c];
                    let rate = if level > *envelope { 0.30 } else { 0.0015 };
                    *envelope = (level - *envelope).fma(rate, *envelope);
                    let gate = &mut self.gate_gain[c];
                    let target = if *envelope > threshold { 1.0 } else { 0.0 };
                    let rate = if target > *gate { 0.30 } else { 0.02 };
                    *gate = (target - *gate).fma(rate, *gate);
                } else {
                    self.gate_gain[c] = 1.0;
                }
                let wet = wet[c] * self.compensation * output * self.gate_gain[c];
                frame[c] = dry[c].fma(1.0 - mix, wet * mix);
                peak = peak.max(frame[c].abs());
            }
            if self.meter.is_some() {
                input_peak = input_peak.max(dry[0].abs()).max(dry[1].abs());
                gate_sum += 0.5 * (self.gate_gain[0] + self.gate_gain[1]);
            }
        }
        if let Some(meter) = &mut self.meter {
            meter.end(
                frames.len(),
                [input_peak, peak],
                self.compensation,
                gate_sum / frames.len() as f32,
            );
        }
        (peak, feed)
    }
}
