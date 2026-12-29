// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FusionPartials.cpp at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use super::*;

const FLOOR: f32 = 1.0e-10;
const MIN_MASS: f32 = 1.0e-9;

fn sqrt_hann_kernel(distance: f32) -> f32 {
    let divisor = (-4.0 * distance).contract_add(distance, 1.0);
    if divisor.abs() < 1.0e-4 {
        PI * 0.25
    } else {
        (PI * distance).cos() / divisor
    }
}

// Match the reference's four-bin products and fused scalar tail. Different
// rounding changes how a peak's mass is split across phase-accumulating bins.
fn partial_mass(magnitudes: &[f32], tonality: &[f32]) -> f32 {
    let (magnitude_lanes, magnitude_tail) = magnitudes.as_chunks::<4>();
    let (tone_lanes, tone_tail) = tonality.as_chunks::<4>();
    let mut mass = 0.0;
    for (magnitudes, tones) in magnitude_lanes.iter().zip(tone_lanes) {
        let weights = tones.map(|tone| 0.75_f32.contract_add(tone, 0.25));
        for (&magnitude, weight) in magnitudes.iter().zip(weights) {
            mass += (magnitude * magnitude) * weight;
        }
    }
    for (&magnitude, &tone) in magnitude_tail.iter().zip(tone_tail) {
        let weight = 0.75_f32.contract_add(tone, 0.25);
        mass = (magnitude * magnitude).contract_add(weight, mass);
    }
    mass
}

fn kernel_weights(bins: usize, center: f32) -> impl Iterator<Item = (usize, f32)> {
    let base = center.round() as i32;
    ((base - 2).max(1)..=(base + 2).min(bins as i32 - 1)).map(move |k| {
        let sign = if k & 1 == 0 { 1.0 } else { -1.0 };
        (k as usize, sign * sqrt_hann_kernel(k as f32 - center))
    })
}

fn splat(output: &mut Spectrum, bins: usize, center: f32, phasors: [Complex; 2]) {
    for (k, kernel) in kernel_weights(bins, center) {
        for (channel, phasor) in output.iter_mut().zip(phasors) {
            channel[k] += phasor * kernel;
        }
    }
}

impl Partial {
    pub(super) fn track(&mut self, history: &[Self], old: &mut usize, stable: bool) {
        let distance = |i: usize| (history[i].frequency - self.frequency).abs();
        while *old + 1 < history.len() && distance(*old + 1) < distance(*old) {
            *old += 1;
        }
        if stable && *old < history.len() && distance(*old) < 1.8 {
            self.rotation = history[*old].rotation;
            self.shift = history[*old].shift;
            *old += 1;
        }
    }
}

impl Path {
    pub(super) fn splat_window_kernel(
        &mut self,
        channel: usize,
        center_bin: f32,
        amp_phase: Complex,
    ) {
        for (k, kernel) in kernel_weights(self.bins, center_bin) {
            self.hybrid[channel][k] += amp_phase * kernel;
        }
    }

