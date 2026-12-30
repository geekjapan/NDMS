// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's effects/dynamic_eq/DynamicEq{,Params,Dsp}.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::{FRAC_1_SQRT_2, TAU};

use super::{Delay, fast_exp2, fast_gain, retain};
use crate::eq::filter::{self, Coefficients, STAGES, Shape};
use crate::eq::natural::Natural;
use crate::idle::{SleepGate, replay};
use crate::{DeviceState, EffectError, Frame, ProcessContext, Processor, Sidechain};

mod observation;
use observation::Meter;

const COUNT: usize = 137;
const BANDS: usize = 8;
const CONTROL: usize = 16;
const MAX_DELAY: usize = 768;
const FIELDS: [&str; 10] = [
    "On", "Type", "Freq", "Gain", "Q", "Mode", "Thr", "Rng", "Atk", "Rel",
];
const BANKS: [(usize, &str, f32, f32); 5] = [
    (84, "Key", 0.0, 1.0),
    (93, "Slope", 0.0, 8.0),
    (101, "Channel", 0.0, 4.0),
    (109, "Auto Thresh", 0.0, 1.0),
    (117, "Knee", 6.0, 18.0),
];
const GLOBALS: [(usize, &str, f32, f32, f32); 17] = [
    (80, "Output", 0.0, -18.0, 18.0),
    (81, "Sidechain", 0.0, 0.0, 1.0),
    (82, "Solo", 0.0, 0.0, 8.0),
    (83, "Dynamics", 1.0, 0.0, 1.0),
    (92, "View", 0.0, 0.0, 2.0),
    (125, "Analyzer", 1.0, 0.0, 2.0),
    (126, "Analyzer Range", 1.0, 0.0, 2.0),
    (127, "Analyzer Peak", 0.0, 0.0, 1.0),
    (128, "Analyzer Tilt", 3.0, 0.0, 4.0),
    (129, "Analyzer Freeze", 0.0, 0.0, 1.0),
    (130, "Collision", 1.0, 0.0, 1.0),
    (131, "Graph Range", 3.0, 0.0, 4.0),
    (132, "Piano Ruler", 0.0, 0.0, 1.0),
    (133, "Labels", 1.0, 0.0, 1.0),
    (134, "Phase Mode", 0.0, 0.0, 1.0),
    (135, "Lookahead", 0.0, 0.0, 1.0),
    (136, "Analyzer Speed", 1.0, 0.0, 2.0),
];
const BAND_LIMITS: [(f32, f32); 10] = [
    (0.0, 1.0),
    (0.0, 9.0),
    (20.0, 20000.0),
    (-30.0, 30.0),
    (0.025, 40.0),
    (0.0, 2.0),
    (-60.0, 6.0),
    (-30.0, 30.0),
    (0.1, 300.0),
    (5.0, 2000.0),
];

fn defaults() -> [f32; COUNT] {
    let init = [
        (1.0, 0.0, 30.0, 0.71),
        (1.0, 2.0, 120.0, 1.0),
        (1.0, 2.0, 800.0, 0.90),
        (1.0, 2.0, 3000.0, 1.50),
        (0.0, 2.0, 4500.0, 1.0),
        (0.0, 2.0, 6000.0, 1.20),
        (1.0, 4.0, 10000.0, 0.71),
        (1.0, 5.0, 20000.0, 0.71),
    ];
    let mut params = [0.0; COUNT];
    for (part, (on, ty, hz, q)) in params.chunks_exact_mut(10).zip(init) {
        part.copy_from_slice(&[on, ty, hz, 0.0, q, 0.0, -24.0, -6.0, 10.0, 120.0]);
    }
    for (index, _, value, _, _) in GLOBALS {
        params[index] = value;
    }
    for (index, _, value, _) in BANKS {
        params[index..index + BANDS].fill(value);
    }
    params
}

