// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Crush's scope analyzer.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::TAU;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};
use std::time::Instant;

use super::exp_map;
use crate::{
    Frame, LayerWaves,
    color::fft::{Complex, Fft},
    observation::WaveWriter,
};

const HEADER: usize = 32;
const BANDS: usize = 40;

pub(super) struct Meter {
    waves: WaveWriter<2>,
    peaks: [f32; 2],
    holds: [f32; 2],
    quickly_held: [f32; 2],
    block_input: f32,
    view: Arc<View>,
}

struct View {
    rate: f64,
    params: [AtomicU32; 14],
    header: [AtomicU32; HEADER],
    reset: AtomicU32,
    waves: LayerWaves,
    spectrum: Mutex<Spectrum>,
}

struct Spectrum {
    fft: Fft,
    time: [Vec<f32>; 2],
    bins: Vec<Complex>,
    power: [Vec<f64>; 2],
    averaged: [[f64; BANDS]; 2],
    readback: [[f32; BANDS]; 2],
    time_mark: Option<Instant>,
    cursor: usize,
    reset: u32,
    valid: bool,
    thd: f32,
    images: f32,
}

fn peak_db(peak: f32) -> f32 {
    20.0 * peak.max(1e-6).log10()
}

impl Meter {
    pub(super) fn new(rate: f64, params: [f32; 14]) -> Self {
        let size = if rate > 50_000.0 { 8192 } else { 4096 };
        let waves = WaveWriter::new([size; 2]);
        let mut fft = Fft::new(size);
        for (index, sample) in fft.window.iter_mut().enumerate() {
            *sample = (0.5 - 0.5 * (TAU * index as f64 / size as f64).cos()) as f32;
        }
        let mut header = [0.0; HEADER];
        header[..4].fill(-120.0);
        header[24..26].fill(-120.0);
        header[5] = rate as f32;
        let view = Arc::new(View {
            rate,
            params: params.map(|value| AtomicU32::new(value.to_bits())),
            header: header.map(|value| AtomicU32::new(value.to_bits())),
            reset: AtomicU32::new(0),
            waves: waves.readback(),
            spectrum: Mutex::new(Spectrum {
                fft,
                time: std::array::from_fn(|_| vec![0.0; size]),
                bins: vec![Complex::default(); size / 2 + 1],
                power: std::array::from_fn(|_| vec![0.0; size / 2]),
                averaged: [[0.0; BANDS]; 2],
                readback: [[-120.0; BANDS]; 2],
                time_mark: None,
                cursor: 0,
                reset: 0,
                valid: false,
                thd: 0.0,
                images: -120.0,
            }),
        });
        Self {
            waves,
            peaks: [0.0; 2],
            holds: [0.0; 2],
            quickly_held: [0.0; 2],
            block_input: 0.0,
            view,
        }
    }

