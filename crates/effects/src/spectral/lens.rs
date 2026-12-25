// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Lens. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use rustfft::{FftPlanner, num_complex::Complex32};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use std::time::Instant;

use super::parameter_index;
use crate::{DeviceState, EffectError, Frame, PrepareSpec, ProcessContext, Processor};
use crate::{dynamics::WindowLoudness, observation::WaveWriter};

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
    spec: PrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let mut lens = Lens {
        params: DEFAULTS,
        rate: f64::from(spec.sample_rate),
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
    params: [f32; 43],
    rate: f64,
    capture: Option<Capture>,
}

struct Capture {
    writer: WaveWriter<4>,
    view: Arc<Readback>,
    loudness: WindowLoudness,
}

struct Readback {
    waves: crate::LayerWaves,
    rate: f64,
    config: [AtomicU32; 43],
    reset: AtomicU32,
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
    last_trigger: Option<usize>,
    single_done: bool,
    reset: u32,
    spectrum: Spectrum,
    period: f32,
    range: f32,
    rms: f32,
}

struct Spectrum {
    planner: FftPlanner<f32>,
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

impl Default for Spectrum {
    fn default() -> Self {
        Self {
            planner: FftPlanner::new(),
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
    fn analyze(&mut self, source: &[Vec<f32>], capture: &Readback, head: usize) {
        let parameter =
            |index: usize| f32::from_bits(capture.config[index].load(Ordering::Relaxed));
        let exp = |index, low: f64, high: f64| low * (high / low).powf(f64::from(parameter(index)));
        let now = Instant::now();
        let period = 1.0 / (10.0 + f64::from(parameter(36)) * 50.0);
        let reset = capture.peak_reset.load(Ordering::Relaxed);
        if reset != self.reset {
            self.peak.fill(-200.0);
            self.peak_age.fill(0.0);
            self.reset = reset;
        }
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
        if self.fft.len() != size {
            self.fft.resize(size, Complex32::default());
            self.average.clear();
            self.average.resize(bins, -200.0);
            self.power.resize(bins, 0.0);
            self.bins.resize(bins, 0.0);
        }
        let kind = (parameter(5) * 2.0).round() as usize;
        let mode = (parameter(2) * 2.0).round() as usize;
        let mid_side = parameter(3) >= 0.5;
        let mut sum = 0.0;
        let mut energy = 0.0_f64;
        let mut crest = 0.0_f32;
        for (index, output) in self.fft.iter_mut().enumerate() {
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
            let at = RING - size + index;
            let value = select(source, 0, at, mid_side, mode);
            energy += f64::from(value).powi(2);
            crest = crest.max(value.abs());
            *output = Complex32::new(value * weight as f32, 0.0);
        }
        self.metrics[2] = lens_db((energy / size as f64).sqrt());
        self.metrics[3] = lens_db(f64::from(crest));
        let mut loudest = (-400.0_f64, 0.0_f64);
        self.planner.plan_fft_forward(size).process(&mut self.fft);
        let reference = (0.5 * sum).max(1e-12);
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
    fn refresh(&mut self, readback: &Readback, spectrum: bool) {
        let reset = readback.reset.load(Ordering::Relaxed);
        if reset != self.reset {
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
        if spectrum {
            self.spectrum.analyze(&self.source, readback, head);
            return;
        }
        if parameter(1) >= 0.5 || mode == 2 && self.single_done {
            return;
        }
        let window = (0.00016 * 1000.0_f64.powf(f64::from(parameter(15))) * readback.rate)
            .round()
            .clamp(16.0, 16384.0) as usize;
        let pre = window / 4;
        let newest = RING - (window - pre) - 1;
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
        let trigger = (limit + 1..=newest).rev().find(|&index| {
            let at = absolute(index);
            if holdoff > 0
                && self
                    .last_trigger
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
        trace.refresh(self, true);
        trace.refresh(self, false);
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
        let fft = trace.spectrum.fft.len() as f64;
        let window = (0.00016 * 1000.0_f64.powf(f64::from(parameter(15))) * self.rate)
            .round()
            .clamp(16.0, 16384.0);
        let [hz, db, rms, level] = trace.spectrum.metrics;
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
        if !(0..=5).contains(&layer) {
            return 0;
        }
        let Ok(mut trace) = self.trace.lock() else {
            return 0;
        };
        trace.refresh(self, matches!(layer, 0 | 1 | 4));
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
    fn process(&mut self, frames: &mut [Frame], ctx: ProcessContext<'_>) {
        let Some(capture) = &mut self.capture else {
            return;
        };
        let frozen = self.params[1] >= 0.5;
        if !frozen {
            capture.writer.begin();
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
            }
        }
        if !frozen {
            capture.writer.end();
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
            capture.loudness = WindowLoudness::new(self.rate);
            capture.view.meters[0].store(0, Ordering::Relaxed);
            capture.view.meters[1].store((-120.0_f32).to_bits(), Ordering::Relaxed);
            capture.view.meters[2].store(0, Ordering::Relaxed);
            capture.view.peak_reset.fetch_add(1, Ordering::Relaxed);
            capture.view.reset.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn scope_layout(&self) -> Option<crate::ScopeLayout> {
        Some(crate::ScopeLayout::Deferred)
    }

    fn enable_scope_sampling(&mut self) {
        self.capture.get_or_insert_with(|| {
            let writer = WaveWriter::new([RING; 4]);
            let view = Arc::new(Readback {
                waves: writer.readback(),
                rate: self.rate,
                config: self.params.map(|sample| AtomicU32::new(sample.to_bits())),
                reset: AtomicU32::new(0),
                peak_reset: AtomicU32::new(0),
                meters: [0.0_f32, -120.0, 0.0].map(|value| AtomicU32::new(value.to_bits())),
                instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed) & 0x00ff_ffff,
                trace: Mutex::new(Trace {
                    source: std::array::from_fn(|_| vec![0.0; RING]),
                    raw: Vec::with_capacity(16384),
                    trace: [0.0; TRACE],
                    key: [0.0; TRACE],
                    last_trigger: None,
                    single_done: false,
                    reset: 0,
                    spectrum: Spectrum::default(),
                    period: 0.0,
                    range: 0.0,
                    rms: 0.0,
                }),
            });
            Capture {
                writer,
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
