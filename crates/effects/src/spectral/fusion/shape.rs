// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FusionShapeBank. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Contour, ContractAdd};
use num_complex::{Complex32, Complex64};
use std::f32::consts::PI;

const MAX_BANDS: usize = 48;

#[derive(Clone, Copy, Default)]
struct BandConfig {
    pole: Complex32,
    drive: f32,
    gain: f32,
    phase: Complex32,
}

#[derive(Clone, Copy, Default)]
struct Band {
    z: [[Complex32; 2]; 2],
    fast: [f32; 2],
    slow: [f32; 2],
    step: [f32; 2],
    gain: [f32; 2],
}

#[derive(Clone)]
pub(super) struct ShapeBank {
    config: Vec<BandConfig>,
    channels: [Vec<Band>; 2],
    semitones: f32,
    poles: [f32; 3],
    smooth: bool,
    control: usize,
    mosaic_poles: [f32; 2],
    mosaic_mix: f32,
}

pub(super) struct Pad {
    pub morph: f32,
    pub direction: f32,
    pub crest: f32,
    pub gamma: f32,
    pub formant: f32,
}

fn smoothstep(value: f32) -> f32 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `std::lerp`, including its clamp at the end point.
pub(super) fn blend(a: f32, b: f32, t: f32) -> f32 {
    if (a <= 0.0 && b >= 0.0) || (a >= 0.0 && b <= 0.0) {
        t * b + (1.0 - t) * a
    } else if t == 1.0 {
        b
    } else {
        let x = (b - a).contract_add(t, a);
        if (t > 1.0) == (b > a) {
            if b < x { x } else { b }
        } else if b > x {
            x
        } else {
            b
        }
    }
}

impl ShapeBank {
    pub(super) fn new(count: usize, rate: f64, smooth: bool) -> Self {
        let max_hz = 18_000.0_f64.min(0.44 * rate);
        let span = max_hz / 42.0;
        let semitones = (12.0 * span.log2() / (count - 1) as f64) as f32;
        let bw = (span.powf(1.0 / (count - 1) as f64) - 1.0) * 0.62;
        let mut omegas = [0.0; MAX_BANDS];
        let mut config: Vec<_> = (0..count)
            .map(|i| {
                let frequency = 42.0 * span.powf(i as f64 / (count - 1) as f64);
                let omega = std::f64::consts::TAU * frequency / rate;
                let radius = (-std::f64::consts::PI * (frequency * bw).max(18.0) / rate)
                    .exp()
                    .clamp(0.35, 0.996);
                omegas[i] = omega;
                BandConfig {
                    pole: Complex32::new(
                        (radius * omega.cos()) as f32,
                        (radius * omega.sin()) as f32,
                    ),
                    drive: (1.0 - radius) as f32,
                    ..BandConfig::default()
                }
            })
            .collect();

        let responses: Vec<_> = omegas[..count]
            .iter()
            .flat_map(|&omega| {
                let rotations = [
                    Complex64::from_polar(1.0, -omega),
                    Complex64::from_polar(1.0, omega),
                ];
                config.iter().map(move |cfg| {
                    let pole = Complex64::new(f64::from(cfg.pole.re), f64::from(cfg.pole.im));
                    rotations.map(|rotation| {
                        let section = f64::from(cfg.drive) / (1.0 - pole * rotation);
                        section * section
                    })
                })
            })
            .collect();
        let mut calibration = [Complex64::new(2.0, 0.0); MAX_BANDS];
        for _ in 0..36 {
            let mut next = calibration;
            for (i, bank) in responses.chunks_exact(count).enumerate() {
                let response = bank
                    .iter()
                    .zip(calibration)
                    .map(|(&[pos, neg], cal)| 0.5 * (cal * pos + cal.conj() * neg))
                    .sum::<Complex64>();
                next[i] += 0.45 * (1.0 - response);
                let norm = next[i].norm();
                if norm > 4.5 {
                    next[i] *= 4.5 / norm;
                }
            }
            calibration = next;
        }
        for (cfg, cal) in config.iter_mut().zip(calibration) {
            let gain = cal.norm().max(0.1);
            cfg.gain = gain as f32;
            cfg.phase = Complex32::new((cal.re / gain) as f32, (cal.im / gain) as f32);
        }
        Self {
            config,
            channels: std::array::from_fn(|_| {
                vec![
                    Band {
                        gain: [1.0; 2],
                        ..Band::default()
                    };
                    count
                ]
            }),
            semitones,
            poles: Self::poles(rate, smooth),
            smooth,
            control: 0,
            mosaic_poles: [0.012, 0.015].map(|seconds| (-1.0 / (seconds * rate)).exp() as f32),
            mosaic_mix: 0.0,
        }
    }

    fn poles(rate: f64, smooth: bool) -> [f32; 3] {
        let times = if smooth {
            [0.006, 0.055, 0.140]
        } else {
            [0.00025, 0.014, 0.040]
        };
        times.map(|t| (-1.0 / (t * rate)).exp() as f32)
    }

