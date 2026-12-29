// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Forge.cpp and Forge.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::oversample::Oversampler;
use super::{Ramp, exp_map, parameter_index};
use crate::fast_math::tanh;
use crate::song_clock::SongClock;
use crate::{DeviceState, EffectError, Frame, Fused, ProcessContext, Processor, db_gain};
use std::f64::consts::TAU;

mod observation;
use observation::{DIVISIONS, Meter};

const DEFAULTS: [f32; 37] = [
    0.35, 0.5, 1.0, 0.5, 0.5, 0.5, 0.0, 0.0, 0.0, 0.4, 1.0, 0.0, 0.4, 0.5, 0.0, 1.0, 0.2, 0.3, 0.5,
    0.0, 0.0, 0.8, 0.2, 0.5, 0.0, 0.0, 0.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.0,
];
const NAMES: [&str; 37] = [
    "Amount",
    "Tone",
    "Wet",
    "Output",
    "Bias",
    "Width",
    "Routing",
    "LFO Drive",
    "Env Tone",
    "LFO Rate",
    "LFO Sync",
    "S1 Type",
    "S1 Drive",
    "S1 Out",
    "S1 FB",
    "S1 On",
    "S2 Type",
    "S2 Drive",
    "S2 Out",
    "S2 FB",
    "S2 On",
    "S3 Type",
    "S3 Drive",
    "S3 Out",
    "S3 FB",
    "S3 On",
    "Oversampling",
    "S1 Bias",
    "S1 Tone",
    "S1 Width",
    "S2 Bias",
    "S2 Tone",
    "S2 Width",
    "S3 Bias",
    "S3 Tone",
    "S3 Width",
    "View",
];

fn shape(kind: u8, x: f32, bias: f32) -> f32 {
    let bias = bias * 0.6;
    let value = x + bias;
    match kind {
        0 => tanh(value) - tanh(bias),
        1 => tanh(value * if value >= 0.0 { 1.3 } else { 0.55 }),
        2 => tanh(bias.fma(0.4, x)),
        3 => tanh(value / (1.0 + value.abs()) * 3.0),
        4 => value.clamp(-1.0, 1.0),
        _ => (value * 0.9).sin(),
    }
}

fn stereo_width([l, r]: Frame, width: f32) -> Frame {
    let mid = 0.5 * (l + r);
    let side = 0.5 * (l - r) * width;
    [mid + side, mid - side]
}

#[derive(Clone, Copy)]
struct Stage {
    kind: u8,
    on: bool,
    drive: f32,
    feedback: f32,
    bias: f32,
    trim: f32,
    low_gain: f32,
    high_gain: f32,
    width: f32,
}

impl Stage {
    fn from_params(params: &[f32; 37], stage: usize) -> Self {
        let i = 11 + stage * 5;
        let j = 27 + stage * 3;
        let tilt = (params[j + 1] - 0.5) * 24.0;
        Self {
            kind: (params[i] * 5.0).round() as u8,
            on: params[i + 4] >= 0.5,
            drive: params[i + 1],
            feedback: params[i + 3] * 0.85,
            bias: ((params[4] - 0.5) * 2.0 + (params[j] - 0.5) * 2.0).clamp(-1.0, 1.0),
            trim: db_gain((params[i + 2] - 0.5) * 24.0),
            low_gain: 10.0_f32.powf(-tilt / 40.0),
            high_gain: 10.0_f32.powf(tilt / 40.0),
            width: params[j + 2] * 2.0,
        }
    }
}

#[derive(Default)]
struct StageState {
    last: Frame,
    tilt: Frame,
}

impl StageState {
    fn channel(&mut self, stage: Stage, c: usize, pole: f32, drive_offset: f32, input: f32) -> f32 {
        let drive = (stage.drive + drive_offset).clamp(0.0, 1.0);
        let gain = 1.0 + drive * drive * 20.0;
        let input = (input + stage.feedback * self.last[c]) * gain;
        let shaped = shape(stage.kind, input, stage.bias) * gain.sqrt().recip();
        self.last[c] = shaped;
        let trimmed = shaped * stage.trim;
        let low = trimmed + pole * (self.tilt[c] - trimmed);
        self.tilt[c] = low;
        low * stage.low_gain + (trimmed - low) * stage.high_gain
    }

    fn pair(&mut self, stage: Stage, pole: f32, drive_offset: f32, input: Frame) -> Frame {
        let wet = std::array::from_fn(|c| self.channel(stage, c, pole, drive_offset, input[c]));
        if stage.width == 1.0 {
            wet
        } else {
            stereo_width(wet, stage.width)
        }
    }
}

#[derive(Default)]
struct Core {
    stages: [StageState; 3],
    low_band: Frame,
    mid_band: Frame,
}