fn limits(index: usize) -> (f32, f32) {
    if index < 80 {
        return BAND_LIMITS[index % 10];
    }
    if let Some((_, _, _, min, max)) = GLOBALS.iter().find(|p| p.0 == index) {
        return (*min, *max);
    }
    let (_, _, _, max) = BANKS
        .iter()
        .find(|p| (p.0..p.0 + BANDS).contains(&index))
        .unwrap();
    (0.0, *max)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Stereo,
    Mid,
    Side,
    Left,
    Right,
}

impl Route {
    fn from_parameter(value: f32) -> Self {
        [Self::Stereo, Self::Mid, Self::Side, Self::Left, Self::Right][value.round() as usize]
    }

    fn key(self, [l, r]: Frame) -> f64 {
        let [l, r] = [f64::from(l), f64::from(r)];
        match self {
            Self::Stereo | Self::Mid => 0.5 * (l + r),
            Self::Side => 0.5 * (l - r),
            Self::Left => l,
            Self::Right => r,
        }
    }
}

#[derive(Default)]
struct Cascade {
    coefficients: [Coefficients; STAGES],
    history: [[[f64; 2]; STAGES]; 2],
    stages: usize,
}

impl Cascade {
    fn run(&mut self, frame: [f64; 2], route: Route, solo: bool) -> [f64; 2] {
        let [l, r] = frame;
        match route {
            Route::Stereo => [self.run_lane(0, l), self.run_lane(1, r)],
            Route::Left => [self.run_lane(0, l), if solo { 0.0 } else { r }],
            Route::Right => [if solo { 0.0 } else { l }, self.run_lane(1, r)],
            Route::Mid => {
                let mid = self.run_lane(0, 0.5 * (l + r));
                let side = if solo { 0.0 } else { 0.5 * (l - r) };
                [mid + side, mid - side]
            }
            Route::Side => {
                let side = self.run_lane(0, 0.5 * (l - r));
                let mid = if solo { 0.0 } else { 0.5 * (l + r) };
                [mid + side, mid - side]
            }
        }
    }

    fn run_lane(&mut self, lane: usize, mut value: f64) -> f64 {
        for (coefficient, history) in self.coefficients[..self.stages]
            .iter()
            .zip(&mut self.history[lane])
        {
            value = coefficient.run(value, history);
        }
        value
    }
}

#[derive(Clone, Copy)]
struct BandConfig {
    shape: Shape,
    slope: usize,
    route: Route,
    active: bool,
    target: [f64; 3],
    mode: u8,
    threshold: f64,
    range: f64,
    attack: f64,
    release: f64,
    external: bool,
    adaptive: bool,
    inverse_knee: f64,
}

impl BandConfig {
    fn read(values: &[f32; COUNT], band: usize, rate: f64, solo: Option<usize>) -> Self {
        let p = &values[band * 10..][..10];
        let shape = Shape::from_parameter(p[1]);
        let mode = if solo.is_none() && shape.uses_gain() && values[83] >= 0.5 {
            p[5].round() as u8
        } else {
            0
        };
        Self {
            shape,
            slope: values[93 + band].round() as usize,
            route: Route::from_parameter(values[101 + band]),
            active: p[0] > 0.5 || solo == Some(band),
            target: [
                fast_log2(f64::from(p[2]).min(rate * 0.49) as f32).into(),
                f64::from(p[3]),
                fast_log2(p[4]).into(),
            ],
            mode,
            threshold: f64::from(p[6]),
            range: f64::from(p[7]),
            attack: 1.0 - retain(rate, f64::from(p[8]) * 0.001),
            release: 1.0 - retain(rate, f64::from(p[9]) * 0.001),
            external: values[81] >= 0.5 || values[84 + band] >= 0.5,
            adaptive: values[109 + band] >= 0.5,
            inverse_knee: 1.0 / f64::from(values[117 + band].max(0.25)),
        }
    }
}

struct Band {
    config: BandConfig,
    glide: [f64; 3],
    cascade: Cascade,
    detector: Coefficients,
    detector_history: [f64; 2],
    envelope: f64,
    auto_threshold: f64,
    reduction: f64,
    applied: f64,
}

