// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's FusionSpectralMorph.cpp at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

const FLOOR: f32 = 1e-10;

#[derive(Clone, Copy, Default)]
struct PhaseArc {
    start: Complex,
    delta: f32,
}

impl PhaseArc {
    fn new(a: Complex, mag_a: f32, b: Complex, mag_b: f32) -> Self {
        if mag_a <= FLOOR || mag_b <= FLOOR {
            let start = if mag_a > FLOOR {
                a / mag_a
            } else if mag_b > FLOOR {
                b / mag_b
            } else {
                Complex::new(1.0, 0.0)
            };
            return Self { start, delta: 0.0 };
        }
        let start = a / mag_a;
        let relative = (b / mag_b) * start.conj();
        // Pick the positive arc at the antipode so small bin changes cannot flip polarity.
        let delta = if relative.re < -0.9995 && relative.im.abs() < 1e-3 {
            PI
        } else {
            relative.arg()
        };
        Self { start, delta }
    }

    fn pair(a: Complex, mag_a: f32, b: Complex, mag_b: f32) -> [Self; 2] {
        if mag_a <= FLOOR || mag_b <= FLOOR {
            let phase = Self::new(a, mag_a, b, mag_b);
            return [phase; 2];
        }
        let a = a / mag_a;
        let b = b / mag_b;
        let relative = b * a.conj();
        // Reversing the arc conjugates its relative phase, except for the signed-zero tie.
        let deltas = if relative.re < -0.9995 && relative.im.abs() < 1e-3 {
            [PI; 2]
        } else if relative.im == 0.0 || !relative.re.is_finite() || !relative.im.is_finite() {
            [relative.arg(), (a * b.conj()).arg()]
        } else {
            let delta = relative.arg();
            [delta, -delta]
        };
        [
            Self {
                start: a,
                delta: deltas[0],
            },
            Self {
                start: b,
                delta: deltas[1],
            },
        ]
    }

    fn at(&self, weight: f32) -> Complex {
        self.start * Complex::from_polar(1.0, self.delta * weight.clamp(0.0, 1.0))
    }
}

fn interp_unit_phase(a: Complex, mag_a: f32, b: Complex, mag_b: f32, weight_b: f32) -> Complex {
    PhaseArc::new(a, mag_a, b, mag_b).at(weight_b)
}

fn bin_magnitude(bin: Complex) -> f32 {
    if !bin.re.is_finite() || !bin.im.is_finite() {
        return bin.norm();
    }
    // Squaring finite f32 components in f64 cannot overflow or underflow.
    let real = f64::from(bin.re);
    let imag = f64::from(bin.im);
    (real * real + imag * imag).sqrt() as f32
}

#[derive(Clone, Copy, Default)]
pub(super) struct ClearBin {
    shares: [f32; 2],
    phase: [PhaseArc; 2],
    stereo: PhaseArc,
}

impl ClearBin {
    fn pair(guide: &Analysis, carrier: &Analysis, k: usize, floor: f32, morph: f32) -> [Self; 2] {
        let g = [guide.bins[0][k], guide.bins[1][k]];
        let c = [carrier.bins[0][k], carrier.bins[1][k]];
        let gm = g.map(bin_magnitude);
        let cm = c.map(bin_magnitude);
        let stereo_phase = |[left, right]: [Complex; 2], [l, r]: [f32; 2]| {
            if l.min(r) > FLOOR {
                (right / r) * (left / l).conj()
            } else {
                Complex::new(1.0, 0.0)
            }
        };
        let [stereo, reverse_stereo] =
            PhaseArc::pair(stereo_phase(g, gm), 1.0, stereo_phase(c, cm), 1.0);
        let [left, reverse_left] = PhaseArc::pair(g[0], gm[0], c[0], cm[0]);
        let [right, reverse_right] = PhaseArc::pair(g[1], gm[1], c[1], cm[1]);
        let g_share = gm.map(|mag| mag / (guide.mag[k] + floor));
        let c_share = cm.map(|mag| mag / (carrier.mag[k] + floor));
        [
            Self {
                shares: std::array::from_fn(|ch| blend(g_share[ch], c_share[ch], morph)),
                phase: [left, right],
                stereo,
            },
            Self {
                shares: std::array::from_fn(|ch| blend(c_share[ch], g_share[ch], morph)),
                phase: [reverse_left, reverse_right],
                stereo: reverse_stereo,
            },
        ]
    }
}

