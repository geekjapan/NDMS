// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Eq3.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::{
    DeviceState, EffectError, Frame, PrepareSpec, ProcessContext, Processor, eq::native_log2,
};
use std::f64::consts::{PI, SQRT_2};

const DEFAULTS: [f32; 12] = [
    0.8, 0.8, 0.8, 0.0, 0.0, 0.0, 0.4363, 0.4491, 0.0, 0.5, 1.0, 0.0,
];

pub(crate) fn prepare(
    _id: &str,
    state: &DeviceState<'_>,
    spec: PrepareSpec,
) -> Result<Box<dyn Processor>, EffectError> {
    state.reject_bytes()?;
    let mut params = state
        .parameters(DEFAULTS)?
        .map(|value| value.clamp(0.0, 1.0));
    if state.params.len() <= 10 {
        params[10] = 0.0;
    }
    let rate = f64::from(spec.sample_rate);
    Ok(Box::new(Eq3 {
        params,
        rate,
        smooth: (1.0 - (-1.0 / (0.005 * rate)).exp()) as f32,
        bands: None,
        sections: Default::default(),
        quiet_frames: 0,
    }))
}

#[derive(Clone, Copy, Default)]
struct Section {
    first: f64,
    second: f64,
}

#[derive(Clone, Copy)]
struct Coefficients {
    a1: f64,
    a2: f64,
    a3: f64,
    damping: f64,
}

impl Coefficients {
    fn new(rate: f64, frequency: f64, damping: f64) -> Self {
        let g = (PI * frequency / rate).tan();
        let a1 = 1.0 / (1.0 + g * (g + damping));
        Self {
            a1,
            a2: g * a1,
            a3: g * g * a1,
            damping,
        }
    }
}

impl Section {
    fn run(&mut self, input: f64, coef: Coefficients) -> [f64; 2] {
        let v3 = input - self.second;
        let v1 = coef.a1 * self.first + coef.a2 * v3;
        let low = self.second + coef.a2 * self.first + coef.a3 * v3;
        self.first = 2.0 * v1 - self.first;
        self.second = 2.0 * low - self.second;
        [low, input - coef.damping * v1 - low]
    }
}

fn cascade(mut input: f64, state: &mut [Section; 4], coeffs: &[Coefficients], pick: usize) -> f64 {
    for (section, coef) in state.iter_mut().zip(coeffs) {
        input = section.run(input, *coef)[pick];
    }
    input
}

struct Eq3 {
    params: [f32; 12],
    rate: f64,
    smooth: f32,
    bands: Option<[f32; 3]>,
    sections: [[[Section; 4]; 6]; 2],
    quiet_frames: usize,
}

impl Processor for Eq3 {
    fn reset(&mut self) {
        self.bands = None;
        self.sections = Default::default();
        self.quiet_frames = 0;
    }

    fn parameter_count(&self) -> u32 {
        DEFAULTS.len() as u32
    }

    fn set_parameter(&mut self, index: u32, value: f32) {
        let value = value.clamp(0.0, 1.0);
        if self.params[index as usize] != value {
            self.params[index as usize] = value;
            self.quiet_frames = 0;
        }
    }

    fn process(&mut self, frames: &mut [Frame], _context: ProcessContext<'_>) {
        let silent = frames.iter().flatten().all(|value| value.abs() <= 1.0e-5);
        if silent && self.quiet_frames > 16_384 {
            return;
        }
        let nyquist_limit = 20_000.0_f64.min(self.rate * 0.45);
        let high =
            (500.0 * f64::from((self.params[7] * native_log2(36.0)).exp2())).min(nyquist_limit);
        let low = (50.0 * f64::from((self.params[6] * native_log2(40.0)).exp2())).min(high * 0.98);
        let lr8 = self.params[8] >= 0.5;
        let damping = if lr8 {
            &[
                1.847_759_065,
                0.765_366_864_7,
                1.847_759_065,
                0.765_366_864_7,
            ][..]
        } else {
            &[SQRT_2; 2][..]
        };
        let coefficients = [low, high].map(|frequency| {
            std::array::from_fn::<Coefficients, 4, _>(|i| {
                Coefficients::new(self.rate, frequency, damping[i % damping.len()])
            })
        });
        let low_coeffs = &coefficients[0][..damping.len()];
        let high_coeffs = &coefficients[1][..damping.len()];
        let isolator = self.params[10] >= 0.5;
        let target = [0, 1, 2].map(|band| {
            let offset = if isolator { 24.0 } else { 15.0 };
            if self.params[band + 3] >= 0.5 {
                0.0
            } else {
                ((30.0 * self.params[band] - offset) * 0.166_096_4).exp2()
            }
        });
        let bands = self.bands.get_or_insert(target);
        let output_gain = f64::from(((self.params[9] - 0.5) * 48.0 * 0.166_096_4).exp2());
        let mut peak = 0.0_f32;
        for frame in frames.iter_mut() {
            for (gain, target) in bands.iter_mut().zip(target) {
                *gain += (target - *gain) * self.smooth;
            }
            for (channel, sample) in frame.iter_mut().enumerate() {
                let sections = &mut self.sections[channel];
                let low = cascade(f64::from(*sample), &mut sections[0], low_coeffs, 0);
                let rest = cascade(f64::from(*sample), &mut sections[1], low_coeffs, 1);
                let mid = cascade(rest, &mut sections[2], high_coeffs, 0);
                let high = cascade(rest, &mut sections[3], high_coeffs, 1);
                let low = cascade(low, &mut sections[4], high_coeffs, 0)
                    + cascade(low, &mut sections[5], high_coeffs, 1);
                *sample = (output_gain
                    * (f64::from(bands[0]) * low
                        + f64::from(bands[1]) * mid
                        + f64::from(bands[2]) * high)) as f32;
                peak = peak.max(sample.abs());
            }
        }
        self.quiet_frames = if silent && peak <= 1.0e-5 {
            self.quiet_frames.saturating_add(frames.len())
        } else {
            0
        };
    }
}
