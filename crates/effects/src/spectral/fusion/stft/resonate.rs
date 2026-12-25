// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// From FusionResonateBank.cpp, Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::f32::consts::{PI, TAU};

use super::*;

const MODES: usize = 48;
const FLOOR: f32 = 1e-10;

#[derive(Clone, Copy, Default)]
struct Candidate {
    frequency: f32,
    gain: f32,
}

struct Candidates {
    modes: [Candidate; MODES],
    count: usize,
}

impl Default for Candidates {
    fn default() -> Self {
        Self {
            modes: [Candidate::default(); MODES],
            count: 0,
        }
    }
}

impl Candidates {
    fn as_slice(&self) -> &[Candidate] {
        &self.modes[..self.count]
    }

    fn push(&mut self, candidate: Candidate) {
        if self.count < MODES {
            self.modes[self.count] = candidate;
            self.count += 1;
        }
    }

    fn extract(frame: &Analysis, bin_hz: f32, nyquist: f32, gamma: f32) -> Self {
        let mut out = Self::default();
        let max_gain = frame.energy.sqrt() + FLOOR;
        for partial in &frame.peaks[..frame.peak_count] {
            let frequency = partial.frequency * bin_hz;
            if !(40.0..=nyquist).contains(&frequency) {
                continue;
            }
            let amplitude = frame.mag[partial.bin as usize] / max_gain;
            let gain = amplitude.max(1e-4).powf(gamma);
            let mode = Candidate { frequency, gain };
            if out.count < MODES {
                out.push(mode);
            } else {
                let weakest = out
                    .modes
                    .iter_mut()
                    .min_by(|a, b| a.gain.total_cmp(&b.gain))
                    .unwrap();
                if gain > weakest.gain {
                    *weakest = mode;
                }
            }
        }
        out.modes[..out.count].sort_unstable_by(|a, b| a.frequency.total_cmp(&b.frequency));
        out
    }
}

#[derive(Clone, Copy)]
struct Mode {
    frequency: f32,
    target_frequency: f32,
    gain: f32,
    target_gain: f32,
    pan: Frame,
    detune: f32,
    pole: [Complex; 2],
    drive: f32,
    state: [Complex; 2],
    active: bool,
}

impl Mode {
    fn new(index: usize) -> Self {
        let frequency = 110.0 + index as f32 * 80.0;
        let side = if index & 1 == 0 { -1.0 } else { 1.0 };
        Self {
            frequency,
            target_frequency: frequency,
            gain: 0.0,
            target_gain: 0.0,
            pan: [1.0 + 0.14 * side, 1.0 - 0.14 * side],
            detune: (side * 1.5_f32 / 1200.0).exp2(),
            pole: [Complex::new(0.99, 0.0); 2],
            drive: 0.01,
            state: [Complex::new(0.0, 0.0); 2],
            active: false,
        }
    }

    fn retune(&mut self, rate: f32, pole: f32, ring: f32) {
        self.frequency = self.target_frequency + pole * (self.frequency - self.target_frequency);
        self.gain = self.target_gain + pole * (self.gain - self.target_gain);
        let damping = 1.0 + (self.frequency / 5500.0).powf(1.2);
        let rt60 = ((0.020 + 3.18 * ring * ring * ring) / damping).max(0.012);
        let radius = (-6.907_755 / (rate * rt60)).exp().clamp(0.85, 0.99992);
        let theta = TAU * self.frequency / rate;
        let detune = 1.0 + (self.detune - 1.0) * (1.0 - 0.70 * ring * ring);
        let angles = [theta, (PI * 0.94).min(theta * detune)];
        self.pole = angles.map(|angle| Complex::new(radius * angle.cos(), radius * angle.sin()));
        self.drive = 2.0 * (1.0 - radius).max(1e-6) * self.gain;
    }

    fn tick(&mut self, excitation: Frame) -> Frame {
        for (channel, sample) in excitation.into_iter().enumerate() {
            self.state[channel] = self.state[channel] * self.pole[channel]
                + Complex::new(sample * self.drive * self.pan[channel], 0.0);
        }
        self.state.map(|state| state.re)
    }
}

struct Bank {
    modes: [Mode; MODES],
    previous_input: Frame,
    density: f32,
    reference_envelope: f32,
    output_envelope: f32,
    correction: f32,
}

