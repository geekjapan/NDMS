// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Adapted from FusionEnvelopeGlide.cpp at ea4778c2d0b1048340542d955fdaec28642636e7.

use super::*;

const FLOOR: f32 = 1e-10;
const GRID: usize = 64;

fn median5(mut a: f32, mut b: f32, mut c: f32, mut d: f32, mut e: f32) -> f32 {
    let order = |x: &mut f32, y: &mut f32| {
        let low = x.min(*y);
        *y = x.max(*y);
        *x = low;
    };
    order(&mut a, &mut b);
    order(&mut d, &mut e);
    order(&mut a, &mut c);
    order(&mut b, &mut c);
    order(&mut a, &mut d);
    order(&mut c, &mut d);
    order(&mut b, &mut e);
    order(&mut b, &mut c);
    order(&mut c, &mut d);
    c
}

impl Path {
    pub(super) fn compute_hpr_and_features(&mut self, frame: &mut Analysis) {
        let bins = self.bins;
        let bin_hz = (self.rate / self.window.len() as f64) as f32;
        frame.mag_hist[frame.hist_pos][..=bins].copy_from_slice(&frame.mag[..=bins]);
        frame.hist_pos = (frame.hist_pos + 1) % HPR_HISTORY;

        let mut flux = 0.0;
        let mut percussive_energy = 0.0;
        let mut high_energy = 0.0;
        let mut low_energy = 0.0;
        let mut centroid = 0.0;
        let mut magnitude = 0.0;
        let mut log_magnitude = 0.0;
        let mut flatness_count = 0;

        for k in 1..bins {
            let mag = frame.mag[k];
            let power = mag * mag;
            let hz = k as f32 * bin_hz;
            let [a, b, c, d, e] = frame.mag_hist.each_ref().map(|history| history[k]);
            let harmonic = median5(a, b, c, d, e);
            let broadband = median5(
                frame.mag[k.saturating_sub(2).max(1)],
                frame.mag[(k - 1).max(1)],
                mag,
                frame.mag[(k + 1).min(bins - 1)],
                frame.mag[(k + 2).min(bins - 1)],
            );
            let harmonic_power = harmonic * harmonic;
            let broadband_power = broadband * broadband;
            let denominator = harmonic_power + broadband_power + FLOOR;
            let harmonic_ratio = harmonic_power / denominator;
            let percussive_ratio = broadband_power / denominator;
            frame.tonality[k] = 0.65_f32
                .contract_add(
                    frame.tonality[k],
                    0.35 * harmonic_ratio * (-0.5_f32).contract_add(percussive_ratio, 1.0),
                )
                .clamp(0.0, 1.0);
            frame.percussive[k] = smoothstep((percussive_ratio - 0.52) / 0.34);

            let rise = mag - frame.prev_mag[k];
            if rise > 0.0 {
                flux = rise.contract_add(rise, flux);
            }
            percussive_energy = power.contract_add(frame.percussive[k], percussive_energy);
            if hz > 2200.0 {
                high_energy += power;
            } else {
                low_energy += power;
            }
            centroid = hz.contract_add(mag, centroid);
            magnitude += mag;
            if hz > 300.0 && hz < 9000.0 {
                log_magnitude += (mag + 1e-6).ln();
                flatness_count += 1;
            }
        }

        let norm_flux = flux / (frame.energy + 1e-6);
        let percussive_share = percussive_energy / (frame.energy + 1e-6);
        frame.transient_strength =
            smoothstep((0.85_f32.contract_add(norm_flux, percussive_share * 0.55) - 0.42) / 0.48);
        let high_ratio = high_energy / (high_energy + low_energy + FLOOR);
        let mean = magnitude / bins.max(1) as f32;
        let geometric_mean = if flatness_count > 0 {
            (log_magnitude / flatness_count as f32).exp()
        } else {
            0.0
        };
        let flatness = (geometric_mean / (mean + 1e-6)).clamp(0.0, 1.0);
        frame.unvoiced_score = smoothstep((high_ratio * 0.65 + flatness * 0.60 - 0.28) / 0.38);
        frame.centroid = if magnitude > 1e-7 {
            ((centroid / magnitude) / (0.5 * self.rate as f32)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        frame.brightness = high_ratio;
    }

    pub(super) fn compute_envelope_glide(
        &mut self,
        guide: &Analysis,
        carrier: &Analysis,
        guide_weight: f32,
        strength: f32,
    ) {
        let bins = self.bins;
        let guide_weight = guide_weight.clamp(0.0, 1.0);
        let floor = (guide.energy.max(carrier.energy) / bins as f32).sqrt() * 0.001 + FLOOR;

        if guide_weight >= 0.999 || guide_weight <= 0.001 {
            let input = if guide_weight >= 0.999 {
                &guide.gamma_env
            } else {
                &carrier.gamma_env
            };
            for (out, &bin) in self.glide_env[..=bins].iter_mut().zip(input) {
                *out = bin.max(floor);
            }
            return;
        }

        let carrier_weight = 1.0 - guide_weight;
        let mut count = [0.0; GRID];
        let mut guide_mass = [0.0; GRID];
        let mut carrier_mass = [0.0; GRID];
        for (k, &position) in self.erb_position.iter().enumerate().take(bins).skip(1) {
            let index = ((position * (GRID - 1) as f32 + 0.5) as usize).min(GRID - 1);
            guide_mass[index] += guide.gamma_env[k];
            carrier_mass[index] += carrier.gamma_env[k];
            count[index] += 1.0;
        }

        let mut guide_sum = 0.0;
        let mut carrier_sum = 0.0;
        for index in 0..GRID {
            let n = count[index];
            let scale = if n > 0.0 { 1.0 / n } else { 0.0 };
            let g = (guide_mass[index] * scale).max(floor);
            let c = (carrier_mass[index] * scale).max(floor);
            guide_mass[index] = g * g + 1e-12;
            carrier_mass[index] = c * c + 1e-12;
            guide_sum += guide_mass[index];
            carrier_sum += carrier_mass[index];
        }
        let guide_norm = 1.0 / guide_sum.max(FLOOR);
        let carrier_norm = 1.0 / carrier_sum.max(FLOOR);
        for (g, c) in guide_mass.iter_mut().zip(&mut carrier_mass) {
            *g *= guide_norm;
            *c *= carrier_norm;
        }

        // Move power between ordered bins so a formant travels instead of leaving two peaks.
        let mut mass = [0.0; GRID];
        let (mut from, mut to) = (0, 0);
        let (mut guide_left, mut carrier_left) = (guide_mass[0], carrier_mass[0]);
        while from < GRID && to < GRID {
            let moved = guide_left.min(carrier_left);
            let destination = (1.0 - carrier_weight) * from as f32 + carrier_weight * to as f32;
            let left = (destination as usize).min(GRID - 1);
            let right = (left + 1).min(GRID - 1);
            let fraction = destination - left as f32;
            mass[left] += moved * (1.0 - fraction);
            mass[right] += moved * fraction;
            guide_left -= moved;
            carrier_left -= moved;
            if guide_left <= 1e-9 {
                from += 1;
                if from < GRID {
                    guide_left = guide_mass[from];
                }
            }
            if carrier_left <= 1e-9 {
                to += 1;
                if to < GRID {
                    carrier_left = carrier_mass[to];
                }
            }
        }

        let target_power =
            guide_sum.max(FLOOR).powf(guide_weight) * carrier_sum.max(FLOOR).powf(carrier_weight);
        let glide = mass.map(|mass| (mass * target_power).max(0.0).sqrt().max(floor));
        let mut smooth = glide;
        for index in 1..GRID - 1 {
            smooth[index] = 0.18 * glide[index - 1] + 0.64 * glide[index] + 0.18 * glide[index + 1];
        }

        let amount = smoothstep(strength * 1.45);
        for (k, &position) in self.erb_position.iter().enumerate().take(bins).skip(1) {
            let pos = position * (GRID - 1) as f32;
            let left = (pos as usize).min(GRID - 1);
            let right = (left + 1).min(GRID - 1);
            let warped = blend(smooth[left], smooth[right], pos - left as f32);
            let direct = guide.gamma_env[k].max(floor).powf(guide_weight)
                * carrier.gamma_env[k].max(floor).powf(1.0 - guide_weight);
            self.glide_env[k] = blend(direct, warped, amount);
        }
        self.glide_env[0] = self.glide_env[1];
        self.glide_env[bins] = self.glide_env[bins - 1];
    }

    pub(super) fn apply_erb_loudness_match(
        &mut self,
        direction: usize,
        guide: &Analysis,
        carrier: &Analysis,
        morph: f32,
    ) {
        let [mut guide_energy, mut carrier_energy, mut output_energy] = [[0.0; LOUDNESS_BANDS]; 3];
        let bands = self
            .erb_position
            .iter()
            .take(self.bins)
            .enumerate()
            .skip(1)
            .map(|(k, position)| {
                (
                    k,
                    ((*position * LOUDNESS_BANDS as f32) as usize).min(LOUDNESS_BANDS - 1),
                )
            });
        for (k, band) in bands.clone() {
            guide_energy[band] += guide.mag[k] * guide.mag[k];
            carrier_energy[band] += carrier.mag[k] * carrier.mag[k];
            output_energy[band] += self.hybrid[0][k].norm_sqr() + self.hybrid[1][k].norm_sqr();
        }

        let guide_weight = directional_weight(morph);
        let hop_seconds = (self.hop as f64 / self.rate) as f32;
        let attack = (-hop_seconds / 0.015).exp();
        let release = (-hop_seconds / 0.065).exp();
        let floor = (guide.energy + carrier.energy) * 1e-6 + FLOOR;
        let gain = &mut self.erb_smooth_gain[direction];
        for (band, gain) in gain.iter_mut().enumerate() {
            let energy = guide_energy[band].max(floor).powf(guide_weight)
                * carrier_energy[band].max(floor).powf(1.0 - guide_weight);
            let raw = ((energy + floor) / (output_energy[band] + floor))
                .sqrt()
                .clamp(0.35, 2.8);
            let pole = if raw < *gain { attack } else { release };
            *gain = raw + pole * (*gain - raw);
        }

        for (k, band) in bands {
            self.hybrid[0][k] *= gain[band];
            self.hybrid[1][k] *= gain[band];
        }
    }

    pub(super) fn apply_transient_phase_reset(
        &mut self,
        guide: &Analysis,
        carrier: &Analysis,
        morph: f32,
        strength: f32,
    ) {
        let g = guide.transient_strength;
        let c = carrier.transient_strength;
        let peak = g.max(c) * strength.clamp(0.0, 1.0);
        if peak <= 0.12 {
            return;
        }
        let source = if g * (1.0 - morph) >= c * morph {
            guide
        } else {
            carrier
        };
        let lock = smoothstep((peak - 0.12) / 0.45) * 0.85;
        for (target, source_bins) in self.hybrid.iter_mut().zip(&source.bins) {
            for k in 1..self.bins {
                let amount = lock * source.percussive[k].max(0.35);
                let out_mag = target[k].norm();
                let source_mag = source_bins[k].norm();
                if out_mag > FLOOR && source_mag > FLOOR {
                    let aligned = (source_bins[k] / source_mag) * out_mag;
                    target[k] = target[k] * (1.0 - amount) + aligned * amount;
                }
            }
        }
    }
}
