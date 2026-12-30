// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Utility's time and frequency domain meters.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use num_complex::Complex32;
use std::{
    f64::consts::TAU,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Instant,
};

use super::{
    AUTO_MATCH, Level, METER, MONO_BELOW, MONO_FREQ, MONO_SLOPE, Meter, TP_LIMIT, WIDTH, WIDTH_MODE,
};
use crate::{
    Frame, LayerWaves,
    dynamics::ceiling::{TruePeak, TruePeakCoeffs, true_peak_coeffs},
    observation::WaveWriter,
    spectral::fft::RealFft,
};

const HEADER: usize = 48;
const HIST: usize = 80;
const BANDS: usize = 32;
const RESPONSE: usize = 96;
const BAND_START: usize = HEADER + 6 * HIST;
const RESPONSE_START: usize = BAND_START + 5 * BANDS;

pub(super) struct Scope {
    view: Arc<View>,
    pcm: WaveWriter<2>,
    levels: WaveWriter<6>,
    output: [Level; 30],
    true_peak: [f32; 30],
    peak_filter: StereoTruePeak,
    block_stereo: [f64; 3],
    stereo: [f32; 4],
    correlation: f32,
    block_peak: f32,
    block_limit: f32,
    hold_limit: f32,
    peaks: [f32; 2],
    current_peaks: [f32; 2],
}

struct StereoTruePeak {
    filters: [TruePeak; 2],
    coefficients: TruePeakCoeffs,
    equal_samples: usize,
}

impl StereoTruePeak {
    fn new() -> Self {
        let coefficients = true_peak_coeffs();
        Self {
            filters: [TruePeak::default(); 2],
            equal_samples: coefficients[0].len(),
            coefficients,
        }
    }

    fn reset(&mut self) {
        self.filters = [TruePeak::default(); 2];
        self.equal_samples = self.coefficients[0].len();
    }

    fn detect(&mut self, [left, right]: Frame) -> f32 {
        let equal = left.to_bits() == right.to_bits();
        let [left_filter, right_filter] = &mut self.filters;
        if self.equal_samples == self.coefficients[0].len() {
            if equal {
                return left_filter.detect(left, &self.coefficients);
            }
            // The left filter holds the complete shared window when stereo resumes.
            *right_filter = *left_filter;
        }
        self.equal_samples = if equal { self.equal_samples + 1 } else { 0 };
        left_filter
            .detect(left, &self.coefficients)
            .max(right_filter.detect(right, &self.coefficients))
    }
}

struct View {
    pcm: LayerWaves,
    levels: LayerWaves,
    rate: f64,
    header: [AtomicU32; HEADER],
    params: [AtomicU32; 18],
    reset: AtomicU32,
    analysis: Mutex<Analysis>,
}

struct Analysis {
    fft: RealFft,
    window: Vec<f32>,
    frame: Vec<f32>,
    time: [Vec<f32>; 2],
    bins: [Vec<Complex32>; 2],
    bands: [(usize, usize); BANDS],
    history: [Vec<f32>; 6],
    reference: f64,
    values: [[f64; 5]; BANDS],
    last: Option<Instant>,
    cursor: usize,
    reset: u32,
}

fn peak_db(peak: f32) -> f32 {
    20.0 * peak.max(1e-6).log10()
}
fn power_db(power: f64) -> f32 {
    10.0 * power.max(1e-12).log10() as f32
}
fn lufs(power: f64) -> f32 {
    if power > 1e-12 {
        power_db(power) - 0.691
    } else {
        -120.0
    }
}

