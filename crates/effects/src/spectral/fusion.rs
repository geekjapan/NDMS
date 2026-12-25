// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FusionProcess and FusionTransientOut.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod shape;

use crate::{DeviceState, EffectError, Frame, PrepareSpec, ProcessContext, Processor};
use shape::{Pad, ShapeBank, blend};
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};

const ALGORITHM: usize = 4;
const RESOLUTION: usize = 5;

const DEFAULTS: [f32; 39] = [
    0.5,
    0.5,
    0.5,
    0.0,
    0.0,
    0.5,
    0.65,
    0.5,
    0.5,
    0.35,
    0.45,
    0.6,
    0.0,
    0.0,
    0.45,
    0.55,
    0.5,
    0.0,
    0.5,
    0.0,
    5.0 / 6.0,
    0.0,
    0.0,
    0.0,
    1.0,
    0.0,
    0.0,
    0.0,
    0.0,
    1.0,
    0.0,
    0.0,
    0.0,
    0.0,
    1.0,
    1.0,
    0.5,
    1.0,
    0.0,
];

const NAMES: [&str; 39] = [
    "A gain",
    "AUX gain",
    "Morph",
    "X-fade",
    "Algorithm",
    "Resolution",
    "Detail",
    "Gamma",
    "Crest",
    "Bleed",
    "Bleed release",
    "Ring",
    "Transient keep",
    "Transient mode",
    "Transient length",
    "Transient sensitivity",
    "Transient amount",
    "Formant on",
    "Formant shift",
    "Shift transients",
    "Morph level",
    "Morph mute",
    "Morph solo",
    "Morph low cut",
    "Morph high cut",
    "Input A level",
    "Input A mute",
    "Input A solo",
    "Input A low cut",
    "Input A high cut",
    "AUX level",
    "AUX mute",
    "AUX solo",
    "AUX low cut",
    "AUX high cut",
    "Limiter",
    "Output",
    "Dry/wet",
    "View",
];

pub(super) fn prepare(
    state: &DeviceState<'_>,
    spec: PrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let p = state
        .parameters(DEFAULTS)?
        .map(|value| value.clamp(0.0, 1.0));
    let algorithm = (p[ALGORITHM] * 14.0).round() as usize;
    if !matches!(algorithm, 4 | 5) {
        return Err(EffectError::Unsupported(format!(
            "Fusion algorithm {algorithm}, only Shape Smooth and Shape Crisp are available"
        )));
    }
    let count = [16, 32, 48][(p[RESOLUTION] * 2.0).round() as usize];
    let rate = if spec.sample_rate > 8_000 {
        f64::from(spec.sample_rate)
    } else {
        44_100.0
    };
    Ok(Box::new(Fusion {
        p,
        rate,
        bank: ShapeBank::new(count, rate, algorithm == 4),
        detect: std::array::from_fn(|_| Onset::new(rate)),
        formants: std::array::from_fn(|_| Formant::new(rate)),
        mix: Default::default(),
        values: None,
        presence: [0.0; 2],
        limiter: 1.0,
        control: 0,
        quiet: 0,
    }))
}

fn pole(seconds: f64, rate: f64) -> f32 {
    (-1.0 / (seconds * rate)).exp() as f32
}

fn db(db: f64) -> f32 {
    10.0_f64.powf(db / 20.0) as f32
}

fn exp_map(norm: f32, low: f64, high: f64) -> f32 {
    (low * (high / low).powf(f64::from(norm))) as f32
}

fn finite(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-64.0, 64.0)
    } else {
        0.0
    }
}

fn envelope(value: f32, old: f32, attack: f32, release: f32) -> f32 {
    value + if value > old { attack } else { release } * (old - value)
}

#[derive(Default)]
struct Filter {
    c: [f64; 3],
    damping: f64,
    ic: [f64; 2],
}

impl Filter {
    fn set(&mut self, frequency: f32, q: f32, rate: f64) {
        let frequency = frequency.clamp(1.0, (rate * 0.5 * 0.999) as f32);
        let x = (PI * frequency / rate as f32).clamp(0.0, 1.45);
        let x2 = x * x;
        let g = f64::from(x * (15.0 - x2) / (15.0 - 6.0 * x2));
        self.damping = f64::from(q).recip();
        let a1 = (1.0 + g * (g + self.damping)).recip();
        let a2 = g * a1;
        self.c = [a1, a2, g * a2];
    }

    fn run(&mut self, input: f32) -> [f32; 3] {
        let [a1, a2, a3] = self.c;
        let [s1, s2] = self.ic;
        let v3 = f64::from(input) - s2;
        let band = a1 * s1 + a2 * v3;
        let low = s2 + a2 * s1 + a3 * v3;
        self.ic = [2.0 * band - s1, 2.0 * low - s2];
        [
            low as f32,
            band as f32,
            (f64::from(input) - self.damping * band - low) as f32,
        ]
    }
}

