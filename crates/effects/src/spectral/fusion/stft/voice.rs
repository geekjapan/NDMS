// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from FusionVoiceConvolve.cpp at Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use super::*;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

const FLOOR: f32 = 1e-10;
const ONE: Complex = Complex::new(1.0, 0.0);

fn unit_phase(value: Complex) -> Complex {
    let magnitude = value.norm();
    if magnitude > FLOOR {
        value / magnitude
    } else {
        ONE
    }
}

fn wrap_phase(phase: f32) -> f32 {
    let phase = f64::from(phase);
    let period = f64::from(TAU);
    (phase - (phase / period).round_ties_even() * period) as f32
}

fn interpolate_phase(a: Complex, mag_a: f32, b: Complex, mag_b: f32, weight_b: f32) -> Complex {
    match (mag_a > FLOOR, mag_b > FLOOR) {
        (false, false) => ONE,
        (false, true) => b / mag_b,
        (true, false) => a / mag_a,
        (true, true) => {
            let u_a = a / mag_a;
            let u_b = b / mag_b;
            let relative = u_b * u_a.conj();
            let delta = if relative.re < -0.9995 && relative.im.abs() < 1e-3 {
                PI
            } else {
                relative.arg()
            };
            u_a * Complex::from_polar(1.0, delta * weight_b.clamp(0.0, 1.0))
        }
    }
}

