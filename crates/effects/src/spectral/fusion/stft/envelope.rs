// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// FusionEnvelope.cpp at Nota ea4778c2.

use super::*;
use std::f32::consts::{FRAC_PI_2, PI};

const FLOOR: f32 = 1e-10;

impl Path {
    pub(super) fn compute_true_envelope(
        &mut self,
        mag: &[f32],
        rms: f32,
        detail: f32,
        f0_bins: f32,
        env: &mut [f32],
        log_env: &mut [f32],
    ) {
        let bins = self.bins;
        let (env, log_env) = (&mut env[..=bins], &mut log_env[..=bins]);
        if rms <= 1e-9 {
            env.fill(0.0);
            log_env.fill(-22.0);
            return;
        }
        if detail <= 0.005 {
            env.fill(rms);
            log_env.fill(rms.max(FLOOR).ln());
            return;
        }

        let win = 2 * bins;
        let floor = rms.contract_add(1e-4, FLOOR);
        let cep_log = &mut self.cep_log[..=bins];
        let cep_work = &mut self.cep_work[..=bins];
        let cep_env = &mut self.cep_env[..=bins];
        for (out, &value) in cep_log.iter_mut().zip(mag) {
            *out = value.max(floor).ln();
        }
        cep_log[0] = cep_log[1];
        cep_log[bins] = cep_log[bins - 1];
        cep_work.copy_from_slice(cep_log);

        // Cap cepstral order by F0 so high voices do not turn individual harmonics into formants.
        let tau_sec = 0.00025 * 26.0_f64.powf(f64::from(detail.clamp(0.0, 1.0)));
        let mut max_order = (bins / 2).max(2);
        if f0_bins > 2.5 {
            max_order = max_order.min((0.72 * bins as f32 / f0_bins).max(4.0) as usize);
        }
        let order = ((tau_sec * self.rate).round() as usize).clamp(2, max_order.max(2));
        let inv_n = 1.0 / win as f32;
        let taper = &mut self.cep_taper[..order];
        taper[0] = inv_n;
        for (q, weight) in taper.iter_mut().enumerate().skip(1) {
            *weight = 0.5 * (1.0 + (PI * q as f32 / order as f32).cos()) * inv_n;
        }
        let fft = &mut self.fft;
        let spec = &mut self.cep_spec[..bins];
        let time = &mut self.cep_time[..win];
        let mut smooth = |src: &[f32], dst: &mut [f32]| {
            smooth_cepstrum(fft, spec, time, src, dst, taper);
        };

        let active_log_floor = (rms * 0.02).max(floor).ln();
        let mut converged = false;
        for iter in 0..5 {
            smooth(cep_work, cep_env);
            let mut deficit: f32 = 0.0;
            for k in 0..=bins {
                let diff = cep_log[k] - cep_env[k];
                if cep_log[k] > active_log_floor {
                    deficit = deficit.max(diff);
                }
                cep_work[k] = if diff > 0.0 {
                    0.55_f32.contract_add(diff, cep_log[k])
                } else {
                    cep_env[k]
                };
            }
            if iter >= 2 && deficit < 0.23 {
                converged = true;
                break;
            }
        }
        if converged {
            log_env.copy_from_slice(cep_env);
        } else {
            for k in 0..=bins {
                cep_work[k] = cep_log[k].max(cep_env[k]);
            }
            smooth(cep_work, log_env);
        }

        for (value, log) in env.iter_mut().zip(log_env) {
            *log = log.clamp(-24.0, 12.0);
            *value = log.exp();
        }
    }

