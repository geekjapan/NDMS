// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Lens. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use num_complex::Complex32;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use std::time::Instant;

use super::{fft::RealFft, parameter_index};
use crate::{DeviceState, DspPrepareSpec, EffectError, Frame, ProcessContext, Processor};
use crate::{dynamics::WindowLoudness, observation::WaveWriter};

mod sync;

const DEFAULTS: [f32; 43] = [
    0.0,
    0.0,
    0.0,
    0.0,
    0.667,
    0.0,
    0.2,
    0.35,
    0.45,
    0.0,
    0.3,
    1.0,
    0.45,
    0.5,
    0.667,
    0.667,
    0.7,
    0.0,
    0.0,
    0.59,
    0.06,
    1.0,
    0.58,
    0.286,
    0.66,
    0.0,
    0.25,
    0.375,
    0.0,
    0.5,
    0.625,
    0.375,
    0.7,
    0.667,
    1.0,
    0.0,
    0.4,
    0.0,
    4.0 / 6.0,
    1.0,
    0.5,
    0.0,
    0.0,
];

const NAMES: [&str; 43] = [
    "Graph",
    "Freeze",
    "Source",
    "Mid/Side",
    "Spectrum FFT",
    "Spectrum Window",
    "Spectrum Average",
    "Spectrum Smooth",
    "Spectrum Decay",
    "Spectrum Tilt",
    "Spectrum Floor",
    "Spectrum Peak Hold",
    "Spectrum Peak Time",
    "Scale Top",
    "Scale Range",
    "Scope Time/Div",
    "Scope Volt/Div",
    "Scope Trigger",
    "Scope Edge",
    "Scope Level",
    "Scope Holdoff",
    "Scope Persist",
    "Scope Persist Time",
    "Scope Traces",
    "Scope Bright",
    "Cursor On",
    "Cursor A",
    "Cursor B",
    "Cursor Snap",
    "Waterfall Speed",
    "Waterfall Gain",
    "Waterfall Floor",
    "Waterfall Contrast",
    "Waterfall Overlap",
    "Display Log Freq",
    "Display Note Grid",
    "Display Rate",
    "Scope Sync",
    "Scope Span",
    "Scope Key",
    "Scope Key Gain",
    "Scope Layout",
    "View",
];

pub(super) fn prepare(
    state: &DeviceState<'_>,
    spec: DspPrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    let mut lens = Lens {
        key_source: None,
        params: DEFAULTS,
        rate: spec.sample_rate,
        capture: None,
    };
    for (index, value) in state.parameters(DEFAULTS)?.into_iter().enumerate() {
        lens.set_parameter(index as u32, value);
    }
    Ok(Box::new(lens))
}

const RING: usize = 32768;
const TRACE: usize = 512;
static NEXT_INSTANCE: AtomicU32 = AtomicU32::new(0);

struct Lens {
    /// The track that keys the device, for its text.
    key_source: Option<i64>,
    params: [f32; 43],
    rate: f64,
    capture: Option<Capture>,
}

struct Capture {
    writer: WaveWriter<4>,
    sync: sync::Capture,
    view: Arc<Readback>,
    loudness: WindowLoudness,
}

struct Readback {
    waves: crate::LayerWaves,
    sync: Arc<sync::View>,
    rate: f64,
    config: [AtomicU32; 43],
    reset: AtomicU32,
    capture_epoch: AtomicU32,
    peak_reset: AtomicU32,
    meters: [AtomicU32; 3],
    instance: u32,
    trace: Mutex<Trace>,
}

struct Trace {
    source: [Vec<f32>; 4],
    raw: Vec<f32>,
    trace: [f32; TRACE],
    key: [f32; TRACE],
    last_scope: Option<(Instant, usize)>,
    last_trigger: Option<usize>,
    /// The trigger before the newest audio, which holds off the ones in it.
    prior_trigger: Option<usize>,
    single_done: bool,
    reset: u32,
    capture_epoch: u32,
    spectrum: Spectrum,
    period: f32,
    range: f32,
    rms: f32,
}

struct Spectrum {
    window: Option<Window>,
    time: Vec<f32>,
    fft: Vec<Complex32>,
    average: Vec<f32>,
    power: Vec<f32>,
    bins: Vec<f32>,
    curve: [f32; TRACE],
    peak: [f32; TRACE],
    peak_age: [f64; TRACE],
    waterfall: [f32; 256],
    last: Option<(Instant, usize)>,
    reset: u32,
    metrics: [f32; 4],
}

