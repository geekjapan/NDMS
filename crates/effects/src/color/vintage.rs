// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Vintage.cpp and Vintage.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::oversample::Oversampler;
use super::{Biquad, Coeff, Ramp, exp_map, parameter_index, random, tanh_fused};
use crate::song_clock::{SongClock, rolls};
use crate::{DeviceState, EffectError, Frame, Fused, ProcessContext, Processor, db_gain};
use std::f64::consts::TAU;

mod observation;
use observation::Meter;

const DEFAULTS: [f32; 25] = [
    0.0, 0.35, 0.5, 0.30, 0.25, 0.30, 0.45, 0.20, 1.0, 0.5, 0.0, 0.5, 0.5, 0.0, 1.0, 0.0, 0.4621,
    0.5441, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
];
const NAMES: [&str; 25] = [
    "Mode",
    "Drive",
    "Tone",
    "Wow",
    "Flutter",
    "Noise",
    "Crackle",
    "Wear",
    "Mix",
    "Output",
    "Oversampling",
    "Tone Low",
    "Tone High",
    "Tone Model",
    "Character",
    "Auto Comp",
    "Wow Rate",
    "Flutter Rate",
    "Wow Sync",
    "Hiss HP",
    "Wear Follow",
    "Stereo Drift",
    "Output Stage",
    "Even Only",
    "View",
];

struct Character {
    shape: u8,
    drive: f32,
    bias: f32,
    tilt: f32,
    bump: f64,
    lowpass: f64,
    highpass: f64,
    hiss: f32,
    crackle: f32,
    wow: f32,
    flutter: f32,
}

const CHARACTERS: [Character; 7] = [
    Character {
        shape: 0,
        drive: 3.0,
        bias: 0.05,
        tilt: -0.10,
        bump: 1.5,
        lowpass: 13000.0,
        highpass: 35.0,
        hiss: 0.5,
        crackle: 1.3,
        wow: 1.0,
        flutter: 0.3,
    },
    Character {
        shape: 2,
        drive: 4.0,
        bias: 0.08,
        tilt: -0.15,
        bump: 0.0,
        lowpass: 10000.0,
        highpass: 45.0,
        hiss: 1.2,
        crackle: 0.2,
        wow: 0.6,
        flutter: 1.0,
    },
    Character {
        shape: 2,
        drive: 6.0,
        bias: 0.06,
        tilt: 0.00,
        bump: 3.0,
        lowpass: 15000.0,
        highpass: 30.0,
        hiss: 0.4,
        crackle: 0.1,
        wow: 0.5,
        flutter: 0.5,
    },
    Character {
        shape: 0,
        drive: 3.5,
        bias: 0.10,
        tilt: -0.25,
        bump: 0.0,
        lowpass: 7000.0,
        highpass: 60.0,
        hiss: 1.0,
        crackle: 0.5,
        wow: 0.8,
        flutter: 1.4,
    },
    Character {
        shape: 1,
        drive: 8.0,
        bias: 0.18,
        tilt: 0.05,
        bump: 0.0,
        lowpass: 16000.0,
        highpass: 20.0,
        hiss: 0.15,
        crackle: 0.0,
        wow: 0.0,
        flutter: 0.0,
    },
    Character {
        shape: 0,
        drive: 5.0,
        bias: 0.03,
        tilt: 0.00,
        bump: 0.0,
        lowpass: 18000.0,
        highpass: 20.0,
        hiss: 0.10,
        crackle: 0.0,
        wow: 0.0,
        flutter: 0.0,
    },
    Character {
        shape: 0,
        drive: 4.0,
        bias: 0.02,
        tilt: 0.0,
        bump: 0.0,
        lowpass: 0.0,
        highpass: 20.0,
        hiss: 1.0,
        crackle: 1.0,
        wow: 1.0,
        flutter: 1.0,
    },
];
const DELAY: usize = 2048;
const SEEDS: [u32; 3] = [0x9E37_79B9, 0x85EB_CA6B, 0xC2B2_AE35];