    pub(super) fn analyse(&mut self, frame: &mut Analysis, ctl: &Controls) {
        let bins = self.bins;
        std::mem::swap(&mut frame.prev_mag, &mut frame.mag);
        frame.mag[0] = 0.0;
        frame.mag[bins] = 0.0;
        frame.energy = 0.0;
        frame.l1_slope = 0.0;
        let mut l2_slope_sq = 0.0;

        const UNDO_HOP: [Complex; 4] = [
            Complex::new(1.0, 0.0),
            Complex::new(0.0, -1.0),
            Complex::new(-1.0, 0.0),
            Complex::new(0.0, 1.0),
        ];
        for k in 1..bins {
            let left = frame.bins[0][k];
            let right = frame.bins[1][k];
            let power = left.re.contract_add(left.re, left.im * left.im)
                + right.re.contract_add(right.re, right.im * right.im);
            let magnitude = power.sqrt();
            frame.mag[k] = magnitude;
            frame.energy += power;
            let w = self.window[k];
            frame.l1_slope += w * magnitude;
            l2_slope_sq += w * w * power;

            let cross = frame.bins[0][k] * frame.previous[0][k].conj()
                + frame.bins[1][k] * frame.previous[1][k].conj();
            let offset = (cross * UNDO_HOP[k % 4]).arg() / FRAC_PI_2;
            let mag_product = magnitude.contract_add(frame.prev_mag[k], FLOOR);
            let delta = offset - frame.prev_offset[k];
            let coherence = (cross.norm() / mag_product) / (3.5 * delta).contract_add(delta, 1.0);
            frame.prev_offset[k] = offset;
            frame.inst_freq[k] = k as f32 + offset;
            let tone = ((coherence - 0.22) / 0.48).clamp(0.0, 1.0);
            frame.tonality[k] = tone * tone * (-2.0_f32).contract_add(tone, 3.0);
        }
        frame.l2_slope = l2_slope_sq.sqrt();
        let rms = (frame.energy / bins.max(1) as f32).sqrt();

        self.compute_hpr_and_features(frame);
        match ctl.algorithm {
            Algorithm::Mosaic => return,
            Algorithm::Pulse => {
                self.compute_erb_features(frame, ctl.detail);
                apply_gamma_shape(bins, frame, rms, ctl.gamma);
                return;
            }
            Algorithm::Spectral
            | Algorithm::Weave
            | Algorithm::Harmonic
            | Algorithm::Resonate
            | Algorithm::Clear
            | Algorithm::Voice
            | Algorithm::Fracture
            | Algorithm::Transplant
            | Algorithm::Lattice => self.detect_partials(frame, ctl.algorithm != Algorithm::Clear),
            _ => frame.fundamental = 0.0,
        }

        let detail = match ctl.algorithm {
            Algorithm::Lattice => 0.65,
            Algorithm::Harmonic | Algorithm::Resonate | Algorithm::Voice => 0.62,
            _ => ctl.detail,
        };
        self.compute_true_envelope(
            &frame.mag,
            rms,
            detail,
            frame.fundamental,
            &mut frame.envelope,
            &mut frame.log_env,
        );
        apply_gamma_shape(bins, frame, rms, ctl.gamma);

        match ctl.algorithm {
            Algorithm::Lattice => {
                let max_order = if bins <= 256 { 14 } else { 20 };
                let order =
                    10 + ((max_order - 10) as f32 * ctl.detail.clamp(0.0, 1.0)).round() as i32;
                self.analyse_lpc(frame, order);
            }
            Algorithm::Fracture => self.compute_atom_features(frame, ctl.detail),
            _ => {}
        }
    }

    fn compute_erb_features(&self, frame: &mut Analysis, detail: f32) {
        let bins = self.bins;
        let last = (8 + (55.0 * detail.clamp(0.0, 1.0)).round() as usize).min(MAX_ERB_BANDS - 1);
        frame.prev_erb_env = frame.erb_env;
        let mut power = [0.0; MAX_ERB_BANDS];
        let mut weights = [0.0; MAX_ERB_BANDS];
        for k in 1..bins {
            let at = self.erb_position[k] * last as f32;
            let left = at as usize;
            let right = (left + 1).min(last);
            let t = at - left as f32;
            let energy = frame.mag[k] * frame.mag[k];
            power[left] += (1.0 - t) * energy;
            power[right] += t * energy;
            weights[left] += 1.0 - t;
            weights[right] += t;
        }
        let abs_floor = 0.0012 * (2.0 * bins as f32).sqrt();
        for b in 0..=last {
            let value = (power[b] / weights[b].max(FLOOR)).sqrt();
            frame.erb_env[b] = value;
            let gated_flux = if value > abs_floor {
                ((value - frame.prev_erb_env[b]) / (value + abs_floor)).max(0.0)
            } else {
                0.0
            };
            frame.erb_flux[b] = gated_flux.max(frame.erb_flux[b] * 0.45);
        }
        for k in 1..bins {
            let at = self.erb_position[k] * last as f32;
            let left = at as usize;
            let value = blend(
                frame.erb_env[left],
                frame.erb_env[(left + 1).min(last)],
                at - left as f32,
            );
            frame.envelope[k] = value;
            frame.log_env[k] = value.max(FLOOR).ln();
        }
        frame.envelope[0] = frame.envelope[1];
        frame.envelope[bins] = frame.envelope[bins - 1];
    }