impl Scope {
    pub(super) fn new(rate: f64, params: [f32; 18]) -> Self {
        let size = if rate > 50_000.0 { 8192 } else { 4096 };
        let ring = ((rate * 1.1) as usize + size).next_power_of_two();
        let pcm = WaveWriter::new([ring; 2]);
        let mut levels = WaveWriter::new([HIST; 6]);
        levels.fill([-120.0; 6]);
        let mut header = [0.0; HEADER];
        header[3] = rate as f32;
        header[4] = 1.0; // correlation
        header[5..14].fill(-120.0);
        header[16..20].fill(-120.0);
        header[34..36].fill(-120.0);
        let view = Arc::new(View {
            pcm: pcm.readback(),
            levels: levels.readback(),
            rate,
            header: header.map(|value| AtomicU32::new(value.to_bits())),
            params: params.map(|value| AtomicU32::new(value.to_bits())),
            reset: AtomicU32::new(0),
            analysis: Mutex::new(Analysis::new(rate, size, ring)),
        });
        Self {
            view,
            pcm,
            levels,
            output: [Level::default(); 30],
            true_peak: [0.0; 30],
            peak_filter: StereoTruePeak::new(),
            block_stereo: [0.0; 3],
            stereo: [0.0; 4],
            correlation: 1.0,
            block_peak: 0.0,
            block_limit: 1.0,
            hold_limit: 1.0,
            peaks: [0.0; 2],
            current_peaks: [0.0; 2],
        }
    }