    pub(super) fn set_parameter(&self, index: usize, value: f32) {
        self.view.params[index].store(value.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn begin(&mut self) {
        self.block_input = 0.0;
        self.waves.begin();
    }

    pub(super) fn sample(&mut self, input: Frame, drive: f32, crushed: Frame) {
        self.block_input = self.block_input.max(input[0].abs()).max(input[1].abs());
        self.waves
            .push(0, 0.5 * (input[0] * drive + input[1] * drive));
        self.waves.push(1, 0.5 * (crushed[0] + crushed[1]));
    }

    pub(super) fn end(&mut self, frames: usize, out: f32, drive: f32, rms: [f64; 2], comp: f32) {
        self.waves.end();
        let seconds = frames as f32 / self.view.rate as f32;
        let fall = 10.0_f32.powf(-seconds / 0.3);
        let hold_fall = 10.0_f32.powf(-3.0 * seconds / 20.0);
        for ((peak, hold), sample) in self
            .peaks
            .iter_mut()
            .zip(&mut self.holds)
            .zip([self.block_input, out])
        {
            *peak = sample.max(*peak * fall);
            *hold = sample.max(*hold);
        }
        for (held, peak) in self
            .quickly_held
            .iter_mut()
            .zip([out, self.block_input * drive])
        {
            *held = peak.max(*held * hold_fall);
        }
        self.publish(rms, comp);
    }

    fn publish(&self, rms: [f64; 2], comp: f32) {
        let out_rms = 10.0 * rms[1].max(1e-12).log10() as f32;
        let short = peak_db(self.quickly_held[0]);
        let crest = if out_rms > -119.0 && short > -119.0 {
            (short - out_rms).max(0.0)
        } else {
            0.0
        };
        for (index, value) in [
            (0, peak_db(self.peaks[0])),
            (1, peak_db(self.peaks[1])),
            (2, 10.0 * rms[0].max(1e-12).log10() as f32),
            (3, out_rms),
            (4, crest),
            (13, 20.0 * comp.log10()),
            (16, self.quickly_held[1]),
            (24, peak_db(self.holds[1])),
            (25, peak_db(self.holds[0])),
        ] {
            self.view.header[index].store(value.to_bits(), Ordering::Relaxed);
        }
    }

    pub(super) fn reset(&mut self, clear_wave: bool) {
        if clear_wave {
            self.waves.reset();
        }
        self.peaks = [0.0; 2];
        self.holds = [0.0; 2];
        self.quickly_held = [0.0; 2];
        self.publish([0.0; 2], 1.0);
        self.view.reset.fetch_add(1, Ordering::Release);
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
        let mut header = self
            .header
            .each_ref()
            .map(|slot| f32::from_bits(slot.load(Ordering::Relaxed)));
        let rate = exp_map(p[1], 500.0, self.rate * 0.48);
        let bits = 1.0 + p[0] * 23.0;
        let mode = (p[2] * 2.0).round();
        header[6] = rate as f32;
        header[7] = (self.rate / rate).max(1.0) as f32;
        header[8] = bits;
        header[9] = bits.exp2();
        header[10] = -(6.02 * bits + 1.76);
        if p[11] < 0.5 {
            header[13] = 0.0;
        }
        header[17] = if mode == 2.0 && header[16] * 2.5 > 0.7 {
            (((header[16] * 2.5 - 0.7) / 1.4).floor() + 1.0).min(99.0)
        } else {
            0.0
        };
        header[18] = mode;
        header[19] = BANDS as f32;
        header[20] = (rate * 0.5) as f32;
        header[21] = exp_map(p[6], 200.0, 20000.0) as f32;
        header[23] = f32::from(u8::from(header[0] > -70.0));
        let Ok(mut spectrum) = self.spectrum.lock() else {
            return 0;
        };
        let reset = self.reset.load(Ordering::Acquire);
        if spectrum.reset != reset {
            spectrum.time_mark = None;
            spectrum.valid = false;
            spectrum.thd = 0.0;
            spectrum.images = -120.0;
            spectrum.readback.fill([-120.0; BANDS]);
            spectrum.reset = reset;
        }
        if output.len() > HEADER {
            spectrum.update(&self.waves, self.rate, rate * 0.5);
        }
        header[11] = spectrum.thd;
        header[12] = spectrum.images;
        header[22] = f32::from(u8::from(spectrum.valid));
        let length = output.len().min(HEADER + 2 * BANDS);
        let head = length.min(HEADER);
        output[..head].copy_from_slice(&header[..head]);
        if length > HEADER {
            for (sample, &value) in output[HEADER..length]
                .iter_mut()
                .zip(spectrum.readback.iter().flatten())
            {
                *sample = value;
            }
        }
        length
    }
}

impl Spectrum {
    fn update(&mut self, wave: &LayerWaves, rate: f64, nyquist: f64) {
        let now = crate::observation::clock::meter_now();
        let elapsed = self
            .time_mark
            .map_or(0.0, |before| now.duration_since(before).as_secs_f64());
        if self.time_mark.is_some() && elapsed < 1.0 / 30.0 {
            return;
        }
        let Some(cursor) = wave.read_aligned(&mut self.time) else {
            return;
        };
        let size = self.fft.size;
        if cursor < size || (self.time_mark.is_some() && cursor == self.cursor) {
            return;
        }
        for (signal, output) in self.time.iter().zip(&mut self.power) {
            self.fft.forward(|index| signal[index], &mut self.bins);
            for (power, bin) in output.iter_mut().zip(&self.bins) {
                *power = f64::from(bin.power());
            }
        }
        let [input, output] = &self.power;
        let threshold = input[1..].iter().copied().fold(0.0, f64::max) * 0.1;
        let [mut strongest_in, mut strongest_out] = [0.0; 2];
        for (&input, &out) in input[1..]
            .iter()
            .zip(&output[1..])
            .filter(|&(input, _)| *input >= threshold)
        {
            strongest_in += input;
            strongest_out += out;
        }
        let gain = if strongest_in > 1e-20 {
            (strongest_out / strongest_in).clamp(1e-4, 1e4)
        } else {
            1.0
        };
        let hz = rate / size as f64;
        let reference = (size as f64 * 0.25).powi(2);
        let stale = self.time_mark.is_none() || elapsed > 1.2;
        let amount = if stale {
            1.0
        } else {
            1.0 - (-elapsed / 0.25).exp()
        };
        let [mut added, mut images, mut total_in, mut total_out] = [0.0; 4];
        for (index, (&input, &output)) in input.iter().zip(output).enumerate().skip(1) {
            let input = input * gain;
            let excess = (output - input).max(0.0);
            added += excess;
            total_in += input;
            total_out += output;
            if index as f64 * hz > nyquist {
                images += excess;
            }
        }
        for band in 0..BANDS {
            let edge = |index: usize| 20.0 * 1000.0_f64.powf(index as f64 / BANDS as f64);
            let (low, high) = (edge(band), edge(band + 1));
            let mut first = ((low / hz).ceil() as usize).max(1);
            let mut last = ((high / hz).ceil() as usize)
                .saturating_sub(1)
                .min(size / 2 - 1);
            if last < first {
                first = ((low * high).sqrt() / hz)
                    .round()
                    .clamp(1.0, (size / 2 - 1) as f64) as usize;
                last = first;
            }
            let energy = [
                input[first..=last].iter().sum::<f64>() * gain,
                output[first..=last].iter().sum::<f64>(),
            ];
            for (stream, current) in energy.into_iter().enumerate() {
                let previous = &mut self.averaged[stream][band];
                *previous += amount * (current - *previous);
                self.readback[stream][band] =
                    (10.0 * (*previous / reference).log10()).max(-120.0) as f32;
            }
        }
        let thd = if total_in > reference * 1e-9 {
            (added / total_in).sqrt() as f32
        } else {
            0.0
        };
        let img = if total_out > reference * 1e-9 && images > total_out * 1e-12 {
            (10.0 * (images / total_out).log10()).max(-120.0) as f32
        } else {
            -120.0
        };
        self.thd += amount as f32 * (thd - self.thd);
        self.images = if stale || self.images <= -119.0 || img <= -119.0 {
            img
        } else {
            self.images + amount as f32 * (img - self.images)
        };
        self.time_mark = Some(now);
        self.cursor = cursor;
        self.valid = total_in > reference * 1e-9 || total_out > reference * 1e-9;
    }
}