    pub(super) fn compute_atom_features(&self, frame: &mut Analysis, detail: f32) {
        let bins = self.bins;
        let count = (8 + (88.0 * detail.clamp(0.0, 1.0)).round() as usize).min(MAX_ATOMS);
        frame.prev_atom_energy = frame.atom_energy;
        frame.atom_energy.fill(0.0);
        let mut counts: [f32; MAX_ATOMS] = [0.0; MAX_ATOMS];
        for k in 1..bins {
            let atom = ((self.erb_position[k] * count as f32) as usize).min(count - 1);
            frame.atom_energy[atom] += frame.mag[k] * frame.mag[k];
            counts[atom] += 1.0;
        }
        let abs_floor = 0.001 * (2.0 * bins as f32).sqrt();
        for (atom, &samples) in counts[..count].iter().enumerate() {
            let rms = (frame.atom_energy[atom] / samples.max(1.0)).sqrt();
            frame.atom_energy[atom] = rms;
            frame.atom_flux[atom] = if rms > abs_floor {
                ((rms - frame.prev_atom_energy[atom]) / (rms + abs_floor)).max(0.0)
            } else {
                0.0
            };
        }
    }

    pub(super) fn warp_formants(&mut self, semitones: f32, f0_ref: f32) {
        let bins = self.bins;
        let scale = (-semitones / 12.0).exp2();
        self.warped_mag[0] = 0.0;
        self.warped_mag[bins] = 0.0;
        let mut pre_energy = 0.0;
        for k in 1..bins {
            let power = self.hybrid[0][k].norm_sqr() + self.hybrid[1][k].norm_sqr();
            self.warped_mag[k] = power.sqrt();
            pre_energy += power;
        }
        if pre_energy <= 1e-12 {
            return;
        }
        let rms = (pre_energy / bins as f32).sqrt();
        let mag = std::mem::take(&mut self.warped_mag);
        let mut env = std::mem::take(&mut self.warped_env);
        let mut log = std::mem::take(&mut self.warped_log);
        self.compute_true_envelope(&mag, rms, 0.54, f0_ref, &mut env, &mut log);
        self.warped_mag = mag;
        self.warped_env = env;
        self.warped_log = log;

        let knee = 0.84 * (bins - 1) as f32;
        let max_source = (bins - 2) as f32;
        let log = &self.warped_log;
        let mut post_energy = 0.0;
        for k in 1..bins {
            let source = k as f32 * scale;
            let target = if source < max_source {
                let clamped = source.clamp(1.0, max_source);
                let i1 = clamped as usize;
                let i0 = i1.saturating_sub(1).max(1);
                let i2 = (i1 + 1).min(bins - 1);
                let i3 = (i1 + 2).min(bins - 1);
                let interp = catmull_rom(log[i0], log[i1], log[i2], log[i3], clamped - i1 as f32);
                if source > knee {
                    let t = smoothstep((source - knee) / (max_source - knee).max(1.0));
                    blend(interp, log[k] - 0.65, t)
                } else {
                    interp
                }
            } else {
                log[k] - 0.65
            };
            let gain = (target - log[k]).exp().clamp(0.05, 16.0);
            for channel in &mut self.hybrid {
                channel[k] *= gain;
            }
            post_energy += self.hybrid[0][k].norm_sqr() + self.hybrid[1][k].norm_sqr();
        }

        if post_energy > 1e-12 {
            let makeup = (pre_energy / post_energy).sqrt().clamp(0.55, 1.85);
            for channel in &mut self.hybrid {
                for value in &mut channel[1..bins] {
                    *value *= makeup;
                }
            }
        }
    }
}

fn smooth_cepstrum(
    fft: &mut PackedFft,
    spec: &mut [Complex],
    time: &mut [f32],
    src: &[f32],
    dst: &mut [f32],
    taper: &[f32],
) {
    let bins = spec.len();
    spec[0] = Complex::new(src[0], src[bins]);
    for k in 1..bins {
        spec[k] = Complex::new(src[k], 0.0);
    }
    fft.smooth_cepstrum(spec, time, taper);
    dst[0] = spec[0].re;
    dst[bins] = spec[0].im;
    for k in 1..bins {
        dst[k] = spec[k].re;
    }
}

