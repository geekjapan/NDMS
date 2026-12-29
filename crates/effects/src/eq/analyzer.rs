// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SpectrumAnalyzer.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#[cfg(target_os = "macos")]
use crate::spectral::accelerate::AccelerateFft;
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{f64::consts::PI, sync::Arc, time::Instant};

pub(crate) const POINTS: usize = 256;
const FLOOR: f32 = -150.0;
const HALF_OCTAVE: f64 = 0.125;

pub(crate) fn fft_size(rate: f64) -> usize {
    if rate > 50_000.0 { 16_384 } else { 8192 }
}

enum Band {
    Interpolate { index: usize, fraction: f64 },
    Weighted { start: usize, weights: Vec<f32> },
}

enum AnalyzerFft {
    #[cfg(target_os = "macos")]
    Accelerate {
        fft: AccelerateFft,
        time: Vec<f32>,
        bins: Vec<Complex32>,
    },
    Portable {
        fft: Arc<dyn Fft<f32>>,
        bins: Vec<Complex32>,
        scratch: Vec<Complex32>,
    },
}

impl AnalyzerFft {
    fn new(size: usize) -> Self {
        #[cfg(target_os = "macos")]
        if let Some(fft) = AccelerateFft::new(size, false) {
            return Self::Accelerate {
                fft,
                time: vec![0.0; size],
                bins: vec![Complex32::default(); size / 2],
            };
        }
        Self::portable(size)
    }

    fn portable(size: usize) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(size);
        Self::Portable {
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
            bins: vec![Complex32::default(); size],
        }
    }

    fn power(&mut self, samples: &[f32], window: &[f32], power: &mut [f64]) {
        let count = samples.len().min(window.len());
        let windowed = samples
            .iter()
            .zip(window)
            .map(|(sample, gain)| sample * gain);
        let bins = match self {
            #[cfg(target_os = "macos")]
            Self::Accelerate { fft, time, bins } => {
                for (dest, sample) in time.iter_mut().zip(windowed) {
                    *dest = sample;
                }
                time[count..].fill(0.0);
                fft.forward(time, bins);
                // The packed imaginary DC slot holds Nyquist, which the analyzer omits.
                bins[0].im = 0.0;
                bins
            }
            Self::Portable { fft, bins, scratch } => {
                for (dest, sample) in bins.iter_mut().zip(windowed) {
                    *dest = Complex32::new(sample, 0.0);
                }
                bins[count..].fill(Complex32::default());
                fft.process_with_scratch(bins, scratch);
                bins
            }
        };
        for (power, bin) in power.iter_mut().zip(bins) {
            *power = f64::from(bin.norm_sqr());
        }
    }
}

pub(crate) struct Analyzer {
    fft: AnalyzerFft,
    window: Vec<f32>,
    power: Vec<f64>,
    bands: [Band; POINTS],
    bin_reference: f64,
    cursor: usize,
    time: Option<Instant>,
    stalled: f64,
    gap: f64,
    curve: [f32; POINTS],
    peak: [f32; POINTS],
    peak_age: [f32; POINTS],
    valid: bool,
}