    pub(super) fn detect_partials(&mut self, frame: &mut Analysis, for_transport: bool) {
        let bins = self.bins;
        let mag = &frame.mag;
        let old_count = frame.peak_count;
        if for_transport {
            std::mem::swap(&mut frame.peaks, &mut frame.history);
        }
        frame.peak_count = 0;

        let threshold = (frame.energy.sqrt() * 0.0045).max(FLOOR);
        let mut old = 0;
        for k in 1..bins {
            if mag[k] <= threshold || mag[k] <= mag[k - 1] || mag[k] < mag[k + 1] {
                continue;
            }
            let bin = k as f32;
            let denominator = 2.0 * mag[k] - mag[k + 1] - mag[k - 1];
            let parabola = if denominator > 1.0e-12 {
                0.5 * (mag[k + 1] - mag[k - 1]) / denominator
            } else {
                0.0
            };
            let residual = frame.inst_freq[k] - bin;
            let stable = frame.tonality[k] > 0.25 && (residual - parabola).abs() < 0.5;
            let frequency = (bin + if stable { residual } else { parabola }).max(1.0);

            let mut peak = Partial {
                bin: k as i32,
                left: k as i32,
                right: k as i32 + 1,
                frequency,
                mass: 0.0,
                shift: 0.0,
                rotation: Complex::new(1.0, 0.0),
            };
            if for_transport {
                peak.track(&frame.history[..old_count], &mut old, stable);
            }
            frame.peaks[frame.peak_count] = peak;
            frame.peak_count += 1;
        }

        let mut total_mass = 0.0;
        let peaks = &mut frame.peaks[..frame.peak_count];
        let mut prev_right = None;
        for i in 0..peaks.len() {
            let center = peaks[i].bin as usize;
            let left = prev_right.unwrap_or_else(|| center.saturating_sub(3).max(1));
            let right = if let Some(next) = peaks.get(i + 1) {
                let next = next.bin as usize;
                let mut valley = (center + next) / 2;
                for k in center + 1..next {
                    if mag[k] < mag[valley] {
                        valley = k;
                    }
                }
                valley + 1
            } else {
                center + 4
            };
            let left = left.clamp(1, center);
            let right = right.clamp(center + 1, bins);
            peaks[i].left = left as i32;
            peaks[i].right = right as i32;
            prev_right = Some(right);
            if for_transport {
                let mass = partial_mass(&mag[left..right], &frame.tonality[left..right]);
                peaks[i].mass = mass;
                total_mass += mass;
            }
        }
        if total_mass > FLOOR {
            let inverse = 1.0 / total_mass;
            for peak in peaks {
                peak.mass *= inverse;
            }
        }

        frame.fundamental = self.estimate_fundamental(frame);
    }

    pub(super) fn estimate_fundamental(&self, frame: &Analysis) -> f32 {
        let bin_hz = (self.rate / self.window.len() as f64) as f32;
        let peaks = &frame.peaks[..frame.peak_count];
        let count = peaks
            .iter()
            .take_while(|peak| peak.frequency * bin_hz < 4800.0)
            .count();
        let peaks = &peaks[..count];
        let mut strongest = 0.0;
        let mut anchor = 0.0;
        let mut total = 0.0;
        for peak in peaks {
            let mag = frame.mag[peak.bin as usize];
            total = mag.contract_add(mag, total);
            if mag > strongest {
                strongest = mag;
                anchor = peak.frequency;
            }
        }
        if total < frame.energy * 0.22 || strongest == 0.0 {
            return 0.0;
        }

        let mut best = 0.0;
        let mut best_score = 0.72 * total;
        for divisor in 1..=20 {
            let pitch = anchor / divisor as f32;
            if pitch < 2.4 || pitch * bin_hz < 55.0 {
                break;
            }
            if pitch * bin_hz > 1200.0 {
                continue;
            }
            let mut score = 0.0;
            let mut weighted_pitch = 0.0;
            for peak in peaks {
                let order = (peak.frequency / pitch).round();
                if !(1.0..=32.0).contains(&order) {
                    continue;
                }
                let error = (-order).contract_add(pitch, peak.frequency)
                    / 0.008_f32.contract_add(peak.frequency, 0.32);
                let mag = frame.mag[peak.bin as usize];
                let weight = mag * mag / error.contract_add(error, 1.0);
                score += weight;
                weighted_pitch += weight * peak.frequency / order;
            }
            if score > best_score {
                best = weighted_pitch / score;
                best_score = score * 1.04;
            }
        }
        best
    }

