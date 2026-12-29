// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Eq.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

pub(crate) mod analyzer;
mod annotations;
pub use annotations::EqAnnotations;
pub(crate) mod filter;
mod linear;
pub(crate) mod natural;
mod observation;

use crate::fast_math::{db_to_linear, exp2, log2};
use crate::idle::DeviceCall;
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, Fused, ProcessContext, Processor};
use filter::{Coefficients, STAGES, Shape};
use linear::Linear;
use natural::Natural;
use observation::Meter;
use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

const BANDS: usize = 8;
const DEFAULT_BANDS: [[f32; 5]; BANDS] = [
    [0.0, 0.0, 60.0, 0.0, 0.71],
    [1.0, 1.0, 100.0, 0.0, 0.70],
    [1.0, 2.0, 300.0, 0.0, 0.70],
    [0.0, 2.0, 800.0, 0.0, 0.70],
    [1.0, 2.0, 2000.0, 0.0, 0.70],
    [0.0, 2.0, 5000.0, 0.0, 0.70],
    [1.0, 4.0, 8000.0, 0.0, 0.70],
    [0.0, 5.0, 16000.0, 0.0, 0.70],
];
const DEFAULT_GLOBALS: [f32; 19] = [
    100.0, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 3.0, 3.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
];
const PARAMS: usize = 75;
const SCALE: usize = 56;
const OUTPUT: usize = 57;
const AUTO_GAIN: usize = 58;
const PHASE: usize = 64;
const QUALITY: usize = 65;
const SOLO: usize = 72;
const ADAPTIVE_Q: usize = 73;
const CHARACTER: usize = 74;

pub(crate) fn prepare(
    _id: &str,
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    if spec.sample_rate < 100.0 {
        return Err(EffectError::Invalid(
            "EQ sample rate must be at least 100 Hz".into(),
        ));
    }
    let mut defaults = [0.0; PARAMS];
    for (index, band) in DEFAULT_BANDS.into_iter().enumerate() {
        defaults[index * 5..index * 5 + 5].copy_from_slice(&band);
    }
    defaults[SCALE..].copy_from_slice(&DEFAULT_GLOBALS);
    let mut params = state.parameters(defaults)?;
    for (index, value) in params.iter_mut().enumerate() {
        *value = clamp_parameter(index, *value);
    }
    let rate = spec.sample_rate;
    let bands = std::array::from_fn(|band| target_band(&params, band, rate));
    let phase = match phase_mode(params[PHASE]) {
        1 => Phase::Natural(Box::default()),
        2 => Phase::Linear(Box::new(Linear::prepare(params[QUALITY].round() as usize))),
        _ => Phase::Zero,
    };
    let dsp_rate = phase.rate(rate);
    let mut eq = Box::new(Eq {
        params,
        rate,
        phase,
        annotations: state.bytes.filter(|bytes| !bytes.is_empty()).map(Box::from),
        target: bands,
        bands: Default::default(),
        solo: Default::default(),
        soloed: None,
        auto_target: 1.0,
        output_target: 1.0,
        gains: None,
        ratio: 1.0 - (-1.0 / (0.02 * rate)).exp(),
        band_ratio: 1.0 - (-16.0 / (0.02 * dsp_rate)).exp(),
        control_remaining: 0,
        dirty: true,
        dc: [0.0; 2],
        quiet_frames: 0,
        meter: None,
        call: DeviceCall::default(),
        kernel_changed: true,
        kernel_solo: false,
        heard: false,
    });
    eq.update_kernel(0);
    Ok(eq)
}

fn clamp_parameter(index: usize, value: f32) -> f32 {
    let (min, max) = match index {
        0..40 => [
            (0.0, 1.0),
            (0.0, 9.0),
            (20.0, 20_000.0),
            (-30.0, 30.0),
            (0.025, 40.0),
        ][index % 5],
        40..48 | SOLO => (0.0, 8.0),
        48..56 | 66 | 67 => (0.0, 4.0),
        SCALE => (0.0, 200.0),
        OUTPUT => (-24.0, 24.0),
        59 | 60 | 63 | PHASE | 68 => (0.0, 2.0),
        QUALITY => (0.0, 3.0),
        _ => (0.0, 1.0),
    };
    value.clamp(min, max)
}

