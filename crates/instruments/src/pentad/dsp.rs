// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Band limiting, nonlinear mixer and OTA ladder from Pentad.{h,cpp} at ea4778c2.

pub(crate) fn hash32(mut value: u32) -> u32 {
    value ^= value >> 16;
    value = value.wrapping_mul(0x7feb352d);
    value ^= value >> 15;
    value = value.wrapping_mul(0x846ca68b);
    value ^ (value >> 16)
}

pub(crate) struct Rng(u32);

impl Rng {
    pub(crate) fn seeded(seed: u32) -> Self {
        Self(if seed == 0 { 0x9e3779b9 } else { seed })
    }

    pub(crate) fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    pub(crate) fn uniform(&mut self) -> f32 {
        (self.next() >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    pub(crate) fn bipolar(&mut self) -> f32 {
        self.uniform() * 2.0 - 1.0
    }
}

#[derive(Default)]
pub(crate) struct Residual {
    samples: [f32; 4],
    cursor: usize,
}

impl Residual {
    fn add(&mut self, taps: [f32; 4], gain: f32) {
        for (offset, tap) in taps.into_iter().enumerate() {
            self.samples[(self.cursor + 2 + offset) & 3] += gain * tap;
        }
    }

    pub(crate) fn band_limit_edge(&mut self, distance: f32, height: f32) {
        if height == 0.0 {
            return;
        }
        let d = distance.clamp(0.0, 0.99999);
        let d2 = d * d;
        let d3 = d2 * d;
        let d4 = d2 * d2;
        let e = d - 1.0;
        let e2 = e * e;
        let e3 = e2 * e;
        let e4 = e2 * e2;
        let o = 1.0 - d;
        let o2 = o * o;
        self.add(
            [
                d4 * (1.0 / 24.0),
                1.0 / 24.0 + (4.0 * e - 2.0 * e3 - 0.75 * e4 + 2.75) * (1.0 / 6.0),
                -(1.0 / 24.0 + (-4.0 * d + 2.0 * d3 - 0.75 * d4 + 2.75) * (1.0 / 6.0)),
                -(o2 * o2) * (1.0 / 24.0),
            ],
            height,
        );
    }

    pub(crate) fn band_limit_corner(&mut self, distance: f32, slope: f32) {
        let d = distance.clamp(0.0, 0.99999);
        self.add(
            [blamp(d - 2.0), blamp(d - 1.0), blamp(-d), blamp(-d - 1.0)],
            slope,
        );
    }

    pub(crate) fn tick(&mut self, sample: f32) -> f32 {
        self.samples[self.cursor] += sample;
        let oldest = (self.cursor + 2) & 3;
        self.cursor = (self.cursor + 1) & 3;
        std::mem::take(&mut self.samples[oldest])
    }
}

fn blamp(t: f32) -> f32 {
    if t <= -1.0 {
        let u = 2.0 + t;
        let u2 = u * u;
        return u2 * u2 * u * (1.0 / 120.0);
    }
    let t2 = t * t;
    let t4 = t2 * t2;
    let t5 = t4 * t;
    1.0 / 120.0
        + (t + 1.0) * (1.0 / 24.0)
        + (2.0 * t2 - 0.5 * t4 - 0.15 * t5 + 2.75 * t + 1.1) * (1.0 / 6.0)
}

#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub(crate) saw: f32,
    pub(crate) triangle: f32,
    pub(crate) pulse: f32,
}

pub(crate) struct Oscillator {
    pub(crate) phase: f64,
    pub(crate) high: bool,
    pub(crate) residual: Residual,
}

impl Oscillator {
    pub(crate) fn new(phase: f32) -> Self {
        Self {
            phase: phase.into(),
            high: true,
            residual: Residual::default(),
        }
    }

    pub(crate) fn wake(&mut self, offset: f32, duty: f32) {
        self.phase = (self.phase + f64::from(offset)).fract();
        self.high = self.phase < f64::from(duty);
        self.residual.samples = [0.0; 4];
    }