impl Default for Bank {
    fn default() -> Self {
        Self {
            modes: std::array::from_fn(Mode::new),
            previous_input: [0.0; 2],
            density: 0.0,
            reference_envelope: 0.0,
            output_envelope: 0.0,
            correction: 1.0,
        }
    }
}

fn cents(a: f32, b: f32) -> f32 {
    1200.0 * (a.max(20.0) / b.max(20.0)).log2().abs()
}

struct FormantWeight<'a> {
    guide: &'a Analysis,
    carrier: &'a Analysis,
    limit: f32,
    bin_hz: f32,
    inv_shift: f32,
    shift_blend: f32,
    gamma: f32,
    bias: f32,
    floor: f32,
}

impl FormantWeight<'_> {
    fn weight(&self, frequency: f32, amplitude: f32) -> f32 {
        if self.shift_blend == 0.0 {
            return 1.0;
        }
        let bin = (frequency / self.bin_hz).clamp(1.0, self.limit);
        let shifted = (bin * self.inv_shift).clamp(1.0, self.limit);
        let power = |frame: &Analysis, pos: f32, bias: f32| {
            let center = pos as usize;
            blend(
                frame.envelope[center],
                frame.envelope[center + 1],
                pos - center as f32,
            )
            .max(self.floor)
            .powf(bias)
        };
        let envelope =
            |pos| power(self.guide, pos, self.bias) * power(self.carrier, pos, 1.0 - self.bias);
        let original = envelope(bin);
        let shifted = envelope(shifted);
        let ratio = ((shifted + self.floor) / (original + self.floor)).clamp(0.06, 16.0);
        let excitation = amplitude
            .max(0.05)
            .powf(1.0 / self.gamma.max(0.3))
            .max(0.08)
            .recip();
        let full = (ratio.powf(2.2) * excitation.min(6.0)).clamp(0.02, 48.0);
        blend(ratio, full, self.shift_blend)
    }
}