fn curve_for(
    model: &'static Character,
    drive: f32,
    stage: u8,
    even: bool,
) -> impl Fn(f32) -> f32 + Copy {
    let gain = (model.drive * drive).fma(3.0, 1.0);
    let bias = model.bias * (0.3 + drive);
    let bias_dc = bias.tanh();
    let makeup = (0.5 * model.drive).fma(drive, 0.7).recip();
    let even_amount = drive.fma(1.3, 0.2) * 0.9 / gain.fma(0.25, 0.35);
    move |x: f32| {
        let pre = x * gain;
        let y = if even {
            let harmonic = (tanh_fused(pre + 0.6) + tanh_fused(0.6 - pre)).fma(0.5, -0.537_049_6);
            (-harmonic).fma(even_amount, x)
        } else {
            let y = match model.shape {
                1 => tanh_fused(pre + bias) - bias_dc,
                2 => pre / (1.0 + pre.abs()) * 1.2,
                _ => tanh_fused(pre),
            };
            y * makeup
        };
        match stage {
            1 => (tanh_fused(y.fma(1.4, 0.12)) - 0.11943) * 0.75,
            2 => y / (y.abs().fma(0.3, 1.0)) * 1.1,
            _ => y,
        }
    }
}

fn character(mode: f32, enabled: f32) -> &'static Character {
    &CHARACTERS[if enabled < 0.5 {
        6
    } else {
        (mode * 5.0).round() as usize
    }]
}

pub(super) struct Vintage {
    params: [f32; 25],
    rate: f64,
    line: [Frame; DELAY],
    position: usize,
    phase: [f64; 2],
    clock: SongClock,
    reset_wear: bool,
    wander: f32,
    wander_target: f32,
    seeds: [u32; 3],
    hiss_previous: Frame,
    hiss_high: Frame,
    click: Frame,
    envelope: f32,
    filters: [[Biquad; 6]; 2],
    os: Oversampler,
    output: Ramp,
    ramp_frames: usize,
    power: [f64; 2],
    compensation: f32,
    feed_peak: f32,
    quiet_frames: usize,
    meter: Option<Meter>,
}

impl Vintage {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        let params = state.parameters(DEFAULTS)?.map(|p| p.clamp(0.0, 1.0));
        Ok(Self::from_params(params, rate))
    }

    fn from_params(params: [f32; 25], rate: f64) -> Self {
        Self {
            params,
            rate,
            line: [[0.0; 2]; DELAY],
            position: 0,
            phase: [0.0; 2],
            clock: Default::default(),
            reset_wear: false,
            wander: 0.0,
            wander_target: 0.0,
            seeds: SEEDS,
            hiss_previous: [0.0; 2],
            hiss_high: [0.0; 2],
            click: [0.0; 2],
            envelope: 0.0,
            filters: Default::default(),
            os: Default::default(),
            output: Default::default(),
            ramp_frames: 0,
            power: [0.0; 2],
            compensation: 1.0,
            feed_peak: 0.0,
            quiet_frames: 0,
            meter: None,
        }
    }
}

