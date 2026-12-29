// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// Keys effects from Nota ea4778c2.

use std::f32::consts::{FRAC_PI_2, PI, SQRT_2, TAU};
use std::f64::consts::TAU as TAU64;

use super::Params;
use crate::dsp::{exp_map, phase_wrap, steps, tanh_precise};

const CHORUS_FRAMES: usize = 8192;
const CYCLES_PER_BEAT: [f64; 8] = [0.25, 0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0];

#[derive(Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    state: [f32; 2],
}

impl Default for Biquad {
    fn default() -> Self {
        Self::new([1.0, 0.0, 0.0], [1.0, 0.0, 0.0])
    }
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self {
            b: b.map(|v| (v / a[0]) as f32),
            a: [(a[1] / a[0]) as f32, (a[2] / a[0]) as f32],
            state: [0.0; 2],
        }
    }

    fn tick(&mut self, sample: f32) -> f32 {
        let y = self.b[0].mul_add(sample, self.state[0]);
        self.state = [
            self.b[1].mul_add(sample, -self.a[0] * y) + self.state[1],
            self.b[2].mul_add(sample, -self.a[1] * y),
        ];
        y
    }

    fn basic(freq: f64, q: f64, sr: f64, high: bool) -> Self {
        let (s, c) = (TAU64 * freq.min(sr * 0.45) / sr).sin_cos();
        let alpha = s / (2.0 * q);
        let gain = (1.0 + if high { c } else { -c }) * 0.5;
        Self::new(
            [gain, if high { -2.0 * gain } else { 2.0 * gain }, gain],
            [1.0 + alpha, -2.0 * c, 1.0 - alpha],
        )
    }

    fn peak(freq: f64, q: f64, db: f64, sr: f64) -> Self {
        let (s, c) = (TAU64 * freq.min(sr * 0.45) / sr).sin_cos();
        let alpha = s / (2.0 * q);
        let g = 10.0_f64.powf(db / 40.0);
        Self::new(
            [1.0 + alpha * g, -2.0 * c, 1.0 - alpha * g],
            [1.0 + alpha / g, -2.0 * c, 1.0 - alpha / g],
        )
    }

    fn shelf(freq: f64, db: f64, sr: f64, high: bool) -> Self {
        let (s, c) = (TAU64 * freq.min(sr * 0.45) / sr).sin_cos();
        let g = 10.0_f64.powf(db / 40.0);
        let sum = g + 1.0;
        let delta = g - 1.0;
        let slope = g.sqrt() * s * std::f64::consts::SQRT_2;
        let w = if high { 1.0 } else { -1.0 };
        Self::new(
            [
                g * (sum + w * delta * c + slope),
                -w * 2.0 * g * (delta + w * sum * c),
                g * (sum + w * delta * c - slope),
            ],
            [
                sum - w * delta * c + slope,
                w * 2.0 * (delta - w * sum * c),
                sum - w * delta * c - slope,
            ],
        )
    }
}

pub(super) struct Effects {
    sample_rate: f64,
    pub(super) peaks: [f32; 2],
    dc: [f32; 2],
    dc_pole: f32,
    pre_on: bool,
    drive: f32,
    compensation: f32,
    eq: [Biquad; 2],
    cab: usize,
    cabinet: [[Biquad; 4]; 2],
    pub(super) trem_phase: f64,
    trem_increment: f64,
    trem_sync: Option<f64>,
    trem_on: bool,
    trem_depth: f32,
    trem_stereo: bool,
    phaser_phase: f64,
    phaser_increment: f64,
    phaser_depth: f32,
    phaser_on: bool,
    phaser_memory: [[f32; 5]; 2],
    chorus: Box<[[f32; 2]]>,
    chorus_position: usize,
    chorus_phase: [f64; 2],
    chorus_mix: f32,
    smooth: [f32; 4],
    smoothing: f32,
    volume: f32,
    pan: [f32; 2],
}

fn level(value: f32) -> f32 {
    if value <= 0.001 {
        0.
    } else if value >= 0.8 {
        10.0_f32.powf((value - 0.8) * 1.5)
    } else {
        (value / 0.8).powi(3)
    }
}

fn stereo_pan(value: f32) -> [f32; 2] {
    let angle = value * FRAC_PI_2;
    [angle.cos() * SQRT_2, angle.sin() * SQRT_2]
}

fn shelf(high: bool, p: &Params, sr: f64) -> Biquad {
    let (freq, gain) = if high {
        (2500., p.treble)
    } else {
        (200., p.bass)
    };
    Biquad::shelf(freq, f64::from((gain - 0.5) * 24.), sr, high)
}