    // Preserve reference rounding before choosing harmonic matches and destination bins.
    pub(super) fn move_partials(
        &mut self,
        direction: usize,
        carrier: &mut Analysis,
        guide: &Analysis,
        ctl: &Controls,
    ) {
        let bins = self.bins;
        for channel in &mut self.hybrid {
            channel[..bins].fill(Complex::default());
        }
        let carrier_level = carrier.energy.sqrt();
        let guide_level = guide.energy.sqrt();
        let floor = carrier_level.max(guide_level) * 0.0007 + FLOOR;
        let morph = ctl.morph.clamp(0.0, 1.0);
        let detail = ctl.detail.clamp(0.0, 1.0);
        let guide_exp = directional_weight(morph);
        let broad_gain = guide_level.max(FLOOR).powf(guide_exp)
            * carrier_level.max(FLOOR).powf(1.0 - guide_exp)
            / (carrier_level + FLOOR);

        if detail <= 0.005 || carrier.peak_count == 0 || guide.peak_count == 0 {
            let am_gain = broad_gain.clamp(0.05, 12.0);
            let guide_blend = 1.0 - smoothstep(morph / 0.15);
            for k in 1..bins {
                let env_gain = if detail <= 0.005 {
                    am_gain
                } else {
                    (guide.gamma_env[k].max(floor).powf(guide_exp)
                        * carrier.gamma_env[k].max(floor).powf(1.0 - guide_exp)
                        / (carrier.envelope[k] + floor))
                        .clamp(0.05 * broad_gain, 10.0 * broad_gain)
                };
                for ch in 0..2 {
                    self.hybrid[ch][k] = carrier.bins[ch][k] * (env_gain * (1.0 - guide_blend))
                        + guide.bins[ch][k] * guide_blend;
                }
            }
            return;
        }

        self.compute_envelope_glide(guide, carrier, guide_exp, (detail * 1.4).min(1.0));
        let move_to_guide = (1.0 - morph) * (detail * 2.0).min(1.0);
        let both_harmonic = carrier.fundamental > 0.0 && guide.fundamental > 0.0;
        let max_bin = (bins - 2) as f32;
        let dst_phases = &mut self.synth_phase[direction];
        let stepped = &mut self.warped_mag[..bins];
        stepped.fill(0.0);
        let glide_env = &self.glide_env;
        let hybrid = &mut self.hybrid;
        let mut guide_index = 0;
        let mut remaining_guide = guide.peaks[0].mass;
        let mut first = 1;

        for index in 0..carrier.peak_count {
            let peak = &carrier.peaks[index];
            let center = peak.bin as usize;
            let left = peak.left as usize;
            let right = peak.right as usize;
            morph_residual_range(
                hybrid,
                glide_env,
                carrier,
                guide,
                first..left,
                floor,
                broad_gain,
                morph,
                false,
            );

            let sign = if center & 1 == 0 { 1.0 } else { -1.0 };
            let inverse_main = 1.0 / sqrt_hann_kernel(center as f32 - peak.frequency).max(0.45);
            let phasors = [
                carrier.bins[0][center] * (sign * inverse_main),
                carrier.bins[1][center] * (sign * inverse_main),
            ];
            let order = if both_harmonic {
                (peak.frequency / carrier.fundamental).round()
            } else {
                0.0
            };
            let harmonic = both_harmonic
                && (1.0..=32.0).contains(&order)
                && order
                    .contract_add(carrier.fundamental, -peak.frequency)
                    .abs()
                    < 0.012_f32.contract_add(peak.frequency, 0.45);

            let peak = &mut carrier.peaks[index];
            let mut remaining_carrier = peak.mass;
            if harmonic {
                while remaining_carrier > MIN_MASS && guide_index < guide.peak_count {
                    move_mass(
                        &guide.peaks[..guide.peak_count],
                        &mut guide_index,
                        &mut remaining_carrier,
                        &mut remaining_guide,
                    );
                }
                let destination = (order * guide.fundamental).clamp(1.0, max_bin);
                let target = (peak.frequency * (destination / peak.frequency).powf(move_to_guide))
                    .clamp(1.0, max_bin);
                advance_rotation(peak, target - peak.frequency, move_to_guide);
                let final_frequency = (peak.frequency + peak.shift).clamp(1.0, max_bin);
                let dst = (final_frequency.round() as usize).clamp(1, bins - 1);
                let gain = (glide_env[dst] / (carrier.envelope[center] + floor))
                    .clamp(0.06 * broad_gain, 10.0 * broad_gain);
                let rotation = peak.rotation * gain;
                splat(
                    hybrid,
                    bins,
                    final_frequency,
                    phasors.map(|phasor| phasor * rotation),
                );
            } else {
                let inverse_mass = 1.0 / peak.mass.max(FLOOR);
                let amplitudes = phasors.map(Complex::norm);
                let stereo = if amplitudes[0] > FLOOR && amplitudes[1] > FLOOR {
                    (phasors[1] / amplitudes[1]) * (phasors[0] / amplitudes[0]).conj()
                } else {
                    Complex::new(1.0, 0.0)
                };
                let mut average_shift = 0.0;
                let mut weights = 0.0;
                while remaining_carrier > MIN_MASS && guide_index < guide.peak_count {
                    let destination = guide.peaks[guide_index].frequency.clamp(1.0, max_bin);
                    let mass = move_mass(
                        &guide.peaks[..guide.peak_count],
                        &mut guide_index,
                        &mut remaining_carrier,
                        &mut remaining_guide,
                    );
                    let share = (mass * inverse_mass).clamp(0.0, 1.0).sqrt();
                    let raw_target =
                        peak.frequency * (destination / peak.frequency).powf(move_to_guide);
                    let max_glide = 0.55_f32.contract_add(peak.frequency, 12.0);
                    let desired_shift = (raw_target - peak.frequency).clamp(-max_glide, max_glide);
                    let final_frequency = (peak.frequency + desired_shift).clamp(1.0, max_bin);
                    average_shift = desired_shift.contract_add(mass, average_shift);
                    weights += mass;
                    let dst = (final_frequency.round() as usize).clamp(1, bins - 1);
                    let gain = (glide_env[dst] / (carrier.envelope[center] + floor))
                        .clamp(0.06 * broad_gain, 10.0 * broad_gain);

                    let rotated =
                        if mass >= 0.92 * peak.mass || (desired_shift - peak.shift).abs() < 0.35 {
                            let rotation = peak.rotation
                                * Complex::from_polar(
                                    gain * share,
                                    FRAC_PI_2 * (desired_shift - peak.shift),
                                );
                            phasors.map(|phasor| phasor * rotation)
                        } else {
                            if stepped[dst] == 0.0 {
                                dst_phases[dst] = phase_remainder(
                                    FRAC_PI_2.contract_add(final_frequency, dst_phases[dst]),
                                );
                                stepped[dst] = 1.0;
                            }
                            let left = Complex::from_polar(gain * share, dst_phases[dst]);
                            [left * amplitudes[0], (left * stereo) * amplitudes[1]]
                        };
                    splat(hybrid, bins, final_frequency, rotated);
                }
                let mean_shift = if weights > MIN_MASS {
                    average_shift / weights
                } else {
                    0.0
                };
                advance_rotation(peak, mean_shift, move_to_guide);
            }

            first = first.max(left);
            morph_residual_range(
                hybrid,
                glide_env,
                carrier,
                guide,
                first..right,
                floor,
                broad_gain,
                morph,
                true,
            );
            first = first.max(right);
        }
        morph_residual_range(
            hybrid,
            glide_env,
            carrier,
            guide,
            first..bins,
            floor,
            broad_gain,
            morph,
            false,
        );
        self.apply_transient_phase_reset(guide, carrier, morph, 0.75);
    }