    pub(crate) fn advance(
        &mut self,
        step: f64,
        remaining: f32,
        inverse_step: f32,
        duty: f32,
        saw: f32,
        pulse: f32,
    ) -> Option<f32> {
        let previous = self.phase;
        let mut next = previous + step;
        let width = f64::from(duty);
        let mut wrap = None;
        if next >= 1.0 {
            next = next.fract();
            let distance = remaining + next as f32 * inverse_step;
            wrap = Some(distance);
            if self.high && previous < width {
                self.residual.band_limit_edge(
                    remaining + (1.0 - width + next) as f32 * inverse_step,
                    -2.0 * pulse,
                );
                self.high = false;
            }
            self.residual.band_limit_edge(distance, -2.0 * saw);
            if !self.high {
                self.residual.band_limit_edge(distance, 2.0 * pulse);
                self.high = true;
            }
            if next >= width {
                self.residual.band_limit_edge(
                    remaining + (next - width) as f32 * inverse_step,
                    -2.0 * pulse,
                );
                self.high = false;
            }
        } else {
            let high = next < width;
            if high != self.high {
                let distance = ((next - width).abs() as f32).min(step as f32);
                self.residual.band_limit_edge(
                    remaining + distance * inverse_step,
                    if high { 2.0 * pulse } else { -2.0 * pulse },
                );
                self.high = high;
            }
        }
        self.phase = next;
        wrap
    }

    pub(crate) fn tick(
        &mut self,
        step: f64,
        duty: f32,
        shape: Shape,
        sync: Option<f32>,
    ) -> (f32, Option<f32>) {
        let previous = self.phase;
        let duty = duty.clamp(0.0, 1.0);
        let smooth = |value: f32| {
            let value = value.clamp(0.0, 1.0);
            value * value * (3.0 - 2.0 * value)
        };
        let pulse = shape.pulse * smooth((duty - 0.02) / 0.03) * smooth((0.98 - duty) / 0.03);
        let inverse = (1.0 / step) as f32;
        let wrap = if let Some(distance) = sync {
            self.advance(
                step * f64::from(1.0 - distance),
                distance,
                inverse,
                duty,
                shape.saw,
                pulse,
            );
            self.residual
                .band_limit_edge(distance, -2.0 * self.phase as f32 * shape.saw);
            if !self.high && duty > 0.0 {
                self.residual.band_limit_edge(distance, 2.0 * pulse);
            }
            self.high = duty > 0.0;
            self.phase = 0.0;
            self.advance(
                step * f64::from(distance),
                0.0,
                inverse,
                duty,
                shape.saw,
                pulse,
            )
        } else {
            self.advance(step, 0.0, inverse, duty, shape.saw, pulse)
        };
        let phase = self.phase as f32;
        let mut sample = shape.saw * (2.0 * phase - 1.0);
        if shape.triangle != 0.0 {
            let slope = 8.0 * step as f32 * shape.triangle;
            if let Some(distance) = wrap {
                if previous < 0.5 {
                    self.residual
                        .band_limit_corner((0.5 + phase) * inverse, -slope);
                }
                self.residual.band_limit_corner(distance, slope);
                if phase >= 0.5 {
                    self.residual
                        .band_limit_corner((phase - 0.5) * inverse, -slope);
                }
            } else if previous < 0.5 && phase >= 0.5 {
                self.residual
                    .band_limit_corner((phase - 0.5) * inverse, -slope);
            }
            sample += shape.triangle
                * if phase < 0.5 {
                    4.0 * phase - 1.0
                } else {
                    3.0 - 4.0 * phase
                };
        }
        sample += pulse * ((if self.high { 1.0 } else { -1.0 }) - (2.0 * duty - 1.0));
        (self.residual.tick(sample), wrap)
    }
}

#[derive(Default)]
pub(super) struct Mixer {
    previous: f64,
    antiderivative: f64,
}

impl Mixer {
    pub(super) fn tick(&mut self, signal: f32) -> f32 {
        let sample = f64::from(signal) * 0.6;
        let squared = sample * sample;
        let integral = if sample.abs() >= 1.5 {
            sample.abs() - 0.5625
        } else {
            0.5 * squared - squared * squared / 27.0
        };
        let delta = sample - self.previous;
        let output = if delta.abs() > 1e-5 {
            (integral - self.antiderivative) / delta
        } else {
            let mid = 0.5 * (sample + self.previous);
            if mid.abs() >= 1.5 {
                mid.signum()
            } else {
                mid - (4.0 / 27.0) * mid * mid * mid
            }
        };
        self.previous = sample;
        self.antiderivative = integral;
        output as f32 * (1.0 / 0.6)
    }
}

pub(crate) fn prewarp(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.45);
    let squared = value * value;
    value * (15.0 - squared) / (15.0 - 6.0 * squared)
}