impl Path {
    pub(super) fn synthesize_weave(
        &mut self,
        direction: usize,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let m = ctl.morph.clamp(0.0, 1.0);
        let carrier_level = carrier.energy.sqrt();
        let guide_level = guide.energy.sqrt();
        let floor = carrier_level.max(guide_level) * 0.0006 + FLOOR;
        let bin_hz = (self.rate / self.window.len() as f64) as f32;
        let carrier_stage = carrier_stage(m);
        let guide_stage = envelope_guide_stage(m);
        self.compute_envelope_glide(
            guide,
            carrier,
            guide_stage,
            (ctl.detail * 1.15).clamp(0.0, 1.0),
        );

        let guide_phase = 1.0 - carrier_stage;
        let broad_gain = (guide_level + FLOOR) / (carrier_level + FLOOR);
        let hop_seconds = (self.hop as f64 / self.rate) as f32;
        let voicing_pole = (-hop_seconds / 0.025).exp();
        self.unvoiced_smooth[direction] = guide.unvoiced_score
            + voicing_pole * (self.unvoiced_smooth[direction] - guide.unvoiced_score);
        let unvoiced = self.unvoiced_smooth[direction] * (PI * m).sin();

        for k in 1..self.bins {
            let target_env = self.glide_env[k];
            let fine_guide = guide.mag[k] / (guide.envelope[k] + floor);
            let fine_carrier = carrier.mag[k] / (carrier.envelope[k] + floor);
            let fine =
                fine_guide.max(0.08).powf(guide_phase) * fine_carrier.max(0.08).powf(carrier_stage);
            let carrier_gain = (target_env * fine / (carrier.mag[k] + floor))
                .clamp(0.02 * broad_gain, 16.0 * broad_gain);
            let guide_gain = (target_env * fine / (guide.mag[k] + floor)).clamp(0.02, 16.0);
            let hz = k as f32 * bin_hz;
            let sibilant =
                unvoiced * smoothstep((hz - 2200.0) / 2400.0) * (1.0 - 0.6 * guide.tonality[k]);
            let sibilant_gain =
                sibilant * (target_env / (guide.envelope[k] + floor)).clamp(0.0, 3.0);

            for ch in 0..2 {
                self.hybrid[ch][k] = carrier.bins[ch][k] * (carrier_gain * carrier_stage)
                    + guide.bins[ch][k] * (guide_gain * guide_phase + sibilant_gain);
            }
        }
        self.apply_identity_phase_lock(
            if carrier_stage < 0.5 { guide } else { carrier },
            direction,
        );
        self.apply_transient_phase_reset(guide, carrier, m, 0.8);
    }

    pub(super) fn synthesize_braid(
        &mut self,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let m = ctl.morph.clamp(0.0, 1.0);
        let detail = ctl.detail.clamp(0.0, 1.0);
        let carrier_level = carrier.energy.sqrt();
        let guide_level = guide.energy.sqrt();
        let floor = carrier_level.max(guide_level) * 0.0007 + FLOOR;
        let broad_gain = (guide_level + FLOOR) / (carrier_level + FLOOR);

        let clusters = 6.0 + 58.0 * detail;
        let arch = (PI * m).sin();
        let guide_exponent = directional_weight(m);
        let highpass = (34.0 * self.window.len() as f64 / self.rate) as f32;
        let grit = (1.0 - ctl.gamma.clamp(0.0, 1.0)) * 0.60 * arch;

        let mut product_energy = 0.0;
        for k in 1..self.bins {
            product_energy += self.product[0][k].norm_sqr() + self.product[1][k].norm_sqr();
        }
        let product_norm =
            (carrier.energy * guide.energy).max(FLOOR).sqrt() / (product_energy.sqrt() + FLOOR);
        let ring_drive = (0.75 + 0.95 * detail) * arch * product_norm.clamp(0.05, 8.0);
        let peak_ref = carrier_level.max(guide_level) * 0.45;
        let center_gain = 1.0 - 0.55 * arch;
        let base = smoothstep(m);

        for k in 1..self.bins {
            let cluster = (self.erb_position[k] * clusters) as i32;
            let guide_env = guide.gamma_env[k].max(floor);
            let carrier_env = carrier.gamma_env[k].max(floor);
            let env = guide_env.powf(guide_exponent) * carrier_env.powf(1.0 - guide_exponent);
            let skew = if cluster & 1 == 0 {
                -0.28 * arch
            } else {
                0.28 * arch
            };
            let carrier_weight = (base + skew).clamp(0.0, 1.0);
            let carrier_gain =
                (env / (carrier.envelope[k] + floor)).clamp(0.06 * broad_gain, 9.0 * broad_gain);
            let guide_gain = (env / (guide.envelope[k] + floor)).clamp(0.06, 6.0);
            let bin = k as f32;
            let sideband = ring_drive * (bin * bin / (bin * bin + highpass * highpass));

            for ch in 0..2 {
                let mut val = carrier.bins[ch][k] * (carrier_gain * carrier_weight * center_gain)
                    + guide.bins[ch][k] * (guide_gain * (1.0 - carrier_weight) * center_gain)
                    + self.product[ch][k] * sideband;
                if grit > 0.01 {
                    let reference = (env * 1.8).max(peak_ref) + floor;
                    val *= (1.0 + grit) / (1.0 + grit * val.norm() / reference);
                }
                self.hybrid[ch][k] = val;
            }
        }
    }