impl Path {
    pub(super) fn synthesize_voice(
        &mut self,
        direction: usize,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let m = ctl.morph.clamp(0.0, 1.0);
        let pitch_follow = ctl.detail.clamp(0.0, 1.0);
        let breath = ctl.gamma.clamp(0.0, 1.0);
        let floor = carrier.energy.max(guide.energy).sqrt() * 0.0006 + FLOOR;
        for channel in &mut self.hybrid {
            channel[..self.bins].fill(Complex::default());
        }
        self.compute_envelope_glide(guide, carrier, directional_weight(m), 1.0);
        let arch = (PI * m).sin();
        let seed = self.sample.wrapping_add(direction as u64 * 31);
        let voiced = guide.fundamental > 1.8 && carrier.fundamental > 1.8;
        if voiced {
            let pitch_weight = blend(smoothstep(m / 0.25), m, pitch_follow);
            let max_bin = (self.bins - 3) as f32;
            let fundamental = (guide.fundamental
                * (carrier.fundamental / guide.fundamental).powf(pitch_weight))
            .clamp(1.5, max_bin * 0.4);
            let max_order = ((max_bin / fundamental) as usize).min(64);
            for order in 1..=max_order {
                let frequency = order as f32 * fundamental;
                if frequency >= max_bin {
                    break;
                }
                let bin = (frequency.round() as usize).clamp(1, self.bins - 1);
                let tonality = blend(guide.tonality[bin], carrier.tonality[bin], m);
                let aperiodic = ((1.0 - tonality) * (0.45 + 0.9 * breath)).clamp(0.0, 0.92);
                let amplitude = self.glide_env[bin] * (1.0 - aperiodic).max(0.05).sqrt();

                let phase = &mut self.synth_phase[direction][order];
                *phase = wrap_phase(*phase + FRAC_PI_2 * frequency);
                let phasor = Complex::from_polar(amplitude, *phase);
                let guide_stereo = [guide.bins[0][bin], guide.bins[1][bin]];
                let carrier_stereo = [carrier.bins[0][bin], carrier.bins[1][bin]];
                let guide_mag = guide_stereo.map(|value| value.norm());
                let carrier_mag = carrier_stereo.map(|value| value.norm());
                let stereo_weight: [f32; 2] = std::array::from_fn(|ch| {
                    blend(
                        guide_mag[ch] / (guide.mag[bin] + floor),
                        carrier_mag[ch] / (carrier.mag[bin] + floor),
                        m,
                    )
                });
                let guide_pair = guide_mag[0].min(guide_mag[1]);
                let carrier_pair = carrier_mag[0].min(carrier_mag[1]);
                let relative = |stereo: [Complex; 2], pair| {
                    if pair > floor {
                        unit_phase(stereo[1] * stereo[0].conj())
                    } else {
                        ONE
                    }
                };
                let guide_rel = relative(guide_stereo, guide_pair);
                let carrier_rel = relative(carrier_stereo, carrier_pair);
                let pair_weight = guide_pair * (1.0 - m) + carrier_pair * m;
                let right_direction = if pair_weight > floor {
                    let angle_g = guide_rel.arg();
                    let angle_c = carrier_rel.arg();
                    let weight = (carrier_pair * m) / pair_weight;
                    Complex::from_polar(1.0, angle_g + weight * wrap_phase(angle_c - angle_g))
                } else {
                    ONE
                };
                self.splat_window_kernel(0, frequency, phasor * stereo_weight[0]);
                self.splat_window_kernel(
                    1,
                    frequency,
                    phasor * (right_direction * stereo_weight[1]),
                );
            }

            let breath_gain = (0.20 + 0.95 * breath) * (0.35 + 0.65 * arch);
            for k in 1..self.bins {
                let aperiodic = 1.0 - blend(guide.tonality[k], carrier.tonality[k], m);
                if aperiodic <= 0.04 {
                    continue;
                }
                let amplitude = self.glide_env[k] * aperiodic * breath_gain * 0.55;
                for (ch, output) in self.hybrid.iter_mut().enumerate() {
                    let noise_dir = Complex::from_polar(1.0, deterministic_phase(seed, k, ch));
                    let source =
                        unit_phase(guide.bins[ch][k] * (1.0 - m) + carrier.bins[ch][k] * m);
                    output[k] += unit_phase(source * 0.45 + noise_dir * 0.55) * amplitude;
                }
            }
        } else {
            let phase_guide = 1.0 - smoothstep(m / 0.30);
            for k in 1..self.bins {
                let target = self.glide_env[k];
                let carrier_gain = (target / (carrier.envelope[k] + floor)).clamp(0.05, 10.0);
                let guide_gain = (target / (guide.envelope[k] + floor)).clamp(0.05, 10.0);
                let noise_mix =
                    (1.0 - guide.tonality[k].max(carrier.tonality[k])) * breath * arch * 0.55;
                for (ch, output) in self.hybrid.iter_mut().enumerate() {
                    let base = carrier.bins[ch][k] * (carrier_gain * (1.0 - phase_guide))
                        + guide.bins[ch][k] * (guide_gain * phase_guide);
                    let residual =
                        Complex::from_polar(target * 0.65, deterministic_phase(seed, k, ch));
                    output[k] = base * (1.0 - noise_mix) + residual * noise_mix;
                }
            }
        }
        self.apply_transient_phase_reset(guide, carrier, m, 0.7);
    }