    pub(super) fn configure(&mut self, rate: f64, smooth: bool) {
        self.smooth = smooth;
        self.poles = Self::poles(rate, smooth);
        self.reset();
    }

    pub(super) fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.fill(Band {
                gain: [1.0; 2],
                ..Band::default()
            });
        }
        self.control = 0;
        self.mosaic_mix = 0.0;
    }

    pub(super) fn mosaic_formants(
        &mut self,
        uv: [[f32; 2]; 2],
        enabled: bool,
        semitones: f32,
    ) -> [[f32; 2]; 2] {
        let [mix_pole, env_pole] = self.mosaic_poles;
        let semitones = if enabled { semitones } else { 0.0 };
        let target = (semitones.abs() / 0.5).clamp(0.0, 1.0);
        self.mosaic_mix = target + mix_pole * (self.mosaic_mix - target);
        if target == 0.0 && self.mosaic_mix <= 1.0e-6 {
            self.mosaic_mix = 0.0;
        }
        let count = self.config.len();
        let shift = -semitones / self.semitones.max(0.5);
        let mut output = uv;
        for (channel, bands) in self.channels.iter_mut().enumerate() {
            let mut real = [[0.0; MAX_BANDS]; 2];
            for (i, (band, cfg)) in bands.iter_mut().zip(&self.config).enumerate() {
                for dir in 0..2 {
                    let [z1, z2] = &mut band.z[dir];
                    *z1 = *z1 * cfg.pole + Complex32::new(cfg.drive * uv[dir][channel], 0.0);
                    *z2 = *z2 * cfg.pole + *z1 * cfg.drive;
                    real[dir][i] = (*z2 * cfg.phase).re;
                    let magnitude = z2.norm_sqr().sqrt();
                    band.fast[dir] = magnitude + env_pole * (band.fast[dir] - magnitude);
                }
            }
            if self.control == 0 {
                let mut gain = [[0.0; MAX_BANDS]; 2];
                let mut before = [0.0; 2];
                let mut after = [0.0; 2];
                for (i, band) in bands.iter().enumerate() {
                    let position = (i as f32 + shift).clamp(0.0, (count - 1) as f32);
                    let first = position as usize;
                    let next = (first + 1).min(count - 1);
                    for dir in 0..2 {
                        let envelope = band.fast[dir];
                        let target = blend(
                            bands[first].fast[dir],
                            bands[next].fast[dir],
                            position.fract(),
                        );
                        let ratio = ((target + 0.00015) / (envelope + 0.00015)).clamp(0.06, 16.0);
                        gain[dir][i] = ratio.powf(1.45).clamp(0.04, 18.0);
                        before[dir] += envelope * envelope;
                        let output = envelope * gain[dir][i];
                        after[dir] += output * output;
                    }
                }
                let correction: [f32; 2] = std::array::from_fn(|dir| {
                    if after[dir] > 1.0e-10 {
                        (before[dir] / after[dir]).sqrt().clamp(0.45, 2.2)
                    } else {
                        1.0
                    }
                });
                for (i, band) in bands.iter_mut().enumerate() {
                    for dir in 0..2 {
                        band.step[dir] = (gain[dir][i] * correction[dir] - band.gain[dir]) * 0.125;
                    }
                }
            }
            let mut sum = [0.0; 2];
            for (i, (band, cfg)) in bands.iter_mut().zip(&self.config).enumerate() {
                for dir in 0..2 {
                    band.gain[dir] += band.step[dir];
                    sum[dir] += cfg.gain * real[dir][i] * band.gain[dir];
                }
            }
            if self.mosaic_mix > 0.0 {
                for dir in 0..2 {
                    output[dir][channel] = blend(uv[dir][channel], sum[dir], self.mosaic_mix);
                }
            }
        }
        self.control = (self.control + 1) & 7;
        output
    }

    pub(super) fn process(
        &mut self,
        a: [f32; 2],
        b: [f32; 2],
        pad: &Pad,
        contour: Option<&Contour>,
    ) -> [[f32; 2]; 2] {
        let sample = std::array::from_fn(|channel| {
            Self::channel(
                &self.config,
                &mut self.channels[channel],
                [a[channel], b[channel]],
                pad,
                self.poles,
                self.semitones,
                self.smooth,
                self.control == 0,
                if channel == 0 { contour } else { None },
            )
        });
        self.control = (self.control + 1) & 7;
        sample
    }

    #[allow(clippy::too_many_arguments)]
    fn channel(
        config: &[BandConfig],
        bands: &mut [Band],
        inputs: [f32; 2],
        pad: &Pad,
        [attack, release, slow]: [f32; 3],
        semitones: f32,
        smooth: bool,
        update: bool,
        contour: Option<&Contour>,
    ) -> [f32; 2] {
        let m = pad.morph.clamp(0.0, 1.0);
        for (band, cfg) in bands.iter_mut().zip(config) {
            for (source, input) in inputs.into_iter().enumerate() {
                let [z1, z2] = &mut band.z[source];
                *z1 = *z1 * cfg.pole + Complex32::new(cfg.drive * input, 0.0);
                *z2 = *z2 * cfg.pole + *z1 * cfg.drive;
                let amplitude = z2.norm_sqr().sqrt();
                let coef = if amplitude > band.fast[source] {
                    attack
                } else {
                    release
                };
                band.fast[source] = amplitude + coef * (band.fast[source] - amplitude);
                band.slow[source] = amplitude + slow * (band.slow[source] - amplitude);
            }
        }
        let edge = m.min(1.0 - m);
        let edge_taper = smoothstep(edge / 0.10);
        if update {
            Self::update_gains(bands, pad, semitones, smooth, m, edge_taper, contour);
        }

        let mut bank = [Complex32::default(); 2];
        let mut wet = [Complex32::default(); 2];
        for (band, cfg) in bands.iter_mut().zip(config) {
            let cal = band.z.map(|stage| stage[1] * cfg.phase);
            for source in 0..2 {
                band.gain[source] += band.step[source];
                bank[source] += cal[source] * cfg.gain;
                wet[source] += cal[1 - source] * (cfg.gain * band.gain[source]);
            }
        }
        let level = bank[0].norm().max(bank[1].norm());
        let arch = (PI * m).sin();
        let dir_arch = (PI * pad.direction.clamp(0.0, 1.0)).sin();
        let ceiling = level * (1.0 - 0.14 * arch - 0.16 * dir_arch * arch);
        let output = wet.map(|z| {
            let magnitude = z.norm();
            let scale = if magnitude > ceiling && level > 1e-5 {
                blend(1.0, ceiling / magnitude, edge_taper)
            } else {
                1.0
            };
            z.re * scale
        });
        let depth = smoothstep(edge / 0.02);
        if m < 0.5 {
            let weight = depth * smoothstep(2.0 * m);
            std::array::from_fn(|i| inputs[i] * (1.0 - weight) + output[i] * weight)
        } else {
            let end = smoothstep((m - 0.85) / 0.08);
            std::array::from_fn(|i| {
                let other = 1 - i;
                inputs[other] + depth * (output[i] - bank[other].re)
                    - depth * (1.0 - end) * (inputs[other] - bank[other].re)
            })
        }
    }

    fn update_gains(
        bands: &mut [Band],
        pad: &Pad,
        semitones: f32,
        smooth: bool,
        m: f32,
        edge_taper: f32,
        contour: Option<&Contour>,
    ) {
        let count = bands.len();
        let gamma = blend(1.0, 0.25 + 1.45 * pad.gamma, edge_taper);
        let crest = pad.crest * if smooth { 0.65 } else { 1.65 } * edge_taper;
        let guide = 1.0 - smoothstep((m - 0.5) * 2.0);
        let mut env = [[0.0; MAX_BANDS]; 2];
        let mut sum = [0.0; 2];
        let mut max = [0.0_f32; 2];
        for (i, band) in bands.iter().enumerate() {
            for source in 0..2 {
                let accent =
                    (band.fast[source] / (band.slow[source] + 1e-5) - 1.15).clamp(0.0, 3.0);
                env[source][i] = band.fast[source] * (1.0 + crest * accent);
                sum[source] += env[source][i];
                max[source] = max[source].max(band.fast[source]);
            }
        }
        if smooth {
            let previous = env;
            for (row, previous) in env.iter_mut().zip(previous) {
                for i in 1..count - 1 {
                    row[i] = 0.15 * previous[i - 1] + 0.70 * previous[i] + 0.15 * previous[i + 1];
                }
            }
        }
        let shift = -pad.formant / semitones;
        let average = sum.map(|v| (v / count as f32 + 1e-5).ln());
        let regularization = max.map(|v| (0.22 * v).max(0.00018));
        for (i, band) in bands.iter_mut().enumerate() {
            let position = (i as f32 + shift).clamp(0.0, (count - 1) as f32);
            let first = position as usize;
            let next = (first + 1).min(count - 1);
            let levels = env
                .each_ref()
                .map(|env| blend(env[first], env[next], position.fract()));
            if let Some(contour) = contour {
                contour.write(
                    i * 64 / count,
                    ((levels[0] + levels[1]) * 2.5).clamp(0.0, 1.0),
                );
            }
            let logs = std::array::from_fn::<_, 2, _>(|source| {
                average[source] + gamma * ((levels[source] + 1e-6).ln() - average[source]).max(-6.9)
            });
            for source in 0..2 {
                let other = 1 - source;
                let target = (guide * logs[source] + (1.0 - guide) * logs[other]).exp();
                let reg = regularization[other];
                let raw = ((target + reg) / (band.fast[other] + reg)).min(3.5);
                band.step[source] = (blend(1.0, raw, edge_taper) - band.gain[source]) * 0.125;
            }
        }
    }
}
