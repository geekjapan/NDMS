// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FusionProcess and FusionTransientOut.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod morph;
mod shape;
mod stft;

use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, ProcessContext, Processor};
use morph::{Delay, Mode, Morph};
use shape::blend;
use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use stft::{Algorithm, Controls};

/// `self * factor + addend`, rounded like Nota's builds for the same target.
///
/// Clang contracts these expressions to one rounding on AArch64. The x86-64
/// builds have no FMA instructions and round the product first.
trait ContractAdd {
    fn contract_add(self, factor: Self, addend: Self) -> Self;
}

macro_rules! contract_add {
    ($($float:ty),*) => {$(
        impl ContractAdd for $float {
            #[inline(always)]
            fn contract_add(self, factor: Self, addend: Self) -> Self {
                if cfg!(target_arch = "aarch64") {
                    self.mul_add(factor, addend)
                } else {
                    self * factor + addend
                }
            }
        }
    )*};
}
contract_add!(f32, f64);

const ALGORITHM: usize = 4;
const RESOLUTION: usize = 5;
const MAX_WINDOW: usize = 16_384;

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
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    if spec.sample_rate > 384_000.0 {
        return Err(EffectError::Unsupported(
            "Fusion sample rate above 384 kHz".into(),
        ));
    }
    let p = state
        .parameters(DEFAULTS)?
        .map(|value| value.clamp(0.0, 1.0));
    let rate = if spec.sample_rate > 8_000.0 {
        spec.sample_rate
    } else {
        44_100.0
    };
    let mode = Mode::new(&p, rate);
    Ok(Box::new(Fusion {
        p,
        rate,
        transport_rate: spec.sample_rate,
        bank: Morph::new(rate, mode),
        mode,
        inputs: stft::Inputs::new(rate),
        alignment: Delay::new(),
        sample: 0,
        detect: std::array::from_fn(|_| Onset::new(rate)),
        formants: std::array::from_fn(|_| Formant::new(rate)),
        mix: Default::default(),
        values: None,
        presence: [0.0; 2],
        limiter: 1.0,
        control: 0,
        quiet: 0,
        contour: None,
        meter: None,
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

// Round the detector like the reference before the FFT so an almost antipodal
// bin does not enter the other phase branch.
fn envelope(value: f32, old: f32, attack: f32, release: f32) -> f32 {
    let pole = if value > old { attack } else { release };
    pole.contract_add(old - value, value)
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
        let g = f64::from(x * (15.0 - x2) / (-6.0_f32).contract_add(x2, 15.0));
        self.damping = f64::from(q).recip();
        let a1 = g.contract_add(g + self.damping, 1.0).recip();
        let a2 = g * a1;
        self.c = [a1, a2, g * a2];
    }

    fn run(&mut self, input: f32) -> [f32; 3] {
        let [a1, a2, a3] = self.c;
        let [s1, s2] = self.ic;
        let v3 = f64::from(input) - s2;
        let band = a1.contract_add(s1, a2 * v3);
        let low = a3.contract_add(v3, a2.contract_add(s1, s2));
        self.ic = [
            2.0_f64.contract_add(band, -s1),
            2.0_f64.contract_add(low, -s2),
        ];
        [
            low as f32,
            band as f32,
            ((-self.damping).contract_add(band, f64::from(input)) - low) as f32,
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
        let side = 0.22_f32.contract_add((mono - high).abs(), high.abs());
        self.fast = envelope(
            side,
            self.fast,
            transient.fast_attack,
            transient.fast_release,
        );
        self.slow = transient.slow.contract_add(self.slow - side, side);
        let diff = (-self.slow).contract_add(transient.threshold, self.fast);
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
            threshold: 1.4_f32.contract_add(1.0 - p[15], if fine { 1.12 } else { 1.35 }),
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

struct Contour([AtomicU32; 64]);

impl Default for Contour {
    fn default() -> Self {
        Self(std::array::from_fn(|_| AtomicU32::new(0)))
    }
}

impl Contour {
    fn write(&self, bin: usize, value: f32) {
        self.0[bin].store(value.to_bits(), Ordering::Relaxed);
    }

    fn read(&self, layer: i32, output: &mut [f32]) -> usize {
        if layer != 1 {
            return 0;
        }
        let count = output.len().min(self.0.len());
        for (output, input) in output[..count].iter_mut().zip(&self.0) {
            *output = f32::from_bits(input.load(Ordering::Relaxed));
        }
        count
    }
}

struct Fusion {
    p: [f32; 39],
    rate: f64,
    transport_rate: f64,
    bank: Morph,
    mode: Mode,
    inputs: stft::Inputs,
    alignment: Delay<5>,
    sample: u64,
    detect: [Onset; 2],
    formants: [Formant; 2],
    mix: [MixChannel; 3],
    values: Option<[f32; 6]>,
    presence: Frame,
    limiter: f32,
    control: usize,
    quiet: usize,
    contour: Option<Arc<Contour>>,
    meter: Option<Meter>,
}

#[derive(Default)]
struct Meter {
    peaks: [f32; 6],
    has_aux: Option<bool>,
    transient: f32,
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

    fn settle_frames(&self) -> usize {
        (MAX_WINDOW + self.mode.window).max((0.5 * self.rate) as usize)
    }

    fn reset_dsp(&mut self) {
        self.inputs.reset(self.sample);
        self.bank.reset();
        if let Some(contour) = &self.contour {
            for bin in 0..64 {
                contour.write(bin, 0.0);
            }
        }
        self.alignment.reset();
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
    fn is_idle(&self) -> bool {
        self.quiet >= self.settle_frames() && !self.has_pending_update()
    }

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
        let pres_release = pole(
            if self.mode.algorithm == Algorithm::Resonate {
                0.25 + 2.8 * f64::from(p[11] * p[11])
            } else {
                0.180
            },
            rate,
        );
        let mix_pole = pole(0.004, rate);
        let cut_pole = pole(0.006, rate);
        let limiter_pole = pole(0.060, rate);
        let semitones = if p[17] >= 0.5 {
            (p[18] - 0.5) * 48.0
        } else {
            0.0
        };
        let transient = Transient::new(p, rate);
        let samples_per_beat = if context.bpm > 1.0 {
            self.transport_rate * 60.0 / context.bpm
        } else {
            rate * 0.5
        };
        let mut controls = Controls {
            algorithm: self.mode.algorithm,
            morph: 0.5,
            direction: 0.0,
            detail: p[6],
            gamma: p[7],
            crest: p[8],
            bleed: p[9],
            bleed_release_ms: exp_map(p[10], 10.0, 1_000.0),
            ring: p[11],
            formant_on: p[17] >= 0.5,
            formant_semitones: semitones,
            transport_playing: true,
            beat_pos: context.beat,
            samples_per_beat,
        };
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
        let settle = self.settle_frames();
        let mut peaks = [0.0_f32; 6];
        for (index, frame) in frames.iter_mut().enumerate() {
            let raw = frame.map(finite);
            let side = key.map_or([0.0; 2], |key| {
                key.frames[index].map(|s| finite(s) * input_trim)
            });
            if self.quiet >= settle && !self.has_pending_update() {
                if raw
                    .into_iter()
                    .chain(side)
                    .all(|value| value.abs() <= 1.0e-9)
                {
                    *frame = [0.0; 2];
                    self.sample += 1;
                    continue;
                }
                self.reset_dsp();
            }

            for (value, target) in values.iter_mut().zip(target) {
                *value = param_pole.contract_add(*value - target, target);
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
            let mut transient_activity = 0.0_f32;
            if p[12] >= 0.5 {
                for (source, samples) in split.iter_mut().enumerate() {
                    let coefficient = self.detect[source].gain(*samples, &transient);
                    transient_activity = transient_activity.max(coefficient);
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
            controls.morph = m * present;
            controls.direction = direction;
            controls.beat_pos = context.beat + index as f64 / samples_per_beat;
            self.inputs.push(self.sample, split);
            let ([[ul, ur], [vl, vr]], latency) = self.bank.process(
                self.sample,
                self.mode,
                &self.inputs,
                &controls,
                self.contour.as_deref(),
            );
            let output = [[ul, vl], [ur, vr]];
            let (sin, cos) = (FRAC_PI_2 * direction * present).sin_cos();
            let a_gate = 1.0 - interior * (1.0 - pres_a);
            let mut morph = output.map(|[u, v]| (u * cos + v * sin) * a_gate);
            self.alignment
                .push([raw, a, b, transients[0], transients[1]]);
            let [dry, direct_a, direct_b, ta, tb] = self.alignment.read(latency);
            self.sample += 1;
            if [ta, tb].iter().flatten().any(|sample| *sample != 0.0) {
                let m = controls.morph;
                let amount = 1.0 + (transient.amount - 1.0) * 4.0 * m * (1.0 - m);
                for (ch, sample) in morph.iter_mut().enumerate() {
                    let ta = ta[ch];
                    let tb = tb[ch];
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
                direct_a,
                direct_b,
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
                std::array::from_fn(|ch| finite(dry[ch] * (1.0 - dry_wet) + sum[ch] * dry_wet))
            } else {
                dry
            };
            if let Some(meter) = &mut self.meter {
                for (peak, sample) in peaks.iter_mut().zip(a.into_iter().chain(b).chain(*frame)) {
                    *peak = peak.max(sample.abs());
                }
                meter.transient = if p[12] >= 0.5 {
                    transient_activity
                } else {
                    meter.transient * 0.999
                };
            }
            let silent = !self.bank.pending(self.mode)
                && raw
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
        if let Some(meter) = &mut self.meter {
            let decay = (-(frames.len() as f64) / (0.3 * rate)).exp() as f32;
            for (held, peak) in meter.peaks.iter_mut().zip(peaks) {
                *held = peak.max(*held * decay);
            }
            meter.has_aux = Some(key.is_some());
        }
        self.values = Some(values);
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Truncated(11))
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        crate::swap_meter(self, previous, |effect| &mut effect.meter)
            .map(|previous| std::mem::swap(&mut self.contour, &mut previous.contour))
            .is_some()
    }

    fn enable_scope_sampling(&mut self) {
        self.contour.get_or_insert_with(Arc::default);
        self.meter.get_or_insert_with(Meter::default);
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let Some(meter) = &self.meter else { return };
        output[..6].copy_from_slice(&meter.peaks);
        output[6] = f32::from(u8::from(meter.has_aux == Some(true)));
        output[7] = f32::from(u8::from(meter.has_aux == Some(false)));
        output[8] = if self.limiter < 0.999 {
            -20.0 * self.limiter.max(0.0001).log10()
        } else {
            0.0
        };
        output[9] = meter.transient;
        output[10] = (self.latency_frames() as f64 * 1000.0 / self.rate.max(8000.0)) as f32;
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        let contour = Arc::clone(self.contour.as_ref()?);
        Some(crate::LayerWaves::from_static(move |layer, output| {
            contour.read(layer, output)
        }))
    }

    fn read_layer_wave(&self, layer: i32, output: &mut [f32]) -> usize {
        self.contour
            .as_ref()
            .map_or(0, |contour| contour.read(layer, output))
    }

    fn reset(&mut self) {
        self.sample = 0;
        self.reset_dsp();
        self.values = None;
        self.presence = [0.0; 2];
        self.mix = Default::default();
        if let Some(meter) = &mut self.meter {
            *meter = Meter::default();
        }
    }

    fn latency_frames(&self) -> usize {
        self.mode.window
    }

    fn tail_frames(&self) -> u64 {
        let decay = if self.mode.algorithm == Algorithm::Resonate {
            let rt60 = 0.020 + 3.18 * f64::from(self.p[11]).powi(3);
            0.5 + 2.0 * rt60
        } else {
            0.5
        };
        (self.transport_rate * decay).ceil() as u64 + self.latency_frames() as u64
    }

    fn parameter_count(&self) -> u32 {
        NAMES.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        super::parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if self.supports_parameter(index) && value.is_finite() {
            let index = index as usize;
            let value = value.clamp(0.0, 1.0);
            if self.p[index] == value {
                return;
            }
            if self.is_idle() {
                self.reset_dsp();
            }
            self.p[index] = value;
            if matches!(index, ALGORITHM | RESOLUTION) {
                self.mode = Mode::new(&self.p, self.rate);
            }
        }
    }

    fn has_pending_update(&self) -> bool {
        self.bank.pending(self.mode)
    }

    fn continue_morph_from(&mut self, previous: &mut dyn Processor) -> bool {
        let Some(old) = (previous as &mut dyn std::any::Any).downcast_mut::<Self>() else {
            return false;
        };
        // Wake as for a direct edit. Reset stale buffers but retain the
        // running sample clock even if the preceding input was silent.
        if old.is_idle() && self.p != old.p {
            old.reset_dsp();
        }
        std::mem::swap(self, old);
        std::mem::swap(&mut self.p, &mut old.p);
        std::mem::swap(&mut self.mode, &mut old.mode);
        std::mem::swap(&mut self.contour, &mut old.contour);
        std::mem::swap(&mut self.meter, &mut old.meter);
        true
    }
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
mod tests {
    use crate::{Effect, ProcessContext, Sidechain};
    use serde_json::json;
    use std::f64::consts::TAU;

    #[test]
    fn spectral_partial_transport_preserves_phase_with_a_delayed_key() {
        const RATE: u32 = 48_000;
        const BLOCK: usize = 128;
        const LAST_BLOCK: usize = 112_768;
        let mut params = super::DEFAULTS;
        params[2] = 0.65;
        params[3] = 0.35;
        let mut effect = Effect::prepare(
            &json!({"builtinKind": 29, "params": params.as_slice()}),
            RATE,
            BLOCK,
        )
        .unwrap();
        let mut seed = 0x79f5_a63d_u32;
        let mut key = [[0.0; 2]; BLOCK];
        let mut block = key;
        for start in (0..=LAST_BLOCK).step_by(BLOCK) {
            let src = std::array::from_fn(|i| {
                let time = (start + i) as f64 / f64::from(RATE);
                let phase = TAU * 220.0 * time;
                let tone = (0.45 * phase.sin() + 0.10 * (phase * 2.0).sin()) as f32;
                let envelope = (0.67 + 0.32 * (TAU * 2.7 * time).sin()) as f32;
                std::array::from_fn(|channel| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (seed >> 16) as f32 / 32_768.0 - 1.0;
                    let tone = if channel == 0 { tone } else { tone * 0.75 };
                    (tone + 0.16 * noise) * envelope
                })
            });
            block = src;
            effect.process(
                &mut block,
                ProcessContext {
                    start_frame: start as u64,
                    beat: start as f64 / 24_000.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: Some(Sidechain {
                        frames: &key,
                        gain_db: 0.0,
                        mix: 1.0,
                    }),
                },
            );
            key = src;
        }

        // The pinned native P18 replay contains a split partial at this hop.
        let expected = [0.000_874_451_25, 0.095_210_65];
        let frame = 112_794;
        for (channel, (sample, expected)) in block[frame - LAST_BLOCK]
            .into_iter()
            .zip(expected)
            .enumerate()
        {
            assert!(
                (sample - expected).abs() <= 1e-6,
                "frame {frame}, channel {channel}: {sample} vs {expected}"
            );
        }
    }
}