struct Onset {
    filter: Filter,
    fast: f32,
    slow: f32,
    gate: f32,
}

impl Onset {
    fn new(rate: f64) -> Self {
        let mut filter = Filter::default();
        filter.set(180.0, FRAC_1_SQRT_2, rate);
        Self {
            filter,
            fast: 0.0,
            slow: 0.0,
            gate: 0.0,
        }
    }

    fn gain(&mut self, input: Frame, transient: &Transient) -> f32 {
        let mono = 0.5 * (input[0] + input[1]);
        let high = self.filter.run(mono)[2];
        let side = high.abs() + 0.22 * (mono - high).abs();
        self.fast = envelope(
            side,
            self.fast,
            transient.fast_attack,
            transient.fast_release,
        );
        self.slow = side + transient.slow * (self.slow - side);
        let diff = self.fast - self.slow * transient.threshold;
        let target = if diff > 1e-5 {
            (diff / self.fast.max(1e-4) * transient.response).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.gate = envelope(
            target,
            self.gate,
            transient.gate_attack,
            transient.gate_release,
        );
        self.gate.clamp(0.0, 1.0)
    }
}

struct Transient {
    fast_attack: f32,
    fast_release: f32,
    slow: f32,
    threshold: f32,
    response: f32,
    gate_attack: f32,
    gate_release: f32,
    amount: f32,
    shift: bool,
}

impl Transient {
    fn new(p: [f32; 39], rate: f64) -> Self {
        let fine = p[13] >= 0.5;
        Self {
            fast_attack: pole(if fine { 0.00025 } else { 0.0005 }, rate),
            fast_release: pole(if fine { 0.0035 } else { 0.009 }, rate),
            slow: pole(if fine { 0.009 } else { 0.028 }, rate),
            threshold: (if fine { 1.12 } else { 1.35 }) + (1.0 - p[15]) * 1.4,
            response: if fine { 2.8 } else { 2.2 },
            gate_attack: pole(0.0003, rate),
            gate_release: pole(
                (f64::from(exp_map(p[14], 2.0, 80.0)) * 0.001).max(0.002),
                rate,
            ),
            amount: p[16] * 2.0,
            shift: p[19] >= 0.5,
        }
    }
}

struct Formant {
    filters: [Filter; 24],
    envelope: [f32; 24],
    pole: f32,
}

impl Formant {
    fn new(rate: f64) -> Self {
        Self {
            filters: std::array::from_fn(|i| {
                let frequency = (45.0 * 400.0_f64.powf(i as f64 / 23.0)).min(rate * 0.46) as f32;
                let mut f = Filter::default();
                f.set(frequency, 2.2, rate);
                f
            }),
            envelope: [0.0; 24],
            pole: pole(0.008, rate),
        }
    }