impl Effects {
    pub(super) fn set_control(&mut self, id: &str, p: &Params) {
        let sr = self.sample_rate;
        match id {
            "volume" => self.volume = level(p.volume),
            "pan" => self.pan = stereo_pan(p.pan),
            "preon" => self.pre_on = p.preon >= 0.5,
            "drive" => {
                self.drive = exp_map(p.drive, 1., 14.) as f32;
                self.compensation = 1. / self.drive.powf(0.6);
            }
            "bass" | "treble" => {
                let high = id == "treble";
                let filter = &mut self.eq[usize::from(high)];
                let state = filter.state;
                *filter = shelf(high, p, sr);
                filter.state = state;
            }
            "cab" if self.cab != steps(p.cab, 3.) => {
                self.cab = steps(p.cab, 3.);
                self.cabinet = [Self::cabinet(self.cab, sr); 2];
            }
            "tremon" => self.trem_on = p.tremon >= 0.5,
            "tremdepth" => self.trem_depth = p.tremdepth,
            "tremmode" => self.trem_stereo = p.tremmode >= 0.5,
            "tremrate" | "tremsync" => {
                self.trem_increment = exp_map(p.tremrate, 0.5, 15.) / sr;
                self.trem_sync =
                    (p.tremsync >= 0.5).then_some(CYCLES_PER_BEAT[steps(p.tremrate, 7.)]);
            }
            "phaseron" => self.phaser_on = p.phaseron >= 0.5,
            "phaserrate" => self.phaser_increment = exp_map(p.phaserrate, 0.05, 5.) / sr,
            "phaserdepth" => self.phaser_depth = p.phaserdepth,
            "choruson" | "chorusmix" => {
                self.chorus_mix = if p.choruson >= 0.5 { p.chorusmix } else { 0. }
            }
            _ => {}
        }
    }

    fn cabinet(cab: usize, sr: f64) -> [Biquad; 4] {
        match cab {
            1 => [
                Biquad::basic(45.0, 0.7, sr, true),
                Biquad::peak(110.0, 1.0, 3.0, sr),
                Biquad::peak(900.0, 0.8, -2.0, sr),
                Biquad::basic(6000.0, 0.7, sr, false),
            ],
            2 => [
                Biquad::basic(120.0, 0.7, sr, true),
                Biquad::peak(1600.0, 0.9, 4.0, sr),
                Biquad::peak(300.0, 1.0, 1.5, sr),
                Biquad::basic(4500.0, 0.8, sr, false),
            ],
            3 => [
                Biquad::basic(25.0, 0.7, sr, true),
                Biquad::default(),
                Biquad::default(),
                Biquad::basic(16_000.0, 0.7, sr, false),
            ],
            _ => [Biquad::default(); 4],
        }
    }

    pub(super) fn new(p: &Params, sr: f64) -> Self {
        let cab = steps(p.cab, 3.);
        let drive = exp_map(p.drive, 1., 14.) as f32;
        Self {
            sample_rate: sr,
            peaks: [0.0; 2],
            dc: [0.0; 2],
            dc_pole: 1.0 - (TAU64 * 12.0 / sr).min(1.0) as f32,
            pre_on: p.preon >= 0.5,
            drive,
            compensation: 1. / drive.powf(0.6),
            eq: [shelf(false, p, sr), shelf(true, p, sr)],
            cab,
            cabinet: [Self::cabinet(cab, sr); 2],
            trem_phase: 0.0,
            trem_increment: exp_map(p.tremrate, 0.5, 15.0) / sr,
            trem_sync: (p.tremsync >= 0.5).then_some(CYCLES_PER_BEAT[steps(p.tremrate, 7.0)]),
            trem_depth: p.tremdepth,
            trem_on: p.tremon >= 0.5,
            trem_stereo: p.tremmode >= 0.5,
            phaser_phase: 0.0,
            phaser_increment: exp_map(p.phaserrate, 0.05, 5.0) / sr,
            phaser_depth: p.phaserdepth,
            phaser_on: p.phaseron >= 0.5,
            phaser_memory: [[0.0; 5]; 2],
            chorus: vec![[0.0; 2]; CHORUS_FRAMES].into_boxed_slice(),
            chorus_position: 0,
            chorus_phase: [0.0, 0.37],
            chorus_mix: if p.choruson >= 0.5 { p.chorusmix } else { 0.0 },
            smooth: [0.0; 4],
            smoothing: 1.0 - (-1.0 / (0.01 * sr as f32)).exp(),
            volume: level(p.volume),
            pan: stereo_pan(p.pan),
        }
    }

    pub(super) fn clear_dc(&mut self) {
        self.dc = [0.0; 2];
    }

    pub(super) fn reset(&mut self) {
        self.clear_dc();
        for filter in &mut self.eq {
            filter.state = [0.0; 2];
        }
        for filter in self.cabinet.iter_mut().flatten() {
            filter.state = [0.0; 2];
        }
        self.trem_phase = 0.0;
        self.peaks = [0.0; 2];
        self.phaser_phase = 0.0;
        self.phaser_memory.fill([0.0; 5]);
        self.chorus.fill([0.0; 2]);
        self.chorus_phase = [0.0, 0.37];
        self.chorus_position = 0;
        self.smooth.fill(0.0);
    }