    pub(super) fn synthesize_pulse(
        &mut self,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let max_band =
            (8 + (55.0 * ctl.detail.clamp(0.0, 1.0)).round() as usize).min(MAX_ERB_BANDS - 1);
        let m = ctl.morph.clamp(0.0, 1.0);
        let carrier_level = carrier.energy.sqrt();
        let guide_level = guide.energy.sqrt();
        let floor = carrier_level.max(guide_level) * 0.0007 + FLOOR;
        let broad_gain = (guide_level + FLOOR) / (carrier_level + FLOOR);
        let guide_exponent = envelope_guide_stage(m);
        let base_guide_phase = 1.0 - carrier_stage(m);
        let arch = (PI * m).sin();

        for k in 1..self.bins {
            let band = ((self.erb_position[k] * max_band as f32 + 0.5) as usize).min(max_band);
            let guide_flux = guide.erb_flux[band];
            let carrier_flux = carrier.erb_flux[band];
            let guide_env = guide.gamma_env[k].max(floor);
            let carrier_env = carrier.gamma_env[k].max(floor);
            let flux_boost = 1.0 + 0.65 * guide_flux.max(carrier_flux) * arch;
            let target_env = guide_env.powf(guide_exponent)
                * carrier_env.powf(1.0 - guide_exponent)
                * flux_boost;
            let attack_phase = smoothstep((guide_flux - 0.28) / 0.36) * (1.0 - m) * 0.72;
            let guide_phase = base_guide_phase.max(attack_phase).clamp(0.0, 1.0);
            let carrier_gain = (target_env / (carrier.envelope[k] + floor))
                .clamp(0.06 * broad_gain, 9.0 * broad_gain);
            let guide_gain = (target_env / (guide.envelope[k] + floor)).clamp(0.05, 6.0);

            for ch in 0..2 {
                self.hybrid[ch][k] = carrier.bins[ch][k] * (carrier_gain * (1.0 - guide_phase))
                    + guide.bins[ch][k] * (guide_gain * guide_phase);
            }
        }
        self.apply_transient_phase_reset(guide, carrier, m, 0.9);
    }