    fn process(&mut self, input: f32, semitones: f32) -> f32 {
        let mut bands = [0.0; 24];
        for (i, filter) in self.filters.iter_mut().enumerate() {
            bands[i] = filter.run(input)[1];
            let magnitude = bands[i].abs();
            self.envelope[i] = magnitude + self.pole * (self.envelope[i] - magnitude);
        }
        let shift = semitones * 0.221_738_99_f64 as f32;
        let mut result = input;
        for (i, sample) in bands.into_iter().enumerate() {
            let source = (i as f32 - shift).clamp(0.0, 23.0);
            let first = source as usize;
            let level = blend(
                self.envelope[first],
                self.envelope[(first + 1).min(23)],
                source.fract(),
            );
            let gain = ((level + 1e-4) / (self.envelope[i] + 1e-4)).clamp(0.25, 4.0);
            result += sample * ((gain - 1.0) * 0.35);
        }
        result
    }
}

#[derive(Default)]
struct MixChannel {
    high: [Filter; 2],
    low: [Filter; 2],
    previous_cut: Option<Frame>,
    cut_mix: Frame,
    gain: f32,
}

struct MixSettings {
    gain: f32,
    cuts: Frame,
    cut_mix: Frame,
}

impl MixChannel {
    fn process(
        &mut self,
        input: Frame,
        params: &MixSettings,
        gain_pole: f32,
        cut_pole: f32,
        rate: f64,
        update: bool,
    ) -> Frame {
        if update {
            if self
                .previous_cut
                .is_none_or(|c| (c[0] - params.cuts[0]).abs() > 1e-4)
            {
                let hz = exp_map(params.cuts[0], 20.0, 2_000.0);
                for filter in &mut self.high {
                    filter.set(hz, FRAC_1_SQRT_2, rate);
                }
                self.previous_cut.get_or_insert([-1.0; 2])[0] = params.cuts[0];
            }
            if self
                .previous_cut
                .is_none_or(|c| (c[1] - params.cuts[1]).abs() > 1e-4)
            {
                let hz = exp_map(params.cuts[1], 200.0, (0.47 * rate).min(20_000.0));
                for filter in &mut self.low {
                    filter.set(hz, FRAC_1_SQRT_2, rate);
                }
                self.previous_cut.get_or_insert([-1.0; 2])[1] = params.cuts[1];
            }
        }
        self.gain = params.gain + gain_pole * (self.gain - params.gain);
        for (value, target) in self.cut_mix.iter_mut().zip(params.cut_mix) {
            *value = target + cut_pole * (*value - target);
            if target == 0.0 && *value <= 1e-6 {
                *value = 0.0;
            }
        }
        std::array::from_fn(|ch| {
            let high = self.high[ch].run(input[ch])[2];
            let filtered = if self.cut_mix[0] > 0.0 {
                blend(input[ch], high, self.cut_mix[0])
            } else {
                input[ch]
            };
            let low = self.low[ch].run(filtered)[0];
            let filtered = if self.cut_mix[1] > 0.0 {
                blend(filtered, low, self.cut_mix[1])
            } else {
                filtered
            };
            if self.gain <= 1e-7 {
                0.0
            } else {
                filtered * self.gain
            }
        })
    }
}

struct Fusion {
    p: [f32; 39],
    rate: f64,
    bank: ShapeBank,
    detect: [Onset; 2],
    formants: [Formant; 2],
    mix: [MixChannel; 3],
    values: Option<[f32; 6]>,
    presence: Frame,
    limiter: f32,
    control: usize,
    quiet: usize,
}

impl Fusion {
    fn limit(&mut self, input: Frame, pole: f32) -> Frame {
        const CEILING: f32 = 0.988_553;
        const KNEE: f32 = 0.75;
        let peak = input[0].abs().max(input[1].abs());
        let target = if peak <= KNEE {
            1.0
        } else if peak <= CEILING * 1.25 {
            let t = (peak - KNEE) / (CEILING * 1.25 - KNEE);
            let soft = KNEE + (CEILING - KNEE) * (t * (2.0 - t));
            (soft / peak).min(1.0)
        } else {
            CEILING / peak
        };
        self.limiter = if target < self.limiter {
            target
        } else {
            target + pole * (self.limiter - target)
        };
        input.map(|sample| (sample * self.limiter).clamp(-CEILING, CEILING))
    }