    pub(super) fn reset(&mut self) {
        self.output.fill(Level::default());
        self.true_peak.fill(0.0);
        self.peak_filter.reset();
        self.stereo = [0.0; 4];
        self.correlation = 1.0;
        self.block_peak = 0.0;
        self.block_limit = 1.0;
        self.hold_limit = 1.0;
        self.peaks = [0.0; 2];
        self.current_peaks = [0.0; 2];
        self.levels.fill([-120.0; 6]);
        self.pcm.reset();
        self.view.reset.fetch_add(1, Ordering::Release);
        for index in (5..14).chain(16..20).chain(34..36) {
            self.view.header[index].store((-120.0_f32).to_bits(), Ordering::Relaxed);
        }
        for index in [0, 1, 14, 15, 20, 21] {
            self.view.header[index].store(0, Ordering::Relaxed);
        }
        self.view.header[4].store(1.0_f32.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn set_parameter(&self, index: usize, value: f32) {
        self.view.params[index].store(value.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn begin(&mut self) {
        self.pcm.begin();
        self.levels.begin();
        self.block_stereo = [0.0; 3];
        self.current_peaks = [0.0; 2];
    }

    pub(super) fn sample(&mut self, input: Frame, output: Frame, limiting: f32) {
        for (peak, frame) in self.current_peaks.iter_mut().zip([input, output]) {
            *peak = peak.max(frame[0].abs()).max(frame[1].abs());
        }
        let [l, r] = output.map(f64::from);
        self.pcm.push(0, output[0]);
        self.pcm.push(1, output[1]);
        for (sum, value) in self.block_stereo.iter_mut().zip([l * l, r * r, l * r]) {
            *sum += value;
        }
        let peak = self.peak_filter.detect(output);
        self.block_peak = self.block_peak.max(peak);
        self.block_limit = self.block_limit.min(limiting);
    }

    pub(super) fn complete(&mut self, input: Level, output: Level, meter: &Meter) {
        let newest = (meter.write + 29) % 30;
        self.output[newest] = output;
        self.true_peak[newest] = self.block_peak;
        self.block_peak = 0.0;
        self.hold_limit = self.block_limit;
        self.block_limit = 1.0;
        for (index, value) in [
            meter.level(0, 0, 30),
            self.level(meter, 0, 30),
            peak_db(input.peak),
            peak_db(output.peak),
            meter.level(0, 2, 3),
            self.level(meter, 2, 3),
        ]
        .into_iter()
        .enumerate()
        {
            self.levels.push(index, value);
        }
    }

    fn level(&self, meter: &Meter, mode: usize, blocks: usize) -> f32 {
        let count = blocks.min(meter.fill);
        if count == 0 {
            return -120.0;
        }
        let history = (0..count).map(|offset| self.output[(meter.write + 29 - offset) % 30]);
        match mode {
            1 => peak_db(history.map(|level| level.peak).fold(0.0, f32::max)),
            2 => power_db(history.map(|level| level.energy).sum::<f64>() / count as f64),
            _ => lufs(history.map(|level| level.weighted).sum::<f64>() / count as f64),
        }
    }

    pub(super) fn end(&mut self, frames: usize, meter: &Meter, params: &[f32; 18]) {
        self.pcm.end();
        self.levels.end();
        let fall = (-(frames as f32) / (0.3 * self.view.rate as f32)).exp();
        for (held, peak) in self.peaks.iter_mut().zip(self.current_peaks) {
            *held = peak.max(*held * fall);
        }
        let [ll, rr, lr] = self.block_stereo;
        if ll > 1e-9 && rr > 1e-9 {
            let corr = (lr / (ll * rr).sqrt()).clamp(-1.0, 1.0) as f32;
            self.correlation = self.correlation * 0.8 + 0.2 * corr;
        }
        if ll + rr > 1e-9 && frames > 0 {
            let coefficient = 1.0 - (-(frames as f32) / (0.5 * self.view.rate as f32)).exp();
            let m = 0.25 * (ll + 2.0 * lr + rr);
            let s = 0.25 * (ll - 2.0 * lr + rr);
            for (ema, peak) in self.stereo.iter_mut().zip([ll, rr, m, s]) {
                *ema += coefficient * (peak as f32 / frames as f32 - *ema);
            }
        }
        let [left, right, mid, side] = self.stereo;
        let balance = if left > 1e-12 && right > 1e-12 {
            10.0 * (left / right).log10()
        } else {
            0.0
        };
        let width = if mid > 1e-12 {
            100.0 * (side / mid).sqrt()
        } else if side > 1e-12 {
            400.0
        } else {
            0.0
        };
        let mode = params[METER].round() as usize;
        let blocks = [30, 10, 3][mode];
        for (index, value) in [
            (0, self.peaks[0]),
            (1, self.peaks[1]),
            (4, self.correlation),
            (5, meter.level(0, 0, 30)),
            (6, self.level(meter, 0, 30)),
            (7, meter.level(0, 2, 3)),
            (8, self.level(meter, 2, 3)),
            (9, meter.level(0, 1, 10)),
            (10, self.level(meter, 1, 10)),
            (
                11,
                peak_db(self.true_peak.iter().copied().fold(0.0, f32::max)),
            ),
            (12, meter.level(0, 0, 4)),
            (13, self.level(meter, 0, 4)),
            (
                14,
                if params[AUTO_MATCH] >= 0.5 {
                    meter.auto_db
                } else {
                    0.0
                },
            ),
            (
                15,
                if params[TP_LIMIT] >= 0.5 {
                    -peak_db(self.hold_limit)
                } else {
                    0.0
                },
            ),
            (16, meter.level(0, mode, blocks)),
            (17, self.level(meter, mode, blocks)),
            (18, meter.level(0, mode, 30)),
            (19, self.level(meter, mode, 30)),
            (20, balance),
            (21, width),
            (34, meter.level(0, 1, 30)),
            (35, meter.level(1, mode, 30)),
        ] {
            self.view.header[index].store(value.to_bits(), Ordering::Relaxed);
        }
    }

    pub(super) fn layers(&self) -> LayerWaves {
        let view = self.view.clone();
        LayerWaves::from_static(
            move |layer, output| if layer == -1 { view.read(output) } else { 0 },
        )
    }
}

impl View {
    fn read(&self, output: &mut [f32]) -> usize {
        if output.is_empty() {
            return 0;
        }
        let p = self
            .params
            .each_ref()
            .map(|slot| f32::from_bits(slot.load(Ordering::Relaxed)));
        let mut head = self
            .header
            .each_ref()
            .map(|slot| f32::from_bits(slot.load(Ordering::Relaxed)));
        head[22..33].copy_from_slice(&[
            width_at(1e9, &p),
            if p[MONO_BELOW] >= 0.5 {
                p[MONO_FREQ]
            } else {
                0.0
            },
            p[METER].round(),
            HIST as f32,
            8.0,
            BANDS as f32,
            30.0,
            16000.0,
            RESPONSE as f32,
            20.0,
            20000.0,
        ]);
        let count = output.len().min(HEADER);
        output[..count].copy_from_slice(&head[..count]);
        if output.len() <= HEADER {
            return count;
        }
        let Ok(mut detail) = self.analysis.lock() else {
            return count;
        };
        if self.levels.read_aligned(&mut detail.history).is_none() {
            return count;
        }
        let history_end = output.len().min(BAND_START);
        for (sample, &value) in output[HEADER..history_end]
            .iter_mut()
            .zip(detail.history.iter().flatten())
        {
            *sample = value;
        }
        if output.len() < RESPONSE_START {
            return history_end;
        }
        let reset = self.reset.load(Ordering::Acquire);
        if reset != detail.reset {
            detail.last = None;
            detail.values.fill([0.0; 5]);
            detail.reset = reset;
        }
        detail.update(&self.pcm, self.rate);
        output[33] = f32::from(u8::from(detail.last.is_some()));
        for (band, &[l, r, mid, side, cross]) in detail.values.iter().enumerate() {
            let total = l + r;
            let values = if total < detail.reference * 1e-12 {
                [0.0, 0.0, 1.0, -120.0]
            } else {
                let corr = if l > 1e-30 && r > 1e-30 {
                    (cross / (l * r).sqrt()).clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                [
                    (r.sqrt() - l.sqrt()) / (r.sqrt() + l.sqrt()),
                    (side / (mid + side).max(1e-30)).sqrt(),
                    corr,
                    (10.0 * (0.5 * total / detail.reference).log10()).max(-120.0),
                ]
            };
            for (series, value) in values.into_iter().enumerate() {
                output[BAND_START + series * BANDS + band] = value as f32;
            }
            output[BAND_START + 4 * BANDS + band] = width_at(band_center(band), &p);
        }
        let end = output.len().min(RESPONSE_START + RESPONSE);
        for (index, sample) in output[RESPONSE_START..end].iter_mut().enumerate() {
            *sample = width_at(
                20.0 * 1000.0_f64.powf(index as f64 / (RESPONSE - 1) as f64),
                &p,
            );
        }
        end
    }
}

fn width_at(hz: f64, p: &[f32; 18]) -> f32 {
    let width = f64::from(p[WIDTH]) * 0.01;
    let ratio = if p[WIDTH_MODE] >= 0.5 {
        let mid = (2.0 - width).clamp(0.0, 1.0);
        if mid > 1e-4 {
            (width.min(1.0) / mid).min(4.0)
        } else {
            4.0
        }
    } else {
        width
    };
    let shape = if p[MONO_BELOW] < 0.5 {
        1.0
    } else {
        let x = hz / f64::from(p[MONO_FREQ]);
        let order = p[MONO_SLOPE].round() as usize;
        let second = x * x / (1.0 + x.powi(4)).sqrt();
        [x / (1.0 + x * x).sqrt(), second, second * second][order]
    };
    (ratio * shape * 100.0) as f32
}

fn band_center(band: usize) -> f64 {
    30.0 * (16000.0_f64 / 30.0).powf((band as f64 + 0.5) / BANDS as f64)
}

impl Analysis {
    fn new(rate: f64, size: usize, ring: usize) -> Self {
        let window = (0..size)
            .map(|index| (0.5 - 0.5 * (TAU * index as f64 / size as f64).cos()) as f32)
            .collect::<Vec<_>>();
        let hz = rate / size as f64;
        let bands = std::array::from_fn(|index| {
            let edge = |index| 30.0 * (16000.0_f64 / 30.0).powf(index as f64 / BANDS as f64) / hz;
            let first = (edge(index).ceil() as usize).max(1);
            let last = (edge(index + 1).ceil() as usize)
                .saturating_sub(1)
                .min(size / 2 - 1);
            if last >= first {
                (first, last)
            } else {
                let bin = (band_center(index) / hz)
                    .round()
                    .clamp(1.0, (size / 2 - 1) as f64) as usize;
                (bin, bin)
            }
        });
        Self {
            fft: RealFft::new(size),
            frame: vec![0.0; size],
            reference: (window.iter().map(|&value| f64::from(value)).sum::<f64>() * 0.5).powi(2),
            window,
            time: std::array::from_fn(|_| vec![0.0; ring]),
            bins: std::array::from_fn(|_| vec![Complex32::default(); size / 2]),
            bands,
            history: std::array::from_fn(|_| vec![0.0; HIST]),
            reset: 0,
            values: [[0.0; 5]; BANDS],
            last: None,
            cursor: 0,
        }
    }

    fn update(&mut self, pcm: &LayerWaves, rate: f64) {
        let now = crate::observation::clock::meter_now();
        let elapsed = self
            .last
            .map_or(0.0, |last| now.duration_since(last).as_secs_f64());
        if self.last.is_some() && elapsed < 1.0 / 30.0 {
            return;
        }
        let Some(cursor) = pcm.read_aligned(&mut self.time) else {
            return;
        };
        if self.last.is_some() && self.cursor == cursor {
            return;
        }
        let stale = self.last.is_none() || elapsed > 1.2;
        let size = self.frame.len();
        let hop = (rate / 6.0).max(1.0) as usize;
        let frames = if stale {
            1 + (cursor.saturating_sub(size) / hop).min(5)
        } else {
            1
        };
        let mut sums = [[0.0_f64; 5]; BANDS];
        for index in 0..frames {
            let end = self.time[0].len() - index * hop;
            for (signal, bins) in self.time.iter().zip(&mut self.bins) {
                for ((value, &sample), &window) in self
                    .frame
                    .iter_mut()
                    .zip(&signal[end - size..end])
                    .zip(&self.window)
                {
                    *value = sample * window;
                }
                self.fft.forward(&self.frame, bins);
            }
            let [left, right] = &self.bins;
            for (&(first, last), sums) in self.bands.iter().zip(&mut sums) {
                for (&l, &r) in left[first..=last].iter().zip(&right[first..=last]) {
                    sums[0] += f64::from(l.norm_sqr());
                    sums[1] += f64::from(r.norm_sqr());
                    sums[2] += 0.25 * f64::from((l + r).norm_sqr());
                    sums[3] += 0.25 * f64::from((l - r).norm_sqr());
                    sums[4] +=
                        f64::from(l.re) * f64::from(r.re) + f64::from(l.im) * f64::from(r.im);
                }
            }
        }
        let amount = if stale { 1.0 } else { 1.0 - (-elapsed).exp() };
        for (value, sum) in self.values.iter_mut().zip(sums) {
            for (value, sum) in value.iter_mut().zip(sum) {
                *value += amount * (sum / frames as f64 - *value);
            }
        }
        self.last = Some(now);
        self.cursor = cursor;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn true_peak_matches_independent_channels_on_mono_and_stereo_transitions() {
        let coefficients = true_peak_coeffs();
        let mut stereo = StereoTruePeak::new();
        for amplitude in [2.0, f32::MIN_POSITIVE, f32::from_bits(1)] {
            stereo.reset();
            let mut scalar = [TruePeak::default(); 2];
            for n in 0..181 {
                let left = amplitude * ((n * 17 % 29) as f32 / 17.0 - 1.0);
                let right = match n % 50 {
                    17..30 | 45 => amplitude * ((n * 31 % 41) as f32 / 19.0 - 1.0),
                    _ => left,
                };
                let expected = scalar[0]
                    .detect(left, &coefficients)
                    .max(scalar[1].detect(right, &coefficients));
                assert_eq!(
                    stereo.detect([left, right]).to_bits(),
                    expected.to_bits(),
                    "sample {n}"
                );
            }
        }
    }
}