impl Band {
    fn new(config: BandConfig, rate: f64, dsp_rate: f64) -> Self {
        let mut band = Self {
            config,
            glide: config.target,
            cascade: Cascade::default(),
            detector: Coefficients::default(),
            detector_history: [0.0; 2],
            envelope: 0.0,
            auto_threshold: 0.0,
            reduction: 0.0,
            applied: 0.0,
        };
        band.rebuild_detector(rate);
        band.rebuild(dsp_rate);
        band
    }

    fn configure(&mut self, config: BandConfig, rate: f64, dsp_rate: f64, phase_changed: bool) {
        if !self.config.active && config.active {
            self.glide = config.target;
        }
        if self.config.route != config.route || phase_changed {
            self.cascade.history = [[[0.0; 2]; STAGES]; 2];
        }
        if !config.active {
            self.envelope = 0.0;
            self.auto_threshold = 0.0;
        }
        if !config.active || config.mode == 0 {
            self.reduction = 0.0;
            self.applied = 0.0;
        }
        self.config = config;
        self.rebuild_detector(rate);
        self.rebuild(dsp_rate);
    }

    fn frequency(&self) -> f64 {
        f64::from(fast_exp2(self.glide[0] as f32))
    }

    fn q(&self) -> f64 {
        f64::from(fast_exp2(self.glide[2] as f32))
    }

    fn rebuild_detector(&mut self, rate: f64) {
        let (sin, cos) = (TAU * self.frequency() / rate).sin_cos();
        let alpha = sin / (2.0 * self.q().max(0.5));
        let a0 = 1.0 + alpha;
        self.detector = Coefficients::new(
            [alpha / a0, 0.0, -alpha / a0],
            [-2.0 * cos / a0, (1.0 - alpha) / a0],
        );
    }

    fn rebuild(&mut self, rate: f64) {
        let config = self.config;
        let (frequency, q) = (self.frequency(), self.q());
        self.cascade.stages = filter::build(
            &mut self.cascade.coefficients,
            config.shape,
            config.slope,
            rate,
            frequency,
            self.glide[1] + self.applied,
            q,
        );
    }

    fn control(&mut self, rate: f64, dsp_rate: f64, glide: f64) {
        let moving = self.glide != self.config.target;
        if moving {
            for (i, (value, target)) in self.glide.iter_mut().zip(self.config.target).enumerate() {
                *value += (target - *value) * glide;
                if (*value - target).abs() < if i == 1 { 1e-4 } else { 1e-5 } {
                    *value = target;
                }
            }
            self.rebuild_detector(rate);
        }
        if self.config.mode != 0 || moving {
            self.applied = self.reduction;
            self.rebuild(dsp_rate);
        }
    }

    fn detect(&mut self, input: Frame, external: Option<Frame>, detector: f64, adaptive: f64) {
        let cfg = self.config;
        let keyed = if cfg.external {
            external.unwrap_or(input)
        } else {
            input
        };
        let detected = self
            .detector
            .run(cfg.route.key(keyed), &mut self.detector_history);
        self.envelope += (detected.abs() - self.envelope) * detector;
        if cfg.adaptive && self.envelope > 2.5e-4 {
            self.auto_threshold += (self.envelope - self.auto_threshold) * adaptive;
        }
        if cfg.mode != 0 {
            let level = level_db(self.envelope);
            let threshold = if cfg.adaptive && self.auto_threshold > 2.5e-4 {
                (level_db(self.auto_threshold) + 2.0).clamp(-60.0, 6.0)
            } else {
                cfg.threshold
            };
            let over = if cfg.mode == 1 {
                level - threshold
            } else {
                threshold - level
            };
            let target = cfg.range * (over * cfg.inverse_knee).clamp(0.0, 1.0);
            let coefficient = if target.abs() > self.reduction.abs() {
                cfg.attack
            } else {
                cfg.release
            };
            self.reduction += (target - self.reduction) * coefficient;
        }
    }
}