impl Analyzer {
    pub(crate) fn new(rate: f64) -> Self {
        let size = fft_size(rate);
        let window = (0..size)
            .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / size as f64).cos()) as f32)
            .collect::<Vec<_>>();
        let bin_hz = rate / size as f64;
        let edge = HALF_OCTAVE.exp2();
        let bands = std::array::from_fn(|index| {
            let hz = 20.0 * 1000.0_f64.powf(index as f64 / (POINTS - 1) as f64);
            let x = (hz / bin_hz).clamp(1.0, (size / 2 - 2) as f64);
            let first = ((hz / edge / bin_hz).ceil() as usize).clamp(1, size / 2 - 1);
            let last = ((hz * edge / bin_hz).floor() as usize).clamp(1, size / 2 - 1);
            if last < first + 2 {
                return Band::Interpolate {
                    index: x as usize,
                    fraction: x.fract(),
                };
            }
            let weights = (first..=last)
                .map(|bin| {
                    let octaves = (bin as f64 * bin_hz / hz).log2() / HALF_OCTAVE;
                    0.5 + 0.5 * (PI * octaves.clamp(-1.0, 1.0)).cos()
                })
                .collect::<Vec<_>>();
            let total = weights.iter().sum::<f64>();
            let correction = if total > 1e-12 {
                (0.5 * (hz * edge - hz / edge) / bin_hz / total) as f32
            } else {
                1.0
            };
            Band::Weighted {
                start: first,
                weights: weights
                    .into_iter()
                    .map(|value| value as f32 * correction)
                    .collect(),
            }
        });
        Self {
            fft: AnalyzerFft::new(size),
            bin_reference: (window.iter().map(|&x| f64::from(x)).sum::<f64>() * 0.5).powi(2),
            window,
            power: vec![0.0; size / 2],
            bands,
            time: None,
            cursor: 0,
            stalled: 0.0,
            gap: 0.0,
            curve: [FLOOR; POINTS],
            peak: [FLOOR; POINTS],
            peak_age: [0.0; POINTS],
            valid: false,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.time = None;
        self.stalled = 0.0;
        self.gap = 0.0;
        self.curve.fill(FLOOR);
        self.peak.fill(FLOOR);
        self.peak_age.fill(0.0);
        self.valid = false;
    }

    pub(crate) fn analyze(
        &mut self,
        samples: &[f32],
        cursor: usize,
        peak_hold: bool,
        speed: f64,
        now: Instant,
    ) {
        let elapsed = self
            .time
            .map_or(0.0, |before| now.duration_since(before).as_secs_f64());
        if self.time.is_some() && elapsed < 1.0 / 30.0 {
            return;
        }
        let elapsed = elapsed * speed;
        if self.time.is_some() && cursor == self.cursor {
            self.stalled += elapsed;
        } else {
            if self.time.is_some() {
                self.gap = (self.stalled + elapsed).max(0.9 * self.gap).min(0.25);
            }
            self.stalled = 0.0;
        }
        if cursor >= self.window.len() && self.stalled <= (1.5 * self.gap).clamp(0.03, 0.25) {
            self.fft.power(samples, &self.window, &mut self.power);
        } else {
            self.power.fill(0.0);
        }

        let snap = self.time.is_none() || elapsed > 1.2;
        let rise = 1.0 - (-elapsed / 0.020).exp();
        let fall = (20.0 / 0.3) * elapsed;
        self.valid = false;
        for (index, (point, band)) in self.curve.iter_mut().zip(&self.bands).enumerate() {
            let normalized = match band {
                Band::Interpolate { index, fraction } => {
                    (self.power[*index] * (1.0 - fraction) + self.power[index + 1] * fraction)
                        / self.bin_reference
                }
                Band::Weighted { start, weights } => {
                    self.power[*start..]
                        .iter()
                        .zip(weights)
                        .map(|(power, weight)| power * f64::from(*weight))
                        .sum::<f64>()
                        / (self.bin_reference * 1.5)
                }
            };
            let target = (10.0 * normalized.log10()).max(f64::from(FLOOR));
            let old = f64::from(*point);
            *point = if snap {
                target
            } else if target >= old {
                old + rise * (target - old)
            } else {
                target.max(old - fall)
            } as f32;
            self.valid |= *point > FLOOR + 1.0;
            let peak = &mut self.peak[index];
            let age = &mut self.peak_age[index];
            if !peak_hold || snap || *point >= *peak {
                *peak = *point;
                *age = 0.0;
            } else {
                *age += elapsed as f32;
                if *age > 1.5 {
                    *peak = point.max(*peak - (fall * 0.5) as f32);
                }
            }
            self.valid |= peak_hold && *peak > FLOOR + 1.0;
        }
        if peak_hold {
            for index in 1..POINTS {
                self.peak[index] = self.peak[index].max(self.peak[index - 1] - 2.0);
            }
            for index in (0..POINTS - 1).rev() {
                self.peak[index] = self.peak[index].max(self.peak[index + 1] - 2.0);
            }
        }
        self.cursor = cursor;
        self.time = Some(now);
    }

    pub(crate) fn curve(&self) -> &[f32; POINTS] {
        &self.curve
    }

    pub(crate) fn peak(&self) -> &[f32; POINTS] {
        &self.peak
    }

    pub(crate) fn valid(&self) -> bool {
        self.valid
    }
}

/// The pre, post and external key spectra used by both equalizer devices.
pub(crate) struct EqSpectrum {
    bins: [Vec<f32>; 3],
    curves: [Analyzer; 3],
}

impl EqSpectrum {
    pub(crate) fn new(rate: f64) -> Self {
        Self {
            bins: std::array::from_fn(|_| vec![0.0; fft_size(rate)]),
            curves: std::array::from_fn(|_| Analyzer::new(rate)),
        }
    }

    pub(crate) fn reset(&mut self) {
        for curve in &mut self.curves {
            curve.reset();
        }
    }