struct Window {
    kind: usize,
    fft: RealFft,
    gains: Vec<f32>,
    sum: f64,
}

impl Window {
    fn new(kind: usize, size: usize) -> Self {
        let mut sum = 0.0;
        let gains = (0..size)
            .map(|index| {
                let phase = std::f64::consts::TAU * index as f64 / (size - 1) as f64;
                let weight = match kind {
                    1 => {
                        0.35875 - 0.48829 * phase.cos() + 0.14128 * (2.0 * phase).cos()
                            - 0.01168 * (3.0 * phase).cos()
                    }
                    2 => {
                        0.21557895 - 0.41663158 * phase.cos() + 0.277263158 * (2.0 * phase).cos()
                            - 0.083578947 * (3.0 * phase).cos()
                            + 0.006947368 * (4.0 * phase).cos()
                    }
                    _ => 0.5 - 0.5 * phase.cos(),
                };
                sum += weight;
                weight as f32
            })
            .collect();
        Self {
            kind,
            fft: RealFft::new(size),
            gains,
            sum,
        }
    }
}

impl Default for Spectrum {
    fn default() -> Self {
        Self {
            window: None,
            time: Vec::new(),
            fft: Vec::new(),
            average: Vec::new(),
            power: Vec::new(),
            bins: Vec::new(),
            curve: [-200.0; TRACE],
            peak: [-200.0; TRACE],
            peak_age: [0.0; TRACE],
            waterfall: [0.0; 256],
            last: None,
            reset: 0,
            metrics: [0.0, -120.0, -120.0, -120.0],
        }
    }
}

impl Spectrum {
    fn reset_peak(&mut self, capture: &Readback) {
        let reset = capture.peak_reset.load(Ordering::Relaxed);
        if reset != self.reset {
            self.peak.fill(-200.0);
            self.peak_age.fill(0.0);
            self.reset = reset;
        }
    }