pub(super) struct DynamicEq {
    /// The track that keys the device, for its text.
    key_source: Option<i64>,
    rate: f64,
    params: [f32; COUNT],
    bands: [Band; BANDS],
    solo: Cascade,
    solo_key: Option<(usize, usize, Shape, Route)>,
    delay: Delay,
    natural: Natural,
    natural_on: bool,
    dirty: bool,
    /// Band controls glide only after the first processed block.
    primed: bool,
    control: usize,
    gate: SleepGate,
    /// Whether the call holds every band still. The control interval then stops.
    static_path: bool,
    meter: Option<Meter>,
}

impl DynamicEq {
    pub(super) fn new(state: &DeviceState<'_>, rate: f64) -> Result<Self, EffectError> {
        if rate < 100.0 {
            return Err(EffectError::Invalid(
                "Dynamic EQ sample rate below 100 Hz".into(),
            ));
        }
        let mut params = state.parameters(defaults())?;
        for (index, value) in params.iter_mut().enumerate() {
            let (min, max) = limits(index);
            *value = value.clamp(min, max);
        }
        let mut result = Self {
            key_source: None,
            rate,
            params,
            bands: std::array::from_fn(|b| {
                Band::new(BandConfig::read(&params, b, rate, None), rate, rate)
            }),
            solo: Cascade::default(),
            solo_key: None,
            delay: Delay::new(MAX_DELAY + 1),
            natural: Natural::default(),
            natural_on: false,
            dirty: false,
            primed: false,
            control: 0,
            gate: SleepGate::default(),
            static_path: false,
            meter: None,
        };
        result.reset();
        Ok(result)
    }

    fn solo_index(&self) -> Option<usize> {
        (self.params[82].round() as usize).checked_sub(1)
    }

    fn dsp_rate(&self) -> f64 {
        if self.natural_on {
            self.rate * 2.0
        } else {
            self.rate
        }
    }

    fn rebuild_solo(&mut self, index: usize) {
        let band = &self.bands[index];
        let cfg = band.config;
        let (shape, slope, q) = match cfg.shape {
            Shape::LowShelf => (Shape::HighCut, 0, FRAC_1_SQRT_2),
            Shape::HighShelf => (Shape::LowCut, 0, FRAC_1_SQRT_2),
            Shape::Bell | Shape::Notch | Shape::AllPass => (Shape::BandPass, 0, band.q()),
            shape => (shape, cfg.slope, band.q()),
        };
        let stages = if matches!(shape, Shape::TiltShelf | Shape::FlatTilt) {
            0
        } else {
            filter::build(
                &mut self.solo.coefficients,
                shape,
                slope,
                self.rate,
                band.frequency(),
                0.0,
                q,
            )
        };
        let key = (index, stages, cfg.shape, cfg.route);
        if self.solo_key != Some(key) {
            self.solo.history = [[[0.0; 2]; STAGES]; 2];
            self.solo_key = Some(key);
        }
        self.solo.stages = stages;
    }

