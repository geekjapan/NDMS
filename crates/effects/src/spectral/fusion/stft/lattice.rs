// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Warped LPC analysis and lattice spectral transfer from Nota ea4778c2.

use std::f32::consts::PI as PI_F32;
use std::f64::consts::PI as PI_F64;

use super::*;

const MAX_PARCOR: f64 = 0.980;
const WARP_LAMBDA: f64 = 0.50;
const LPC_COEFFICIENTS: usize = MAX_LPC_ORDER + 2;
const POLYNOMIAL_COEFFICIENTS: usize = MAX_LPC_ORDER / 2 + 1;

fn warped_bin(bin: usize, bins: usize, lambda: f64) -> (usize, f32) {
    let w = PI_F64 * bin as f64 / bins as f64;
    let (sin, cos) = w.sin_cos();
    let warped = w + 2.0 * (lambda * sin).atan2(1.0 - lambda * cos);
    let index = (warped / PI_F64 * bins as f64).clamp(1.0, (bins - 2) as f64);
    let base = index as usize;
    (base, (index - base as f64) as f32)
}

fn eval_chebyshev(coefficients: &[f64], x: f64) -> f64 {
    let mut prev = coefficients[0];
    let mut current = 2.0 * x * prev + coefficients[1];
    for &coefficient in &coefficients[2..coefficients.len() - 1] {
        (prev, current) = (current, 2.0 * x * current - prev + coefficient);
    }
    x * current - prev + 0.5 * coefficients[coefficients.len() - 1]
}

fn roots(polynomial: &[f64], output: &mut [f64]) -> bool {
    const GRID: usize = 320;
    let step = (PI_F64 - 0.002) / GRID as f64;
    let mut count = 0;
    let mut w_prev = 0.001_f64;
    let mut v_prev = eval_chebyshev(polynomial, w_prev.cos());
    for point in 1..=GRID {
        let w_cur = 0.001 + point as f64 * step;
        let v_cur = eval_chebyshev(polynomial, w_cur.cos());
        if (v_prev >= 0.0 && v_cur <= 0.0) || (v_prev <= 0.0 && v_cur >= 0.0) {
            let (mut low, mut high, mut v_low) = (w_prev, w_cur, v_prev);
            for _ in 0..12 {
                let mid = 0.5 * (low + high);
                let v_mid = eval_chebyshev(polynomial, mid.cos());
                if (v_low >= 0.0 && v_mid >= 0.0) || (v_low <= 0.0 && v_mid <= 0.0) {
                    low = mid;
                    v_low = v_mid;
                } else {
                    high = mid;
                }
            }
            output[count] = 0.5 * (low + high);
            count += 1;
            if count == output.len() {
                return true;
            }
        }
        w_prev = w_cur;
        v_prev = v_cur;
    }
    false
}

fn uniform_lsf(output: &mut [f32]) {
    let denominator = (output.len() + 1) as f64;
    for (i, value) in output.iter_mut().enumerate() {
        *value = (PI_F64 * (i + 1) as f64 / denominator) as f32;
    }
}

fn lpc_to_lsf(lpc: &[f64], output: &mut [f32]) -> bool {
    let order = output.len();
    let half = order / 2;
    let (mut positive, mut negative) = (
        [0.0; POLYNOMIAL_COEFFICIENTS],
        [0.0; POLYNOMIAL_COEFFICIENTS],
    );
    positive[0] = 1.0;
    negative[0] = 1.0;
    for i in 1..=half {
        let high = lpc[order + 1 - i];
        positive[i] = (lpc[i] + high) - positive[i - 1];
        negative[i] = (lpc[i] - high) + negative[i - 1];
    }

    // Independent roots preserve close formant pairs that straddle the two polynomials.
    let (mut p_roots, mut q_roots) = ([0.0; MAX_LPC_ORDER / 2], [0.0; MAX_LPC_ORDER / 2]);
    if roots(&positive[..=half], &mut p_roots[..half])
        && roots(&negative[..=half], &mut q_roots[..half])
    {
        for (i, pair) in output.chunks_exact_mut(2).enumerate() {
            pair[0] = p_roots[i] as f32;
            pair[1] = q_roots[i] as f32;
        }
        for i in 1..order {
            if output[i] <= output[i - 1] + 1e-4 {
                output[i] = (PI_F32 - 0.002).min(output[i - 1] + 1e-4);
            }
        }
        true
    } else {
        uniform_lsf(output);
        false
    }
}

fn lsf_polynomial(lsf: impl Iterator<Item = f32>) -> [f64; LPC_COEFFICIENTS] {
    let mut polynomial = [0.0; LPC_COEFFICIENTS];
    polynomial[0] = 1.0;
    for (i, frequency) in lsf.enumerate() {
        let c = -2.0 * f64::from(frequency).cos();
        let mut next = [0.0; LPC_COEFFICIENTS];
        for (j, &coefficient) in polynomial[..=2 * i].iter().enumerate() {
            next[j] += coefficient;
            next[j + 1] += c * coefficient;
            next[j + 2] += coefficient;
        }
        polynomial = next;
    }
    polynomial
}