impl Processor for Vintage {
    fn is_idle(&self) -> bool {
        self.quiet_frames > 16_384 + DELAY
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

    fn tail_frames(&self) -> u64 {
        (16_384 + DELAY) as u64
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
        let mut text = ["Vinyl", "Cassette", "Reel", "VHS", "Tube", "Analog"]
            [(p[0] * 5.0).round() as usize]
            .to_owned();
        if p[14] < 0.5 {
            text.push_str(" (voicing off)");
        }
        let model = ["warm", "flat", "dark"][(p[13] * 2.0).round() as usize];
        let _ = write!(
            text,
            " - drive {:.0} % - tone {:+.1} - {model}",
            p[1] * 100.0,
            (p[2] - 0.5) * 10.0
        );
        if (p[11] - 0.5).abs() > 0.004 || (p[12] - 0.5).abs() > 0.004 {
            let _ = write!(
                text,
                " (low {:+.1} / high {:+.1} dB)",
                (p[11] - 0.5) * 24.0,
                (p[12] - 0.5) * 24.0
            );
        }
        if p[3] > 0.004 || p[4] > 0.004 {
            let wow = if p[18] >= 0.5 {
                ["4 bars", "2 bars", "1 bar", "1/2", "1/4", "1/8"][(p[16] * 5.0).round() as usize]
                    .to_owned()
            } else {
                format!("{:.2} Hz", exp_map(p[16], 0.1, 4.0))
            };
            let _ = write!(
                text,
                " - wow {:.0} % @ {wow} - flutter {:.0} % @ {:.1} Hz",
                p[3] * 100.0,
                p[4] * 100.0,
                exp_map(p[17], 2.0, 20.0)
            );
        }
        let _ = write!(
            text,
            " - noise {:.0} % - crackle {:.0} % - wear {:.0} %",
            p[5] * 100.0,
            p[6] * 100.0,
            p[7] * 100.0
        );
        text.push_str(["", " - tube stage", " - analog stage"][(p[22] * 2.0).round() as usize]);
        for (parameter, label) in [
            (23, " - even harmonics only"),
            (20, " - wear follows input"),
            (21, " - stereo drift"),
        ] {
            if p[parameter] >= 0.5 {
                text.push_str(label);
            }
        }
        let os = ["off", "2x", "4x", "8x"][(p[10] * 3.0).round() as usize];
        let _ = write!(
            text,
            " - mix {:.0} % - out {:+.1} dB - OS {os}",
            p[8] * 100.0,
            (p[9] - 0.5) * 24.0
        );
        if p[15] >= 0.5 {
            text.push_str(" - auto-comp");
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{frequency, peak_db, scope};
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<32>(observer)?;
        let band = if sc[10] > 0.0 {
            frequency(f64::from(sc[10]))
        } else {
            "open".into()
        };
        Some(format!(
            "in {:.1} dB - out {:.1} dB - THD {:.1} % at {:.1} dBFS (2nd {:.0} dB, 3rd {:.0} dB) - asym {:.0} % - wow +/-{:.1} ct @ {:.2} Hz - flutter +/-{:.1} ct @ {:.1} Hz - band {band} - hiss {:.0} dBFS - comp {:+.1} dB - crackles {:.0}",
            peak_db(sc[0]),
            peak_db(sc[1]),
            sc[12] * 100.0,
            peak_db(sc[20]),
            sc[14],
            sc[15],
            sc[21] * 100.0,
            sc[8],
            sc[6],
            sc[9],
            sc[7],
            sc[11],
            sc[22],
            sc[24]
        ))
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn device_action(&mut self, id: u32, index: i32, value: f32) -> bool {
        if (id, index, value) != (0, 0, 0.0) {
            return false;
        }
        self.reset_wear = true;
        self.quiet_frames = 0;
        self.feed_peak = 0.0;
        true
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.params[index as usize] = value.clamp(0.0, 1.0);
        if let Some(meter) = &self.meter {
            meter.set_parameter(index as usize, self.params[index as usize]);
        }
        self.quiet_frames = 0;
        self.feed_peak = 0.0;
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.ramp_frames = frames;
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let ramp = crate::take_ramp_frames(&mut self.ramp_frames, frames.len());
        let [
            mode,
            drive,
            tone,
            wow,
            flutter,
            noise,
            crackle,
            wear,
            mix,
            output,
            os,
            low,
            high,
            tone_model,
            character,
            auto,
            wow_rate,
            flutter_rate,
            wow_sync,
            hiss_hp,
            follow,
            stereo,
            stage,
            even,
            _,
        ] = self.params;
        let model = self::character(mode, character);
        let rate = self.rate;
        let tone_model = (tone_model * 2.0).round() as u8;
        let tilt = f64::from(tone) - 0.5
            + match tone_model {
                0 => f64::from(model.tilt),
                2 => -0.3,
                _ => 0.0,
            };
        let coefficients = [
            Coeff::shelf(
                rate,
                if tone_model == 2 { 2000.0 } else { 3500.0 },
                tilt * 14.0,
                true,
            ),
            Coeff::shelf(
                rate,
                90.0,
                if tone_model == 0 { model.bump } else { 0.0 },
                false,
            ),
            Coeff::shelf(rate, 120.0, (f64::from(low) - 0.5) * 24.0, false),
            Coeff::shelf(rate, 6000.0, (f64::from(high) - 0.5) * 24.0, true),
            if model.lowpass > 0.0 {
                let hz = (model.lowpass * (1.0 - 0.55 * f64::from(wear)))
                    .max(1500.0)
                    .min(rate * 0.45);
                Coeff::pass(rate, hz, 0.707, false)
            } else {
                Coeff::default()
            },
            Coeff::pass(rate, model.highpass, 0.707, true),
        ];
        let (spb, jump) = self.clock.update(context, rate, frames.len());
        let sync = spb > 0.0 && wow_sync >= 0.5;
        let locked = sync && rolls(context);
        let beats = [16.0, 8.0, 4.0, 2.0, 1.0, 0.5][(wow_rate * 5.0).round() as usize];
        let wow_inc = if sync {
            1.0 / (spb * beats)
        } else {
            exp_map(wow_rate, 0.1, 4.0) / rate
        };
        let flutter_inc = exp_map(flutter_rate, 2.0, 20.0) / rate;
        // An explicit restart overrides a simultaneous seek, preserving the delay and noise streams.
        if std::mem::take(&mut self.reset_wear) {
            self.phase = [0.0; 2];
            self.wander = 0.0;
            self.wander_target = 0.0;
            self.click = [0.0; 2];
        } else if let Some(sample) = jump {
            if !locked {
                self.phase[0] = (sample * wow_inc).rem_euclid(1.0);
            }
            self.phase[1] = (sample * flutter_inc).rem_euclid(1.0);
            let seed = (sample as i64 as u32).wrapping_mul(2_654_435_761);
            self.seeds = SEEDS.map(|value| value ^ seed);
            self.wander = 0.0;
            self.wander_target = 0.0;
            self.click = [0.0; 2];
            self.hiss_previous = [0.0; 2];
            self.hiss_high = [0.0; 2];
        }
        let wow_depth = f64::from(model.wow * wow) * 0.0040 * rate;
        let flutter_depth = f64::from(model.flutter * flutter) * 0.0015 * rate;
        let base_delay = 0.006 * rate;
        let wander = 0.35 * wear;
        let hiss_level = noise * model.hiss * (1.0 + wear) * 0.05;
        let crackle_level = crackle * model.crackle * wear.fma(2.0, 1.0);
        let pole = (-TAU * exp_map(hiss_hp, 20.0, 2000.0) / rate).exp() as f32;
        let attack = (-1.0 / (0.005 * rate)).exp() as f32;
        let release = (-1.0 / (0.150 * rate)).exp() as f32;
        let rms = (-1.0 / (0.300 * rate)).exp();
        let comp = (-1.0 / (0.050 * rate)).exp() as f32;
        let idle_rng = hiss_level == 0.0 && crackle_level == 0.0 && wander == 0.0;
        let silent = frames.iter().flatten().all(|sample| sample.abs() <= 1e-5);
        self.os.set((os * 3.0).round() as usize);
        if silent && idle_rng && self.is_idle() {
            if !locked {
                self.phase[0] = (self.phase[0] + wow_inc * frames.len() as f64).fract();
            }
            self.phase[1] = (self.phase[1] + flutter_inc * frames.len() as f64).fract();
            self.envelope *= f64::from(release).powf(frames.len() as f64) as f32;
            for power in &mut self.power {
                *power *= rms.powf(frames.len() as f64);
            }
            return;
        }
        let curve = curve_for(model, drive, (stage * 2.0).round() as u8, even >= 0.5);
        self.output.begin(db_gain((output - 0.5) * 24.0), ramp);
        let mut feed = 0.0_f32;
        let mut peak = 0.0_f32;
        let mut input_peak = 0.0_f32;
        let modulated = wow_depth + flutter_depth > 0.25;
        let stereo = stereo >= 0.5;
        if let Some(meter) = &mut self.meter {
            meter.begin();
        }
        for (i, frame) in frames.iter_mut().enumerate() {
            let dry = *frame;
            let level = dry[0].abs().max(dry[1].abs());
            input_peak = input_peak.max(level);
            self.envelope = level
                + (self.envelope - level)
                    * if level > self.envelope {
                        attack
                    } else {
                        release
                    };
            let follow = if follow >= 0.5 {
                (self.envelope * 4.0).min(1.0)
            } else {
                1.0
            };
            if locked {
                self.phase[0] = ((context.beat + i as f64 / spb) / beats).rem_euclid(1.0);
            }
            if wander > 0.0 {
                let seed = &mut self.seeds[2];
                if f64::from(random(seed)) < flutter_inc * 3.0 {
                    self.wander_target = random(seed) * 2.0 - 1.0;
                }
                self.wander = (self.wander_target - self.wander).fma(0.002, self.wander);
            }
            self.line[self.position] = dry;
            let flutter_depth = flutter_depth * (1.0 + f64::from(wander * self.wander));
            if let Some(meter) = &mut self.meter {
                let depths = if modulated {
                    [wow_depth, flutter_depth]
                } else {
                    [0.0; 2]
                };
                meter.sample(self.phase, depths, [wow_inc, flutter_inc]);
            }
            let warped = if modulated {
                std::array::from_fn(|c| {
                    let offset = if stereo && c == 1 { 0.25 } else { 0.0 };
                    let tap = flutter_depth.fma(
                        (TAU * (self.phase[1] + offset)).sin(),
                        wow_depth.fma((TAU * (self.phase[0] + offset)).sin(), base_delay),
                    );
                    let read = (self.position as f64 - tap).rem_euclid(DELAY as f64);
                    let int = read.floor() as usize;
                    let frac = read - int as f64;
                    f64::from(self.line[int & (DELAY - 1)][c]).fma(
                        1.0 - frac,
                        f64::from(self.line[(int + 1) & (DELAY - 1)][c]) * frac,
                    ) as f32
                })
            } else {
                dry
            };
            feed = feed.max(warped[0].abs()).max(warped[1].abs());
            self.position = (self.position + 1) & (DELAY - 1);
            self.phase[0] = (self.phase[0] + wow_inc).fract();
            self.phase[1] = (self.phase[1] + flutter_inc).fract();
            let mut click = [0.0; 2];
            if crackle_level > 0.0 {
                let seed = &mut self.seeds[1];
                for value in &mut self.click[..if stereo { 2 } else { 1 }] {
                    *value *= 0.55;
                    if random(seed) < crackle_level * 0.0012 {
                        *value = random(seed).fma(0.7, 0.2)
                            * if random(seed) < 0.5 { -1.0 } else { 1.0 };
                        if let Some(meter) = &mut self.meter {
                            meter.click();
                        }
                    }
                }
                click = [self.click[0], self.click[usize::from(stereo)]]
                    .map(|value| value * 0.6 * follow);
            }
            let mut wet = self.os.run(warped, |samples| samples.map(curve));
            for (c, sample) in wet.iter_mut().enumerate() {
                for (filter, coefficient) in self.filters[c].iter_mut().zip(coefficients) {
                    *sample = filter.run_fused(*sample, coefficient);
                }
                if hiss_level > 0.0 {
                    let noise = random(&mut self.seeds[0]) * 2.0 - 1.0;
                    self.hiss_high[c] = pole * (self.hiss_high[c] + noise - self.hiss_previous[c]);
                    self.hiss_previous[c] = noise;
                    *sample = self.hiss_high[c].fma(hiss_level * follow, *sample);
                }
                *sample += click[c];
            }
            if auto >= 0.5 {
                for (power, [l, r]) in self.power.iter_mut().zip([dry, wet]) {
                    *power = *power * rms + (1.0 - rms) * 0.5 * f64::from(l * l + r * r);
                }
                if self.power[0] > 1e-8 && self.power[1] > 1e-10 {
                    let target = (self.power[0] / self.power[1]).sqrt().clamp(0.125, 8.0) as f32;
                    self.compensation = target + (self.compensation - target) * comp;
                }
            } else if self.compensation != 1.0 {
                self.compensation = 1.0;
                self.power = [0.0; 2];
            }
            let gain = self.output.next();
            for c in 0..2 {
                frame[c] = dry[c] * (1.0 - mix) + wet[c] * self.compensation * gain * mix;
                peak = peak.max(frame[c].abs());
            }
        }
        if let Some(meter) = &mut self.meter {
            let bpm = if spb > 0.0 {
                (60.0 * rate / spb) as f32
            } else {
                0.0
            };
            let delay = if modulated { base_delay as f32 } else { 0.0 };
            meter.end(
                frames.len(),
                [input_peak, peak],
                bpm,
                delay,
                self.compensation,
                self.phase[0] as f32,
            );
        }
        self.feed_peak = if feed > self.feed_peak {
            feed
        } else {
            self.feed_peak * 0.90
        };
        self.quiet_frames = if silent && idle_rng && peak <= 1e-5 && self.feed_peak <= 1e-5 {
            self.quiet_frames.saturating_add(frames.len())
        } else {
            0
        };
    }
}