    fn run(&mut self, frames: &mut [Frame], context: ProcessContext<'_>, starts: bool) {
        let external = external_key(&context, frames.len());
        let solo = self.solo_index();
        let changed = self.dirty;
        if self.dirty {
            let natural = self.params[134].round() >= 1.0;
            let phase_changed = natural != self.natural_on;
            if phase_changed {
                self.natural = Natural::default();
                self.natural_on = natural;
            }
            let dsp_rate = self.dsp_rate();
            for (index, band) in self.bands.iter_mut().enumerate() {
                let config = BandConfig::read(&self.params, index, self.rate, solo);
                if !self.primed {
                    band.glide = config.target;
                }
                band.configure(config, self.rate, dsp_rate, phase_changed);
            }
            self.dirty = false;
        }
        self.primed = true;
        self.solo_key = self.solo_key.filter(|_| solo.is_some());
        if let Some(index) = solo {
            self.rebuild_solo(index);
        }
        let external_gain = external.map_or(1.0, |key| fast_gain(key.gain_db));
        let output_gain = fast_gain(self.params[80]);
        let delay = self.latency_frames();
        let detector = 1.0 - retain(self.rate, 0.005);
        let adaptive = 1.0 - retain(self.rate, 1.2);
        let glide = 1.0 - retain(self.rate, 0.02 / CONTROL as f64);
        let dsp_rate = self.dsp_rate();
        if starts || changed {
            self.static_path = solo.is_none()
                && delay == 0
                && !self.natural_on
                && self.bands.iter().filter(|b| b.config.active).all(|b| {
                    b.config.mode == 0
                        && b.config.route == Route::Stereo
                        && (!b.config.external || external.is_none())
                        && !b.config.adaptive
                        && b.glide == b.config.target
                });
        }
        let static_path = self.static_path;
        let mut peaks = [0.0; 2];
        let mut levels = [-120.0_f64; BANDS];
        if let Some(meter) = &mut self.meter {
            meter.begin();
        }
        for (index, frame) in frames.iter_mut().enumerate() {
            let input = *frame;
            if !static_path {
                if self.control == 0 {
                    for band in self.bands.iter_mut().filter(|b| b.config.active) {
                        band.control(self.rate, dsp_rate, glide);
                    }
                    if let Some(index) = solo {
                        self.rebuild_solo(index);
                    }
                    self.control = CONTROL;
                }
                self.control -= 1;
            }
            let key = external.map(|key| key.frames[index].map(|x| x * external_gain));
            for (band, level) in self
                .bands
                .iter_mut()
                .zip(&mut levels)
                .filter(|(b, _)| b.config.active)
            {
                band.detect(*frame, key, detector, adaptive);
                if self.meter.is_some() {
                    *level = level.max(level_db(band.envelope));
                }
            }
            let program = if delay != 0 {
                self.delay.tick(*frame, delay)
            } else {
                *frame
            };
            let solo_route = solo.map(|index| self.bands[index].config.route);
            let mut run_bands = |frame: Frame| {
                let mut x = frame.map(f64::from);
                for band in self.bands.iter_mut().filter(|b| b.config.active) {
                    x = band.cascade.run(x, band.config.route, false);
                }
                x.map(|x| x as f32)
            };
            let output = if let Some(route) = solo_route {
                self.solo
                    .run(program.map(f64::from), route, true)
                    .map(|x| x as f32)
            } else if self.natural_on {
                let stages = self.natural.upsample(program).map(run_bands);
                self.natural.downsample(stages)
            } else {
                run_bands(program)
            };
            *frame = output.map(|x| x * output_gain);
            if let Some(meter) = &mut self.meter {
                meter.sample(input, *frame, key.unwrap_or_default(), &mut peaks);
            }
        }
        if let Some(meter) = &mut self.meter {
            let seconds = frames.len() as f64 / self.rate;
            let fall = (-seconds / 0.3).exp() as f32;
            for ((held, measured), band) in meter.levels.iter_mut().zip(levels).zip(&self.bands) {
                *held = if band.config.active {
                    measured.max(*held - seconds * 40.0)
                } else {
                    -120.0
                };
            }
            for (held, measured) in meter.peaks.iter_mut().zip(peaks) {
                *held = measured.max(*held * fall);
            }
            meter.publish(&self.bands, delay, external.is_some());
        }
    }
}

fn external_key<'a>(context: &ProcessContext<'a>, frames: usize) -> Option<Sidechain<'a>> {
    context.sidechain.filter(|key| key.frames.len() >= frames)
}

impl Processor for DynamicEq {
    fn set_key_source(&mut self, track: Option<i64>) {
        self.key_source = track;
    }