    pub(crate) fn update(
        &mut self,
        wave: &crate::LayerWaves,
        mode: usize,
        peak: bool,
        freeze: bool,
        has_key: bool,
        speed: f64,
    ) -> [bool; 2] {
        if !freeze && let Some(cursor) = wave.read_aligned(&mut self.bins) {
            // Match compares these curves. A separate clock read per FFT can put
            // just one of the signals over the refresh or stall threshold.
            let now = Instant::now();
            let enabled = [mode != 2, mode == 1, has_key];
            for (index, (curve, signal)) in self.curves.iter_mut().zip(&self.bins).enumerate() {
                if enabled[index] {
                    curve.analyze(signal, cursor, peak && index == mode, speed, now);
                } else {
                    curve.reset();
                }
            }
        }
        [
            mode != 2 && (self.curves[0].valid() || (mode == 1 && self.curves[1].valid())),
            self.curves[2].valid(),
        ]
    }

    pub(crate) fn write(&self, output: &mut [f32], mode: usize, legacy: Option<usize>) -> usize {
        let source = &self.curves[usize::from(mode != 0)];
        if let Some(length) = legacy {
            let input = source.curve();
            let output_len = output.len().min(length);
            for (index, sample) in output[..output_len].iter_mut().enumerate() {
                *sample = input[index * (POINTS - 1) / (length - 1)];
            }
            return output_len;
        }
        let tail = self.curves[0]
            .curve()
            .iter()
            .chain(self.curves[1].curve())
            .chain(source.peak())
            .chain(self.curves[2].curve());
        let count = output.len().min(4 * POINTS);
        for (sample, &value) in output[..count].iter_mut().zip(tail) {
            *sample = value;
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_spectra_share_the_same_refresh_and_decay_clock() {
        let rate = 48_000.0;
        let size = fft_size(rate);
        let mut wave = crate::observation::WaveWriter::new([size; 3]);
        wave.begin();
        for i in 0..size {
            let sample = if i == size / 2 { 0.25 } else { 0.0 };
            wave.push(0, sample);
            wave.push(1, sample);
            wave.push(2, sample * 2.0);
        }
        wave.end();
        let mut spectrum = EqSpectrum::new(rate);
        let valid = spectrum.update(&wave.readback(), 1, false, false, true, 1.0);
        assert_eq!(valid, [true, true]);
        let [input, output, key] = &spectrum.curves;
        assert_eq!(input.time, output.time);
        assert_eq!(input.time, key.time);
        for (&source, &target) in input.curve().iter().zip(key.curve()) {
            assert!((target - source - 6.0206).abs() < 0.001);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn accelerate_matches_portable_eq_spectrum_at_both_sizes() {
        for rate in [48_000.0, 96_000.0] {
            let size = fft_size(rate);
            let mut analyzer = Analyzer::new(rate);
            assert!(matches!(analyzer.fft, AnalyzerFft::Accelerate { .. }));
            let mut portable = Analyzer::new(rate);
            portable.fft = AnalyzerFft::portable(size);

            let mut seed = 42_u32;
            let samples: Vec<_> = (0..size)
                .map(|index| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (f64::from(seed) / f64::from(u32::MAX) - 0.5) * 0.08;
                    let phase = std::f64::consts::TAU * index as f64 / rate;
                    let nyquist = if index % 2 == 0 { 0.125 } else { -0.125 };
                    (0.375
                        + nyquist
                        + 0.42 * (437.35 * phase).sin()
                        + 0.17 * (7213.4 * phase).cos()
                        + noise) as f32
                })
                .collect();

            let mut accelerate = AccelerateFft::new(size, false).unwrap();
            let mut packed = vec![Complex32::default(); size / 2];
            let mut reference: Vec<_> = samples.iter().map(|&x| Complex32::new(x, 0.0)).collect();
            FftPlanner::new()
                .plan_fft_forward(size)
                .process(&mut reference);
            accelerate.forward(&samples, &mut packed);
            reference[0].im = reference[size / 2].re;
            for (index, (&actual, &expected)) in packed.iter().zip(&reference).enumerate() {
                let tolerance = 5e-4 + 2e-6 * expected.norm();
                assert!(
                    (actual - expected).norm() <= tolerance,
                    "FFT {size}, bin {index}: {actual:?} vs {expected:?}"
                );
            }

            let now = Instant::now();
            analyzer.analyze(&samples, size, true, 1.0, now);
            portable.analyze(&samples, size, true, 1.0, now);
            assert!(analyzer.valid() && portable.valid());
            assert!((analyzer.power[0] - portable.power[0]).abs() < 2e-6 * portable.power[0]);
            for (index, (&actual, &expected)) in
                analyzer.curve().iter().zip(portable.curve()).enumerate()
            {
                assert!(
                    (actual - expected).abs() < 0.001,
                    "FFT {size}, point {index}: {actual} vs {expected}"
                );
            }
        }
    }
}