    pub(super) fn synthesize_convolve(
        &mut self,
        direction: usize,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let win = self.window.len();
        let win2 = win * 2;
        let bins = self.bins;
        let bins2 = win2 / 2;
        let m = ctl.morph.clamp(0.0, 1.0);
        let smear = ctl.detail.clamp(0.0, 1.0);
        let tilt = ctl.gamma.clamp(0.0, 1.0);
        let arch = (PI * m).sin();
        let tilt_bias = (tilt - 0.5) * 0.55 * arch;
        let alpha = (1.0 - m - tilt_bias).clamp(0.0, 1.0);
        let beta = 1.0 - alpha;
        let smooth_half = (smear * 8.0).round() as usize;
        let inv_win = 1.0 / win as f32;
        let inv_win2 = 1.0 / win2 as f32;
        let floor = carrier.energy.max(guide.energy).sqrt() * 0.0005 + FLOOR;
        let floor_sq = floor * floor;
        let conv_wet = smoothstep(arch);

        let time_a = &mut self.time_scratch[..win2];
        let time_b = &mut self.time_scratch2[..win2];
        let spec_a = &mut self.conv_spec_a[..bins2];
        let spec_b = &mut self.conv_spec_b[..bins2];
        for (ch, hybrid) in self.hybrid.iter_mut().enumerate() {
            self.fft
                .inverse(&guide.bins[ch][..bins], &mut time_a[..win]);
            self.fft
                .inverse(&carrier.bins[ch][..bins], &mut time_b[..win]);
            for i in 0..win {
                time_a[i] *= inv_win;
                time_b[i] *= inv_win;
            }
            time_a[win..].fill(0.0);
            time_b[win..].fill(0.0);
            self.fft.forward(time_a, spec_a);
            self.fft.forward(time_b, spec_b);

            // The FFT has consumed the padded inputs. Reuse their storage for the magnitudes.
            for k in 1..bins2 {
                time_a[k] = spec_a[k].norm();
                time_b[k] = spec_b[k].norm();
            }
            spec_a[0] = Complex::default();
            for k in 1..bins2 {
                let mut mag_g = time_a[k];
                let mut mag_c = time_b[k];
                if smooth_half > 0 {
                    let lo = k.saturating_sub(smooth_half).max(1);
                    let hi = (k + smooth_half).min(bins2 - 1);
                    let sum_g: f32 = time_a[lo..=hi].iter().sum();
                    let sum_c: f32 = time_b[lo..=hi].iter().sum();
                    let inv_count = 1.0 / (hi - lo + 1) as f32;
                    mag_g = blend(mag_g, sum_g * inv_count, smear * 0.85);
                    mag_c = blend(mag_c, sum_c * inv_count, smear * 0.85);
                }
                let product = spec_a[k] * spec_b[k];
                let product_mag = product.norm();
                let presence = product_mag / (product_mag + floor_sq);
                let mag = mag_g.max(FLOOR).powf(alpha) * mag_c.max(FLOOR).powf(beta) * presence;
                let phase = if product_mag > FLOOR {
                    product / product_mag
                } else {
                    ONE
                };
                // A quarter of the doubled FFT is half the current window.
                spec_a[k] = phase * Complex::from_polar(mag, FRAC_PI_2 * k as f32);
            }
            self.fft.inverse(spec_a, time_a);
            for sample in &mut time_a[..win] {
                *sample *= inv_win2;
            }
            self.fft.forward(&time_a[..win], &mut hybrid[..bins]);
            hybrid[0] = Complex::default();
            let end_bins = if m < 0.5 {
                &guide.bins[ch]
            } else {
                &carrier.bins[ch]
            };
            for k in 1..bins {
                if !hybrid[k].re.is_finite() || !hybrid[k].im.is_finite() {
                    hybrid[k] = Complex::default();
                }
                hybrid[k] = hybrid[k] * conv_wet + end_bins[k] * (1.0 - conv_wet);
            }
        }
        let level = guide.energy.sqrt();
        let hop_sec = (self.hop as f64 / self.rate) as f32;
        let pole = (-hop_sec / 0.160).exp();
        let envelope = &mut self.convolve_env[direction];
        *envelope = if *envelope <= 1e-8 {
            level
        } else {
            level + pole * (*envelope - level)
        };
        let ratio = (level + floor) / (*envelope + floor);
        self.convolve_dyn_gain[direction] = ratio.powf(0.85 * arch).clamp(0.25, 3.0);
    }