    fn is_idle(&self) -> bool {
        self.gate.is_asleep()
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use crate::device_text::{EQ_BAND_CHANNELS, EQ_BAND_TYPES};
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let bands = p[..80].as_chunks::<10>().0;
        let active = bands.iter().filter(|band| band[0] > 0.5);
        let on = p[83] >= 0.5;
        let dynamic = if on {
            active
                .clone()
                .filter(|b| Shape::from_parameter(b[1]).uses_gain() && b[5].round() > 0.0)
                .count()
        } else {
            0
        };
        let dynamics = if on { "on" } else { "off (all static)" };
        let phase = if p[134] >= 0.5 {
            " - natural phase"
        } else {
            ""
        };
        let lookahead = if p[135] >= 0.5 {
            " - lookahead 3 ms"
        } else {
            ""
        };
        let mut text = format!(
            "{} bands on, {dynamic} dynamic - dynamics {dynamics}{phase}{lookahead}",
            active.count()
        );
        for (
            index,
            &[
                enabled,
                kind,
                hz,
                gain,
                q,
                mode,
                threshold,
                range,
                attack,
                release,
            ],
        ) in bands.iter().enumerate()
        {
            if enabled <= 0.5 {
                continue;
            }
            let name = EQ_BAND_TYPES[kind.round() as usize];
            let _ = write!(text, " | B{} {name} {hz:.0} Hz", index + 1);
            let shaped = Shape::from_parameter(kind).uses_gain();
            if shaped {
                let _ = write!(text, " {gain:+.1} dB");
            }
            let channel = EQ_BAND_CHANNELS[p[101 + index].round() as usize];
            let _ = write!(text, " Q {q:.2}{channel}");
            if shaped && mode.round() > 0.0 {
                let mode = ["static", "duck", "lift"][mode.round() as usize];
                let adaptive = if p[109 + index] >= 0.5 { "auto-" } else { "" };
                let key = if p[81] >= 0.5 || p[84 + index] >= 0.5 {
                    "ext"
                } else {
                    "self"
                };
                let knee = p[117 + index];
                let _ = write!(
                    text,
                    " {mode} {adaptive}thr {threshold:.0} dB range {range:+.1} dB knee {knee:.0} atk {attack:.1} ms rel {release:.0} ms key {key}"
                );
            }
        }
        if p[82].round() > 0.0 {
            let _ = write!(text, " | solo B{:.0}", p[82].round());
        }
        let _ = write!(text, " | output {:+.1} dB", p[80]);
        if self.key_source.is_some() {
            text.push_str(" - sidechain routed");
        }
        Some(text)
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use crate::device_text::{level, scope};
        use std::fmt::Write;
        if id != 1 {
            return self.device_text(id);
        }
        let sc = scope::<32>(observer)?;
        let key = if sc[21] > 0.5 { "live" } else { "none" };
        let mut text = format!(
            "in {} dBFS - out {} dBFS - key {key}",
            level(sc[19]),
            level(sc[20])
        );
        for (index, p) in self.params[..80].as_chunks::<10>().0.iter().enumerate() {
            if p[0] <= 0.5 {
                continue;
            }
            let _ = write!(
                text,
                " | B{} level {} dBFS",
                index + 1,
                level(sc[8 + index])
            );
            if self.params[83] >= 0.5
                && Shape::from_parameter(p[1]).uses_gain()
                && p[5].round() > 0.0
            {
                let _ = write!(
                    text,
                    " (thr {:.0}) gain now {:+.1} of {:+.1} dB",
                    p[6], sc[index], p[7]
                );
            }
        }
        let _ = write!(
            text,
            " | latency {} smp | CPU {:.2} %",
            sc[23] as i32,
            sc[17] * 100.0
        );
        Some(text)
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
        let external = external_key(&context, frames.len());
        let silent = crate::quiet_audio(frames)
            && external.is_none_or(|key| crate::quiet_audio(&key.frames[..frames.len()]));
        if silent && self.gate.sleeps() {
            let latency = self.latency_frames();
            if let Some(meter) = &mut self.meter {
                let mut block = [0.0; 2];
                meter.begin();
                for _ in frames.iter() {
                    meter.sample([0.0; 2], [0.0; 2], [0.0; 2], &mut block);
                }
                let fall = (-(frames.len() as f64) / (0.3 * self.rate)).exp() as f32;
                meter.peaks.iter_mut().for_each(|peak| *peak *= fall);
                meter.publish(&self.bands, latency, external.is_some());
            }
            self.gate.sleep();
            return;
        }
        let slept = self.gate.wake();
        if slept > 0 {
            let meter = self.meter.take();
            let call = slept + remaining;
            replay(slept, remaining, context, |silence, context, left| {
                self.run(silence, context, left == call);
            });
            self.meter = meter;
        }
        self.run(frames, context, self.gate.call.starts());
        self.gate.observe(silent && crate::quiet_audio(frames));
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Deferred)
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(17)
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        let previous = crate::swap_meter(self, previous, |effect| &mut effect.meter);
        // The meter also needs the controls that automation has moved since.
        previous.map(Self::enable_scope_sampling).is_some()
    }

    fn enable_scope_sampling(&mut self) {
        let latency = self.latency_frames();
        let meter = self
            .meter
            .get_or_insert_with(|| Meter::new(self.rate, latency));
        meter.set_controls(&self.params);
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        self.meter.as_ref().map(Meter::layers)
    }

    fn observed_gain(&self) -> f32 {
        self.bands
            .iter()
            .filter(|band| band.config.active)
            .map(|band| band.reduction as f32)
            .fold(0.0, f32::min)
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        if id != 0 {
            return false;
        }
        let latency = self.latency_frames();
        if let Some(meter) = &mut self.meter {
            meter.reset();
            meter.publish(&self.bands, latency, false);
        }
        true
    }

    fn reset(&mut self) {
        self.natural_on = self.params[134].round() >= 1.0;
        self.natural = Natural::default();
        let solo = self.solo_index();
        self.bands = std::array::from_fn(|index| {
            Band::new(
                BandConfig::read(&self.params, index, self.rate, solo),
                self.rate,
                self.dsp_rate(),
            )
        });
        self.solo = Cascade::default();
        self.solo_key = None;
        self.delay.reset();
        self.dirty = false;
        self.primed = false;
        self.control = 0;
        self.gate = SleepGate::default();
        let latency = self.latency_frames();
        if let Some(meter) = &mut self.meter {
            meter.reset();
            meter.publish(&self.bands, latency, false);
        }
    }

    fn parameter_count(&self) -> u32 {
        COUNT as u32
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.gate.stay_awake();
        let index = index as usize;
        if let Some(param) = self.params.get_mut(index) {
            let (min, max) = limits(index);
            let value = value.clamp(min, max);
            if (index == 135) && ((*param >= 0.5) != (value >= 0.5)) {
                self.delay.reset();
            }
            if *param != value {
                *param = value;
                self.dirty = true;
                if let Some(meter) = &self.meter {
                    meter.set_controls(&self.params);
                }
            }
        }
    }

    fn supports_parameter(&self, index: u32) -> bool {
        index < self.parameter_count() && index != 135
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        if let Some((index, _, _, _, _)) = GLOBALS.iter().find(|p| p.1 == key) {
            return Some(*index as u32);
        }
        let (band, name) = key.split_once(' ')?;
        let band = band.parse::<usize>().ok()?.checked_sub(1)?;
        if band >= BANDS {
            return None;
        }
        if let Some(field) = FIELDS.iter().position(|field| *field == name) {
            return Some((band * 10 + field) as u32);
        }
        BANKS
            .iter()
            .find(|p| p.1 == name)
            .map(|p| (p.0 + band) as u32)
    }

    fn latency_frames(&self) -> usize {
        if self.params[135] >= 0.5 {
            ((self.rate * 0.003).round() as usize).clamp(1, MAX_DELAY)
        } else {
            0
        }
    }
}

fn fast_log2(x: f32) -> f32 {
    if x <= 1e-15 {
        return -50.0;
    }
    let bits = x.to_bits();
    let exp = (bits >> 23) as i32 - 127;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000) - 1.0;
    exp as f32
        + m * (1.441_740_3
            + m * (-0.707_770_17 + m * (0.412_344_22 + m * (-0.190_319_03 + m * 0.044_004_69))))
}

fn level_db(x: f64) -> f64 {
    f64::from(6.020_6 * fast_log2(x as f32))
}
