// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's EqFilterBank.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::{LN_2, PI, TAU};

// Nota divides the resonance by a rounded 1/sqrt(2).
#[expect(clippy::approx_constant)]
const BUTTERWORTH_Q: f64 = 0.707_106_78;

pub(crate) const ORDERS: [usize; 9] = [2, 4, 8, 1, 3, 6, 12, 16, 24];
pub(crate) const STAGES: usize = 12;

#[derive(Clone, Copy)]
pub(crate) struct Coefficients {
    b: [f64; 3],
    a: [f64; 2],
}

impl Default for Coefficients {
    fn default() -> Self {
        Self {
            b: [1.0, 0.0, 0.0],
            a: [0.0; 2],
        }
    }
}

impl Coefficients {
    pub(crate) const fn new(b: [f64; 3], a: [f64; 2]) -> Self {
        Self { b, a }
    }

    fn inverse(self) -> Self {
        Self::new(
            [
                1.0 / self.b[0],
                self.a[0] / self.b[0],
                self.a[1] / self.b[0],
            ],
            [self.b[1] / self.b[0], self.b[2] / self.b[0]],
        )
    }

    fn adjust(self, gain: f64) -> Self {
        Self::new(self.b.map(|value| value * gain), self.a)
    }

    fn magnitude_squared(self, cos: f64) -> f64 {
        let [b0, b1, b2] = self.b;
        let [a1, a2] = self.a;
        let cos_two = 2.0 * cos * cos - 1.0;
        let num =
            b0 * b0 + b1 * b1 + b2 * b2 + 2.0 * (b0 * b1 + b1 * b2) * cos + 2.0 * b0 * b2 * cos_two;
        let den = 1.0 + a1 * a1 + a2 * a2 + 2.0 * (a1 + a1 * a2) * cos + 2.0 * a2 * cos_two;
        num / den.max(1e-24)
    }

    pub(super) fn is_identity(self) -> bool {
        self.b[0] == 1.0 && self.b[1..].iter().chain(&self.a).all(|v| v.to_bits() == 0)
    }

    pub(crate) fn run(self, input: f64, history: &mut [f64; 2]) -> f64 {
        let output = self.b[0] * input + history[0];
        history[0] = self.b[1] * input - self.a[0] * output + history[1];
        history[1] = self.b[2] * input - self.a[1] * output;
        output
    }
}

pub(crate) fn magnitude_squared(coefficients: &[Coefficients], omega: f64) -> f64 {
    magnitude_squared_at(coefficients, omega.cos())
}

/// [`magnitude_squared`] from the cosine of the angular frequency.
pub(crate) fn magnitude_squared_at(coefficients: &[Coefficients], cosine: f64) -> f64 {
    coefficients
        .iter()
        .map(|coef| coef.magnitude_squared(cosine))
        .product()
}

fn omega(rate: f64, frequency: f64) -> f64 {
    (TAU * (frequency / rate).clamp(1.0e-5, 0.49)).max(1.0e-4)
}

fn denominator(omega: f64, q: f64) -> [f64; 2] {
    let inv_q = 0.5 / q.max(0.025);
    let e = (-inv_q * omega).exp();
    let d = if inv_q <= 1.0 {
        ((1.0 - inv_q * inv_q).sqrt() * omega).cos()
    } else {
        ((inv_q * inv_q - 1.0).sqrt() * omega).cosh()
    };
    [-2.0 * e * d, e * e]
}

fn powers([a1, a2]: [f64; 2]) -> [f64; 3] {
    [(1.0 + a1 + a2).powi(2), (1.0 - a1 + a2).powi(2), -4.0 * a2]
}

fn shape_weights(omega: f64) -> [f64; 3] {
    let s1 = (0.5 * omega).sin().powi(2);
    [1.0 - s1, s1, 4.0 * (1.0 - s1) * s1]
}

fn finalize(a: [f64; 2], b0: f64, b1: f64, b2: f64) -> Coefficients {
    let s0 = b0.max(1e-30).sqrt();
    let s1 = b1.max(1e-30).sqrt();
    let w = 0.5 * (s0 + s1);
    let d = 0.5 * (s0 - s1);
    let b2 = b2.max(-0.999_999 * w * w);
    let leading = 0.5 * (w + (w * w + b2).max(0.0).sqrt());
    Coefficients::new([leading, d, w - leading], a)
}

fn first_cut(omega: f64, high_pass: bool) -> Coefficients {
    let k = (0.5 * omega).tan();
    let a0 = 1.0 + k;
    let b = if high_pass {
        [1.0 / a0, -1.0 / a0, 0.0]
    } else {
        [k / a0, k / a0, 0.0]
    };
    Coefficients::new(b, [(k - 1.0) / a0, 0.0])
}