    fn analyze(&mut self, source: &[Vec<f32>], capture: &Readback, head: usize) {
        let parameter =
            |index: usize| f32::from_bits(capture.config[index].load(Ordering::Relaxed));
        let exp = |index, low: f64, high: f64| low * (high / low).powf(f64::from(parameter(index)));
        let now = crate::observation::clock::meter_now();
        let period = 1.0 / (10.0 + f64::from(parameter(36)) * 50.0);
        if self.last.is_some_and(|(stamp, sample)| {
            now.duration_since(stamp).as_secs_f64() < period && sample == head
        }) {
            return;
        }
        let elapsed = self.last.map_or(period, |(stamp, _)| {
            now.duration_since(stamp).as_secs_f64().min(0.5)
        });
        self.last = Some((now, head));
        let size = [512, 2048, 4096, 16384][(parameter(4) * 3.0).round() as usize];
        let bins = size / 2;
        if self.fft.len() != bins {
            self.fft.resize(bins, Complex32::default());
            self.time.resize(size, 0.0);
            self.average.clear();
            self.average.resize(bins, -200.0);
            self.power.resize(bins, 0.0);
            self.bins.resize(bins, 0.0);
        }
        let kind = (parameter(5) * 2.0).round() as usize;
        let mode = (parameter(2) * 2.0).round() as usize;
        let mid_side = parameter(3) >= 0.5;
        if !matches!(&self.window, Some(window) if window.kind == kind && window.gains.len() == size)
        {
            self.window = Some(Window::new(kind, size));
        }
        let window = self.window.as_mut().unwrap();
        let mut energy = 0.0_f64;
        let mut crest = 0.0_f32;
        for (index, (output, gain)) in self.time.iter_mut().zip(&window.gains).enumerate() {
            let at = RING - size + index;
            let value = select(source, 0, at, mid_side, mode);
            energy += f64::from(value).powi(2);
            crest = crest.max(value.abs());
            *output = value * gain;
        }
        self.metrics[2] = lens_db((energy / size as f64).sqrt());
        self.metrics[3] = lens_db(f64::from(crest));
        let mut loudest = (-400.0_f64, 0.0_f64);
        window.fft.forward(&self.time, &mut self.fft);
        let reference = (0.5 * window.sum).max(1e-12);
        let alpha = 1.0 / (1.0 + f64::from(parameter(6)) * 15.0).round();
        for index in 1..bins {
            let db = (20.0
                * (f64::from(self.fft[index].norm()) / reference)
                    .max(1e-10)
                    .log10()) as f32;
            let average = &mut self.average[index];
            *average = if *average < -190.0 {
                db
            } else {
                *average + alpha as f32 * (db - *average)
            };
            self.bins[index] = *average;
        }
        self.bins[0] = self.bins[1];
        let smooth = (parameter(7) * 6.0).round() as usize;
        if smooth > 0 {
            for (power, db) in self.power.iter_mut().zip(&self.bins) {
                *power = 10.0_f32.powf(db * 0.1);
            }
            for (index, db) in self.bins.iter_mut().enumerate() {
                let width = 1 + (smooth as f64 * (0.2 + 2.0 * index as f64 / bins as f64)) as usize;
                let range = &self.power[index.saturating_sub(width)..(index + width + 1).min(bins)];
                let average =
                    range.iter().map(|&value| f64::from(value)).sum::<f64>() / range.len() as f64;
                *db = (10.0 * average.max(1e-20).log10()) as f32;
            }
        }
        let high = (capture.rate * 0.45).min(20_000.0);
        let frequency = |index: usize| 20.0 * (high / 20.0).powf(index as f64 / (TRACE - 1) as f64);
        let bin_hz = capture.rate / size as f64;
        let tilt = f64::from(parameter(9)) * 9.0;
        let floor = -120.0 + f64::from(parameter(10)) * 80.0;
        let fall = elapsed * 90.0 / exp(8, 0.05, 8.0);
        let hold = exp(12, 0.5, 30.0);
        let peak_enabled = parameter(11) >= 0.5;
        for i in 0..TRACE {
            let hz = frequency(i);
            let lo = if i == 0 {
                hz
            } else {
                (hz * frequency(i - 1)).sqrt()
            };
            let hi = if i == TRACE - 1 {
                hz
            } else {
                (hz * frequency(i + 1)).sqrt()
            };
            let a = ((lo / bin_hz).floor() as usize).clamp(1, bins - 1);
            let b = ((hi / bin_hz).ceil() as usize).clamp(1, bins - 1);
            let level = if b <= a {
                let x = (hz / bin_hz).clamp(1.0, (bins - 1) as f64);
                let index = x as usize;
                mix(
                    self.bins[index],
                    self.bins[(index + 1).min(bins - 1)],
                    x.fract(),
                )
            } else {
                f64::from(self.bins[a..=b].iter().copied().fold(-400.0, f32::max))
            };
            let db = (level + tilt * (hz / 1000.0).log2()).max(floor);
            if db > loudest.0 {
                loudest = (db, hz);
            }
            let curve = &mut self.curve[i];
            *curve = db.max(f64::from(*curve) - fall) as f32;
            if !peak_enabled || *curve >= self.peak[i] {
                self.peak[i] = *curve;
                self.peak_age[i] = 0.0;
            } else {
                self.peak_age[i] += elapsed;
                if self.peak_age[i] > hold {
                    self.peak[i] =
                        f64::from(*curve).max(f64::from(self.peak[i]) - fall * 0.5) as f32;
                }
            }
        }
        self.metrics[0] = loudest.1 as f32;
        self.metrics[1] = loudest.0 as f32;
        let gain = -24.0 + f64::from(parameter(30)) * 48.0;
        let floor = -120.0 + f64::from(parameter(31)) * 80.0;
        let top = (-6.0 + gain).max(floor + 6.0);
        let contrast = 0.5 + f64::from(parameter(32)) * 1.5;
        for (i, bin) in self.waterfall.iter_mut().enumerate() {
            let x = i as f64 * (TRACE - 1) as f64 / 255.0;
            let a = x as usize;
            let value = mix(self.curve[a], self.curve[(a + 1).min(TRACE - 1)], x.fract()) + gain;
            *bin = ((value - floor) / (top - floor))
                .clamp(0.0, 1.0)
                .powf(1.0 / contrast) as f32;
        }
    }
}

fn lens_db(value: f64) -> f32 {
    (20.0 * value.max(1e-10).log10()) as f32
}