fn targets(
    guide: &[Candidate],
    carrier: &[Candidate],
    nyquist: f32,
    formant: &FormantWeight<'_>,
) -> Candidates {
    let mut out = Candidates::default();
    let guide_bias = formant.bias;
    let carrier_bias = 1.0 - guide_bias;
    let mut push = |frequency: f32, amplitude: f32, scale: f32| {
        let frequency = frequency.clamp(35.0, nyquist);
        let gain = amplitude * scale * formant.weight(frequency, amplitude);
        out.push(Candidate { frequency, gain });
    };
    if guide.is_empty() || carrier.is_empty() {
        for mode in guide {
            push(mode.frequency, mode.gain, guide_bias);
        }
        for mode in carrier {
            push(mode.frequency, mode.gain, carrier_bias);
        }
    } else {
        let count = guide.len().max(carrier.len());
        for i in 0..count {
            let guide = guide[i * guide.len() / count];
            let (carrier, distance) = carrier
                .iter()
                .map(|mode| (*mode, cents(guide.frequency, mode.frequency)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            if distance < 500.0 {
                let frequency =
                    guide.frequency * (carrier.frequency / guide.frequency).powf(carrier_bias);
                let amplitude = guide_bias * guide.gain + carrier_bias * carrier.gain;
                push(frequency, amplitude, 1.0);
            } else {
                if guide_bias > 0.01 {
                    push(guide.frequency, guide.gain, guide_bias);
                }
                if carrier_bias > 0.01 {
                    push(carrier.frequency, carrier.gain, carrier_bias);
                }
            }
        }
    }
    out
}

impl Bank {
    fn retarget(&mut self, targets: &[Candidate]) {
        let mut assigned = [false; MODES];
        let mut consumed = [false; MODES];

        for (target, consumed) in targets.iter().zip(&mut consumed) {
            let mut best = None;
            let mut closest = 150.0;
            for (index, (mode, assigned)) in self.modes.iter().zip(assigned).enumerate() {
                if mode.active && !assigned {
                    let distance = cents(mode.frequency, target.frequency);
                    if distance < closest {
                        best = Some(index);
                        closest = distance;
                    }
                }
            }
            if let Some(index) = best {
                assigned[index] = true;
                *consumed = true;
                self.modes[index].target_frequency = target.frequency;
                self.modes[index].target_gain = target.gain;
            }
        }

        for (mode, assigned) in self.modes.iter_mut().zip(assigned) {
            if !assigned {
                mode.target_gain = 0.0;
                if mode.gain < 1e-4 && mode.state[0].norm_sqr() + mode.state[1].norm_sqr() < 1e-8 {
                    mode.active = false;
                }
            }
        }

        for (target, consumed) in targets.iter().zip(consumed) {
            if consumed {
                continue;
            }
            let mut best = None;
            let mut lowest = 1e9;
            for (index, (mode, assigned)) in self.modes.iter().zip(assigned).enumerate() {
                if assigned {
                    continue;
                }
                if !mode.active {
                    best = Some(index);
                    break;
                }
                let energy = mode.gain + mode.state[0].norm() + mode.state[1].norm();
                if energy < lowest {
                    best = Some(index);
                    lowest = energy;
                }
            }
            if let Some(index) = best {
                assigned[index] = true;
                let slot = &mut self.modes[index];
                slot.active = true;
                slot.frequency = target.frequency;
                slot.target_frequency = target.frequency;
                slot.gain = 0.0;
                slot.target_gain = target.gain;
                slot.state = [Complex::new(0.0, 0.0); 2];
            }
        }

        let (mut peak, mut total, mut square_total) = (0.0f32, 0.0, 0.0);
        for mode in &self.modes {
            let gain = mode.target_gain;
            peak = peak.max(gain);
            total += gain;
            square_total += gain * gain;
        }
        let effective = if square_total > 1e-10 {
            total * total / square_total
        } else {
            0.0
        };
        self.density = ((effective - 2.0) / 8.0).clamp(0.0, 1.0);
        let normalize = if peak > 1e-5 { 1.0 / peak } else { 0.0 };
        for mode in &mut self.modes {
            mode.target_gain *= normalize;
        }
    }

    fn process(
        &mut self,
        raw: Frame,
        envelope_pole: f32,
        correction_pole: f32,
        morph_arch: f32,
        direction_arch: f32,
    ) -> Frame {
        let excitation = std::array::from_fn(|channel| {
            let input = raw[channel];
            let high = input - 0.45 * self.previous_input[channel];
            self.previous_input[channel] = input;
            0.72 * input + 0.28 * high
        });
        let mut sum = [0.0; 2];
        for mode in &mut self.modes {
            let [left, right] = mode.tick(excitation);
            sum[0] += left;
            sum[1] += right;
        }

        let mean_square = |[left, right]: Frame| 0.5 * (left * left + right * right);
        let reference = mean_square(raw);
        let output = mean_square(sum);
        self.reference_envelope = reference + envelope_pole * (self.reference_envelope - reference);
        self.output_envelope = output + envelope_pole * (self.output_envelope - output);
        let reference_rms = self.reference_envelope.sqrt();
        let output_rms = self.output_envelope.sqrt();
        if reference_rms > 1e-4 && output_rms > 1e-5 {
            let sparse_trim = (1.0 - self.density) * 0.10 * morph_arch;
            let trim = 1.0 - 0.24 * direction_arch * morph_arch - sparse_trim;
            let correction = (reference_rms / output_rms * trim).clamp(0.25, 12.0);
            self.correction = correction + correction_pole * (self.correction - correction);
        }
        sum.map(|sample| sample * self.correction)
    }
}

pub(super) struct Resonate {
    bank: [Bank; 2],
    rate: f32,
    window: usize,
    control: u8,
    frequency_pole: f32,
    envelope_pole: f32,
    correction_pole: f32,
}

impl Resonate {
    pub(super) fn new(rate: f64, window: usize) -> Self {
        Self {
            bank: std::array::from_fn(|_| Bank::default()),
            rate: rate as f32,
            window,
            control: 0,
            frequency_pole: (-1.0 / (0.012 * (rate / 8.0) as f32)).exp(),
            envelope_pole: (-1.0 / (0.035 * rate)).exp() as f32,
            correction_pole: (-1.0 / (0.045 * rate)).exp() as f32,
        }
    }

    pub(super) fn reset(&mut self) {
        self.bank = std::array::from_fn(|_| Bank::default());
        self.control = 0;
    }

    pub(super) fn update_targets(&mut self, ctl: &Controls, a: &Analysis, b: &Analysis) {
        let bin_hz = self.rate / self.window as f32;
        let bins = (self.window / 2) as f32;
        let nyquist = 0.44 * self.rate;
        let gamma = 0.30 + 0.85 * ctl.gamma.clamp(0.0, 1.0);
        let shift = ctl.formant_on && ctl.formant_semitones.abs() > 1e-3;
        let shift_blend = if shift {
            smoothstep(ctl.formant_semitones.abs() / 3.0)
        } else {
            0.0
        };
        let inv_shift = if shift {
            (-ctl.formant_semitones / 12.0).exp2()
        } else {
            1.0
        };
        let bias = directional_weight(ctl.morph.clamp(0.0, 1.0));
        let modes_a = Candidates::extract(a, bin_hz, nyquist, gamma);
        let modes_b = Candidates::extract(b, bin_hz, nyquist, gamma);
        let floor = (a.energy.max(b.energy) / bins).sqrt() * 0.005 + FLOOR;
        for (bank, (guide, carrier, guide_modes, carrier_modes)) in self.bank.iter_mut().zip([
            (a, b, modes_a.as_slice(), modes_b.as_slice()),
            (b, a, modes_b.as_slice(), modes_a.as_slice()),
        ]) {
            let formant = FormantWeight {
                guide,
                carrier,
                limit: bins - 2.0,
                bin_hz,
                inv_shift,
                shift_blend,
                gamma,
                bias,
                floor,
            };
            let targets = targets(guide_modes, carrier_modes, nyquist, &formant);
            bank.retarget(targets.as_slice());
        }
    }

    pub(super) fn observe(&self, contour: &super::Contour) {
        for bin in 0..64 {
            let mode = &self.bank[0].modes[bin * MODES / 64];
            contour.write(bin, (mode.target_gain * 2.0).clamp(0.0, 1.0));
        }
    }

    pub(super) fn process(&mut self, a: Frame, b: Frame, ctl: &Controls) -> [Frame; 2] {
        let morph = ctl.morph.clamp(0.0, 1.0);
        let ring = ctl.ring.clamp(0.0, 1.0);
        if self.control == 0 {
            for mode in self.bank.iter_mut().flat_map(|bank| &mut bank.modes) {
                mode.retune(self.rate, self.frequency_pole, ring);
            }
        }
        self.control = (self.control + 1) & 7;

        let mix = smoothstep(morph);
        let raw = [
            [blend(a[0], b[0], mix), blend(a[1], b[1], mix)],
            [blend(b[0], a[0], mix), blend(b[1], a[1], mix)],
        ];
        let morph_arch = (PI * morph).sin();
        let direction_arch = (PI * ctl.direction.clamp(0.0, 1.0)).sin();
        let wet = std::array::from_fn::<_, 2, _>(|index| {
            self.bank[index].process(
                raw[index],
                self.envelope_pole,
                self.correction_pole,
                morph_arch,
                direction_arch,
            )
        });

        let depth = smoothstep(morph.min(1.0 - morph) / 0.06);
        let dry = 1.0 - depth;
        let dry_pair = if morph < 0.5 { [a, b] } else { [b, a] };
        let dense_blend = self.bank[0].density.max(self.bank[1].density);
        let cross = blend(2.0, 1.15, dense_blend);
        let norm = (dry * dry + depth * depth + cross * dry * depth)
            .max(0.5)
            .sqrt()
            .recip();
        let cap = |sample: f32| {
            let magnitude = sample.abs();
            if magnitude <= 1.6 {
                sample
            } else {
                (1.6 + 0.6 * ((magnitude - 1.6) / 0.6).tanh()).copysign(sample)
            }
        };
        std::array::from_fn(|d| {
            std::array::from_fn(|c| (dry * dry_pair[d][c] + depth * cap(wet[d][c])) * norm)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_pitch_birth_preserves_the_previous_modes_tail() {
        let mut bank = Bank::default();
        let mode = |frequency| Candidate {
            frequency,
            gain: 0.3,
        };
        bank.retarget(&[mode(440.0)]);
        for _ in 0..1000 {
            bank.modes[0].retune(48000.0, 0.99, 0.8);
        }
        let initial = bank.modes[0].tick([1.0, 0.0])[0];
        bank.retarget(&[mode(880.0)]);
        let next = bank.modes[0].tick([0.0; 2])[0];
        assert!(initial > 0.0 && next > 0.9 * initial);
        assert_eq!(bank.modes[0].target_gain, 0.0);
        assert_eq!(bank.modes[0].target_frequency, 440.0);
        assert_eq!(bank.modes[1].target_frequency, 880.0);
        assert_eq!(bank.modes[1].state, [Complex::new(0.0, 0.0); 2]);
    }
}