fn first_shelf(omega: f64, gain: f64) -> Coefficients {
    if gain.abs() < 1.0e-6 {
        return Coefficients::default();
    }
    let k = (0.5 * omega).tan();
    let g = 10.0_f64.powf(gain * 0.025);
    let a0 = 1.0 + k / g;
    Coefficients::new(
        [(1.0 + k * g) / a0, (k * g - 1.0) / a0, 0.0],
        [(k / g - 1.0) / a0, 0.0],
    )
}

fn low_pass(omega: f64, q: f64) -> Coefficients {
    let a = denominator(omega, q);
    let [a0, a1, a2] = powers(a);
    let resonant = ((q - 1.8) / 2.5).clamp(0.0, 1.0);
    let fit = omega.min(0.5 * PI + resonant * (omega - 0.5 * PI));
    let [s0, s1, s2] = shape_weights(fit);
    let s2 = s2.max(1e-18);
    let analog = |r: f64| 1.0 / ((1.0 - r * r).powi(2) + (r / q).powi(2));
    let b0 = a0;
    let b1 = a1 * analog(PI / omega);
    let b2 = (analog(fit / omega) * (a0 * s0 + a1 * s1 + a2 * s2) - b0 * s0 - b1 * s1) / s2;
    finalize(a, b0, b1, b2)
}

fn high_or_band_pass(omega: f64, q: f64, high_pass: bool) -> Coefficients {
    let a = denominator(omega, q);
    let [a0, a1, a2] = powers(a);
    let [s0, s1, s2] = shape_weights(omega);
    let at_center = (a0 * s0 + a1 * s1 + a2 * s2).max(1e-24).sqrt();
    let b0 = if high_pass {
        q * at_center / (4.0 * s1.max(1e-12))
    } else {
        at_center / (2.0 * omega.sin().max(1e-6))
    };
    let b = if high_pass {
        [b0, -2.0 * b0, b0]
    } else {
        [b0, 0.0, -b0]
    };
    Coefficients::new(b, a)
}

fn bell(omega: f64, gain: f64, q: f64) -> Coefficients {
    if gain.abs() < 1e-6 {
        return Coefficients::default();
    }
    let g = 10.0_f64.powf(gain.abs() * 0.05);
    let a = denominator(omega, q);
    let [a0, a1, a2] = powers(a);
    let [s0, s1, s2] = shape_weights(omega);
    let s2 = s2.max(1e-18);
    let u = PI / omega;
    let base = (1.0 - u * u).powi(2);
    let b0 = a0;
    let b1 = a1 * (base + (g * u / q).powi(2)) / (base + (u / q).powi(2)).max(1e-18);
    let b2 = (g * g * (a0 * s0 + a1 * s1 + a2 * s2) - b0 * s0 - b1 * s1) / s2;
    let output = finalize(a, b0, b1, b2);
    if gain < 0.0 { output.inverse() } else { output }
}