fn lsf_to_lpc(lsf: &[f32], output: &mut [f64]) {
    let p = lsf_polynomial(lsf.iter().copied().step_by(2));
    let q = lsf_polynomial(lsf.iter().skip(1).copied().step_by(2));
    output[0] = 1.0;
    for i in 1..=lsf.len() {
        let positive = p[i] + p[i - 1];
        let negative = q[i] - q[i - 1];
        output[i] = 0.5 * (positive + negative);
    }
}

fn adjust_lsf(lsf: &mut [f32], sharpen: f32) {
    if sharpen.abs() <= 0.01 {
        return;
    }
    let order = lsf.len();
    let mean_gap = PI_F32 / (order + 1) as f32;
    let mut adjusted = [0.0; MAX_LPC_ORDER];
    adjusted[..order].copy_from_slice(lsf);
    let scale = 1.0 - (if sharpen > 0.0 { 0.46 } else { 0.30 }) * sharpen;
    for (i, pair) in lsf.windows(2).enumerate() {
        let gap = pair[1] - pair[0];
        if gap < mean_gap * 1.1 {
            let mid = 0.5 * (pair[0] + pair[1]);
            let half = (0.5 * gap * scale).max(0.010);
            adjusted[i] = mid - half;
            adjusted[i + 1] = mid + half;
        }
    }
    adjusted[0] = adjusted[0].clamp(0.015, PI_F32 - 0.015 * order as f32);
    for i in 1..order {
        adjusted[i] =
            adjusted[i].clamp(adjusted[i - 1] + 0.012, PI_F32 - 0.015 * (order - i) as f32);
    }
    lsf.copy_from_slice(&adjusted[..order]);
}

impl Path {
    fn analyse_lpc_from_envelope(&mut self, envelope: &[f32], order: usize, lsf: &mut [f32]) {
        let bins = self.bins;
        let window = bins * 2;
        self.cep_spec[0] = Complex::new(envelope[0] * envelope[0], envelope[bins] * envelope[bins]);
        for k in 1..bins {
            let (base, fraction) = warped_bin(k, bins, -WARP_LAMBDA);
            let value = blend(envelope[base], envelope[base + 1], fraction);
            self.cep_spec[k] = Complex::new(value * value, 0.0);
        }
        self.fft
            .inverse(&self.cep_spec[..bins], &mut self.cep_time[..window]);

        let inverse_size = 1.0 / window as f64;
        let r0 = (f64::from(self.cep_time[0]) * inverse_size).max(0.0);
        if r0 <= 1e-14 {
            uniform_lsf(&mut lsf[..order]);
            return;
        }

        self.lpc_r[0] = r0 * 1.00005 + 1e-12;
        for lag in 1..=order {
            let x = lag as f64 / (0.60 * window as f64);
            self.lpc_r[lag] = f64::from(self.cep_time[lag]) * inverse_size * (-0.5 * x * x).exp();
        }
        let mut error = self.lpc_r[0];
        self.lpc_a[0] = 1.0;
        for p in 1..=order {
            let mut acc = self.lpc_r[p];
            for j in 1..p {
                acc += self.lpc_a[j] * self.lpc_r[p - j];
            }
            let reflection = (-acc / error.max(1e-14)).clamp(-MAX_PARCOR, MAX_PARCOR);
            for j in 1..p {
                self.lpc_tmp[j] = self.lpc_a[j] + reflection * self.lpc_a[p - j];
            }
            self.lpc_a[1..p].copy_from_slice(&self.lpc_tmp[1..p]);
            self.lpc_a[p] = reflection;
            error *= 1.0 - reflection * reflection;
            if error <= 1e-14 {
                self.lpc_a[(p + 1)..(order + 1)].fill(0.0);
                break;
            }
        }
        if !lpc_to_lsf(&self.lpc_a[..=order], &mut lsf[..order]) {
            self.lsf_fallback_count = self.lsf_fallback_count.saturating_add(1);
        }
    }

    fn lpc_response(&mut self, lsf: &[f32]) {
        let window = self.bins * 2;
        lsf_to_lpc(lsf, &mut self.lpc_a);
        self.cep_time[..window].fill(0.0);
        for (sample, &coefficient) in self.cep_time.iter_mut().zip(&self.lpc_a[..=lsf.len()]) {
            *sample = coefficient as f32;
        }
        self.fft.forward(
            &self.cep_time[..window],
            &mut self.lpc_resp_mix[..self.bins],
        );
    }

    pub(super) fn analyse_lpc(&mut self, frame: &mut Analysis, order: i32) {
        let order = (order & !1).clamp(8, MAX_LPC_ORDER as i32);
        frame.lpc_order = order;
        let order = order as usize;
        if frame.energy <= 1e-12 {
            uniform_lsf(&mut frame.lsf[..order]);
            frame.lpc_resp[..self.bins].fill(Complex::new(1.0, 0.0));
            return;
        }
        self.analyse_lpc_from_envelope(&frame.envelope, order, &mut frame.lsf);
        self.lpc_response(&frame.lsf[..order]);

        frame.lpc_resp[0] = Complex::new(1.0, 0.0);
        for k in 1..self.bins {
            let (base, fraction) = warped_bin(k, self.bins, WARP_LAMBDA);
            frame.lpc_resp[k] =
                self.lpc_resp_mix[base] * (1.0 - fraction) + self.lpc_resp_mix[base + 1] * fraction;
        }
    }