    pub(super) fn synthesize_transplant(
        &mut self,
        direction: usize,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let m = ctl.morph.clamp(0.0, 1.0);
        let smear = ctl.detail.clamp(0.0, 1.0) * smoothstep(m.min(1.0 - m) / 0.10);
        let floor = carrier.energy.max(guide.energy).sqrt() * 0.0005 + FLOOR;
        let carrier_weight = carrier_stage(m);
        let guide_env_weight = envelope_guide_stage(m);
        let guide_phase_weight = 1.0 - carrier_weight;
        let share_weight = smoothstep(m);

        for k in 1..self.bins {
            let raw_g = guide.mag[k].max(floor);
            let raw_c = carrier.mag[k].max(floor);
            let env_g = guide.gamma_env[k].max(floor);
            let env_c = carrier.gamma_env[k].max(floor);
            let mag_g = blend(raw_g.ln(), env_g.ln(), smear).exp();
            let mag_c = blend(raw_c.ln(), env_c.ln(), smear).exp();
            let target = mag_g.powf(guide_env_weight) * mag_c.powf(1.0 - guide_env_weight);

            for (ch, output) in self.hybrid.iter_mut().enumerate() {
                let g = guide.bins[ch][k];
                let c = carrier.bins[ch][k];
                let mag_g = g.norm();
                let mag_c = c.norm();
                let share = blend(
                    mag_g / (guide.mag[k] + floor),
                    mag_c / (carrier.mag[k] + floor),
                    share_weight,
                );
                output[k] =
                    interpolate_phase(c, mag_c, g, mag_g, guide_phase_weight) * (target * share);
            }
        }
        self.apply_blended_identity_phase_lock(guide, carrier, carrier_weight, direction);
        self.apply_transient_phase_reset(guide, carrier, m, 0.85);
    }