fn detect_period(samples: &[f32], rate: f64) -> f32 {
    if samples.len() < 32 {
        return 0.0;
    }
    let energy = samples
        .iter()
        .map(|&sample| f64::from(sample).powi(2))
        .sum::<f64>();
    if energy < 1e-9 {
        return 0.0;
    }
    let minimum = ((rate / 20000.0) as usize).max(2);
    let maximum = ((rate / 20.0) as usize).min(samples.len() / 2);
    let mut crossed = false;
    let mut best = (0.0_f64, 0);
    for lag in minimum..maximum {
        let correlation = samples
            .iter()
            .zip(&samples[lag..])
            .map(|(&a, &b)| f64::from(a) * f64::from(b))
            .sum::<f64>()
            / energy;
        if !crossed {
            crossed = correlation < 0.2;
        } else if correlation > best.0 {
            best = (correlation, lag);
        }
    }
    if best.0 > 0.35 {
        (1000.0 * best.1 as f64 / rate) as f32
    } else {
        0.0
    }
}

fn mix(a: f32, b: f32, coefficient: f64) -> f64 {
    f64::from(a) * (1.0 - coefficient) + f64::from(b) * coefficient
}

fn select(source: &[Vec<f32>], pair: usize, index: usize, mid_side: bool, channel: usize) -> f32 {
    let (left, right) = (source[pair][index], source[pair + 1][index]);
    match (mid_side, channel) {
        (true, 2) => 0.5 * (left - right),
        (false, 1) => left,
        (false, 2) => right,
        _ => 0.5 * (left + right),
    }
}

impl Trace {
    fn refresh(&mut self, readback: &Readback, spectrum: bool, scope: bool) {
        let epoch = readback.capture_epoch.load(Ordering::Acquire);
        if epoch != self.capture_epoch {
            self.raw.clear();
            self.trace.fill(0.0);
            self.key.fill(0.0);
            self.period = 0.0;
            self.range = 0.0;
            self.rms = 0.0;
            self.spectrum.last = None;
            self.spectrum.average.fill(-200.0);
            self.spectrum.curve.fill(-200.0);
            self.spectrum.waterfall.fill(0.0);
            self.capture_epoch = epoch;
        }
        let reset = readback.reset.load(Ordering::Relaxed);
        if reset != self.reset {
            self.last_scope = None;
            self.last_trigger = None;
            self.single_done = false;
            self.reset = reset;
        }
        let parameter =
            |index: usize| f32::from_bits(readback.config[index].load(Ordering::Relaxed));
        let mode = (parameter(17) * 2.0).round() as usize;
        let Some(head) = readback.waves.read_aligned(&mut self.source) else {
            return;
        };
        if head == 0 || epoch != readback.capture_epoch.load(Ordering::Acquire) {
            return;
        }
        if spectrum {
            self.spectrum.reset_peak(readback);
            if parameter(1) < 0.5 {
                self.spectrum.analyze(&self.source, readback, head);
            }
        }
        if !scope || parameter(1) >= 0.5 || mode == 2 && self.single_done {
            return;
        }
        let now = crate::observation::clock::meter_now();
        let period = 1.0 / (10.0 + f64::from(parameter(36)) * 50.0);
        if self.last_scope.is_some_and(|(stamp, sample)| {
            now.duration_since(stamp).as_secs_f64() < period && sample == head
        }) {
            return;
        }
        let window = (0.00016 * 1000.0_f64.powf(f64::from(parameter(15))) * readback.rate)
            .round()
            .clamp(16.0, 16384.0) as usize;
        if head < window {
            return;
        }
        // A later read of the same audio looks for the same trigger, which cannot hold itself off.
        if self.last_scope.is_none_or(|(_, sample)| sample != head) {
            self.prior_trigger = self.last_trigger;
        }
        self.last_scope = Some((now, head));
        let pre = window / 4;
        let earliest = RING - head.min(RING);
        let newest = RING - (window - pre);
        let limit = newest
            .saturating_sub((RING - window - 8).min(4 * window + 2048))
            .max(8);
        let selection = (parameter(2) * 2.0).round() as usize;
        let mid_side = parameter(3) >= 0.5;
        let pick =
            |source: &[Vec<f32>], pair, index| select(source, pair, index, mid_side, selection);
        let trigger_level = (parameter(19) - 0.5) * 2.0;
        let rising = parameter(18) < 0.5;
        let holdoff = (f64::from(parameter(20)) * 0.2 * readback.rate).round() as usize;
        let absolute = |index| head.wrapping_sub(RING).wrapping_add(index);
        let first = (limit + 1).max(earliest + pre);
        let trigger = (first..=newest).rev().find(|&index| {
            let at = absolute(index);
            if holdoff > 0
                && self
                    .prior_trigger
                    .is_some_and(|prior| at.abs_diff(prior) < holdoff)
            {
                return false;
            }
            let a = pick(&self.source, 0, index - 1);
            let b = pick(&self.source, 0, index);
            if rising {
                a < trigger_level && b >= trigger_level
            } else {
                a > trigger_level && b <= trigger_level
            }
        });
        let at = if let Some(index) = trigger {
            self.last_trigger = Some(absolute(index));
            self.single_done = mode == 2;
            index
        } else if mode == 0 {
            self.last_trigger = None;
            newest
        } else {
            return;
        };
        let start = at - pre;
        self.raw.clear();
        self.raw
            .extend((start..start + window).map(|index| pick(&self.source, 0, index)));
        let (lo, hi, energy) = self.raw.iter().fold(
            (f32::INFINITY, f32::NEG_INFINITY, 0.0),
            |(lo, hi, power), &sample| {
                (
                    lo.min(sample),
                    hi.max(sample),
                    power + f64::from(sample).powi(2),
                )
            },
        );
        self.range = hi - lo;
        self.rms = (energy / window as f64).sqrt() as f32;
        self.period = detect_period(&self.raw, readback.rate);
        for i in 0..TRACE {
            let a = i * window / TRACE;
            let b = ((i + 1) * window / TRACE).max(a + 1);
            let strongest = |samples: &mut dyn Iterator<Item = f32>| {
                samples.fold(0.0_f32, |best, sample| {
                    if sample.abs() > best.abs() {
                        sample
                    } else {
                        best
                    }
                })
            };
            self.trace[i] = strongest(&mut self.raw[a..b].iter().copied());
            self.key[i] =
                strongest(&mut (start + a..start + b).map(|index| pick(&self.source, 2, index)));
        }
    }
}