    pub(super) fn synthesize_lattice(
        &mut self,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let order =
            (carrier.lpc_order.min(guide.lpc_order) & !1).clamp(8, MAX_LPC_ORDER as i32) as usize;
        let morph = ctl.morph.clamp(0.0, 1.0);
        let gamma = ctl.gamma.clamp(0.0, 1.0);
        let carrier_weight = carrier_stage(morph);
        let guide_weight = envelope_guide_stage(morph);

        let mut mix_lsf = if guide_weight >= 0.999 {
            guide.lsf
        } else if guide_weight <= 0.001 {
            carrier.lsf
        } else {
            self.compute_envelope_glide(guide, carrier, guide_weight, 1.0);
            let mut lsf = [0.0; MAX_LPC_ORDER];
            let glide = std::mem::take(&mut self.glide_env);
            self.analyse_lpc_from_envelope(&glide, order, &mut lsf);
            self.glide_env = glide;
            lsf
        };
        let arch = (PI_F32 * morph).sin();
        adjust_lsf(&mut mix_lsf[..order], (0.5 - gamma) * 2.0 * arch);
        self.lpc_response(&mix_lsf[..order]);

        let mut carrier_energy = 0.0;
        let mut guide_energy = 0.0;
        for k in 1..self.bins {
            let (base, fraction) = warped_bin(k, self.bins, WARP_LAMBDA);
            let mixed =
                self.lpc_resp_mix[base] * (1.0 - fraction) + self.lpc_resp_mix[base + 1] * fraction;
            let mag = mixed.norm().max(1e-4);
            let inverse = mixed.conj() / (mag * mag);
            self.conv_spec_a[k] = inverse;
            let carrier_mag = 32.0_f32.min(carrier.lpc_resp[k].norm() * inverse.norm());
            let guide_mag = 32.0_f32.min(guide.lpc_resp[k].norm() * inverse.norm());
            carrier_energy += (carrier.bins[0][k].norm_sqr() + carrier.bins[1][k].norm_sqr())
                * (carrier_mag * carrier_mag);
            guide_energy += (guide.bins[0][k].norm_sqr() + guide.bins[1][k].norm_sqr())
                * (guide_mag * guide_mag);
        }

        let normalize = |input: f32, output: f32| {
            if output > 1e-12 {
                (input.sqrt() / output.sqrt()).clamp(0.1, 16.0)
            } else {
                1.0
            }
        };
        let carrier_gain = normalize(carrier.energy, carrier_energy) * carrier_weight;
        let guide_gain = normalize(guide.energy, guide_energy) * (1.0 - carrier_weight);
        let bin_hz = (self.rate / (self.bins * 2) as f64) as f32;
        let limit_transfer = |value: Complex| {
            let mag = value.norm();
            if mag > 32.0 {
                value * (32.0 / mag)
            } else {
                value
            }
        };
        for k in 1..self.bins {
            let inverse = self.conv_spec_a[k];
            let transfer_carrier = limit_transfer(carrier.lpc_resp[k] * inverse);
            let transfer_guide = limit_transfer(guide.lpc_resp[k] * inverse);
            let hz = k as f32 * bin_hz;
            let sibilant = guide.unvoiced_score
                * (1.0 - guide.tonality[k])
                * smoothstep((hz - 2400.0) / 2600.0)
                * arch
                * 0.55;
            for ch in 0..2 {
                self.hybrid[ch][k] = carrier.bins[ch][k] * (transfer_carrier * carrier_gain)
                    + guide.bins[ch][k]
                        * (transfer_guide * guide_gain + Complex::new(sibilant, 0.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separated_lattice_roots_round_trip() {
        for order in [8, 16, 32] {
            let mut lsf = [0.0; MAX_LPC_ORDER];
            uniform_lsf(&mut lsf[..order]);
            lsf[2] += 0.01;
            lsf[3] -= 0.01;
            let mut coefficients = [0.0; LPC_COEFFICIENTS];
            lsf_to_lpc(&lsf[..order], &mut coefficients);
            let mut restored = [0.0; MAX_LPC_ORDER];
            assert!(lpc_to_lsf(&coefficients, &mut restored[..order]));
            for (&a, &b) in lsf[..order].iter().zip(&restored) {
                assert!((a - b).abs() < 5e-6);
            }
        }
    }

    #[test]
    fn formant_sharpening_changes_separation_without_crossing() {
        let mut lsf = [0.0; 8];
        uniform_lsf(&mut lsf);
        lsf[2] = 1.15;
        lsf[3] = 1.23;
        let mut relaxed = lsf;
        adjust_lsf(&mut lsf, 1.0);
        adjust_lsf(&mut relaxed, -1.0);
        assert!(lsf[3] - lsf[2] < 0.08);
        assert!(relaxed[3] - relaxed[2] > 0.08);
        assert!(lsf.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(relaxed.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