    pub(super) fn synthesize_harmonic(
        &mut self,
        direction: usize,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let m = ctl.morph.clamp(0.0, 1.0);
        let hop = (self.hop as f64 / self.rate) as f32;
        let release = (-hop / (0.001 * ctl.bleed_release_ms.max(10.0))).exp();
        let mask_attack = (-hop / 0.010).exp();
        let mask_release = (-hop / 0.045).exp();
        let floor = (carrier.energy + guide.energy).sqrt() * 0.0005 + FLOOR;
        let guide_weight = directional_weight(m);
        let carrier_weight = 1.0 - guide_weight;

        self.warped_mag[0] = 0.0;
        self.warped_mag[self.bins] = 0.0;
        for k in 1..self.bins {
            self.warped_mag[k] = guide.mag[k] + carrier.mag[k];
        }
        self.warped_env[..self.bins].fill(guide_weight);
        let mut start = 1;
        for k in 2..self.bins {
            let valley = k + 1 == self.bins
                || (self.warped_mag[k] <= self.warped_mag[k - 1]
                    && self.warped_mag[k] < self.warped_mag[k + 1]);
            if !valley {
                continue;
            }
            let mut guide_energy = 0.0;
            let mut carrier_energy = 0.0;
            for b in start..=k {
                guide_energy += guide.mag[b] * guide.mag[b];
                carrier_energy += carrier.mag[b] * carrier.mag[b];
            }
            let g = guide_weight * guide_energy.sqrt() + floor;
            let c = carrier_weight * carrier_energy.sqrt() + floor;
            let ratio = (g / c).clamp(1e-3, 1e3);
            let cube = ratio * ratio * ratio;
            let sixth = cube * cube;
            self.warped_env[start..=k].fill(sixth / (sixth + 1.0));
            start = k + 1;
        }

        let mask = &mut self.harmonic_mask[direction];
        let bleed = &mut self.bleed_state[direction];
        let arch = (PI * m).sin();
        for k in 1..self.bins {
            let target = self.warped_env[k];
            let pole = if target > mask[k] {
                mask_attack
            } else {
                mask_release
            };
            mask[k] = target + pole * (mask[k] - target);
            let guide_mask = mask[k];
            let carrier_mask = 1.0 - guide_mask;
            let (loser, winner) = if guide_mask < 0.5 {
                (guide.mag[k], carrier.mag[k])
            } else {
                (carrier.mag[k], guide.mag[k])
            };
            let excess = (loser - winner * 0.45).max(0.0) / (loser + floor) * arch;
            bleed[k] = (bleed[k] * release).max(excess);
            let leak = ctl.bleed * bleed[k];
            let guide_mix = (guide_mask + if guide_mask < 0.5 { leak } else { 0.0 }).min(1.0);
            let carrier_mix = (carrier_mask + if guide_mask >= 0.5 { leak } else { 0.0 }).min(1.0);
            for ch in 0..2 {
                self.hybrid[ch][k] =
                    guide.bins[ch][k] * guide_mix + carrier.bins[ch][k] * carrier_mix;
            }
        }
    }

    pub(super) fn stage_clear_noise(&mut self, bins: std::ops::Range<usize>, hop_sample: u64) {
        for (direction, spectrum) in self.phase_memory.iter_mut().enumerate() {
            let seed = hop_sample.wrapping_add(direction as u64 * 17);
            for (ch, channel) in spectrum.iter_mut().enumerate() {
                for k in bins.clone() {
                    channel[k] = Complex::from_polar(1.0, deterministic_phase(seed, k, ch));
                }
            }
        }
    }

    // Analysis runs before the first piece. Phase locking, loudness matching,
    // inverse transforms and reverse synthesis run after the second piece.
    fn clear_split(&self) -> usize {
        self.bins * 3 / 4
    }

    pub(super) fn start_clear_hop(&mut self, carrier: &Analysis, guide: &Analysis, ctl: &Controls) {
        self.clear_bins(0, carrier, guide, ctl, 1..self.clear_split());
    }

    pub(super) fn synthesize_clear(
        &mut self,
        direction: usize,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let first = if direction == 0 {
            self.clear_split()
        } else {
            1
        };
        self.clear_bins(direction, carrier, guide, ctl, first..self.bins);
        let m = ctl.morph.clamp(0.0, 1.0);
        self.apply_blended_identity_phase_lock(guide, carrier, smoothstep(m), direction);
        self.apply_transient_phase_reset(guide, carrier, m, 0.8);
        self.apply_erb_loudness_match(direction, guide, carrier, m);
    }