    fn reset_dsp(&mut self) {
        self.bank.reset();
        self.detect = std::array::from_fn(|_| Onset::new(self.rate));
        self.formants = std::array::from_fn(|_| Formant::new(self.rate));
        for mix in &mut self.mix {
            let gain = mix.gain;
            *mix = MixChannel {
                gain,
                ..MixChannel::default()
            };
        }
        self.limiter = 1.0;
        self.control = 0;
        self.quiet = 0;
    }
}

impl Processor for Fusion {
    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let p = self.p;
        let key = context
            .sidechain
            .filter(|key| key.frames.len() >= frames.len());
        let input_trim = key.map_or(1.0, |key| db(f64::from(key.gain_db)));
        let rate = self.rate;
        let gain = |norm: f32| db((f64::from(norm) - 0.5) * 48.0);
        let target = [p[2], p[3], gain(p[0]), gain(p[1]), gain(p[36]), p[37]];
        let mut values = self.values.unwrap_or(target);
        let param_pole = pole(0.008, rate);
        let pres_attack = pole(0.003, rate);
        let pres_release = pole(0.180, rate);
        let mix_pole = pole(0.004, rate);
        let cut_pole = pole(0.006, rate);
        let limiter_pole = pole(0.060, rate);
        let semitones = if p[17] >= 0.5 {
            (p[18] - 0.5) * 48.0
        } else {
            0.0
        };
        let transient = (p[12] >= 0.5).then(|| Transient::new(p, rate));
        let any_solo = [22, 27, 32].into_iter().any(|i| p[i] >= 0.5);
        let mix_params: [MixSettings; 3] = std::array::from_fn(|channel| {
            let i = 20 + channel * 5;
            let muted = p[i + 1] >= 0.5 || (any_solo && p[i + 2] < 0.5);
            let cut = if key.is_some() {
                [p[i + 3], p[i + 4]]
            } else {
                [0.0, 1.0]
            };
            MixSettings {
                gain: if p[i] <= 0.001 || key.is_none() || muted {
                    0.0
                } else {
                    db(-60.0 + f64::from(p[i]) * 72.0)
                },
                cuts: cut,
                cut_mix: [
                    ((cut[0] - 0.005) / 0.020).clamp(0.0, 1.0),
                    ((0.995 - cut[1]) / 0.020).clamp(0.0, 1.0),
                ],
            }
        });
        let settle = 16_384_usize.max((0.5 * rate) as usize);
        for (index, frame) in frames.iter_mut().enumerate() {
            let raw = frame.map(finite);
            let side = key.map_or([0.0; 2], |key| {
                key.frames[index].map(|s| finite(s) * input_trim)
            });
            if self.quiet >= settle {
                if raw
                    .into_iter()
                    .chain(side)
                    .all(|value| value.abs() <= 1.0e-9)
                {
                    *frame = [0.0; 2];
                    continue;
                }
                self.reset_dsp();
            }

            for (value, target) in values.iter_mut().zip(target) {
                *value = target + param_pole * (*value - target);
            }
            let [m, direction, gain_a, gain_b, out_gain, dry_wet] = values;
            let a = raw.map(|s| s * gain_a);
            let b = side.map(|s| s * gain_b);
            for (level, input) in self.presence.iter_mut().zip([a, b]) {
                let mag = input[0].abs().max(input[1].abs());
                *level = envelope(mag, *level, pres_attack, pres_release);
            }

            let mut split = [a, b];
            let mut transients = [[0.0; 2]; 2];
            if let Some(transient) = &transient {
                for (source, samples) in split.iter_mut().enumerate() {
                    let coefficient = self.detect[source].gain(*samples, transient);
                    for (channel, sample) in samples.iter_mut().enumerate() {
                        let value = *sample * coefficient;
                        transients[source][channel] = value;
                        *sample -= value;
                    }
                }
            }

            let [pres_a, pres_b] = self
                .presence
                .map(|level| ((level - 0.0001) / 0.0008).clamp(0.0, 1.0));
            let interior = 4.0 * m * (1.0 - m);
            let present = 1.0 - interior * (1.0 - pres_b);
            let pad = Pad {
                morph: m * present,
                direction,
                crest: p[8],
                gamma: p[7],
                formant: semitones,
            };
            let output = self.bank.process(split[0], split[1], &pad);
            let (sin, cos) = (FRAC_PI_2 * direction * present).sin_cos();
            let a_gate = 1.0 - interior * (1.0 - pres_a);
            let mut morph = output.map(|[u, v]| (u * cos + v * sin) * a_gate);
            if let Some(transient) = &transient
                && transients.iter().flatten().any(|sample| *sample != 0.0)
            {
                let m = pad.morph;
                let amount = 1.0 + (transient.amount - 1.0) * 4.0 * m * (1.0 - m);
                for (ch, sample) in morph.iter_mut().enumerate() {
                    let ta = transients[0][ch];
                    let tb = transients[1][ch];
                    let u = (1.0 - m) * ta + m * tb;
                    let v = (1.0 - m) * tb + m * ta;
                    let t = (cos * u + sin * v) * amount;
                    *sample += if transient.shift && semitones.abs() > 1e-3 {
                        self.formants[ch].process(t, semitones)
                    } else {
                        t
                    };
                }
            }

            let mut sum = [0.0; 2];
            for ((channel, config), frame) in self.mix.iter_mut().zip(&mix_params).zip([
                if key.is_some() { morph } else { [0.0; 2] },
                a,
                b,
            ]) {
                let signal =
                    channel.process(frame, config, mix_pole, cut_pole, rate, self.control == 0);
                for (sample, contribution) in sum.iter_mut().zip(signal) {
                    *sample += contribution;
                }
            }
            self.control = (self.control + 1) & 15;
            sum = sum.map(|s| s * out_gain);
            if key.is_some() && p[35] >= 0.5 {
                sum = self.limit(sum, limiter_pole);
            } else {
                self.limiter = 1.0;
            }
            *frame = if key.is_some() {
                std::array::from_fn(|ch| finite(raw[ch] * (1.0 - dry_wet) + sum[ch] * dry_wet))
            } else {
                raw
            };
            let silent = raw
                .into_iter()
                .chain(b)
                .chain(*frame)
                .all(|sample| sample.abs() < 3.0e-5);
            self.quiet = if silent {
                self.quiet.saturating_add(1)
            } else {
                0
            };
        }
        self.values = Some(values);
    }

    fn reset(&mut self) {
        self.reset_dsp();
        self.values = None;
        self.presence = [0.0; 2];
        self.mix = Default::default();
    }

    fn tail_frames(&self) -> u64 {
        (self.rate * 0.5) as u64
    }

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        super::parameter_index(&NAMES, key)
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count() && !matches!(index as usize, ALGORITHM | RESOLUTION)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if self.supports_parameter(index) {
            self.p[index as usize] = value.clamp(0.0, 1.0);
            if self.quiet >= 16_384_usize.max((0.5 * self.rate) as usize) {
                self.reset_dsp();
            }
        }
    }
}
