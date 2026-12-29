// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Consort oscillators, saturator and ladder from Nota ea4778c2.

#[derive(Clone, Copy)]
pub(super) struct Noise(pub(super) u32);

impl Noise {
    pub(super) fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    pub(super) fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / 16_777_216.0
    }

    pub(super) fn bipolar(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

pub(super) fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

#[derive(Clone, Copy, Default)]
pub(super) struct Oscillator {
    pub(super) phase: f64,
    pub(super) high: bool,
    ring: [f32; 4],
    index: usize,
}

impl Oscillator {
    fn residual(&mut self, distance: f32, height: f32, slope: bool) {
        if height == 0.0 {
            return;
        }
        let d = distance.clamp(0.0, 0.99999);
        let taps = if slope {
            fn integral(t: f32) -> f32 {
                if t <= -1.0 {
                    let u = 2.0 + t;
                    return u.powi(5) / 120.0;
                }
                let t2 = t * t;
                let t4 = t2 * t2;
                1.0 / 120.0
                    + (t + 1.0) / 24.0
                    + (2.0 * t2 - 0.5 * t4 - 0.15 * t4 * t + 2.75 * t + 1.1) / 6.0
            }
            [
                integral(d - 2.0),
                integral(d - 1.0),
                integral(-d),
                integral(-d - 1.0),
            ]
        } else {
            let d2 = d * d;
            let e = d - 1.0;
            let e2 = e * e;
            [
                d2 * d2 / 24.0,
                1.0 / 24.0 + (4.0 * e - 2.0 * e2 * e - 0.75 * e2 * e2 + 2.75) / 6.0,
                -(1.0 / 24.0 + (-4.0 * d + 2.0 * d2 * d - 0.75 * d2 * d2 + 2.75) / 6.0),
                -(e2 * e2) / 24.0,
            ]
        };
        for (offset, tap) in taps.into_iter().enumerate() {
            self.ring[(self.index + 2 + offset) & 3] += height * tap;
        }
    }

    fn advance(
        &mut self,
        advance: f64,
        end: f32,
        step: f64,
        duty: f32,
        wave: usize,
        pulse: f32,
    ) -> f32 {
        let before = self.phase;
        let mut after = before + advance;
        let inv = (1.0 / step) as f32;
        let duty64 = f64::from(duty);
        let mut wrap = -1.0;
        if after >= 1.0 {
            after -= 1.0;
            wrap = end + after as f32 * inv;
            if self.high && before < duty64 {
                self.residual(
                    end + (1.0 - duty64 + after) as f32 * inv,
                    -2.0 * pulse,
                    false,
                );
                self.high = false;
            }
            if wave == 1 {
                self.residual(wrap, -2.0, false);
            }
            if !self.high {
                self.residual(wrap, 2.0 * pulse, false);
                self.high = true;
            }
            if after >= duty64 {
                self.residual(end + (after - duty64) as f32 * inv, -2.0 * pulse, false);
                self.high = false;
            }
        } else {
            let high = after < duty64;
            if high != self.high {
                let d = end + ((after - duty64).abs() as f32 * inv).min(advance as f32 * inv);
                self.residual(d, if high { 2.0 * pulse } else { -2.0 * pulse }, false);
                self.high = high;
            }
        }
        if wave == 0 {
            let slope = (8.0 * step) as f32;
            let p = after as f32;
            if wrap >= 0.0 {
                if before < 0.5 {
                    self.residual(end + (0.5 + p) * inv, -slope, true);
                }
                self.residual(wrap, slope, true);
            }
            if (wrap >= 0.0 || before < 0.5) && p >= 0.5 {
                self.residual(end + (p - 0.5) * inv, -slope, true);
            }
        }
        self.phase = after;
        wrap
    }

    pub(super) fn tick(&mut self, step: f64, wave: usize, duty: f32, sync: f32) -> (f32, f32) {
        let duty = if wave == 2 { 0.5 } else { duty };
        let smooth = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        let pulse = if wave >= 2 {
            smooth((duty - 0.02) / 0.03) * smooth((0.98 - duty) / 0.03)
        } else {
            0.0
        };
        let next_phase = self.phase + step;
        let wrap = if sync < 0.0 {
            if wave == 1 && next_phase < 1.0 {
                self.phase = next_phase;
                self.high = next_phase < f64::from(duty);
                -1.0
            } else {
                self.advance(step, 0.0, step, duty, wave, pulse)
            }
        } else {
            self.advance(
                step * (1.0 - f64::from(sync)),
                sync,
                step,
                duty,
                wave,
                pulse,
            );
            match wave {
                0 => {
                    self.residual(sync, -1.0 - triangle(self.phase), false);
                    if self.phase >= 0.5 {
                        self.residual(sync, (8.0 * step) as f32, true);
                    }
                }
                1 => self.residual(sync, -2.0 * self.phase as f32, false),
                _ if !self.high => self.residual(sync, 2.0 * pulse, false),
                _ => {}
            }
            self.phase = 0.0;
            self.high = true;
            self.advance(step * f64::from(sync), 0.0, step, duty, wave, pulse);
            -1.0
        };
        let sample = match wave {
            0 => triangle(self.phase),
            1 => 2.0 * self.phase as f32 - 1.0,
            _ => (if self.high { 1.0 } else { -1.0 }) * pulse - pulse * (2.0 * duty - 1.0),
        };
        self.ring[self.index] += sample;
        let out = std::mem::take(&mut self.ring[(self.index + 2) & 3]);
        self.index = (self.index + 1) & 3;
        (out, wrap)
    }
}

fn triangle(phase: f64) -> f32 {
    if phase < 0.5 {
        (4.0 * phase - 1.0) as f32
    } else {
        (3.0 - 4.0 * phase) as f32
    }
}

#[derive(Default)]
pub(super) struct Saturator([f64; 2]);

impl Saturator {
    pub(super) fn tick(&mut self, x: f64) -> f32 {
        let integral = if x.abs() >= 1.5 {
            x.abs() - 0.5625
        } else {
            let x2 = x * x;
            0.5 * x2 - x2 * x2 / 27.0
        };
        let dx = x - self.0[0];
        let value = if dx.abs() > 1e-5 {
            (integral - self.0[1]) / dx
        } else {
            let mid = 0.5 * (x + self.0[0]);
            if mid.abs() >= 1.5 {
                mid.signum()
            } else {
                mid - (4.0 / 27.0) * mid * mid * mid
            }
        };
        self.0 = [x, integral];
        value as f32
    }
}

fn tanh_ratio(v: f32) -> f32 {
    if v.abs() >= 3.0 {
        1.0 / v.abs()
    } else {
        let sq = v * v;
        (27.0 + sq) / (27.0 + 9.0 * sq)
    }
}

#[derive(Default)]
pub(super) struct Ladder {
    stage: [f32; 4],
    difference: [f32; 4],
    last: f32,
}

impl Ladder {
    #[inline]
    pub(super) fn tick(
        &mut self,
        sample: f32,
        gain: f32,
        resonance: f32,
        comp: bool,
        highpass: bool,
    ) -> f32 {
        let g = self.difference.map(|d| gain * tanh_ratio(0.3 * d));
        let inv = g.map(|g| 1.0 / (1.0 + g));
        let g: [f32; 4] = std::array::from_fn(|i| g[i] * inv[i]);
        let s: [f32; 4] = std::array::from_fn(|i| self.stage[i] * inv[i]);
        let g_total = g[0] * g[1] * g[2] * g[3];
        let s_total = g[3] * (g[2] * (g[1] * s[0] + s[1]) + s[2]) + s[3];
        let input = sample * (1.0 + f32::from(comp) * resonance);
        let feedback = resonance * tanh_ratio(2.2 * self.last);
        let estimated = (g_total * input + s_total) / (1.0 + feedback * g_total);
        let u = input - feedback * estimated;
        let mut last = u;
        for i in 0..4 {
            let value = g[i] * last + s[i];
            self.difference[i] = last - value;
            self.stage[i] = 2.0 * value - self.stage[i];
            last = value;
        }
        self.last = last;
        if !self.stage.iter().sum::<f32>().is_finite() {
            *self = Self::default();
            return 0.0;
        }
        if highpass {
            let a = u - self.difference[0];
            let b = a - self.difference[1];
            let c = b - self.difference[2];
            u - 4.0 * a + 6.0 * b - 4.0 * c + last
        } else {
            last
        }
    }
}

#[derive(Default)]
pub(super) struct Decimator {
    steep: [[f32; 2]; 14],
    mid: [[f32; 2]; 7],
}

const STEEP: [f32; 12] = [
    0.017347915,
    0.06715048,
    0.14330739,
    0.23745131,
    0.3408555,
    0.44601113,
    0.5475311,
    0.6423859,
    0.7296893,
    0.8102996,
    0.88644516,
    0.96150607,
];
const MID: [f32; 5] = [0.029113887, 0.11638403, 0.26337788, 0.47885454, 0.78984064];

impl Decimator {
    pub(super) fn tick(&mut self, frames: &[[f32; 2]]) -> [f32; 2] {
        match frames {
            [frame] => *frame,
            [first, second] => halfband(&mut self.steep, &STEEP, *first, *second),
            [a, b, c, d] => {
                let first = halfband(&mut self.mid, &MID, *a, *b);
                let second = halfband(&mut self.mid, &MID, *c, *d);
                halfband(&mut self.steep, &STEEP, first, second)
            }
            _ => unreachable!(),
        }
    }
}

fn halfband(
    memory: &mut [[f32; 2]],
    coefficients: &[f32],
    first: [f32; 2],
    second: [f32; 2],
) -> [f32; 2] {
    let mut samples = [second, first];
    for (i, &coefficient) in coefficients.iter().enumerate() {
        let sample = &mut samples[i & 1];
        let next = std::array::from_fn(|channel| {
            let value =
                (sample[channel] - memory[i + 2][channel]) * coefficient + memory[i][channel];
            // The native render runs with flush-to-zero enabled.
            if value.is_subnormal() { 0. } else { value }
        });
        memory[i] = *sample;
        *sample = next;
    }
    let branch = coefficients.len() & 1;
    memory[coefficients.len()] = samples[branch];
    memory[coefficients.len() + 1] = samples[branch ^ 1];
    std::array::from_fn(|ch| (samples[0][ch] + samples[1][ch]) * 0.5)
}

#[cfg(test)]
mod tests {
    use super::Oscillator;

    #[test]
    fn saw_renders_ramp_and_reports_wrap_despite_duty_changes() {
        let mut oscillator = Oscillator {
            phase: 0.125,
            ..Oscillator::default()
        };
        let samples = [0.02, 0.98, 0.02, 0.98, 0.02, 0.98, 0.02]
            .map(|duty| oscillator.tick(0.125, 1, duty, -1.0));

        assert_eq!(
            samples,
            [
                (0.0, -1.0),
                (0.0, -1.0),
                (-0.5, -1.0),
                (-0.25, -1.0),
                (0.0, -1.0),
                (0.25, -1.0),
                (0.5, 0.0),
            ]
        );
    }
}