impl Readback {
    fn scope(&self, output: &mut [f32]) -> usize {
        if output.len() < 22 {
            return 0;
        }
        let Ok(mut trace) = self.trace.lock() else {
            return 0;
        };
        trace.refresh(self, true, true);
        if trace.capture_epoch != self.capture_epoch.load(Ordering::Acquire) {
            return 0;
        }
        let parameter = |index: usize| f32::from_bits(self.config[index].load(Ordering::Relaxed));
        let cursor = |position: f32| {
            let at = f64::from(position) * (TRACE - 1) as f64;
            let index = (at as usize).min(TRACE - 2);
            mix(
                trace.trace[index],
                trace.trace[index + 1],
                at - index as f64,
            ) as f32
        };
        let fft = trace
            .spectrum
            .last
            .map_or(0.0, |_| trace.spectrum.time.len() as f64);
        let window = (0.00016 * 1000.0_f64.powf(f64::from(parameter(15))) * self.rate)
            .round()
            .clamp(16.0, 16384.0);
        let [hz, db, rms, level] = if fft > 0.0 {
            trace.spectrum.metrics
        } else {
            [0.0, -120.0, -120.0, -120.0]
        };
        let [correlation, lufs, key] = self
            .meters
            .each_ref()
            .map(|meter| f32::from_bits(meter.load(Ordering::Relaxed)));
        output[..22].copy_from_slice(&[
            hz,
            db,
            rms,
            level,
            level - rms,
            correlation,
            lufs,
            f32::from(u8::from(trace.last_trigger.is_some())),
            trace.period,
            if trace.period > 1e-6 {
                1000.0 / trace.period
            } else {
                0.0
            },
            trace.range,
            trace.rms,
            (window * 1000.0 / self.rate) as f32,
            if fft > 0.0 {
                (self.rate / fft) as f32
            } else {
                0.0
            },
            fft as f32,
            (fft * 1000.0 / self.rate) as f32,
            cursor(parameter(26)),
            cursor(parameter(27)),
            self.rate as f32,
            f32::from(u8::from(parameter(1) >= 0.5 || trace.single_done)),
            key,
            self.instance as f32,
        ]);
        22
    }

    fn read(&self, layer: i32, output: &mut [f32]) -> usize {
        if layer == 6 {
            let config = self
                .config
                .each_ref()
                .map(|slot| f32::from_bits(slot.load(Ordering::Relaxed)));
            let key = self.meters[2].load(Ordering::Relaxed) != 0;
            return self.sync.read(&self.waves, config, key, output);
        }
        if !(0..=5).contains(&layer) {
            return 0;
        }
        let Ok(mut trace) = self.trace.lock() else {
            return 0;
        };
        let spectrum = matches!(layer, 0 | 1 | 4);
        trace.refresh(self, spectrum, !spectrum);
        if trace.capture_epoch != self.capture_epoch.load(Ordering::Acquire) {
            return 0;
        }
        let source: &[f32] = match layer {
            0 => &trace.spectrum.curve,
            1 => &trace.spectrum.peak,
            4 => &trace.spectrum.waterfall,
            2 => &trace.trace,
            3 => &trace.raw,
            5 => &trace.key,
            _ => return 0,
        };
        let count = source.len().min(output.len());
        output[..count].copy_from_slice(&source[..count]);
        count
    }
}