    fn clear_bins(
        &mut self,
        direction: usize,
        carrier: &Analysis,
        guide: &Analysis,
        ctl: &Controls,
        bins: std::ops::Range<usize>,
    ) {
        let m = ctl.morph.clamp(0.0, 1.0);
        let carrier_level = carrier.energy.sqrt();
        let guide_level = guide.energy.sqrt();
        let floor = carrier_level.max(guide_level) * 0.0004 + FLOOR;
        let guide_exponent = directional_weight(m);
        let tone_exponent = 1.0 - m;
        if bins.start == 1 {
            self.compute_envelope_glide(guide, carrier, guide_exponent, ctl.detail.clamp(0.0, 1.0));
        }

        let phases = &mut self.synth_phase[direction];
        let arch = (PI * m).sin();
        let phase_carrier = smoothstep(m);
        let period = f64::from(TAU);
        for (k, phase_accumulator) in bins.clone().zip(&mut phases[bins]) {
            let target_env = self.glide_env[k];
            let tone = carrier.tonality[k].max(guide.tonality[k]);
            let geometric_mag = guide.mag[k].max(floor).powf(tone_exponent)
                * carrier.mag[k].max(floor).powf(1.0 - tone_exponent);
            let direct_env = guide.envelope[k].max(floor).powf(guide_exponent)
                * carrier.envelope[k].max(floor).powf(1.0 - guide_exponent)
                + floor;
            let magnitude = geometric_mag * (target_env / direct_env).clamp(0.15, 6.0);

            let inst_freq = blend(guide.inst_freq[k], carrier.inst_freq[k], phase_carrier);
            let phase = f64::from(FRAC_PI_2.contract_add(inst_freq, *phase_accumulator));
            *phase_accumulator = (phase - (phase / period).round_ties_even() * period) as f32;
            let unit = Complex::from_polar(1.0, *phase_accumulator);

            // Both directions use these same analysis frames for this hop.
            let bin = if direction == 0 {
                let [forward, reverse] = ClearBin::pair(guide, carrier, k, floor, m);
                self.clear_reverse[k] = reverse;
                forward
            } else {
                self.clear_reverse[k]
            };
            let phase_bases = [unit, unit * bin.stereo.at(phase_carrier)];

            for (ch, phase_base) in phase_bases.into_iter().enumerate() {
                let stereo_share = bin.shares[ch];
                let source_phase = bin.phase[ch];
                let reference = source_phase.at(phase_carrier);
                let tonal = interp_unit_phase(reference, 1.0, phase_base, 1.0, 0.35 * arch)
                    * (magnitude * stereo_share);

                let noise = self.phase_memory[direction][ch][k];
                let source_air = source_phase.at(m);
                let stochastic = interp_unit_phase(source_air, 1.0, noise, 1.0, 0.55 * arch)
                    * (target_env * stereo_share * 0.88);
                self.hybrid[ch][k] = tonal * tone + stochastic * (1.0 - tone);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_arcs_preserve_each_direction() {
        let cases = [
            (Complex::new(0.3, 0.4), Complex::new(-0.6, 0.8)),
            (Complex::new(0.7, -0.2), Complex::new(-0.4, -0.3)),
            (Complex::new(1.0, -0.0), Complex::new(1.0, 0.0)),
            (Complex::new(1.0, 0.0), Complex::new(-1.0, 1e-5)),
            (Complex::new(1e-14, 0.0), Complex::new(-0.8, 0.6)),
            (Complex::default(), Complex::default()),
        ];
        for (a, b) in cases {
            let mag_a = bin_magnitude(a);
            let mag_b = bin_magnitude(b);
            let pair = PhaseArc::pair(a, mag_a, b, mag_b);
            for (arc, reference) in pair.into_iter().zip([
                PhaseArc::new(a, mag_a, b, mag_b),
                PhaseArc::new(b, mag_b, a, mag_a),
            ]) {
                for weight in [0.0, 0.2, 0.5, 0.9, 1.0] {
                    let got = arc.at(weight);
                    let expected = reference.at(weight);
                    assert_eq!(got.re.to_bits(), expected.re.to_bits());
                    assert_eq!(got.im.to_bits(), expected.im.to_bits());
                }
            }
        }
    }

    #[test]
    fn phase_midpoint_handles_silence_and_antipodes() {
        let right = Complex::new(1.0, 0.0);
        let left = Complex::new(-1.0, 0.0);
        let silence = Complex::default();
        assert_eq!(interp_unit_phase(silence, 0.0, silence, 0.0, 0.5), right);
        assert_eq!(interp_unit_phase(silence, 0.0, left, 1.0, 0.5), left);
        for offset in [-1e-5, 0.0, 1e-5] {
            let opposed = Complex::new(-1.0, offset);
            let middle = interp_unit_phase(right, 1.0, opposed, opposed.norm(), 0.5);
            assert!(middle.re.abs() < 1e-6 && (middle.im - 1.0).abs() < 1e-6);
        }
    }
}