struct Routing {
    mode: u8,
    stages: [Stage; 3],
    tilt_pole: f32,
    low_pole: f32,
    high_pole: f32,
}

impl Core {
    fn run(&mut self, config: &Routing, mut input: Frame, drive: f32) -> Frame {
        let pole = config.tilt_pole;
        let stages = config.stages;
        match config.mode {
            0 => {
                for (state, stage) in self.stages.iter_mut().zip(stages) {
                    if stage.on {
                        input = state.pair(stage, pole, drive, input);
                    }
                }
                input
            }
            1 => {
                let mut sum = [0.0; 2];
                let mut count = 0;
                for (state, stage) in self.stages.iter_mut().zip(stages) {
                    if stage.on {
                        let wet = state.pair(stage, pole, drive, input);
                        sum[0] += wet[0];
                        sum[1] += wet[1];
                        count += 1;
                    }
                }
                if count > 0 {
                    sum.map(|value| value / count as f32)
                } else {
                    input
                }
            }
            2 => {
                let [l, r] = input;
                let mut mid = 0.5 * (l + r);
                let mut side = 0.5 * (l - r);
                if stages[0].on {
                    mid = self.stages[0].channel(stages[0], 0, pole, drive, mid);
                }
                if stages[1].on {
                    side =
                        self.stages[1].channel(stages[1], 1, pole, drive, side) * stages[1].width;
                }
                input = [mid + side, mid - side];
                if stages[2].on {
                    input = self.stages[2].pair(stages[2], pole, drive, input);
                }
                input
            }
            _ => {
                let mut bands = [[0.0; 2]; 3];
                for (c, x) in input.into_iter().enumerate() {
                    let low = x + config.low_pole * (self.low_band[c] - x);
                    self.low_band[c] = low;
                    let above = x - low;
                    let mid = above + config.high_pole * (self.mid_band[c] - above);
                    self.mid_band[c] = mid;
                    bands[0][c] = low;
                    bands[1][c] = mid;
                    bands[2][c] = above - mid;
                }
                let mut sum = [0.0; 2];
                for ((state, stage), band) in self.stages.iter_mut().zip(stages).zip(bands) {
                    let wet = if stage.on {
                        state.pair(stage, pole, drive, band)
                    } else {
                        band
                    };
                    sum[0] += wet[0];
                    sum[1] += wet[1];
                }
                sum
            }
        }
    }
}

/// Nota keeps interpolating stage trims to the end of the host span, then uses the exact values.
#[derive(Default)]
struct TrimRamp {
    from: [f32; 3],
    to: Option<[f32; 3]>,
    frame: usize,
    span: usize,
}

impl TrimRamp {
    fn begin(&mut self, to: [f32; 3], span: usize) {
        let previous = self.to.unwrap_or(to);
        let ramping = self.frame < self.span;
        if ramping && previous == to {
            return;
        }
        self.from = if ramping { self.at_frame() } else { previous };
        self.to = Some(to);
        self.frame = 0;
        self.span = if self.from == to { 0 } else { span };
    }

    fn next(&mut self) -> Option<[f32; 3]> {
        (self.frame < self.span).then(|| {
            self.frame += 1;
            self.at_frame()
        })
    }

    fn at_frame(&self) -> [f32; 3] {
        let to = self.to.unwrap_or(self.from);
        let inverse = (self.span.min(crate::RAMP_FRAMES) as f32).recip();
        let t = (self.frame as f32 * inverse).min(1.0);
        std::array::from_fn(|s| self.from[s] + (to[s] - self.from[s]) * t)
    }
}

pub(super) struct Forge {
    params: [f32; 37],
    rate: f64,
    core: Core,
    os: Oversampler,
    output: Ramp,
    ramp_frames: usize,
    trim: TrimRamp,
    tone: Frame,
    env: f32,
    phase: f64,
    observed_lfo: f32,
    clock: SongClock,
    quiet_frames: usize,
    feed_peak: f32,
    meter: Option<Meter>,
}

impl Forge {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        let params = state.parameters(DEFAULTS)?.map(|p| p.clamp(0.0, 1.0));
        Ok(Self::from_params(params, rate))
    }

    fn from_params(params: [f32; 37], rate: f64) -> Self {
        Self {
            params,
            rate,
            core: Default::default(),
            os: Default::default(),
            output: Default::default(),
            ramp_frames: 0,
            trim: TrimRamp::default(),
            tone: [0.0; 2],
            env: 0.0,
            phase: 0.0,
            observed_lfo: 0.0,
            clock: Default::default(),
            quiet_frames: 0,
            feed_peak: 0.0,
            meter: None,
        }
    }
}