    pub(super) fn render(
        &mut self,
        mono: &[f32],
        output: &mut [[f32; 2]],
        beat: f64,
        spb: f64,
        playing: bool,
    ) {
        let sr = self.sample_rate;
        let targets = [
            if self.trem_on { self.trem_depth } else { 0. },
            f32::from(self.phaser_on),
            self.chorus_mix,
            self.volume,
        ];
        let trem_increment = if let Some(cpb) = self.trem_sync {
            if playing && self.trem_on {
                self.trem_phase = (beat * cpb).rem_euclid(1.0);
            }
            cpb / spb
        } else {
            self.trem_increment
        };
        let trem_normalizer = 1.0 / tanh_precise(2.2);
        for (&input, out) in mono.iter().zip(output) {
            let mut signal = self.dc_pole.mul_add(self.dc[1], input - self.dc[0]);
            self.dc = [input, signal];
            if self.pre_on {
                let d = signal * self.drive;
                signal =
                    (d / (1.0 + d.abs()) + 0.08 * d / d.mul_add(d, 1.0)) * self.compensation * 1.6;
                signal = self.eq[0].tick(signal);
                signal = self.eq[1].tick(signal);
            }
            for (smoothed, target) in self.smooth.iter_mut().zip(targets) {
                *smoothed = (target - *smoothed).mul_add(self.smoothing, *smoothed);
            }
            let [trem, phaser, chorus, volume] = self.smooth;
            let mut stereo = [signal; 2];
            if trem > 1e-4 {
                let modulation = tremolo_shape(self.trem_phase, trem_normalizer);
                stereo[0] *= 1.0 - trem * (1.0 + modulation) * 0.5;
                let right = if self.trem_stereo {
                    -modulation
                } else {
                    modulation
                };
                stereo[1] *= 1.0 - trem * (1.0 + right) * 0.5;
            }
            self.trem_phase = phase_wrap(self.trem_phase + trem_increment);
            if phaser > 1e-4 {
                self.phaser_phase = phase_wrap(self.phaser_phase + self.phaser_increment);
                for (channel, sample) in stereo.iter_mut().enumerate() {
                    let phase = self.phaser_phase as f32 + channel as f32 * 0.25;
                    let triangle = 1.0 - 4.0 * (phase.fract() - 0.5).abs();
                    let cutoff = 700.0 * (triangle * 1.7 * self.phaser_depth).exp2();
                    let t = (PI * cutoff.min(sr as f32 * 0.4) / sr as f32).tan();
                    let a = (t - 1.0) / (t + 1.0);
                    let memory = &mut self.phaser_memory[channel];
                    let mut shifted = memory[4].mul_add(0.35, *sample);
                    for stage in &mut memory[..4] {
                        let y = a.mul_add(shifted, *stage);
                        *stage = (-a).mul_add(y, shifted);
                        shifted = y;
                    }
                    memory[4] = shifted;
                    *sample = (0.5 * (*sample + shifted) - *sample).mul_add(phaser, *sample);
                }
            }
            self.chorus[self.chorus_position] = stereo;
            if chorus > 1e-4 {
                let base = (0.007 * sr) as f32;
                let depth = (0.0025 * sr) as f32;
                for (channel, sample) in stereo.iter_mut().enumerate() {
                    self.chorus_phase[channel] =
                        phase_wrap(self.chorus_phase[channel] + [0.52, 0.63][channel] / sr);
                    let phase =
                        (self.chorus_phase[channel] as f32).mul_add(TAU, [0.0, 1.7][channel]);
                    let delay = depth.mul_add(phase.sin(), base);
                    let tap =
                        (self.chorus_position as f32 - delay).rem_euclid(CHORUS_FRAMES as f32);
                    let index = tap as usize;
                    let weight = tap - index as f32;
                    let wet = self.chorus[index & (CHORUS_FRAMES - 1)][channel].mul_add(
                        1.0 - weight,
                        self.chorus[(index + 1) & (CHORUS_FRAMES - 1)][channel] * weight,
                    );
                    *sample = sample.mul_add(1.0 - 0.5 * chorus, wet * 0.7 * chorus);
                }
            }
            self.chorus_position = (self.chorus_position + 1) & (CHORUS_FRAMES - 1);
            for (channel, sample) in stereo.iter_mut().enumerate() {
                for eq in &mut self.cabinet[channel] {
                    *sample = eq.tick(*sample);
                }
                *sample *= volume * self.pan[channel];
            }
            if stereo.iter().all(|value| value.is_finite()) {
                out[0] += stereo[0];
                out[1] += stereo[1];
                for (peak, sample) in self.peaks.iter_mut().zip(stereo) {
                    *peak = (*peak * 0.9997).max(sample.abs());
                }
            } else {
                self.reset();
            }
        }
    }
}

pub(super) fn tremolo_shape(phase: f64, inverse_tanh: f32) -> f32 {
    let x = 2.2 * (phase as f32 * TAU).sin();
    // Keys.cpp fuses the tanhPrecise polynomial. Rounding each product changes the cabinet tail.
    let square = x * x;
    let numerator = x * square.mul_add(square.mul_add(378. + square, 17_325.), 135_135.);
    let denominator = square.mul_add(
        square.mul_add(square.mul_add(28., 3_150.), 62_370.),
        135_135.,
    );
    numerator / denominator * inverse_tanh
}