fn phase_mode(value: f32) -> usize {
    clamp_parameter(PHASE, value).round() as usize
}

enum Phase {
    Zero,
    Natural(Box<Natural>),
    Linear(Box<Linear>),
}

impl Phase {
    fn rate(&self, rate: f64) -> f64 {
        if matches!(self, Phase::Natural(_)) {
            rate * 2.0
        } else {
            rate
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Route {
    #[default]
    Stereo,
    Mid,
    Side,
    Left,
    Right,
}

#[derive(Clone, Copy)]
struct Band {
    enabled: bool,
    shape: Shape,
    slope: usize,
    route: Route,
    controls: [f64; 3],
}

impl Band {
    fn frequency(&self) -> f64 {
        frequency_of(self.controls)
    }
}

fn frequency_of(controls: [f64; 3]) -> f64 {
    f64::from(exp2(controls[0] as f32))
}

fn target_band(params: &[f32; PARAMS], band: usize, rate: f64) -> Band {
    let base = band * 5;
    let route = [
        Route::Stereo,
        Route::Mid,
        Route::Side,
        Route::Left,
        Route::Right,
    ][params[48 + band].round() as usize];
    Band {
        enabled: params[base] > 0.5,
        shape: Shape::from_parameter(params[base + 1]),
        slope: params[40 + band].round() as usize,
        route,
        controls: [
            f64::from(log2(params[base + 2].min((rate * 0.49) as f32))),
            f64::from(params[base + 3]) * (f64::from(params[SCALE]) * 0.01),
            f64::from(log2(params[base + 4])),
        ],
    }
}

#[derive(Clone, Copy, Default)]
struct Cascade {
    coefficients: [Coefficients; STAGES],
    len: usize,
}

impl Cascade {
    fn from_band(band: Band, rate: f64, adaptive: bool) -> Self {
        if !band.enabled {
            return Self::default();
        }
        let [_, gain, q] = band.controls;
        let q = f64::from(exp2(q as f32));
        let q = if adaptive && band.shape == Shape::Bell {
            q * (1.0 + 0.045 * gain.abs())
        } else {
            q
        };
        Self::build(band.shape, band.slope, rate, [band.frequency(), gain, q])
    }

    fn build(shape: Shape, slope: usize, rate: f64, [frequency, gain, q]: [f64; 3]) -> Self {
        let mut output = Self::default();
        output.len = filter::build(
            &mut output.coefficients,
            shape,
            slope,
            rate,
            frequency,
            gain,
            q,
        );
        output
    }

    fn magnitude_squared(&self, omega: f64) -> f64 {
        filter::magnitude_squared(&self.coefficients[..self.len], omega)
    }
}

/// The filter-bank magnitude of one EQ-8 or Dynamic EQ-8 band.
pub struct EqBandResponse {
    cascade: Cascade,
    rate: f64,
    brickwall: Option<(bool, f64)>,
}

impl EqBandResponse {
    /// Prepare a band from its built-in shape and slope indices. Supply the effective
    /// sample rate, scaled gain and adaptive Q, if applicable.
    pub fn new(shape: u8, slope: usize, rate: f64, hz: f64, gain_db: f64, q: f64) -> Option<Self> {
        if shape > 9
            || slope >= filter::ORDERS.len()
            || !(100.0..=2.0 * f64::from(u32::MAX)).contains(&rate)
            || !hz.is_finite()
            || !gain_db.is_finite()
            || !q.is_finite()
        {
            return None;
        }
        let shape = Shape::from_parameter(f32::from(shape));
        let hz = hz.clamp(20.0, 20_000.0).min(rate * 0.49);
        let mut coefficients = [Coefficients::default(); STAGES];
        let len = filter::build(
            &mut coefficients,
            shape,
            slope,
            rate,
            hz,
            gain_db.clamp(-60.0, 60.0),
            q,
        );
        let brickwall = (slope == 8 && matches!(shape, Shape::LowCut | Shape::HighCut))
            .then_some((shape == Shape::LowCut, hz));
        Some(Self {
            cascade: Cascade { coefficients, len },
            rate,
            brickwall,
        })
    }

    /// Read the gain in dB. Linear phase uses the configured FFT transition on
    /// brickwall cuts; other shapes use the biquad magnitude in every phase mode.
    pub fn db_at(&self, hz: f64, linear_quality: Option<usize>) -> f64 {
        if !hz.is_finite() {
            return 0.0;
        }
        let hz = hz.clamp(0.0, self.rate * 0.5);
        let magnitude_squared = match (linear_quality, self.brickwall) {
            (Some(quality), Some((high_pass, center))) => {
                let size = 2048 << quality.min(3);
                brickwall_gain(hz, center, self.rate / f64::from(size), high_pass).powi(2)
            }
            _ => self.cascade.magnitude_squared(TAU * hz / self.rate),
        };
        10.0 * magnitude_squared.max(1e-24).log10()
    }
}

fn brickwall_gain(hz: f64, center: f64, step: f64, high_pass: bool) -> f64 {
    let transition = (step * 1.5).max(center * 0.015);
    let x = ((hz - center + transition) / (2.0 * transition)).clamp(0.0, 1.0);
    let h = 0.5 - 0.5 * (PI * x).cos();
    if high_pass { h } else { 1.0 - h }
}

fn build_bands(bands: [Band; BANDS], rate: f64, adaptive: bool) -> [Cascade; BANDS] {
    bands.map(|band| Cascade::from_band(band, rate, adaptive))
}

#[derive(Default)]
struct BandDsp {
    controls: Option<[f64; 3]>,
    cascade: Cascade,
    route: Route,
    history: [[[f64; 2]; STAGES]; 2],
}

impl BandDsp {
    fn refresh(&mut self, mut band: Band, rate: f64, adaptive: bool) {
        if !band.enabled {
            self.controls = None;
        } else {
            band.controls = *self.controls.get_or_insert(band.controls);
        }
        self.install(Cascade::from_band(band, rate, adaptive), band.route);
    }

    fn install(&mut self, cascade: Cascade, route: Route) {
        if self.cascade.len != cascade.len || self.route != route {
            self.history = Default::default();
        }
        self.cascade = cascade;
        self.route = route;
    }

    fn glide(&mut self, band: Band, ratio: f64, rate: f64, adaptive: bool) {
        if let Some(controls) = &mut self.controls
            && *controls != band.controls
        {
            for (index, (current, target)) in controls.iter_mut().zip(band.controls).enumerate() {
                *current += ratio * (target - *current);
                if (*current - target).abs() < if index == 1 { 1e-4 } else { 1e-5 } {
                    *current = target;
                }
            }
            self.refresh(band, rate, adaptive);
        }
    }

    fn arrived(&self, band: &Band) -> bool {
        !band.enabled || self.controls == Some(band.controls)
    }

    fn settled_identity(&self, band: &Band) -> bool {
        !band.enabled
            || (self.controls == Some(band.controls)
                && self.route == Route::Stereo
                && self.cascade.coefficients[..self.cascade.len]
                    .iter()
                    .all(|coefficient| coefficient.is_identity())
                && self.history.iter().all(|channel| {
                    channel[..self.cascade.len]
                        .iter()
                        .flatten()
                        .all(|sample| sample.to_bits() == 0)
                }))
    }

    fn filter(&mut self, channel: usize, mut sample: f64) -> f64 {
        for (coef, history) in self.cascade.coefficients[..self.cascade.len]
            .iter()
            .zip(&mut self.history[channel])
        {
            sample = coef.run(sample, history);
        }
        sample
    }

    fn run(&mut self, [left, right]: [f64; 2], solo: bool) -> [f64; 2] {
        match self.route {
            Route::Stereo => [self.filter(0, left), self.filter(1, right)],
            Route::Left => [self.filter(0, left), if solo { 0.0 } else { right }],
            Route::Right => [if solo { 0.0 } else { left }, self.filter(1, right)],
            Route::Mid => {
                let mid = self.filter(0, 0.5 * (left + right));
                let side = if solo { 0.0 } else { 0.5 * (left - right) };
                [mid + side, mid - side]
            }
            Route::Side => {
                let mid = if solo { 0.0 } else { 0.5 * (left + right) };
                let side = self.filter(0, 0.5 * (left - right));
                [mid + side, mid - side]
            }
        }
    }
}

struct Eq {
    params: [f32; PARAMS],
    rate: f64,
    phase: Phase,
    annotations: Option<Box<[u8]>>,
    target: [Band; BANDS],
    bands: [BandDsp; BANDS],
    solo: BandDsp,
    soloed: Option<(usize, Shape)>,
    auto_target: f64,
    output_target: f64,
    gains: Option<[f64; 2]>,
    ratio: f64,
    band_ratio: f64,
    control_remaining: u8,
    dirty: bool,
    dc: Frame,
    quiet_frames: usize,
    meter: Option<Meter>,
    call: DeviceCall,
    kernel_changed: bool,
    kernel_solo: bool,
    /// The linear-phase filter has played a call since it was prepared or reset.
    heard: bool,
}

impl Eq {
    fn update(&mut self) {
        self.dirty = false;
        self.target = std::array::from_fn(|band| target_band(&self.params, band, self.rate));
        let adaptive = self.params[ADAPTIVE_Q] >= 0.5;
        let rate = self.phase.rate(self.rate);
        if !matches!(self.phase, Phase::Linear(_)) {
            for (state, band) in self.bands.iter_mut().zip(self.target) {
                state.refresh(band, rate, adaptive);
            }
        }
        self.update_solo();
        self.output_target = f64::from(db_to_linear(self.params[OUTPUT]));
        self.auto_target = if self.params[AUTO_GAIN] >= 0.5 {
            let cascades = build_bands(self.target, self.rate, adaptive);
            let ratio = 20_000_f64.min(0.45 * self.rate) / 20.0;
            let db = (0..48)
                .map(|point| {
                    let omega = TAU * 20.0 * ratio.powf(f64::from(point) / 47.0) / self.rate;
                    let mut left: f64 = 0.0;
                    let mut right: f64 = 0.0;
                    for (band, cascade) in self.target.into_iter().zip(&cascades) {
                        if !band.enabled || !band.shape.uses_gain() {
                            continue;
                        }
                        let db = 10.0 * cascade.magnitude_squared(omega).max(1e-24).log10();
                        match band.route {
                            Route::Stereo | Route::Mid => {
                                left += db;
                                right += db;
                            }
                            Route::Left => left += db,
                            Route::Right => right += db,
                            Route::Side => {}
                        }
                    }
                    0.5 * (left.clamp(-24.0, 24.0) + right.clamp(-24.0, 24.0))
                })
                .sum::<f64>()
                / 48.0;
            f64::from(db_to_linear((-db).clamp(-12.0, 12.0) as f32))
        } else {
            1.0
        };
    }

    /// Audition one band. Nota reads its authored frequency and Q here, not the
    /// glided logarithms, and clears the filter whenever another band is chosen.
    fn update_solo(&mut self) {
        use Shape::*;
        let Some(index) = (self.params[SOLO].round() as usize).checked_sub(1) else {
            self.soloed = None;
            return;
        };
        let band = self.target[index];
        let key = Some((index, band.shape));
        if self.soloed != key {
            self.soloed = key;
            self.solo.history = Default::default();
        }
        let frequency = f64::from(self.params[index * 5 + 2]).min(self.rate * 0.49);
        let q = f64::from(self.params[index * 5 + 4]);
        let (shape, slope, q) = match band.shape {
            LowCut | HighCut | BandPass => (band.shape, band.slope, q),
            LowShelf => (HighCut, 0, FRAC_1_SQRT_2),
            HighShelf => (LowCut, 0, FRAC_1_SQRT_2),
            Bell | Notch | AllPass => (BandPass, 0, q),
            TiltShelf | FlatTilt => {
                self.solo.install(Cascade::default(), band.route);
                return;
            }
        };
        self.solo.install(
            Cascade::build(shape, slope, self.rate, [frequency, 0.0, q]),
            band.route,
        );
    }
}

impl Processor for Eq {
    fn is_idle(&self) -> bool {
        self.quiet_frames > 16_384
    }

    fn device_text(&self, id: i32) -> Option<String> {
        use crate::device_text::{EQ_BAND_CHANNELS, EQ_BAND_TYPES};
        use std::fmt::Write;
        if id != 0 {
            return None;
        }
        let p = self.params;
        let phase = ["zero latency", "natural phase", "linear phase"][p[PHASE].round() as usize];
        let bands = p[..40].as_chunks::<5>().0;
        let count = bands.iter().filter(|band| band[0] > 0.5).count();
        let mut text = format!("{count} bands on - scale {:.0} % - {phase}", p[SCALE]);
        for (index, &[on, kind, hz, gain, q]) in bands.iter().enumerate() {
            if on <= 0.5 {
                continue;
            }
            let kind_number = kind.round() as usize;
            let name = EQ_BAND_TYPES[kind_number];
            let _ = write!(text, " | B{} {name} {hz:.0} Hz", index + 1);
            if Shape::from_parameter(kind).uses_gain() {
                let _ = write!(text, " {gain:+.1} dB");
            }
            let _ = write!(text, " Q {q:.2}");
            let slope = p[40 + index].round() as usize;
            if slope == 8 {
                text.push_str(" Brickwall");
            } else if matches!(kind_number, 0 | 5) || slope != 0 {
                let _ = write!(text, " {} dB/oct", 6 * filter::ORDERS[slope]);
            }
            text.push_str(EQ_BAND_CHANNELS[p[48 + index].round() as usize]);
        }
        let analyzer = ["pre", "post", "off"][p[59].round() as usize];
        let auto_gain = if p[AUTO_GAIN] >= 0.5 {
            " + auto gain"
        } else {
            ""
        };
        let _ = write!(
            text,
            " | output {:+.1} dB{auto_gain} | analyzer {analyzer}",
            p[OUTPUT]
        );
        let annotations = EqAnnotations::readable(self.annotations.as_deref());
        for (band, (label, note)) in annotations.iter().enumerate() {
            if !label.is_empty() || !note.is_empty() {
                let _ = write!(text, " | B{}", band + 1);
                if !label.is_empty() {
                    let _ = write!(text, " label \"{label}\"");
                }
                if !note.is_empty() {
                    let _ = write!(text, " note \"{note}\"");
                }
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
        let sc = scope::<16>(observer)?;
        let off = if self.params[AUTO_GAIN] >= 0.5 {
            ""
        } else {
            " (off)"
        };
        Some(format!(
            "in {} dBFS - out {} dBFS - auto gain {:+.1} dB{off} - latency {} smp - CPU {:.2} %",
            level(sc[0]),
            level(sc[1]),
            sc[2],
            sc[6] as i32,
            sc[4] * 100.0
        ))
    }

    fn save_state(&self) -> Option<Vec<u8>> {
        self.annotations.as_deref().map(<[u8]>::to_vec)
    }

    fn reset(&mut self) {
        let settled = !self.kernel_changed
            && self
                .bands
                .iter()
                .zip(&self.target)
                .all(|(state, band)| state.arrived(band));
        self.bands = Default::default();
        self.solo = Default::default();
        self.soloed = None;
        self.gains = None;
        self.dc = [0.0; 2];
        self.control_remaining = 0;
        self.quiet_frames = 0;
        self.dirty = true;
        if let Some(meter) = &mut self.meter {
            meter.reset();
        }
        match &mut self.phase {
            Phase::Linear(linear) => {
                self.heard = false;
                linear.reset(settled);
                if settled {
                    let adaptive = self.params[ADAPTIVE_Q] >= 0.5;
                    for (state, &band) in self.bands.iter_mut().zip(&self.target) {
                        state.refresh(band, self.rate, adaptive);
                    }
                } else {
                    self.kernel_changed = true;
                }
            }
            Phase::Natural(natural) => **natural = Natural::default(),
            Phase::Zero => {}
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Deferred)
    }

    fn scope_cpu_index(&self) -> Option<usize> {
        Some(4)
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
        meter.controls(
            self.params[59],
            self.params[61],
            self.params[69],
            self.params[68],
        );
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        self.meter.as_ref().map(Meter::layers)
    }

    fn device_action(&mut self, id: u32, _index: i32, _value: f32) -> bool {
        if id != 0 {
            return false;
        }
        if let Some(meter) = &mut self.meter {
            meter.clear();
        }
        true
    }

    fn latency_frames(&self) -> usize {
        if let Phase::Linear(linear) = &self.phase {
            linear.latency()
        } else {
            0
        }
    }

    fn tail_frames(&self) -> u64 {
        if let Phase::Linear(linear) = &self.phase {
            linear.tail()
        } else {
            0
        }
    }

    fn parameter_count(&self) -> u32 {
        PARAMS as u32
    }

    fn supports_parameter(&self, index: u32) -> bool {
        (index as usize) < PARAMS && !matches!(index as usize, PHASE | QUALITY)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        self.quiet_frames = 0;
        let index = index as usize;
        let value = clamp_parameter(index, value);
        if self.params[index] != value {
            if index == CHARACTER && self.params[index] < 0.5 && value >= 0.5 {
                self.dc = [0.0; 2];
            }
            self.params[index] = value;
            self.dirty = true;
            self.kernel_changed |= matches!(index, 0..=SCALE | ADAPTIVE_Q);
            if let Some(meter) = &self.meter {
                meter.controls(
                    self.params[59],
                    self.params[61],
                    self.params[69],
                    self.params[68],
                );
            }
        }
    }

    fn set_ramp_frames(&mut self, frames: usize) {
        self.call.announce(frames);
    }

    fn process(&mut self, frames: &mut [Frame], context: ProcessContext<'_>) {
        if frames.is_empty() {
            return;
        }
        if self.dirty {
            self.update();
        }
        let remaining = self.call.enter(frames.len());
        self.update_kernel(remaining);
        let sidechain = context
            .sidechain
            .filter(|key| key.frames.len() >= frames.len());
        let key_gain = sidechain.map_or(0.0, |key| db_to_linear(key.gain_db));
        let key_frame = |index: usize| {
            sidechain.map_or([0.0; 2], |key| key.frames[index].map(|x| x * key_gain))
        };
        let decay = (-(frames.len() as f64) / (0.3 * self.rate)).exp() as f32;
        let auto_db = (20.0 * self.auto_target.log10()) as f32;
        let silent = crate::quiet_audio(frames);
        if !matches!(self.phase, Phase::Linear(_)) && silent && self.is_idle() {
            if let Some(meter) = &mut self.meter {
                meter.begin();
                if sidechain.is_some() {
                    let mut peak = 0.0;
                    for index in 0..frames.len() {
                        meter.sample([0.0; 2], [0.0; 2], key_frame(index), &mut peak);
                    }
                } else {
                    meter.silence(frames.len());
                }
                meter.end([0.0; 2], decay, auto_db, sidechain.is_some());
            }
            return;
        }
        let solo = self.params[SOLO].round() >= 1.0;
        let warm = self.params[CHARACTER] >= 0.5;
        let dc_alpha = (TAU * 10.0 / self.rate).clamp(1e-5, 0.05) as f32;
        let targets = [self.auto_target, self.output_target];
        let gains = self.gains.get_or_insert(targets);
        // Nota scales in single precision once both gains have arrived.
        let steady = gains
            .iter()
            .zip(targets)
            .all(|(current, target)| (target - current).abs() < 1.0e-12)
            .then(|| {
                *gains = targets;
                (targets[0] * targets[1]) as f32
            });
        let rate = self.phase.rate(self.rate);
        let active = self.target.iter().any(|band| band.enabled);
        if matches!(self.phase, Phase::Zero)
            && !solo
            && !warm
            && sidechain.is_none()
            && *gains == targets
            && (silent || targets == [1.0; 2])
            && self
                .bands
                .iter()
                .zip(&self.target)
                .all(|(state, band)| state.settled_identity(band))
            // Identity biquads still add positive zero. Keep signed zero, subnormals and
            // nonfinite inputs on the scalar path so delay state stays bit exact.
            && frames.as_flattened().iter().all(|v| v.to_bits() == 0 || (!silent && v.is_normal()))
        {
            if let Some(meter) = &mut self.meter {
                meter.begin();
                let mut peak = 0.0;
                if silent {
                    meter.silence(frames.len());
                } else {
                    for &frame in frames.iter() {
                        meter.sample(frame, frame, [0.0; 2], &mut peak);
                    }
                }
                meter.end([peak; 2], decay, auto_db, false);
            }
            self.quiet_frames = if silent {
                self.quiet_frames.saturating_add(frames.len())
            } else {
                0
            };
            return;
        }
        // Nota's settled stereo path leaves the control interval where the last glide ended.
        let settled = matches!(self.phase, Phase::Zero)
            && self.bands.iter().zip(&self.target).all(|(state, band)| {
                !band.enabled
                    || (band.route == Route::Stereo && state.controls == Some(band.controls))
            });
        let mut peak = 0.0_f32;
        let mut input_peak = 0.0_f32;
        if let Some(meter) = &mut self.meter {
            meter.begin();
        }
        for (index, frame) in frames.iter_mut().enumerate() {
            let input = *frame;
            let mut filter = |frame: Frame| {
                if !settled {
                    if self.control_remaining == 0 {
                        let adaptive = self.params[ADAPTIVE_Q] >= 0.5;
                        for (state, &band) in self.bands.iter_mut().zip(&self.target) {
                            state.glide(band, self.band_ratio, rate, adaptive);
                        }
                        self.control_remaining = 16;
                    }
                    self.control_remaining -= 1;
                }
                let mut frame = frame.map(f64::from);
                for (state, band) in self.bands.iter_mut().zip(&self.target) {
                    if band.enabled {
                        frame = state.run(frame, false);
                    }
                }
                frame.map(|sample| sample as f32)
            };
            *frame = match &mut self.phase {
                Phase::Linear(linear) => linear.run(*frame),
                Phase::Natural(natural) if !solo && active => {
                    let oversampled = natural.upsample(*frame).map(filter);
                    natural.downsample(oversampled)
                }
                Phase::Zero if !solo && active => filter(*frame),
                _ => *frame,
            };
            if solo {
                *frame = self
                    .solo
                    .run(frame.map(f64::from), true)
                    .map(|sample| sample as f32);
            }
            if steady.is_none() {
                for (current, target) in gains.iter_mut().zip(targets) {
                    *current += self.ratio * (target - *current);
                }
            }
            for (channel, sample) in frame.iter_mut().enumerate() {
                if warm {
                    let input = sample.clamp(-2.0, 2.0);
                    let cubed = 0.002 * input * input;
                    let shaped = (0.0012 * input).fma(input, (-cubed).fma(input, input));
                    self.dc[channel] = dc_alpha.fma(shaped - self.dc[channel], self.dc[channel]);
                    *sample = shaped - self.dc[channel];
                }
                *sample = match steady {
                    Some(gain) => *sample * gain,
                    None => (f64::from(*sample) * (gains[0] * gains[1])) as f32,
                };
                peak = peak.max(sample.abs());
            }
            if let Some(meter) = &mut self.meter {
                meter.sample(input, *frame, key_frame(index), &mut input_peak);
            }
        }
        if let Some(meter) = &mut self.meter {
            meter.end([input_peak, peak], decay, auto_db, sidechain.is_some());
        }
        self.quiet_frames = if silent && peak <= 1.0e-5 {
            self.quiet_frames.saturating_add(frames.len())
        } else {
            0
        };
    }
}

impl Eq {
    /// Move the bands of the linear-phase filter toward their settings and rewrite its kernel.
    /// Nota does this at the start of each device call, which has `remaining` frames left.
    fn update_kernel(&mut self, remaining: usize) {
        let Phase::Linear(linear) = &mut self.phase else {
            return;
        };
        let solo = self.params[SOLO].round() >= 1.0;
        let mut write = std::mem::take(&mut self.kernel_changed) || solo != self.kernel_solo;
        if !write && !self.call.starts() {
            return;
        }
        self.kernel_solo = solo;
        // The first call starts at the settings that it finds, not at the prepared ones
        // (`fresh` in EqDsp.cpp 156-162).
        if remaining > 0 && !std::mem::replace(&mut self.heard, true) && write {
            linear.reset(false);
            for state in &mut self.bands {
                state.controls = None;
            }
        }
        let adaptive = self.params[ADAPTIVE_Q] >= 0.5;
        if write {
            for (state, &band) in self.bands.iter_mut().zip(&self.target) {
                state.refresh(band, self.rate, adaptive);
            }
        }
        if solo {
            if write {
                linear.update(false, |_, _, _| [1.0, 0.0, 0.0, 1.0]);
            }
            return;
        }
        let ratio = 1.0 - (-(remaining as f64) / (0.02 * self.rate)).exp();
        for (state, &band) in self.bands.iter_mut().zip(&self.target) {
            if !state.arrived(&band) {
                state.glide(band, ratio, self.rate, adaptive);
                write = true;
            }
        }
        if write {
            let matrix = self
                .target
                .iter()
                .any(|band| band.enabled && band.route != Route::Stereo);
            linear.update(matrix, |bin, cosine, size| {
                linear_response(&self.target, &self.bands, (bin, cosine, size), self.rate)
            });
        }
    }
}

fn linear_response(
    bands: &[Band; BANDS],
    states: &[BandDsp; BANDS],
    (bin, cosine, size): (usize, f64, usize),
    rate: f64,
) -> [f32; 4] {
    let step = rate / size as f64;
    let frequency = bin as f64 * step;
    let mut matrix = [1.0, 0.0, 0.0, 1.0];
    for (band, state) in bands.iter().zip(states) {
        if !band.enabled || band.shape == Shape::AllPass {
            continue;
        }
        let h = if band.slope == 8 && matches!(band.shape, Shape::LowCut | Shape::HighCut) {
            brickwall_gain(
                frequency,
                frequency_of(state.controls.unwrap_or(band.controls)),
                step,
                band.shape == Shape::LowCut,
            )
        } else {
            let cascade = &state.cascade;
            filter::magnitude_squared_at(&cascade.coefficients[..cascade.len], cosine)
                .max(0.0)
                .sqrt()
        };
        let [ll, lr, rl, rr] = matrix;
        matrix = match band.route {
            Route::Stereo => matrix.map(|value| value * h),
            Route::Left => [ll * h, lr * h, rl, rr],
            Route::Right => [ll, lr, rl * h, rr * h],
            Route::Mid | Route::Side => {
                let a = 0.5 * (1.0 + h);
                let c = if band.route == Route::Mid {
                    0.5 * (h - 1.0)
                } else {
                    0.5 * (1.0 - h)
                };
                [
                    a * ll + c * rl,
                    a * lr + c * rr,
                    c * ll + a * rl,
                    c * lr + a * rr,
                ]
            }
        };
    }
    matrix.map(|value| value as f32)
}

#[cfg(test)]
mod response_tests {
    use super::*;

    #[test]
    fn band_response_covers_bells_cuts_and_all_pass_at_native_reference_points() {
        let bell = EqBandResponse::new(2, 0, 48_000.0, 1_000.0, 12.0, 1.0).unwrap();
        assert!((bell.db_at(1_000.0, None) - 12.0).abs() < 0.0001);
        assert!(bell.db_at(20.0, None).abs() < 0.03);
        let all_pass = EqBandResponse::new(9, 0, 96_000.0, 8_000.0, 0.0, 1.0).unwrap();
        for hz in [20.0, 1_000.0, 8_000.0, 20_000.0] {
            assert!(all_pass.db_at(hz, None).abs() < 0.0001);
        }
        let cut = EqBandResponse::new(0, 8, 48_000.0, 200.0, 0.0, 0.71).unwrap();
        assert_eq!(cut.db_at(140.0, Some(0)), -240.0);
        assert!((cut.db_at(200.0, Some(3)) + 6.0206).abs() < 0.0001);
        assert_eq!(cut.db_at(219.0, Some(3)), 0.0);
        assert!(cut.db_at(219.0, Some(0)) < -1.0);
    }

    #[test]
    fn band_response_rejects_invalid_rates_and_bands() {
        for rate in [0.0, 99.0, f64::NAN, f64::INFINITY, f64::MAX] {
            assert!(EqBandResponse::new(2, 0, rate, 1_000.0, 12.0, 1.0).is_none());
        }
        for (shape, slope) in [(10, 0), (2, 9)] {
            assert!(EqBandResponse::new(shape, slope, 48_000.0, 1_000.0, 0.0, 1.0).is_none());
        }
        assert!(EqBandResponse::new(2, 0, 48_000.0, f64::NAN, 0.0, 1.0).is_none());
        let bell = EqBandResponse::new(2, 0, 48_000.0, 1_000.0, 12.0, 1.0).unwrap();
        assert_eq!(bell.db_at(f64::NAN, None), 0.0);
    }
}
