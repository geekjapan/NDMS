// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ColorDsp.cpp and ColorHelpers.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::fft::{Complex, Fft, Pitch, cubic, lerp};
use crate::Frame;

pub(super) struct Shift {
    ratio: f64,
    input: Vec<Frame>,
    output: Vec<Frame>,
    pitch: Pitch,
    rms_history: Vec<f32>,
    rms_position: usize,
    rms_sum: f64,
    previous_rms: f64,
    onset_envelope: f64,
    refractory: usize,
}

impl Shift {
    pub(super) fn new(n: usize, rms: usize, ratio: f64) -> Self {
        Self {
            ratio,
            input: vec![[0.0; 2]; n],
            output: vec![[0.0; 2]; n * 2],
            pitch: Pitch::new(n),
            rms_history: vec![0.0; rms],
            rms_position: 0,
            rms_sum: 0.0,
            previous_rms: 0.0,
            onset_envelope: 0.0,
            refractory: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.input.fill([0.0; 2]);
        self.output.fill([0.0; 2]);
        self.rms_history.fill(0.0);
        self.rms_position = 0;
        self.rms_sum = 0.0;
        self.previous_rms = 0.0;
        self.onset_envelope = 0.0;
        self.refractory = 0;
        self.pitch.reset();
    }

    pub(super) fn sample(&mut self, input: Frame, position: usize) -> Frame {
        let slot = position & (self.input.len() - 1);
        self.input[slot] = input;
        let power = 0.5 * (input[0] * input[0] + input[1] * input[1]);
        self.rms_sum += f64::from(power) - f64::from(self.rms_history[self.rms_position]);
        self.rms_history[self.rms_position] = power;
        self.rms_position = (self.rms_position + 1) % self.rms_history.len();
        let out = position & (self.output.len() - 1);
        std::mem::take(&mut self.output[out])
    }

    pub(super) fn analyze(
        &mut self,
        fft: &mut Fft,
        end: usize,
        onset_pole: f32,
        refractory: usize,
    ) {
        let rms = (self.rms_sum.max(0.0) / self.rms_history.len() as f64).sqrt();
        let rise = (rms - self.previous_rms).max(0.0);
        self.previous_rms = rms;
        let onset = self.refractory == 0 && rise > 0.001 && rise > 8.0 * self.onset_envelope;
        self.onset_envelope = rise + f64::from(onset_pole) * (self.onset_envelope - rise);
        self.refractory = if onset {
            refractory
        } else {
            self.refractory.saturating_sub(1)
        };
        self.pitch.analyze(
            fft,
            |i| self.input[(end + i) & (self.input.len() - 1)],
            self.ratio,
            onset,
            false,
        );
    }

    pub(super) fn power(&self, output: &mut [f32]) {
        let half = output.len() - 1;
        for k in 1..half {
            let destination = k as f64 * self.ratio;
            let bin = destination as usize;
            if bin >= half {
                break;
            }
            let fraction = (destination - bin as f64) as f32;
            let power = self.pitch.bins[0][k].power() + self.pitch.bins[1][k].power();
            output[bin] += (1.0 - fraction) * power;
            output[bin + 1] += fraction * power;
        }
    }

    pub(super) fn synthesize(
        &mut self,
        fft: &mut Fft,
        time: &mut [f32],
        end: usize,
        gain: Option<&[f32]>,
    ) {
        let size = fft.size;
        let half = size / 2;
        let length = (size as f64 / self.ratio).round() as usize;
        let normalization = 2.0 * fft.hop as f32 / (size * size) as f32;
        let mask = self.output.len() - 1;
        for (c, bins) in self.pitch.bins.iter_mut().enumerate() {
            if let Some(gain) = gain {
                for (k, value) in bins.iter_mut().enumerate().take(half).skip(1) {
                    let destination = k as f64 * self.ratio;
                    let bin = destination as usize;
                    if bin >= half {
                        *value = Complex::default();
                    } else {
                        value.scale(lerp(
                            gain[bin],
                            gain[bin + 1],
                            (destination - bin as f64) as f32,
                        ));
                    }
                }
            }
            fft.inverse(bins, &mut time[..size]);
            for i in 0..length {
                let read = i as f64 * (size as f64 / length as f64);
                let j = read as usize;
                let value = cubic(&time[..size], j, (read - j as f64) as f32);
                self.output[(end + i) & mask][c] += value * normalization;
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Bands {
    pub(super) full: Frame,
    pub(super) mid: Frame,
    pub(super) low: Frame,
    pub(super) high: Frame,
}

#[derive(Clone, Copy, Default)]
pub(super) struct PreDelta {
    pub(super) difference: Frame,
    pub(super) tuned: Frame,
    pub(super) blend: f32,
}

#[derive(Clone, Copy, Default)]
struct Overlap {
    sum: Frame,
    weight: f32,
}

#[derive(Clone, Copy, Default)]
struct PreFrame {
    bands: Bands,
    mask: u16,
}

pub(super) struct Pre {
    fft: Fft,
    pitch: Pitch,
    delay: Vec<PreFrame>,
    overlap: Vec<Overlap>,
    time: Vec<f32>,
    position: usize,
    cents: f32,
    blend: f32,
    pole: f32,
}

impl Pre {
    pub(super) fn new(rate: f64) -> Self {
        let size = ((0.036 * rate).round() as usize)
            .next_power_of_two()
            .clamp(512, 8192);
        Self {
            fft: Fft::new(size),
            pitch: Pitch::new(size),
            delay: vec![PreFrame::default(); size],
            overlap: vec![Overlap::default(); 2 * size],
            time: vec![0.0; size],
            position: 0,
            cents: 0.0,
            blend: 0.0,
            pole: (-1.0 / (0.015 * rate)).exp() as f32,
        }
    }

    pub(super) fn delay(&self) -> usize {
        self.delay.len()
    }

    pub(super) fn ready(&self) -> bool {
        self.position >= self.delay.len()
    }

    pub(super) fn delayed_mask(&self) -> u16 {
        self.delay[self.position & (self.delay.len() - 1)].mask
    }

    pub(super) fn reset(&mut self) {
        self.delay.fill(PreFrame::default());
        self.overlap.fill(Overlap::default());
        self.pitch.reset();
        self.position = 0;
        self.cents = 0.0;
        self.blend = 0.0;
    }

    pub(super) fn sample(&mut self, bands: Bands, mask: u16, target: f32) -> (Bands, PreDelta) {
        let size = self.delay.len();
        let hop = self.fft.hop;
        let mut delayed = std::mem::replace(
            &mut self.delay[self.position & (size - 1)],
            PreFrame { bands, mask },
        )
        .bands;
        let out = self.position & (self.overlap.len() - 1);
        let rendered = std::mem::take(&mut self.overlap[out]);
        let snap = self.position == 0;
        self.cents = if snap || (self.cents - target).abs() < 0.001 {
            target
        } else {
            target + self.pole * (self.cents - target)
        };
        let weight = (2.0 * self.cents.abs()).min(1.0);
        self.blend = if snap || (self.blend - weight).abs() < 1e-5 {
            weight
        } else {
            weight + self.pole * (self.blend - weight)
        };
        let tuned = std::array::from_fn(|c| {
            let shifted = if rendered.weight > 0.001 {
                super::note_color::clean(rendered.sum[c] / rendered.weight)
            } else {
                0.0
            };
            self.blend * shifted
        });
        let difference = std::array::from_fn(|c| {
            let difference = tuned[c] - self.blend * delayed.mid[c];
            delayed.mid[c] += difference;
            difference
        });
        self.position += 1;
        if self.position & (hop - 1) == 0 {
            self.synthesize(f64::from(self.cents) / 1200.0);
        }
        (
            delayed,
            PreDelta {
                difference,
                tuned,
                blend: self.blend,
            },
        )
    }

    fn synthesize(&mut self, octaves: f64) {
        let ratio = octaves.exp2();
        let size = self.delay.len();
        self.pitch.analyze(
            &mut self.fft,
            |i| self.delay[(self.position + i) & (size - 1)].bands.mid,
            ratio,
            false,
            true,
        );
        let mask = self.overlap.len() - 1;
        for c in 0..2 {
            self.fft.inverse(&self.pitch.bins[c], &mut self.time);
            let length = (size as f64 / ratio).ceil() as usize;
            for i in 0..length {
                let read = i as f64 * ratio;
                let j = (read as usize).min(size - 1);
                let next = (j + 1).min(size - 1);
                let fraction = (read - j as f64) as f32;
                let value = cubic(&self.time, j, fraction);
                let output = &mut self.overlap[(self.position + i) & mask];
                output.sum[c] += value / size as f32;
                if c == 0 {
                    let a = self.fft.window[j];
                    let b = self.fft.window[next];
                    output.weight += lerp(a * a, b * b, fraction);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct OutputFrame {
    pub(super) dry: Frame,
    pub(super) tuned: Frame,
    pub(super) wet: Frame,
    pub(super) sides: Frame,
    pub(super) muted: Frame,
    pub(super) effect: f32,
    pub(super) gate: f32,
}

pub(super) struct Gate {
    input: Vec<OutputFrame>,
    output: Vec<Frame>,
    power: Vec<f32>,
    gains: Vec<f32>,
    spectrum: Vec<Complex>,
    first: bool,
    open: f32,
    close: f32,
}

impl Gate {
    pub(super) fn gain_at(&self, frequency: f64, rate: f64) -> f32 {
        let last = self.gains.len() - 1;
        let bin = (frequency * self.input.len() as f64 / rate).clamp(0.0, last as f64);
        let low = bin as usize;
        lerp(
            self.gains[low],
            self.gains[(low + 1).min(last)],
            bin.fract() as f32,
        )
    }

    pub(super) fn new(size: usize, rate: f64) -> Self {
        let hop = (size / 4) as f64;
        Self {
            input: vec![OutputFrame::default(); size],
            output: vec![[0.0; 2]; 2 * size],
            power: vec![0.0; size / 2 + 1],
            gains: vec![0.0; size / 2 + 1],
            spectrum: vec![Complex::default(); size / 2 + 1],
            first: true,
            open: (1.0 - (-hop / (0.005 * rate)).exp()) as f32,
            close: (1.0 - (-hop / (0.050 * rate)).exp()) as f32,
        }
    }

    pub(super) fn reset(&mut self) {
        self.input.fill(OutputFrame::default());
        self.output.fill([0.0; 2]);
        self.gains.fill(0.0);
        self.first = true;
    }

    pub(super) fn sample(&mut self, frame: OutputFrame, position: usize) -> OutputFrame {
        let slot = position & (self.input.len() - 1);
        let mut delayed = std::mem::replace(&mut self.input[slot], frame);
        let out = position & (self.output.len() - 1);
        for (wet, gated) in delayed
            .wet
            .iter_mut()
            .zip(std::mem::take(&mut self.output[out]))
        {
            *wet = lerp(*wet, gated, delayed.gate);
        }
        delayed
    }

    pub(super) fn analyze(&mut self, fft: &mut Fft, time: &mut [f32], end: usize, threshold: f32) {
        self.power.fill(0.0);
        let mask = self.input.len() - 1;
        let n = fft.size;
        for c in 0..2 {
            fft.forward(|i| self.input[(end + i) & mask].dry[c], &mut self.spectrum);
            let half = n / 2;
            for (i, (power, bin)) in self.power.iter_mut().zip(&self.spectrum).enumerate() {
                *power += bin.power() * if i == 0 || i == half { 0.25 } else { 1.0 };
            }
        }
        let threshold = 0.450_158 * n as f32 * crate::db_gain(threshold);
        let threshold = threshold * threshold;
        for (gain, power) in self.gains.iter_mut().zip(&self.power) {
            let target = if *power >= threshold { 1.0 } else { 0.0 };
            if self.first {
                *gain = target;
            } else {
                *gain += (target - *gain)
                    * if target > *gain {
                        self.open
                    } else {
                        self.close
                    };
            }
        }
        self.first = false;
        let normalization = 2.0 * fft.hop as f32 / (n * n) as f32;
        let out_mask = self.output.len() - 1;
        for c in 0..2 {
            fft.forward(|i| self.input[(end + i) & mask].wet[c], &mut self.spectrum);
            for (value, gain) in self.spectrum.iter_mut().zip(&self.gains) {
                value.scale(*gain);
            }
            fft.inverse(&self.spectrum, time);
            for (i, value) in time.iter().copied().take(n).enumerate() {
                self.output[(end + i) & out_mask][c] += value * normalization;
            }
        }
    }
}