impl Processor for Lens {
    fn set_key_source(&mut self, track: Option<i64>) {
        self.key_source = track;
    }

    fn device_text_observed(
        &self,
        id: i32,
        observer: Option<&crate::EffectObserver>,
    ) -> Option<String> {
        use std::fmt::Write;
        let p = self.params;
        let observer = observer?;
        let sc = crate::device_text::scope::<22>(Some(observer))?;
        match id {
            0 => {
                let view = ["Spectrum", "Scope", "Waterfall"][(p[0] * 2.0).round() as usize];
                let names = if p[3] >= 0.5 {
                    ["Mid", "Mid", "Side"]
                } else {
                    ["L+R", "L", "R"]
                };
                let source = names[(p[2] * 2.0).round() as usize];
                Some(format!(
                    "{view} · {source} · peak {:.1} Hz {:.1} dB · rms {:.1} dB · crest {:.1} dB · LUFS {:.1} · corr {:+.2}",
                    sc[0], sc[1], sc[2], sc[4], sc[6], sc[5]
                ))
            }
            1 | 3 => {
                let mut curve = [0.0; TRACE];
                if observer.read_layer_wave(0, &mut curve) != TRACE {
                    return None;
                }
                let high = (self.rate * 0.45).clamp(20.001, 20_000.0);
                let span = (high / 20.0).ln();
                let mut text = String::new();
                if id == 1 {
                    for hz in [
                        20.0_f64, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0,
                        250.0, 315.0, 400.0, 500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0,
                        2500.0, 3150.0, 4000.0, 5000.0, 6300.0, 8000.0, 10000.0, 12500.0, 16000.0,
                        20000.0,
                    ] {
                        let x = ((hz / 20.0).ln() / span).clamp(0.0, 1.0) * (TRACE - 1) as f64;
                        let lower = (x as usize).min(TRACE - 2);
                        let value = mix(curve[lower], curve[lower + 1], x - lower as f64);
                        let _ = writeln!(text, "{hz:.0} Hz\t{value:.1} dB");
                    }
                } else {
                    let floor = -117.0 + p[10] * 80.0;
                    let mut peaks = (2..TRACE - 2)
                        .filter(|&index| {
                            curve[index] > floor
                                && curve[index - 2..index + 3]
                                    .iter()
                                    .all(|value| curve[index] >= *value)
                        })
                        .collect::<Vec<_>>();
                    peaks.sort_unstable_by(|&left, &right| curve[right].total_cmp(&curve[left]));
                    for index in peaks.into_iter().take(8) {
                        let hz = 20.0 * (span * index as f64 / (TRACE - 1) as f64).exp();
                        let midi = 69.0 + 12.0 * (hz / 440.0).log2();
                        let note = midi.round() as i32;
                        let name = [
                            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
                        ][note.rem_euclid(12) as usize];
                        let cents = ((midi - f64::from(note)) * 100.0).round() as i32;
                        let _ = writeln!(
                            text,
                            "{hz:.1} Hz\t{:.1} dB\t{name}{} {cents:+} ct",
                            curve[index],
                            note / 12 - 1
                        );
                    }
                    if text.is_empty() {
                        text.push_str("(no peaks above the floor)");
                    }
                }
                Some(text)
            }
            2 => {
                let trigger = if sc[7] > 0.5 { "locked" } else { "free-run" };
                let sync = if p[37] >= 0.5 { "on" } else { "off" };
                let span = [
                    "1/4 beat", "1/2 beat", "1 beat", "2 beats", "1 bar", "2 bars", "4 bars",
                ][(p[38] * 6.0).round() as usize];
                let mut time = [0.0; 8];
                observer.read_layer_wave(6, &mut time);
                let grid = if time[0] >= 0.5 {
                    "on the beat grid"
                } else {
                    "free"
                };
                let key = if sc[20] >= 0.5 {
                    "arriving"
                } else if self.key_source.is_some() {
                    "routed, silent"
                } else {
                    "none"
                };
                let shown = if p[39] >= 0.5 { "" } else { " (hidden)" };
                let layout = if p[41] >= 0.5 { "stacked" } else { "overlay" };
                Some(format!(
                    "trigger {trigger} · window {:.2} ms · period {:.3} ms ({:.1} Hz) · Vpp {:.3} · Vrms {:.3} · sync {sync} ({span}, {grid}) · key {key}{shown}, {:+.1} dB, {layout}",
                    sc[12],
                    sc[8],
                    sc[9],
                    sc[10],
                    sc[11],
                    -24.0 + p[40] * 48.0
                ))
            }
            4 => {
                let a = p[26] * sc[12];
                let b = p[27] * sc[12];
                let dt = (a - b).abs();
                let hz = if dt > 1e-6 { 1000.0 / dt } else { 0.0 };
                Some(format!(
                    "A {a:.3} ms · B {b:.3} ms · dt {dt:.3} ms ({hz:.1} Hz) · dV {:.3}",
                    sc[17] - sc[16]
                ))
            }
            _ => None,
        }
    }