    pub(super) fn synthesize_fracture(
        &mut self,
        direction: usize,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let m = ctl.morph.clamp(0.0, 1.0);
        let detail = ctl.detail.clamp(0.0, 1.0);
        let gamma = ctl.gamma.clamp(0.0, 1.0);
        let atom_count = (8 + (88.0 * detail).round() as usize).min(MAX_ATOMS);
        let floor = carrier.energy.max(guide.energy).sqrt() * 0.0006 + FLOOR;
        let hop_sec = (self.hop as f64 / self.rate) as f32;
        let decay = (-hop_sec / (0.035 + 0.345 * (1.0 - gamma))).exp();
        let flux_threshold = 0.14 + 0.36 * gamma;
        let arch = (PI * m).sin();
        let guide_weight = directional_weight(m);

        let beat_pulse = self.beat_pulse_this_hop;
        if guide.transient_strength > 0.55 || beat_pulse {
            self.fracture_seed[direction] = (self
                .sample
                .wrapping_mul(2_654_435_761)
                .wrapping_add(direction as u64 * 1_013_904_223)
                >> 8) as u32
                | 1;
        }
        let seed = self.fracture_seed[direction];
        let hold = &mut self.freeze_hold[direction];
        let frozen = &mut self.phase_memory[direction];
        let freq = &mut self.freeze_freq[direction];
        let mut latched = [false; MAX_ATOMS];
        for (a, latch) in latched[..atom_count].iter_mut().enumerate() {
            let grid_hit = beat_pulse && ((a as u32).wrapping_add(seed) & 3 == 0);
            *latch =
                (guide.atom_flux[a] > flux_threshold || grid_hit) && carrier.atom_energy[a] > floor;
            if *latch {
                hold[a] = 1.0;
            } else {
                hold[a] *= decay;
            }
        }
        let phase_guide_base = 1.0 - smoothstep(m / 0.25);
        for k in 1..self.bins {
            let a = ((self.erb_position[k] * atom_count as f32) as usize).min(atom_count - 1);
            if latched[a] {
                for (ch, spectrum) in frozen.iter_mut().enumerate() {
                    let old_mag = spectrum[k].norm();
                    let new_mag = carrier.bins[ch][k].norm();
                    let blurred = if old_mag > floor {
                        0.30 * old_mag + 0.70 * new_mag
                    } else {
                        new_mag
                    };
                    spectrum[k] = unit_phase(carrier.bins[ch][k]) * blurred;
                }
                freq[k] = carrier.inst_freq[k];
            } else if hold[a] > 0.005 {
                let rotation = Complex::from_polar(1.0, FRAC_PI_2 * freq[k]);
                frozen[0][k] *= rotation;
                frozen[1][k] *= rotation;
            }
            let env_g = guide.gamma_env[k].max(floor);
            let env_c = carrier.gamma_env[k].max(floor);
            let target = env_g.powf(guide_weight) * env_c.powf(1.0 - guide_weight);

            let hash = ((a as u64 * 2_654_435_761 + u64::from(seed)) >> 24) as u32 & 3;
            let variation = match hash {
                0 => 1.0,
                1 => 0.75,
                _ => 0.35,
            };
            let freeze_mix = (hold[a] * arch * variation).clamp(0.0, 0.95);
            let punch_bias = if hash == 2 {
                (1.0 - m) * 0.65 * arch
            } else {
                0.0
            };
            let punch = (phase_guide_base
                + punch_bias
                + smoothstep((guide.atom_flux[a] - 0.35) / 0.4) * (1.0 - m) * 0.50)
                .clamp(0.0, 1.0);
            let frozen_mag = (frozen[0][k].norm_sqr() + frozen[1][k].norm_sqr()).sqrt() + floor;
            let carrier_gain = (target / (carrier.envelope[k] + floor)).clamp(0.05, 12.0);
            let freeze_gain = (target / frozen_mag).clamp(0.05, 10.0);
            let guide_gain = (target / (guide.envelope[k] + floor)).clamp(0.05, 8.0);
            for (ch, output) in self.hybrid.iter_mut().enumerate() {
                let live = carrier.bins[ch][k] * carrier_gain;
                let held = frozen[ch][k] * freeze_gain;
                let shard = live * (1.0 - freeze_mix) + held * freeze_mix;
                output[k] = shard * (1.0 - punch) + guide.bins[ch][k] * (guide_gain * punch);
            }
        }
        self.apply_identity_phase_lock(carrier, direction);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opposite_phase_uses_deterministic_positive_arc() {
        let other = Complex::new(-1.0, 0.0);
        let mid = interpolate_phase(ONE, 1.0, other, 1.0, 0.5);
        assert!(mid.re.abs() < 1e-6);
        assert!((mid.im - 1.0).abs() < 1e-6);
        assert_eq!(
            interpolate_phase(Complex::default(), 0.0, other, 1.0, 0.5),
            other
        );
    }

    #[test]
    fn convolve_centers_the_linear_product_without_wraparound() {
        let win = 128;
        let mut path = Path::new(48_000.0, win);
        let mut impulse = |positions: [usize; 2]| {
            let mut frame = Analysis::new(win / 2);
            frame.energy = 1.0;
            for (channel, position) in frame.bins.iter_mut().zip(positions) {
                let mut samples = [0.0; 128];
                samples[position] = 1.0;
                path.fft.forward(&samples, channel);
            }
            frame
        };
        let guide = impulse([50, 95]);
        let carrier = impulse([60, 102]);
        let mut controls = Controls {
            algorithm: Algorithm::Convolve,
            morph: 0.5,
            direction: 0.0,
            detail: 0.0,
            gamma: 0.5,
            crest: 0.5,
            bleed: 0.0,
            bleed_release_ms: 0.0,
            ring: 0.0,
            formant_on: false,
            formant_semitones: 0.0,
            transport_playing: false,
            beat_pos: 0.0,
            samples_per_beat: 24_000.0,
        };
        path.synthesize_convolve(0, &carrier, &guide, &controls);

        let mut left = [0.0; 128];
        let mut right = [0.0; 128];
        path.fft.inverse(&path.hybrid[0], &mut left);
        path.fft.inverse(&path.hybrid[1], &mut right);
        let (index, peak) = left
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.abs().total_cmp(&b.abs()))
            .unwrap();
        assert_eq!(index, 50 + 60 - 64);
        assert!((*peak / win as f32 - (1.0 - 2.0 / win as f32)).abs() < 1e-5);
        assert!(right.iter().all(|value| value.abs() < win as f32 * 1e-5));

        controls.morph = 0.0;
        controls.detail = 1.0;
        controls.gamma = 0.9;
        path.synthesize_convolve(0, &carrier, &guide, &controls);
        assert_eq!(path.hybrid[0][1..], guide.bins[0][1..]);
        assert_eq!(path.hybrid[1][1..], guide.bins[1][1..]);
    }
}
