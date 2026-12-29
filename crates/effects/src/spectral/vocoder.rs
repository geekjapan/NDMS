// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Vocoder. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::parameter_index;
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, ProcessContext, Processor};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

const MAX_BANDS: usize = 32;
const DEFAULTS: [f32; 16] = [
    8.0 / 24.0,
    0.3544,
    0.6021,
    4.0 / 9.0,
    0.5,
    0.2616,
    0.3925,
    0.5,
    0.0,
    0.625,
    36.0 / 84.0,
    0.35,
    1.0,
    0.5,
    0.0,
    0.0,
];
const NAMES: [&str; 16] = [
    "Bands", "Low", "High", "Q", "Formant", "Attack", "Release", "Mod gain", "Carrier", "Tilt",
    "Pitch", "Unvoiced", "Mix", "Gain", "Hold", "View",
];

#[derive(Clone, Copy, Default)]
struct Coefficients {
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
}

impl Coefficients {
    fn at(frequency: f64, q: f64, rate: f64) -> Self {
        let g = (PI * frequency.min(0.49 * rate) / rate).tan();
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Self {
            a1,
            a2,
            a3: g * a2,
            k,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Svf<T> {
    ic1: T,
    ic2: T,
}

impl<const CHANNELS: usize> Svf<[f64; CHANNELS]> {
    fn bandpass(&mut self, input: [f64; CHANNELS], c: Coefficients) -> [f64; CHANNELS] {
        std::array::from_fn(|channel| {
            let ic1 = &mut self.ic1[channel];
            let ic2 = &mut self.ic2[channel];
            let v3 = input[channel] - *ic2;
            let v1 = c.a1 * *ic1 + c.a2 * v3;
            let v2 = *ic2 + c.a2 * *ic1 + c.a3 * v3;
            *ic1 = 2.0 * v1 - *ic1;
            *ic2 = 2.0 * v2 - *ic2;
            c.k * v1
        })
    }

    fn flush_denormals(&mut self) {
        for value in self.ic1.iter_mut().chain(&mut self.ic2) {
            flush(value);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Band {
    analysis: [Svf<[f64; 1]>; 2],
    // Keep matching stereo states adjacent so both channels can run in one vector.
    synthesis: [Svf<[f64; 2]>; 2],
    analysis_coefs: Coefficients,
    synth_coefs: Coefficients,
    envelope: f64,
    meter: f64,
    frequency: f64,
    live: bool,
}

#[derive(Clone, Copy, Default)]
struct HighPass {
    y: f64,
    x: f64,
}

impl HighPass {
    fn tick(&mut self, input: f64, coefficient: f64) -> f64 {
        self.y = coefficient * (self.y + input - self.x);
        self.x = input;
        self.y
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Layout {
    count: usize,
    low: f64,
    high: f64,
    q: f64,
    semitones: f64,
}

struct Vocoder {
    /// The track that keys the device, for its text.
    key_source: Option<i64>,
    params: [f32; 16],
    rate: f64,
    bands: [Band; MAX_BANDS],
    filters: [[HighPass; 2]; 3],
    layout: Layout,
    layout_smooth: [f64; 4],
    values_smooth: [f64; 6],
    tilt_z: [f64; 2],
    saw_phase: f64,
    rng: u32,
    count: usize,
    control: usize,
    snap: bool,
    ducking: bool,
    duck: f64,
    norm: f64,
    carrier: usize,
    prev_carrier: usize,
    carrier_fade: f64,
    pass: f64,
    agc: f64,
    carrier_env: f64,
    unvoiced_hf: f64,
    unvoiced_all: f64,
    meter: Option<[f32; 3]>,
    external: bool,
}

pub(super) fn prepare(
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    Ok(Box::new(Vocoder::new(
        state
            .parameters(DEFAULTS)?
            .map(|value| value.clamp(0.0, 1.0)),
        spec.sample_rate,
    )))
}

fn db_gain(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

fn exp_map(value: f64, low: f64, high: f64) -> f64 {
    low * (high / low).powf(value)
}

fn follower(previous: f64, value: f64, attack: f64, release: f64) -> f64 {
    value + (previous - value) * if value > previous { attack } else { release }
}

fn flush(value: &mut f64) {
    if value.abs() < 1.0e-20 {
        *value = 0.0;
    }
}

fn soft(sample: f64) -> f64 {
    let abs = sample.abs();
    if abs <= 0.5 {
        sample
    } else {
        (0.5 + 0.5 * ((abs - 0.5) * 2.0).tanh()).copysign(sample)
    }
}

impl Vocoder {
    fn new(params: [f32; 16], rate: f64) -> Self {
        Self {
            key_source: None,
            params,
            rate,
            bands: Default::default(),
            filters: Default::default(),
            layout: Layout::default(),
            layout_smooth: [0.0; 4],
            values_smooth: [0.0; 6],
            tilt_z: [0.0; 2],
            saw_phase: 0.0,
            rng: 0x9E37_79B9,
            count: 16,
            control: 0,
            snap: true,
            ducking: false,
            duck: 1.0,
            norm: 1.0,
            carrier: 0,
            prev_carrier: 0,
            carrier_fade: 1.0,
            pass: 1.0,
            agc: 0.0,
            carrier_env: 0.0,
            unvoiced_hf: 0.0,
            unvoiced_all: 0.0,
            meter: None,
            external: false,
        }
    }

    fn configure_bands(&mut self) {
        let [low, high, q, formant] = self.layout_smooth;
        let semitones = ((formant - 0.5) * 24.0).round();
        let layout = Layout {
            count: self.count,
            low,
            high,
            q,
            semitones,
        };
        if self.layout == layout {
            return;
        }
        self.layout = layout;
        let high = exp_map(high, 2_000.0, 20_000.0);
        let low = exp_map(low, 20.0, 1_000.0).min(high * 0.5);
        let q = 1.0 + q * 9.0;
        let shift = (semitones / 12.0).exp2();
        let nyquist = 0.45 * self.rate;
        for (index, band) in self.bands[..self.count].iter_mut().enumerate() {
            let analysis =
                (low * (high / low).powf((index as f64 + 0.5) / self.count as f64)).min(nyquist);
            band.frequency = analysis;
            let carrier = analysis * shift;
            band.live = carrier <= nyquist;
            band.analysis_coefs = Coefficients::at(analysis, q, self.rate);
            band.synth_coefs = if carrier == analysis {
                band.analysis_coefs
            } else {
                Coefficients::at(carrier.min(nyquist), q, self.rate)
            };
        }
        self.norm = 7.0 * (self.count as f64 / 16.0).sqrt() * (q / 5.0).sqrt();
    }

    fn saw(&mut self, hz: f64) -> f64 {
        let dt = (hz / self.rate).min(0.5);
        let time = self.saw_phase;
        let mut output = 2.0 * time - 1.0;
        if time < dt {
            let edge = time / dt;
            output -= edge + edge - edge * edge - 1.0;
        } else if time > 1.0 - dt {
            let edge = (time - 1.0) / dt;
            output -= edge * edge + edge + edge + 1.0;
        }
        self.saw_phase += dt;
        if self.saw_phase >= 1.0 {
            self.saw_phase -= 1.0;
        }
        0.5 * output
    }

    fn noise(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        f64::from(self.rng as i32) / 2_147_483_648.0
    }

    fn flush_denormals(&mut self) {
        for band in &mut self.bands {
            for filter in &mut band.analysis {
                filter.flush_denormals();
            }
            for filter in &mut band.synthesis {
                filter.flush_denormals();
            }
            flush(&mut band.envelope);
        }
        for value in [
            &mut self.unvoiced_hf,
            &mut self.unvoiced_all,
            &mut self.carrier_env,
            &mut self.agc,
        ]
        .into_iter()
        .chain(&mut self.tilt_z)
        {
            flush(value);
        }
    }
}

impl Processor for Vocoder {
    fn set_key_source(&mut self, track: Option<i64>) {
        self.key_source = track;
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let p = self.params.map(f64::from);
        let rate = self.rate;
        let sc = context
            .sidechain
            .filter(|key| key.frames.len() >= frames.len());
        let sc_gain = sc.map_or(1.0, |key| db_gain(f64::from(key.gain_db)));
        self.external = sc.is_some();
        let meters = self.meter.is_some();
        if let Some(meter) = &mut self.meter {
            let decay = (-(frames.len() as f64) / (0.3 * rate)).exp() as f32;
            for peak in meter {
                *peak *= decay;
            }
        }
        let coefficients = |seconds: f64| (-1.0 / (seconds * rate)).exp();
        let attenuate = |p: f64, low, high| coefficients(exp_map(p, low, high) * 0.001);
        let attack = attenuate(p[5], 0.5, 100.0);
        let release = attenuate(p[6], 5.0, 1_000.0);
        let control_smooth = 1.0 - (-32.0 / (0.020 * rate)).exp();
        let smooth = 1.0 - coefficients(0.010);
        let layout_targets = [p[1], p[2], p[3], p[4]];
        let value_targets = [
            (p[9] - 0.5) * 24.0,
            16.351_597_831_287_414_f64.log2() + f64::from((self.params[10] * 84.0).round()) / 12.0,
            p[11],
            p[12],
            db_gain((p[13] - 0.5) * 24.0),
            db_gain((p[7] - 0.5) * 48.0),
        ];
        let hold = p[14] >= 0.5;
        let carrier = (p[8] * 2.0).round() as usize;
        let count = 8 + (self.params[0] * 24.0).round() as usize;
        let duck_step = 1.0 / (0.005 * rate);
        let fade_step = 1.0 / (0.010 * rate);
        let uv_attack = coefficients(0.001);
        let uv_release = coefficients(0.030);
        let slow_level = coefficients(0.100);
        let agc_attack = coefficients(0.005);
        let agc_release = coefficients(0.400);
        let highpass_coef = 1.0 / (1.0 + TAU * 4_000.0 / rate);
        let tilt_coef = (-TAU * 1_000.0 / rate).exp();
        if self.snap {
            self.layout_smooth = layout_targets;
            self.values_smooth = value_targets;
            self.carrier = carrier;
            self.prev_carrier = carrier;
            self.count = count;
            self.pass = f64::from(u8::from(carrier == 2 && sc.is_none()));
            self.configure_bands();
            self.snap = false;
        }
        if carrier != self.carrier && self.carrier_fade >= 1.0 {
            self.prev_carrier = self.carrier;
            self.carrier = carrier;
            self.carrier_fade = 0.0;
        }
        let pass_target = f64::from(u8::from(self.carrier == 2 && sc.is_none()));
        let [mut tilt, mut pitch, _, mut mix, _, _] = self.values_smooth;
        let mut tilt_high = 10.0_f64.powf(tilt / 40.0);
        let mut saw_hz = pitch.exp2();
        let mut dry_wet = (mix * FRAC_PI_2).sin_cos();
        let glides = |value: f64, target: f64| value + (target - value) * smooth != value;
        let tilt_glides = glides(tilt, value_targets[0]);
        let pitch_glides = glides(pitch, value_targets[1]);
        let mix_glides = glides(mix, value_targets[3]);

        for (index, frame) in frames.iter_mut().enumerate() {
            if self.control == 0 {
                self.control = 32;
                for (value, target) in self.layout_smooth.iter_mut().zip(layout_targets) {
                    *value += (target - *value) * control_smooth;
                }
                if count != self.count {
                    if self.duck <= 0.0 {
                        self.count = count;
                        self.bands.fill(Band::default());
                    } else {
                        self.ducking = true;
                    }
                } else {
                    self.ducking = false;
                }
                self.configure_bands();
            }
            self.control -= 1;
            self.duck = if self.ducking {
                (self.duck - duck_step).max(0.0)
            } else {
                (self.duck + duck_step).min(1.0)
            };

            for (value, target) in self.values_smooth.iter_mut().zip(value_targets) {
                *value += (target - *value) * smooth;
            }
            if tilt_glides {
                tilt = self.values_smooth[0];
                tilt_high = 10.0_f64.powf(tilt / 40.0);
            }
            if pitch_glides {
                pitch = self.values_smooth[1];
                saw_hz = pitch.exp2();
            }
            if mix_glides {
                mix = self.values_smooth[3];
                dry_wet = (mix * FRAC_PI_2).sin_cos();
            }
            let [_, _, unvoiced, _, output_gain, mod_gain] = self.values_smooth;
            self.carrier_fade = (self.carrier_fade + fade_step).min(1.0);

            let input = frame.map(f64::from);
            let modulator = 0.5 * (input[0] + input[1]) * mod_gain;
            if let Some(meter) = &mut self.meter {
                meter[0] = meter[0].max(modulator.abs() as f32);
            }
            let saw = self.saw(saw_hz);
            let noise = [self.noise(), self.noise()];
            let track = sc.map_or([0.0; 2], |key| {
                key.frames[index].map(|v| f64::from(v) * sc_gain)
            });
            let mut weights = [0.0; 3];
            weights[self.carrier] += self.carrier_fade;
            weights[self.prev_carrier] += 1.0 - self.carrier_fade;
            let [w_saw, w_noise, w_track] = weights;
            let w_internal = w_saw + w_noise;
            let carrier = std::array::from_fn::<_, 2, _>(|channel| {
                let signal = w_track * track[channel] + w_saw * saw;
                let z = &mut self.tilt_z[channel];
                *z = signal + (*z - signal) * tilt_coef;
                *z / tilt_high + (signal - *z) * tilt_high + w_noise * noise[channel]
            });
            let weight = w_track / self.agc.max(0.003) + w_internal * 6.5;
            let mut wet = [0.0; 2];
            let mut total = 0.0;
            for band in &mut self.bands[..self.count] {
                let a = band.analysis[1].bandpass([modulator], band.analysis_coefs);
                let [a] = band.analysis[0].bandpass(a, band.analysis_coefs);
                if !hold {
                    band.envelope = follower(band.envelope, a.abs(), attack, release).min(1.0);
                }
                total += band.envelope * band.envelope;
                if band.live {
                    let weight = (band.envelope * weight).min(1.5);
                    let sample = band.synthesis[1].bandpass(carrier, band.synth_coefs);
                    let [left, right] = band.synthesis[0].bandpass(sample, band.synth_coefs);
                    wet[0] += left * weight;
                    wet[1] += right * weight;
                    if meters {
                        let peak = left.abs();
                        band.meter = if peak > band.meter {
                            peak
                        } else {
                            peak + (band.meter - peak) * slow_level
                        };
                    }
                }
            }
            if !hold {
                self.agc = follower(self.agc, total.sqrt(), agc_attack, agc_release);
            }

            let [a, b] = &mut self.filters[0];
            let hf = a
                .tick(b.tick(modulator, highpass_coef), highpass_coef)
                .abs();
            self.unvoiced_hf = follower(self.unvoiced_hf, hf, uv_attack, uv_release);
            self.unvoiced_all = follower(self.unvoiced_all, modulator.abs(), uv_attack, uv_release);
            let carrier_amp = 0.5 * (carrier[0].abs() + carrier[1].abs());
            self.carrier_env = follower(self.carrier_env, carrier_amp, uv_attack, slow_level);
            let uv_gain = if unvoiced > 1e-4 {
                let ratio = if self.unvoiced_all > 1e-9 {
                    (self.unvoiced_hf / self.unvoiced_all).min(1.0)
                } else {
                    0.0
                };
                let level = w_track + w_internal * (self.agc * 6.5).min(2.0);
                Some(
                    unvoiced
                        * ratio
                        * ratio
                        * (self.unvoiced_all / 0.003).min(1.0)
                        * 3.0
                        * self.carrier_env
                        * level,
                )
            } else {
                None
            };

            self.pass += (pass_target - self.pass) * smooth;
            if (pass_target - self.pass).abs() < 1e-5 {
                self.pass = pass_target;
            }
            let (wet_gain, dry_gain) = dry_wet;
            for channel in 0..2 {
                let mut output = wet[channel] * self.norm;
                if let Some(gain) = uv_gain {
                    let [a, b] = &mut self.filters[channel + 1];
                    output += gain * a.tick(b.tick(noise[channel], highpass_coef), highpass_coef);
                }
                let mixed =
                    (dry_gain * input[channel] + wet_gain * soft(output) * self.duck) * output_gain;
                let value = (self.pass * input[channel] + (1.0 - self.pass) * mixed) as f32;
                frame[channel] = if value.is_finite() { value } else { 0.0 };
                if let Some(meter) = &mut self.meter {
                    meter[channel + 1] = meter[channel + 1].max(frame[channel].abs());
                }
            }
        }
        self.flush_denormals();
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Truncated(100))
    }

    fn enable_scope_sampling(&mut self) {
        self.meter.get_or_insert([0.0; 3]);
    }

    fn observed_scope(&self, output: &mut [f32]) {
        let levels = self.meter.unwrap_or([0.0; 3]);
        output[..3].copy_from_slice(&levels);
        output[3] = self.count as f32;
        let display =
            |level: f64| ((20.0 * level.max(1e-9).log10() + 54.0) / 54.0).clamp(0.0, 1.0) as f32;
        output[4..].fill(0.0);
        for (index, band) in self.bands[..self.count].iter().enumerate() {
            output[4 + index] = display(band.envelope);
            if band.live {
                output[36 + index] = display(band.meter);
            }
            output[68 + index] = band.frequency as f32;
        }
    }

    fn device_text(&self, id: i32) -> Option<String> {
        if id != 0 {
            return None;
        }
        let p = self.params;
        let carrier = (p[8] * 2.0).round() as usize;
        let name = ["saw", "noise", "track"][carrier];
        let hold = if p[14] >= 0.5 { " - hold" } else { "" };
        let missing = if carrier == 2 && !self.external && self.key_source.is_none() {
            " - no carrier track (passes through)"
        } else {
            ""
        };
        Some(format!(
            "{} bands {:.0}-{:.0} Hz - Q {:.1} - formant {:+.0} st - attack {:.1} ms - release {:.0} ms - carrier {name} - unvoiced {:.0} % - mix {:.0} %{hold}{missing}",
            8 + (p[0] * 24.0).round() as usize,
            exp_map(f64::from(p[1]), 20.0, 1000.0),
            exp_map(f64::from(p[2]), 2000.0, 20000.0),
            1.0 + f64::from(p[3]) * 9.0,
            ((p[4] - 0.5) * 24.0).round(),
            exp_map(f64::from(p[5]), 0.5, 100.0),
            exp_map(f64::from(p[6]), 5.0, 1000.0),
            p[11] * 100.0,
            p[12] * 100.0,
        ))
    }

    fn reset(&mut self) {
        let observe = self.meter.is_some();
        *self = Self::new(self.params, self.rate);
        self.meter = observe.then_some([0.0; 3]);
    }

    fn tail_frames(&self) -> u64 {
        (self.rate * exp_map(f64::from(self.params[6]), 5.0, 1_000.0) * 0.012).ceil() as u64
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
        }
    }
}