fn apply_gamma_shape(bins: usize, frame: &mut Analysis, rms: f32, gamma: f32) {
    if rms <= 1e-9 {
        frame.gamma_env[..=bins].fill(0.0);
        return;
    }
    let exp_g = 1.45_f32.contract_add(gamma.clamp(0.0, 1.0), 0.25);
    let inv_rms = (rms + FLOOR).recip();
    let log_rms = (rms + FLOOR).ln();
    for k in 0..=bins {
        let norm = frame.envelope[k] * inv_rms;
        let presence = smoothstep((norm - 0.0006) / 0.004);
        let log_norm = (frame.log_env[k] - log_rms).max(-9.21034);
        let shaped = exp_g.contract_add(log_norm, log_rms).exp();
        frame.gamma_env[k] = blend(frame.envelope[k], shaped, presence);
    }
}

fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * (2.0 * y1
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cepstral_taper_preserves_full_fft_samples_at_odd_and_even_orders() {
        let mut fft = PackedFft::new(256);
        for size in [256, 512] {
            for order in [2, 3, 15, 16, 63, 64] {
                let inv_n = 1.0 / size as f32;
                let taper: Vec<_> = (0..order)
                    .map(|q| 0.5 * (1.0 + (PI * q as f32 / order as f32).cos()) * inv_n)
                    .collect();
                for silent in [false, true] {
                    let src: Vec<_> = (0..=size / 2)
                        .map(|k| {
                            if silent {
                                0.0
                            } else {
                                ((17 * k % 51) as f32 - 25.0) / 16.0
                            }
                        })
                        .collect();
                    let mut actual = vec![0.0; src.len()];
                    let mut spec = vec![Complex::default(); size / 2];
                    let mut time = vec![0.0; size];
                    smooth_cepstrum(&mut fft, &mut spec, &mut time, &src, &mut actual, &taper);

                    spec[0] = Complex::new(src[0], src[size / 2]);
                    for (out, &value) in spec[1..].iter_mut().zip(&src[1..]) {
                        *out = Complex::new(value, 0.0);
                    }
                    fft.inverse(&spec, &mut time);
                    time[0] *= inv_n;
                    for q in 1..order {
                        let weight = 0.5 * (1.0 + (PI * q as f32 / order as f32).cos()) * inv_n;
                        time[q] *= weight;
                        time[size - q] *= weight;
                    }
                    time[order..=size - order].fill(0.0);
                    fft.forward(&time, &mut spec);
                    assert_eq!(actual[0].to_bits(), spec[0].re.to_bits());
                    assert_eq!(actual[size / 2].to_bits(), spec[0].im.to_bits());
                    for (&got, expected) in actual[1..].iter().zip(&spec[1..]) {
                        assert_eq!(got.to_bits(), expected.re.to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn pitch_adaptive_envelope_and_warp_match_pinned_fusion() {
        const BINS: usize = 256;
        let mut path = Path::new(48_000.0, 2 * BINS);
        let mut frame = Analysis::new(BINS);
        let mag: [f32; BINS + 1] = std::array::from_fn(|i| {
            (0.006 + ((17 * i) % 51) as f32 / 55.0) * if i % 11 == 0 { 0.15 } else { 1.0 }
        });
        path.compute_true_envelope(
            &mag,
            0.4,
            0.72,
            43.0,
            &mut frame.envelope,
            &mut frame.log_env,
        );
        apply_gamma_shape(BINS, &mut frame, 0.4, 0.27);
        for (bin, env, gamma) in [
            (0, 0.551_192, 0.491_343),
            (83, 0.551_568, 0.491_557),
            (193, 0.548_246, 0.489_656),
            (256, 0.546_640, 0.488_736),
        ] {
            assert!((frame.envelope[bin] - env).abs() < 2e-5);
            assert!((frame.gamma_env[bin] - gamma).abs() < 2e-5);
        }

        for i in 0..BINS {
            path.hybrid[0][i] = Complex::new(mag[i], mag[BINS - i] * 0.75);
            path.hybrid[1][i] = Complex::new(mag[i] * 0.4, -mag[BINS - i] * 0.6);
        }
        let dc = [path.hybrid[0][0], path.hybrid[1][0]];
        path.warp_formants(-7.25, 18.0);
        assert_eq!([path.hybrid[0][0], path.hybrid[1][0]], dc);
        for (bin, real, imag) in [
            (7, 0.375_797, 0.005_367),
            (83, 0.744_086, 0.558_064),
            (193, 0.196_043, 0.002_800),
            (255, 0.003_733, 0.147_032),
        ] {
            assert!((path.hybrid[0][bin].re - real).abs() < 2e-5);
            assert!((path.hybrid[0][bin].im - imag).abs() < 2e-5);
        }
    }
}
