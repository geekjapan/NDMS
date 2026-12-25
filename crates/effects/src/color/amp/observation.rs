// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use rustfft::num_complex::Complex64;
use std::f64::consts::TAU;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use super::{Amp, Chain, MODELS, exp_map, shaper};
use crate::LayerWaves;

const HEADER: usize = 32;
const RESPONSE: usize = 96;

pub(super) struct Meter {
    peaks: [f32; 2],
    view: Arc<View>,
}

struct View {
    params: [AtomicU32; 24],
    live: [AtomicU32; 4],
    rate: f64,
}

impl Meter {
    pub(super) fn new(rate: f64, params: [f32; 24]) -> Self {
        let view = Arc::new(View {
            params: params.map(|value| AtomicU32::new(value.to_bits())),
            live: [0.0_f32, 0.0, 1.0, 1.0].map(|value| AtomicU32::new(value.to_bits())),
            rate,
        });
        Self {
            peaks: [0.0; 2],
            view,
        }
    }

    pub(super) fn set_parameter(&self, index: usize, value: f32) {
        self.view.params[index].store(value.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn reset(&mut self) {
        self.peaks = [0.0; 2];
        self.publish(1.0, 1.0);
    }

    pub(super) fn end(&mut self, frames: usize, peaks: [f32; 2], comp: f32, gate: f32) {
        let fall = (-(frames as f32) / (0.3 * self.view.rate as f32)).exp();
        for (held, peak) in self.peaks.iter_mut().zip(peaks) {
            *held = peak.max(*held * fall);
        }
        self.publish(comp, gate);
    }

    fn publish(&self, comp: f32, gate: f32) {
        for (slot, value) in self
            .view
            .live
            .iter()
            .zip([self.peaks[0], self.peaks[1], comp, gate])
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
        let [input, level, comp, gate] = self
            .live
            .each_ref()
            .map(|value| f32::from_bits(value.load(Ordering::Relaxed)));
        let p = self
            .params
            .each_ref()
            .map(|value| f32::from_bits(value.load(Ordering::Relaxed)));
        let model = &MODELS[p[0].round() as usize];
        let (curve, _, drive) = shaper(p, model);
        let test = if input > 0.004 { input.min(1.0) } else { 0.5 };
        let amplitudes = crate::color::harmonics::amplitudes::<256, 96>(curve, test);
        let base = amplitudes[0];
        let thd = if base > 1e-9 {
            amplitudes[1..7].iter().map(|h| h * h).sum::<f64>().sqrt() / base
        } else {
            0.0
        };
        let os = 1 << (p[13] * 3.0).round() as u32;
        let fs = self.rate * f64::from(os);
        let aliased = amplitudes
            .iter()
            .enumerate()
            .skip(1)
            .filter(|&(index, _)| {
                let hz = 2500.0 * (index + 1) as f64;
                let folded = hz % fs;
                hz > 0.5 * fs && folded.min(fs - folded) < 0.5 * self.rate
            })
            .map(|(_, h)| h * h)
            .sum::<f64>();
        let alias = if base > 1e-9 && aliased > 1e-30 {
            (10.0 * (aliased / (base * base)).log10()).max(-140.0) as f32
        } else {
            -140.0
        };

        let chain = Amp::coefficients(p, self.rate, model);
        let mut reference = p;
        reference[11] = 0.0;
        reference[15] = (5.0_f64.ln() / 30.0_f64.ln()) as f32;
        reference[16] = 0.0;
        let reference = Amp::coefficients(reference, self.rate, model);
        let mut flat = p;
        flat[2..6].fill(5.0);
        flat[21..23].fill(0.0);
        let flat = Amp::coefficients(flat, self.rate, model);
        let on = p[8] >= 0.5;
        let cab_loss = response(&chain, self.rate, 4000.0, true, on)
            - response(&reference, self.rate, 4000.0, true, on);
        let mut header = [
            input,
            level,
            0.0,
            self.rate as f32,
            thd as f32,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            test,
            if p[20] >= 0.5 && comp > 1e-6 {
                20.0 * comp.log10()
            } else {
                0.0
            },
            if p[12] > 0.001 { gate } else { 1.0 },
            alias,
            drive,
            p[0].round(),
            os as f32,
            cab_loss as f32,
            exp_map(p[14], 200.0, 2000.0) as f32,
            chain.lowpass as f32,
            chain.highpass as f32,
            if p[12] > 0.001 {
                -75.0 + p[12] * 55.0
            } else {
                -120.0
            },
            30.0,
            16000.0,
            RESPONSE as f32,
            exp_map(p[15], 1.0, 30.0) as f32,
            0.0,
            0.0,
            0.0,
            0.0,
        ];
        for (level, h) in header[5..12].iter_mut().zip(amplitudes) {
            *level = if h > 1e-9 && base > 1e-9 {
                (20.0 * (h / base).log10()).max(-120.0) as f32
            } else {
                -120.0
            };
        }
        let count = output.len().min(HEADER + 4 * RESPONSE);
        let first = count.min(HEADER);
        output[..first].copy_from_slice(&header[..first]);
        if count > HEADER {
            for (index, sample) in output[HEADER..count].iter_mut().enumerate() {
                let hz = 30.0
                    * (16000.0_f64 / 30.0).powf((index % RESPONSE) as f64 / (RESPONSE - 1) as f64);
                let (chain, cab) = [
                    (&chain, false),
                    (&flat, false),
                    (&chain, true),
                    (&reference, true),
                ][index / RESPONSE];
                *sample = response(chain, self.rate, hz, cab, on) as f32;
            }
        }
        count
    }
}

fn response(chain: &Chain, rate: f64, hz: f64, cab: bool, enabled: bool) -> f64 {
    let z = Complex64::from_polar(1.0, -TAU * hz.min(rate * 0.499) / rate);
    let z2 = z * z;
    let filters = if !cab {
        &chain.filters[..7]
    } else if enabled {
        &chain.filters[7..]
    } else {
        &chain.filters[14..]
    };
    filters
        .iter()
        .map(|coefficient| {
            let [b0, b1, b2, a1, a2] = coefficient.0.map(f64::from);
            let numerator = (b0 + b1 * z + b2 * z2).norm();
            let denominator = (1.0 + a1 * z + a2 * z2).norm().max(1e-12);
            20.0 * (numerator / denominator).max(1e-9).log10()
        })
        .sum()
}