fn tanh_ratio(value: f32) -> f32 {
    if value.abs() >= 3.0 {
        return value.abs().recip();
    }
    let squared = value * value;
    (27.0 + squared) / (27.0 + 9.0 * squared)
}

#[derive(Default)]
pub(super) struct Ladder {
    state: [f32; 4],
    differences: [f32; 4],
    output: f32,
}

impl Ladder {
    pub(super) fn tick(&mut self, signal: f32, g: f32, resonance: f32) -> f32 {
        let [(g0, s0), (g1, s1), (g2, s2), (g3, s3)] = std::array::from_fn(|pole| {
            let a = g * tanh_ratio(0.35 * self.differences[pole]);
            let inverse = 1.0 / (1.0 + a);
            (a * inverse, self.state[pole] * inverse)
        });
        let total_g = g0 * g1 * g2 * g3;
        let total_s = g3 * (g2 * (g1 * s0 + s1) + s2) + s3;
        let feedback = resonance * tanh_ratio(2.0 * self.output);
        let terminal = (total_g * signal + total_s) / (1.0 + feedback * total_g);
        let input = signal - feedback * terminal;
        let y0 = g0 * input + s0;
        let y1 = g1 * y0 + s1;
        let y2 = g2 * y1 + s2;
        let y3 = g3 * y2 + s3;
        self.differences = [input - y0, y0 - y1, y1 - y2, y2 - y3];
        for (state, sample) in self.state.iter_mut().zip([y0, y1, y2, y3]) {
            let value = 2.0 * sample - *state;
            *state = clear_subnormal(value);
        }
        self.output = clear_subnormal(y3);
        self.output
    }

    pub(super) fn reset_if_nonfinite(&mut self) {
        if !self.state.iter().sum::<f32>().is_finite() {
            *self = Self::default();
        }
    }
}

fn clear_subnormal(value: f32) -> f32 {
    if value.abs() < f32::MIN_POSITIVE {
        0.0
    } else {
        value
    }
}

// Two polyphase all-pass cascades, matching Laurent de Soras' HIIR
// Downsampler2xTpl (WTFPL-2.0). Nota supplies the two coefficient sets.
pub(crate) const STEEP: [f32; 12] = [
    0.017_347_915,
    0.067_150_48,
    0.143_307_39,
    0.237_451_31,
    0.340_855_5,
    0.446_011_13,
    0.547_531_1,
    0.642_385_9,
    0.729_689_3,
    0.810_299_6,
    0.886_445_16,
    0.961_506_07,
];
pub(crate) const MID: [f32; 5] = [
    0.029_113_887,
    0.116_384_03,
    0.263_377_88,
    0.478_854_54,
    0.789_840_64,
];

#[derive(Clone, Copy)]
pub(crate) struct Decimator<const N: usize> {
    previous_input: [f32; N],
    previous_output: [f32; N],
}

impl<const N: usize> Default for Decimator<N> {
    fn default() -> Self {
        Self {
            previous_input: [0.0; N],
            previous_output: [0.0; N],
        }
    }
}

impl<const N: usize> Decimator<N> {
    pub(crate) fn tick(&mut self, first: f32, second: f32, coefficients: &[f32; N]) -> f32 {
        let mut phases = [second, first];
        for (index, coefficient) in coefficients.iter().enumerate() {
            let phase = &mut phases[index & 1];
            let value =
                (*phase - self.previous_output[index]) * coefficient + self.previous_input[index];
            self.previous_input[index] = *phase;
            self.previous_output[index] = clear_subnormal(value);
            *phase = self.previous_output[index];
        }
        0.5 * (phases[0] + phases[1])
    }
}