fn low_shelf(omega: f64, gain: f64, q: f64) -> Coefficients {
    if gain.abs() < 1e-6 {
        return Coefficients::default();
    }
    let q = q.clamp(0.1, 20.0);
    let g = 10.0_f64.powf(gain.abs() * 0.05);
    let g4 = g.powf(0.25);
    let wp = omega / g4;
    let a = denominator(wp, q);
    let [a0, a1, a2] = powers(a);
    let analog = |w: f64| {
        let rz = w / (omega * g4);
        let rp = w / wp;
        g * g * ((1.0 - rz * rz).powi(2) + (rz / q).powi(2))
            / ((1.0 - rp * rp).powi(2) + (rp / q).powi(2)).max(1e-24)
    };
    let [s0, s1, s2] = shape_weights(omega);
    let s2 = s2.max(1e-18);
    let b0 = a0 * g * g;
    let b1 = a1 * analog(PI);
    let b2 = (analog(omega) * (a0 * s0 + a1 * s1 + a2 * s2) - b0 * s0 - b1 * s1) / s2;
    let output = finalize(a, b0, b1, b2);
    if gain < 0.0 { output.inverse() } else { output }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Shape {
    LowCut,
    LowShelf,
    Bell,
    Notch,
    HighShelf,
    HighCut,
    BandPass,
    TiltShelf,
    FlatTilt,
    AllPass,
}

impl Shape {
    pub(crate) fn from_parameter(value: f32) -> Self {
        use Shape::*;
        [
            LowCut, LowShelf, Bell, Notch, HighShelf, HighCut, BandPass, TiltShelf, FlatTilt,
            AllPass,
        ][value.round() as usize]
    }

    pub(crate) fn uses_gain(self) -> bool {
        matches!(
            self,
            Self::LowShelf | Self::Bell | Self::HighShelf | Self::TiltShelf | Self::FlatTilt
        )
    }
}

pub(crate) fn build(
    output: &mut [Coefficients; STAGES],
    shape: Shape,
    slope: usize,
    rate: f64,
    frequency: f64,
    gain: f64,
    q: f64,
) -> usize {
    use Shape::*;
    let q = q.clamp(0.025, 40.0);
    let frequency = frequency.clamp(10.0, 0.49 * rate);
    let w = omega(rate, frequency);
    let order = ORDERS[slope];
    match shape {
        LowCut | HighCut | LowShelf | HighShelf | TiltShelf => {
            let cut = matches!(shape, LowCut | HighCut);
            let order = if cut { order } else { order.min(8) };
            let first = order & 1;
            let pairs = order / 2;
            let per_stage = gain / (pairs + first) as f64;
            let shelf = |q: f64, first: bool| {
                let g = if shape == LowShelf {
                    per_stage
                } else {
                    -per_stage
                };
                let coefficients = if first {
                    first_shelf(w, g)
                } else {
                    low_shelf(w, g, q)
                };
                match shape {
                    HighShelf => coefficients.adjust(10.0_f64.powf(per_stage * 0.05)),
                    TiltShelf => coefficients.adjust(10.0_f64.powf(per_stage * 0.025)),
                    _ => coefficients,
                }
            };
            if first != 0 {
                output[0] = if cut {
                    first_cut(w, shape == LowCut)
                } else {
                    shelf(q, true)
                };
            }
            for pair in 0..pairs {
                let butterworth =
                    0.5 / (PI * (2 * pair + 1 + first) as f64 / (2 * order) as f64).cos();
                let last = pair + 1 == pairs;
                let brick = slope == 8;
                let coefficient = if cut {
                    let mut q = if last {
                        butterworth * q / BUTTERWORTH_Q
                    } else {
                        butterworth
                    };
                    if brick {
                        q *= if last {
                            1.25
                        } else if pair + 2 == pairs {
                            1.15
                        } else {
                            1.0
                        };
                    }
                    let q = q.clamp(0.025, 40.0);
                    if shape == LowCut {
                        high_or_band_pass(w, q, true)
                    } else {
                        low_pass(w, q)
                    }
                } else {
                    let q = if pairs == 1 {
                        q
                    } else if last {
                        butterworth * q.max(0.1) / BUTTERWORTH_Q
                    } else {
                        butterworth
                    };
                    shelf(q.clamp(0.1, 20.0), false)
                };
                output[pair + first] = coefficient;
            }
            pairs + first
        }
        Bell => {
            let stages = if order <= 2 {
                1
            } else {
                (order / 2).clamp(2, 4)
            };
            if stages == 1 || gain.abs() < 1e-6 {
                output[0] = bell(w, gain, if slope == 3 { (q * 0.65).max(0.025) } else { q });
                return 1;
            }
            let spread = (0.5 / q.max(0.05)).asinh() / LN_2 * 0.45;
            let stage_q = (q * (stages as f64).sqrt()).clamp(0.025, 40.0);
            let mut stage_gain = gain / stages as f64;
            for iteration in 0..3 {
                for (stage, output) in output[..stages].iter_mut().enumerate() {
                    let position = stage as f64 / (stages - 1) as f64 * 2.0 - 1.0;
                    let stage_frequency =
                        (frequency * (position * spread).exp2()).clamp(10.0, 0.48 * rate);
                    *output = bell(omega(rate, stage_frequency), stage_gain, stage_q);
                }
                if iteration < 2 {
                    let db = 10.0 * magnitude_squared(&output[..stages], w).max(1e-24).log10();
                    if db.abs() > 1e-4 {
                        stage_gain *= gain / db;
                    }
                }
            }
            stages
        }
        FlatTilt => {
            let anchors = [25.0_f64, 100.0, 400.0, 1600.0, 6400.0, 20_000.0];
            for (coefficient, anchor) in output.iter_mut().zip(anchors) {
                *coefficient =
                    first_shelf(omega(rate, anchor.clamp(15.0, 0.48 * rate)), -gain / 6.0);
            }
            let magnitude = magnitude_squared(&output[..6], w).sqrt();
            if magnitude > 1e-12 {
                output[0] = output[0].adjust(1.0 / magnitude);
            }
            6
        }
        Notch | AllPass => {
            let (sin, cos) = w.sin_cos();
            let alpha = sin / (2.0 * q);
            let a0 = 1.0 + alpha;
            let b = if shape == Notch {
                [1.0, -2.0 * cos, 1.0]
            } else {
                [1.0 - alpha, -2.0 * cos, 1.0 + alpha]
            };
            output[0] = Coefficients::new(
                b.map(|value| value / a0),
                [-2.0 * cos / a0, (1.0 - alpha) / a0],
            );
            1
        }
        BandPass => {
            output[0] = high_or_band_pass(w, q, false);
            1
        }
    }
}
