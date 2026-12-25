// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::TAU;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, Ordering},
};

use super::{character, curve_for, exp_map};
use crate::{LayerWaves, observation::WaveWriter};

const HEADER: usize = 32;
const CURVE: usize = 48;
const HISTORY: usize = 1024;

pub(super) struct Meter {
    ages: usize,
    interval: usize,
    wave: WaveWriter<2>,
    view: Arc<View>,
    peaks: [f32; 2],
    clicks: u32,
}

struct View {
    params: [AtomicU32; 25],
    live: [AtomicU32; 7],
    rate: f64,
    wave: LayerWaves,
    samples: Mutex<[Vec<f32>; 2]>,
}

impl Meter {
    pub(super) fn new(rate: f64, params: [f32; 25]) -> Self {
        let wave = WaveWriter::new([HISTORY; 2]);
        let view = Arc::new(View {
            params: params.map(|value| AtomicU32::new(value.to_bits())),
            live: [0.0_f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0]
                .map(|value| AtomicU32::new(value.to_bits())),
            rate,
            wave: wave.readback(),
            samples: Mutex::new(std::array::from_fn(|_| vec![0.0; HISTORY])),
        });
        Self {
            ages: 0,
            interval: (0.004 * rate).round().max(1.0) as usize,
            wave,
            view,
            peaks: [0.0; 2],
            clicks: 0,
        }
    }

    pub(super) fn set_parameter(&self, index: usize, value: f32) {
        self.view.params[index].store(value.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn reset(&mut self) {
        self.ages = 0;
        self.peaks = [0.0; 2];
        self.clicks = 0;
        self.wave.reset();
        self.publish_live(0.0, 0.0, 1.0, 0.0);
    }

    pub(super) fn begin(&mut self) {
        self.wave.begin();
    }

    pub(super) fn sample(&mut self, phase: [f64; 2], depth: [f64; 2], increment: [f64; 2]) {
        self.ages += 1;
        if self.ages == self.interval {
            self.ages = 0;
            for index in 0..2 {
                let cents =
                    -1731.2 * depth[index] * TAU * increment[index] * (TAU * phase[index]).cos();
                self.wave.push(index, cents as f32);
            }
        }
    }

    pub(super) fn click(&mut self) {
        self.clicks = self.clicks.saturating_add(1);
    }

    pub(super) fn end(
        &mut self,
        frames: usize,
        peaks: [f32; 2],
        bpm: f32,
        delay: f32,
        comp: f32,
        phase: f32,
    ) {
        self.wave.end();
        let fall = (-(frames as f32) / (0.3 * self.view.rate as f32)).exp();
        for (held, peak) in self.peaks.iter_mut().zip(peaks) {
            *held = peak.max(*held * fall);
        }
        self.publish_live(bpm, delay, comp, phase);
    }

    fn publish_live(&self, bpm: f32, delay: f32, comp: f32, phase: f32) {
        let [input, output] = self.peaks;
        for (slot, value) in
            self.view
                .live
                .iter()
                .zip([input, output, bpm, delay, comp, phase, self.clicks as f32])
        {
            slot.store(value.to_bits(), Ordering::Relaxed);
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
            .map(|value| f32::from_bits(value.load(Ordering::Relaxed)));
        let [input, level, bpm, delay, comp, phase, clicks] = self
            .live
            .each_ref()
            .map(|value| f32::from_bits(value.load(Ordering::Relaxed)));
        let model = character(p[0], p[14]);
        let curve = curve_for(model, p[1], (p[22] * 2.0).round() as u8, p[23] >= 0.5);
        let wow = if p[18] >= 0.5 && bpm > 0.0 {
            f64::from(bpm) / 60.0 / [16.0, 8.0, 4.0, 2.0, 1.0, 0.5][(p[16] * 5.0).round() as usize]
        } else {
            exp_map(p[16], 0.1, 4.0)
        };
        let flutter = exp_map(p[17], 2.0, 20.0);
        let cents =
            |seconds: f64, hz: f64| (1200.0 * (1.0 + (seconds * hz * TAU).min(0.5)).log2()) as f32;
        let band = if model.lowpass > 0.0 {
            (model.lowpass * (1.0 - 0.55 * f64::from(p[7])))
                .max(1500.0)
                .min(self.rate * 0.45) as f32
        } else {
            0.0
        };
        let hiss = p[5] * model.hiss * (1.0 + p[7]) * 0.05 / 3.0_f32.sqrt();
        let hiss_db = if hiss > 1e-6 {
            20.0 * (hiss * 10.0_f32.powf((p[9] - 0.5) * 1.2) * p[8]).log10()
        } else {
            -120.0
        };

        let test = if input > 0.004 { input.min(1.0) } else { 0.5 };
        let samples = std::array::from_fn::<_, 128, _>(|index| {
            curve(test * (TAU * index as f64 / 128.0).sin() as f32)
        });
        let harmonics = std::array::from_fn::<_, 7, _>(|harmonic| {
            let [mut real, mut imag] = [0.0; 2];
            for (index, &sample) in samples.iter().enumerate() {
                let (sin, cos) = (TAU * ((harmonic + 1) * index) as f64 / 128.0).sin_cos();
                real += f64::from(sample) * cos;
                imag += f64::from(sample) * sin;
            }
            real.hypot(imag) / 64.0
        });
        let base = harmonics[0];
        let thd = if base > 1e-9 {
            harmonics[1..].iter().map(|h| h * h).sum::<f64>().sqrt() / base
        } else {
            0.0
        };
        let levels = harmonics.map(|h| {
            if base > 1e-9 && h > 1e-9 {
                (20.0 * (h / base).log10()).max(-120.0) as f32
            } else {
                -120.0
            }
        });
        let pos = curve(0.5);
        let asym = if pos.abs() > 1e-6 {
            ((pos + curve(-0.5)).abs() / pos.abs()).min(1.0)
        } else {
            0.0
        };
        let mut header = [
            input,
            level,
            0.0,
            self.rate as f32,
            bpm,
            delay,
            wow as f32,
            flutter as f32,
            cents(model.wow * f64::from(p[3]) * 0.004, wow),
            cents(
                model.flutter * f64::from(p[4]) * 0.0015 * (1.0 + 0.35 * f64::from(p[7])),
                flutter,
            ),
            band,
            hiss_db,
            thd as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            test,
            asym,
            if p[15] >= 0.5 && comp > 1e-6 {
                20.0 * comp.log10()
            } else {
                0.0
            },
            (p[0] * 5.0).round(),
            clicks,
            HISTORY as f32,
            4.0,
            phase,
            0.0,
            0.0,
            0.0,
            0.0,
        ];
        header[13..20].copy_from_slice(&levels);
        let count = output.len().min(HEADER + CURVE + 2 * HISTORY);
        for (index, sample) in output[..count].iter_mut().enumerate().take(HEADER + CURVE) {
            *sample = if index < HEADER {
                header[index]
            } else {
                curve((index - HEADER) as f32 / (CURVE - 1) as f32)
            };
        }
        if count <= HEADER + CURVE {
            return count;
        }
        let Ok(mut history) = self.samples.lock() else {
            return HEADER + CURVE;
        };
        if self.wave.read_aligned(&mut *history).is_none() {
            return HEADER + CURVE;
        }
        for (sample, &logged) in output[HEADER + CURVE..count]
            .iter_mut()
            .zip(history.iter().flatten())
        {
            *sample = logged;
        }
        count
    }
}