    pub(super) fn apply_identity_phase_lock(&mut self, source: &Analysis, direction: usize) {
        let [left, right] = &mut self.hybrid;
        identity_phase_lock(
            source,
            self.bins,
            &mut self.peak_phase_rot[direction],
            [left, right],
        );
    }

    pub(super) fn apply_blended_identity_phase_lock(
        &mut self,
        guide: &Analysis,
        carrier: &Analysis,
        weight: f32,
        direction: usize,
    ) {
        let weight = weight.clamp(0.0, 1.0);
        if weight <= 1.0e-4 {
            self.apply_identity_phase_lock(guide, direction);
            return;
        }
        if weight >= 1.0 - 1.0e-4 {
            self.apply_identity_phase_lock(carrier, direction);
            return;
        }

        let bins = self.bins;
        self.conv_spec_a[1..bins].copy_from_slice(&self.hybrid[0][1..bins]);
        self.conv_spec_b[1..bins].copy_from_slice(&self.hybrid[1][1..bins]);
        self.apply_identity_phase_lock(guide, direction);
        identity_phase_lock(
            carrier,
            bins,
            &mut self.peak_phase_rot[direction],
            [&mut self.conv_spec_a, &mut self.conv_spec_b],
        );

        for (target, scratch) in self
            .hybrid
            .iter_mut()
            .zip([&self.conv_spec_a, &self.conv_spec_b])
        {
            for (a, &b) in target[1..bins].iter_mut().zip(&scratch[1..bins]) {
                let mag_a = a.norm();
                let mag_b = b.norm();
                let mag = blend(mag_a, mag_b, weight);
                *a = if mag_a <= FLOOR && mag_b <= FLOOR {
                    Complex::default()
                } else if mag_a <= FLOOR {
                    (b / mag_b) * mag
                } else if mag_b <= FLOOR {
                    (*a / mag_a) * mag
                } else {
                    let unit_a = *a / mag_a;
                    let unit_b = b / mag_b;
                    let relative = unit_b * unit_a.conj();
                    let delta = if relative.re < -0.9995 && relative.im.abs() < 1.0e-3 {
                        PI
                    } else {
                        relative.arg()
                    };
                    unit_a * Complex::from_polar(mag, delta * weight)
                };
            }
        }
    }
}