    fn process(&mut self, frames: &mut [Frame], ctx: ProcessContext<'_>) {
        let Some(capture) = &mut self.capture else {
            return;
        };
        let frozen = self.params[1] >= 0.5;
        let syncing = self.params[37] >= 0.5;
        let source =
            (self.params[2] * 2.0).round() as u32 | if self.params[3] >= 0.5 { 4 } else { 0 };
        if !frozen {
            capture.writer.begin();
            capture.sync.begin(ctx, syncing);
        }
        let mut correlation = [0.0_f64; 3];
        for (index, frame) in frames.iter().enumerate() {
            let [left, right] = frame.map(f64::from);
            correlation[0] += left * left;
            correlation[1] += right * right;
            correlation[2] += left * right;
            capture.loudness.observe(*frame);
            if !frozen {
                capture.writer.push(0, frame[0]);
                capture.writer.push(1, frame[1]);
                let key = ctx
                    .sidechain
                    .and_then(|key| key.frames.get(index))
                    .copied()
                    .unwrap_or([0.0; 2]);
                capture.writer.push(2, key[0]);
                capture.writer.push(3, key[1]);
                capture
                    .sync
                    .sample([*frame, key], ctx.beat, index, source, syncing);
            }
        }
        if !frozen {
            capture.writer.end();
            capture.sync.end(syncing);
        }
        let meter = &capture.view.meters;
        if correlation[0] > 1e-12 && correlation[1] > 1e-12 {
            let prior = f32::from_bits(meter[0].load(Ordering::Relaxed));
            let value = (correlation[2] / (correlation[0] * correlation[1]).sqrt()) as f32;
            meter[0].store((prior + (value - prior) * 0.2).to_bits(), Ordering::Relaxed);
        }
        meter[1].store(capture.loudness.value().to_bits(), Ordering::Relaxed);
        meter[2].store(
            f32::from(u8::from(ctx.sidechain.is_some())).to_bits(),
            Ordering::Relaxed,
        );
    }

    fn reset(&mut self) {
        if let Some(capture) = &mut self.capture {
            capture.writer.reset();
            capture.sync.reset();
            capture.loudness = WindowLoudness::new(self.rate);
            capture.view.meters[0].store(0, Ordering::Relaxed);
            capture.view.meters[1].store((-120.0_f32).to_bits(), Ordering::Relaxed);
            capture.view.meters[2].store(0, Ordering::Relaxed);
            capture.view.peak_reset.fetch_add(1, Ordering::Relaxed);
            capture.view.reset.fetch_add(1, Ordering::Relaxed);
            capture.view.capture_epoch.fetch_add(1, Ordering::Release);
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Deferred)
    }

    fn needs_stopped_idle_render(&self) -> bool {
        self.capture.is_some()
    }

    fn swap_prepared_observation(&mut self, previous: &mut dyn Processor) -> bool {
        let Some(previous) = crate::swap_meter(self, previous, |effect| &mut effect.capture) else {
            return false;
        };
        if let Some(capture) = &previous.capture {
            for (slot, value) in capture.view.config.iter().zip(previous.params) {
                slot.store(value.to_bits(), Ordering::Relaxed);
            }
        }
        true
    }