impl Processor for Forge {
    fn is_idle(&self) -> bool {
        self.quiet_frames > 16_384 + 1024
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Deferred)
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(5)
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

    fn observed_gain(&self) -> f32 {
        self.observed_lfo
    }

    fn reset(&mut self) {
        let meter = self.meter.take();
        *self = Self::from_params(self.params, self.rate);
        self.meter = meter;
        if let Some(meter) = &mut self.meter {
            meter.reset();
        }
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
        let routing = (p[6] * 3.0).round() as usize;
        let route = ["serial", "parallel", "mid/side", "multiband"][routing];
        let mut text = format!(
            "{route} - amount +{:.1} dB - wet {:.0} % - output {:+.1} dB",
            p[0] * 30.0,
            p[2] * 100.0,
            (p[3] - 0.5) * 48.0
        );
        let mut aliases = false;
        let os = (p[26] * 3.0).round() as usize;
        for index in 0..3 {
            let stage = Stage::from_params(&p, index);
            let number = index + 1;
            if !stage.on {
                let _ = write!(text, " - S{number} off");
                continue;
            }
            aliases |= os == 0 && matches!(stage.kind, 4 | 5);
            let mode = ["Tube", "Diode", "Tape", "Fuzz", "Digital", "Fold"][stage.kind as usize];
            let role = match routing {
                2 => [" (mid)", " (side)", " (M+S)"][index],
                3 => [" (low)", " (mid)", " (high)"][index],
                _ => "",
            };
            let _ = write!(
                text,
                " - S{number} {mode}{role} drive {:.0} %",
                stage.drive * 100.0
            );
            let base = 11 + index * 5;
            let extra = 27 + index * 3;
            if (p[base + 2] - 0.5).abs() > 0.002 {
                let _ = write!(text, " out {:+.1} dB", (p[base + 2] - 0.5) * 24.0);
            }
            if p[base + 3] > 0.005 {
                let _ = write!(text, " fb {:.0} %", p[base + 3] * 100.0);
            }
            if (p[extra] - 0.5).abs() > 0.002 {
                let _ = write!(text, " bias {:+.0} %", (p[extra] - 0.5) * 200.0);
            }
            let tilt = (p[extra + 1] - 0.5) * 24.0;
            if tilt.abs() > 0.05 {
                let _ = write!(text, " tone {tilt:+.1} dB");
            }
            if (stage.width - 1.0).abs() > 0.005 {
                let _ = write!(text, " width {:.0} %", stage.width * 100.0);
            }
        }
        if p[7] > 0.005 {
            let rate = if p[10] >= 0.5 {
                format!(
                    "{} sync",
                    ["2/1", "1/1", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"]
                        [(p[9] * 7.0).round() as usize]
                )
            } else {
                format!("{:.2} Hz", exp_map(p[9], 0.05, 20.0))
            };
            let _ = write!(text, " - LFO -> drive {:.0} % at {rate}", p[7] * 100.0);
        }
        if p[8] > 0.005 {
            let _ = write!(text, " - env -> tone {:.0} %", p[8] * 100.0);
        }
        if (p[1] - 0.5).abs() > 0.002 {
            let _ = write!(text, " - master tone {:+.0} %", (p[1] - 0.5) * 200.0);
        }
        if (p[4] - 0.5).abs() > 0.002 {
            let _ = write!(text, " - master bias {:+.0} %", (p[4] - 0.5) * 200.0);
        }
        if (p[5] - 0.5).abs() > 0.002 {
            let _ = write!(text, " - master width {:.0} %", p[5] * 200.0);
        }
        let _ = write!(text, " - oversampling {}", ["off", "2x", "4x", "8x"][os]);
        if aliases {
            text.push_str(" (Digital / Fold without oversampling aliases)");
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
        let sc = scope::<64>(observer)?;
        let flavor = ["clean", "odd-heavy", "even-heavy", "mixed"][(sc[17] as usize).min(3)];
        Some(format!(
            "in {} dBFS peak / {} RMS - out {} dBFS peak / {} RMS - THD (-6 dB sine) {:.1} % {flavor} (S1 {:.1} %, S2 {:.1} %, S3 {:.1} %) - LFO {:.2} (drive {:+.2}) at {:.2} Hz - envelope {:.2} - master tilt {:+.2} - oversampling {:.0}x, latency {:.0} smp - CPU {:.2} %",
            level(sc[0]),
            level(sc[2]),
            level(sc[1]),
            level(sc[3]),
            sc[13],
            sc[14],
            sc[15],
            sc[16],
            sc[8],
            sc[9],
            sc[25],
            sc[10],
            sc[11],
            sc[7],
            sc[6],
            sc[5] * 100.0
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
        self.quiet_frames = 0;
        self.feed_peak = 0.0;
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.ramp_frames = frames;
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        let ramp = crate::take_ramp_frames(&mut self.ramp_frames, frames.len());
        let p = self.params;
        let amount = db_gain(p[0] * 30.0);
        let routing = (p[6] * 3.0).round() as u8;
        let (spb, jump) = self.clock.update(context, self.rate, frames.len());
        let sync = p[10] >= 0.5 && spb > 0.0 && context.beat.is_finite();
        let division = DIVISIONS[(p[9] * 7.0).round() as usize];
        let increment = exp_map(p[9], 0.05, 20.0) / self.rate;
        if let Some(sample) = jump.filter(|_| !sync) {
            self.phase = (sample * increment).rem_euclid(1.0);
        }
        let factor = (p[26] * 3.0).round() as usize;
        self.os.set(factor);
        let core_rate = self.rate * (1 << factor) as f64;
        let pole = |hz: f64, rate: f64| (-TAU * hz / rate).exp() as f32;
        let mut config = Routing {
            mode: routing,
            stages: std::array::from_fn(|i| Stage::from_params(&p, i)),
            tilt_pole: pole(800.0, core_rate),
            low_pole: pole(180.0, core_rate),
            high_pole: pole(2400.0, core_rate),
        };
        let master_pole = pole(700.0, self.rate);
        let attack = (-1.0 / (0.005 * self.rate)).exp() as f32;
        let release = (-1.0 / (0.150 * self.rate)).exp() as f32;
        let silent = frames.iter().flatten().all(|sample| sample.abs() <= 1e-5);
        if silent && self.is_idle() {
            if !sync {
                self.phase = (self.phase + increment * frames.len() as f64).fract();
            }
            self.env *= f64::from(release).powf(frames.len() as f64) as f32;
            if let Some(meter) = &mut self.meter {
                meter.decay(frames.len());
            }
            return;
        }
        self.output.begin(db_gain((p[3] - 0.5) * 48.0), ramp);
        let trim = config.stages.map(|stage| stage.trim);
        self.trim.begin(trim, ramp);
        let mut peak = 0.0_f32;
        let mut feed = 0.0_f32;
        let mut last = [0.0; 2];
        for (i, frame) in frames.iter_mut().enumerate() {
            let dry = *frame;
            let phase = if sync {
                ((context.beat + i as f64 / spb) / division).rem_euclid(1.0)
            } else {
                let phase = self.phase;
                self.phase = (self.phase + increment).fract();
                phase
            };
            let lfo = (0.5 + 0.5 * (TAU * phase).sin()) as f32;
            self.observed_lfo = lfo;
            let drive = p[7] * (lfo - 0.5) * 0.6;
            let detector = dry[0].abs().max(dry[1].abs()) * amount;
            self.env = detector
                + (self.env - detector) * if detector > self.env { attack } else { release };
            let tone = ((p[1] - 0.5) * 2.0 + p[8] * self.env.min(1.0) * 1.5).clamp(-1.0, 1.5);
            if let Some(meter) = &mut self.meter {
                meter.sample(dry);
                last = [drive, tone];
            }
            let trim = self.trim.next().unwrap_or(trim);
            for (stage, trim) in config.stages.iter_mut().zip(trim) {
                stage.trim = trim;
            }
            let mut wet = self.os.run(dry, |samples| {
                let wet = self
                    .core
                    .run(&config, samples.map(|sample| sample * amount), drive);
                feed = feed.max(wet[0].abs()).max(wet[1].abs());
                wet
            });
            for (sample, low) in wet.iter_mut().zip(&mut self.tone) {
                *low = *sample + master_pole * (*low - *sample);
                *sample += tone * (*sample - *low);
            }
            if routing != 2 {
                wet = stereo_width(wet, p[5] * 2.0);
            }
            let output = self.output.next();
            for c in 0..2 {
                frame[c] = dry[c] * (1.0 - p[2]) + wet[c] * output * p[2];
                peak = peak.max(frame[c].abs());
            }
        }
        if let Some(meter) = &mut self.meter
            && !frames.is_empty()
        {
            let bpm = if spb > 0.0 {
                (60.0 * self.rate / spb) as f32
            } else {
                0.0
            };
            meter.end(
                frames.len(),
                peak,
                [self.observed_lfo, last[0], self.env.min(1.0), last[1], bpm],
            );
        }
        self.feed_peak = if feed > self.feed_peak {
            feed
        } else {
            self.feed_peak * 0.90
        };
        self.quiet_frames = if silent && peak <= 1e-5 && self.feed_peak <= 1e-5 {
            self.quiet_frames.saturating_add(frames.len())
        } else {
            0
        };
    }
}