fn move_mass(
    peaks: &[Partial],
    guide: &mut usize,
    remaining_carrier: &mut f32,
    remaining_guide: &mut f32,
) -> f32 {
    let mass = remaining_carrier.min(*remaining_guide);
    *remaining_carrier -= mass;
    *remaining_guide -= mass;
    if *remaining_guide <= MIN_MASS {
        *guide += 1;
        if let Some(peak) = peaks.get(*guide) {
            *remaining_guide = peak.mass;
        }
    }
    mass
}

fn advance_rotation(peak: &mut Partial, shift: f32, motion: f32) {
    peak.shift = if peak.shift == 0.0 || motion == 0.0 {
        shift
    } else if (peak.shift <= 0.0 && shift >= 0.0) || (peak.shift >= 0.0 && shift <= 0.0) {
        0.62_f32.contract_add(shift, (1.0 - 0.62) * peak.shift)
    } else {
        blend(peak.shift, shift, 0.62)
    };
    if motion == 0.0 {
        peak.rotation = Complex::new(1.0, 0.0);
    } else {
        peak.rotation *= Complex::from_polar(1.0, FRAC_PI_2 * peak.shift);
        peak.rotation /= peak.rotation.norm().max(MIN_MASS);
    }
}

fn phase_remainder(phase: f32) -> f32 {
    let phase = f64::from(phase);
    let tau = f64::from(TAU);
    (phase - tau * (phase / tau).round_ties_even()) as f32
}