    fn enable_scope_sampling(&mut self) {
        self.capture.get_or_insert_with(|| {
            let writer = WaveWriter::new([RING; 4]);
            let sync = sync::Capture::new(self.rate);
            let view = Arc::new(Readback {
                waves: writer.readback(),
                sync: sync.state(),
                rate: self.rate,
                config: self.params.map(|sample| AtomicU32::new(sample.to_bits())),
                reset: AtomicU32::new(0),
                capture_epoch: AtomicU32::new(0),
                peak_reset: AtomicU32::new(0),
                meters: [0.0_f32, -120.0, 0.0].map(|value| AtomicU32::new(value.to_bits())),
                instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed) & 0x00ff_ffff,
                trace: Mutex::new(Trace {
                    source: std::array::from_fn(|_| vec![0.0; RING]),
                    raw: Vec::with_capacity(16384),
                    trace: [0.0; TRACE],
                    key: [0.0; TRACE],
                    last_scope: None,
                    last_trigger: None,
                    prior_trigger: None,
                    single_done: false,
                    reset: 0,
                    capture_epoch: 0,
                    spectrum: Spectrum::default(),
                    period: 0.0,
                    range: 0.0,
                    rms: 0.0,
                }),
            });
            Capture {
                writer,
                sync,
                view,
                loudness: WindowLoudness::new(self.rate),
            }
        });
    }

    fn observed_layers(&self) -> Option<crate::LayerWaves> {
        let view = Arc::clone(&self.capture.as_ref()?.view);
        Some(crate::LayerWaves::from_static(move |layer, output| {
            if layer == -1 {
                view.scope(output)
            } else {
                view.read(layer, output)
            }
        }))
    }

    fn read_layer_wave(&self, layer: i32, output: &mut [f32]) -> usize {
        self.capture
            .as_ref()
            .map_or(0, |capture| capture.view.read(layer, output))
    }

    fn device_action(&mut self, id: u32, _: i32, _: f32) -> bool {
        let Some(capture) = &self.capture else {
            return false;
        };
        match id {
            0 | 2 => &capture.view.reset,
            1 => &capture.view.peak_reset,
            _ => return false,
        }
        .fetch_add(1, Ordering::Relaxed);
        true
    }

    fn parameter_count(&self) -> u32 {
        self.params.len() as u32
    }

    fn parameter_index(&self, key: &str) -> Option<u32> {
        parameter_index(&NAMES, key)
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        if let Some(parameter) = self.params.get_mut(index as usize) {
            *parameter = value.clamp(0.0, if index == 42 { 2.0 } else { 1.0 });
            if let Some(capture) = &self.capture {
                capture.view.config[index as usize].store(parameter.to_bits(), Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lens.h:270-271 analyses a block once. Lens.cpp:460 also starts again when the time is up,
    /// and Lens.cpp:655 then lets the trigger that it found hold itself off.
    #[test]
    fn f1490_reading_the_same_audio_later_finds_the_same_trigger() {
        const RATE: f64 = 48_000.0;
        for mode in [0.0, 0.5] {
            let mut lens = Lens {
                key_source: None,
                params: DEFAULTS,
                rate: RATE,
                capture: None,
            };
            lens.enable_scope_sampling();
            lens.set_parameter(17, mode);
            let feed = |lens: &mut Lens, block: usize| {
                let mut frames: [Frame; 256] = std::array::from_fn(|index| {
                    let phase = (256 * block + index) as f32 / 96.0;
                    [0.5 * (std::f32::consts::TAU * phase).sin(); 2]
                });
                let context = ProcessContext {
                    start_frame: (256 * block) as u64,
                    beat: 0.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                };
                lens.process(&mut frames, context);
            };
            let read = |lens: &Lens| {
                let view = &lens.capture.as_ref().unwrap().view;
                let mut scope = [0.0; 22];
                let mut trace = [0.0; TRACE];
                assert_eq!(view.scope(&mut scope), scope.len());
                assert_eq!(view.read(2, &mut trace), trace.len());
                (scope[7], scope[16..18].to_vec(), trace)
            };
            let mut triggered = 0;
            for block in 0..12 {
                feed(&mut lens, block);
                if block < 3 {
                    continue;
                }
                let first = read(&lens);
                triggered += usize::from(first.0 == 1.0);
                for _ in 0..3 {
                    // The frame is due again and no audio has come.
                    let view = &lens.capture.as_ref().unwrap().view;
                    view.trace.lock().unwrap().last_scope.as_mut().unwrap().0 -=
                        std::time::Duration::from_millis(20);
                    assert!(
                        read(&lens) == first,
                        "block {block} moved without new audio"
                    );
                }
            }
            assert!(triggered > 1, "the sound has edges to find");
        }
    }
}