#[allow(clippy::too_many_arguments)]
fn morph_residual_range(
    hybrid: &mut Spectrum,
    glide_env: &[f32],
    carrier: &Analysis,
    guide: &Analysis,
    range: std::ops::Range<usize>,
    floor: f32,
    broad_gain: f32,
    morph: f32,
    inside_basin: bool,
) {
    for k in range {
        let residual_c = 1.0 - carrier.tonality[k];
        let residual_g = 1.0 - guide.tonality[k];
        if residual_c <= 0.05 && residual_g <= 0.05 {
            continue;
        }
        let target = glide_env[k];
        let carrier_gain = target / (carrier.envelope[k] + floor);
        let guide_gain = (target / (guide.envelope[k] + floor)).clamp(0.05, 8.0);
        let (carrier_gain, guide_gain) = if inside_basin {
            (
                carrier_gain.clamp(0.05, 8.0) * residual_c * morph,
                guide_gain * residual_g * (1.0 - morph),
            )
        } else {
            (
                carrier_gain.clamp(0.05 * broad_gain, 8.0 * broad_gain) * (morph * residual_c),
                guide_gain * ((1.0 - morph) * residual_g),
            )
        };
        for (ch, target) in hybrid.iter_mut().enumerate() {
            target[k] += carrier.bins[ch][k] * carrier_gain + guide.bins[ch][k] * guide_gain;
        }
    }
}

fn identity_phase_lock(
    source: &Analysis,
    bins: usize,
    rotations: &mut [Complex],
    mut target: [&mut [Complex]; 2],
) {
    for peak in &source.peaks[..source.peak_count] {
        let center = peak.bin as usize;
        if center == 0 || center >= bins {
            continue;
        }
        let source_sum = source.bins[0][center] + source.bins[1][center];
        let target_sum = target[0][center] + target[1][center];
        let source_mag = source_sum.norm();
        let target_mag = target_sum.norm();
        if source_mag <= FLOOR || target_mag <= FLOOR {
            continue;
        }
        let rotation = (target_sum / target_mag) * (source_sum / source_mag).conj();
        rotations[center] = rotation;
        for k in peak.left as usize..peak.right as usize {
            let tone = source.tonality[k];
            if tone <= 0.1 {
                continue;
            }
            for (ch, channel) in target.iter_mut().enumerate() {
                let mag = channel[k].norm();
                let source_mag = source.bins[ch][k].norm();
                if mag <= FLOOR || source_mag <= FLOOR {
                    continue;
                }
                let locked = (source.bins[ch][k] / source_mag) * rotation * mag;
                let weight = tone * 0.7;
                let mixed = channel[k] * (1.0 - weight) + locked * weight;
                let mixed_mag = mixed.norm();
                channel[k] = if mixed_mag > FLOOR {
                    mixed * (mag / mixed_mag)
                } else {
                    locked
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_kernel_keeps_half_bin_limit_and_skips_dc() {
        assert_eq!(sqrt_hann_kernel(0.0), 1.0);
        assert_eq!(sqrt_hann_kernel(0.5), PI / 4.0);
        assert_eq!(sqrt_hann_kernel(-0.5), PI / 4.0);
        let weights = kernel_weights(128, 1.0).collect::<Vec<_>>();
        assert_eq!(
            weights.iter().map(|&(bin, _)| bin).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(weights[0], (1, -1.0));
    }

    #[test]
    fn one_carrier_peak_can_supply_two_guide_peaks() {
        let peaks = [
            Partial {
                mass: 0.25,
                bin: 5,
                left: 4,
                right: 6,
                frequency: 5.0,
                shift: 0.0,
                rotation: Complex::new(1.0, 0.0),
            },
            Partial {
                mass: 0.75,
                bin: 8,
                left: 7,
                right: 9,
                frequency: 8.0,
                shift: 0.0,
                rotation: Complex::new(1.0, 0.0),
            },
        ];
        let (mut guide, mut carrier_mass, mut guide_mass) = (0, 0.5, 0.25);
        assert_eq!(
            move_mass(&peaks, &mut guide, &mut carrier_mass, &mut guide_mass),
            0.25
        );
        assert_eq!(guide, 1);
        assert_eq!(
            move_mass(&peaks, &mut guide, &mut carrier_mass, &mut guide_mass),
            0.25
        );
        assert_eq!(carrier_mass, 0.0);
        assert_eq!(guide_mass, 0.5);
    }
}
