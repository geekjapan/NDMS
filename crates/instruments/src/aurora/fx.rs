// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Effects adapted from WavetableSynth.cpp at Nota ea4778c2.

use std::f64::consts::TAU;

use crate::dsp::{exp_map, phase_wrap, steps, tanh_precise};

use super::params::{Param::*, Params};

const REVERB_TAIL: f64 = 11.0;
const SHORT_TAIL: f64 = 0.05;

pub(crate) fn automation_release(id: &str, peak: f32, sample_rate: f64) -> u64 {
    let frames = |seconds: f64| (sample_rate * seconds).ceil() as u64;
    let release =
        |value| crate::dsp::release_frames(crate::dsp::rate(value, 0.002, 4., sample_rate));
    // The engine takes the maximum across lanes, so each bound must cover
    // the combination of a longer release and an effect opened on a dry patch.
    match id {
        "release" => release(peak.clamp(0., 1.)).saturating_add(frames(SHORT_TAIL)),
        "fxreverb" if peak > 1e-4 => release(1.).saturating_add(frames(REVERB_TAIL)),
        "fxreverbon" if peak > 0.5 => release(1.).saturating_add(frames(REVERB_TAIL)),
        "fxchorus" if peak > 1e-4 => frames(SHORT_TAIL),
        "fxchoruson" | "fxdriveon" if peak > 0.5 => frames(SHORT_TAIL),
        "fxtone" => frames(SHORT_TAIL),
        _ => 0,
    }
}

struct Delay {
    buffer: Vec<f32>,
    index: usize,
    store: f32,
}

impl Delay {
    fn new(frames: usize) -> Self {
        Self {
            buffer: vec![0.0; frames],
            index: 0,
            store: 0.0,
        }
    }

    fn read(&self) -> f32 {
        self.buffer[self.index]
    }

    fn push(&mut self, input: f32) {
        self.buffer[self.index] = input;
        self.index = (self.index + 1) % self.buffer.len();
    }

    fn clear(&mut self) {
        self.buffer.fill(0.0);
        self.index = 0;
        self.store = 0.0;
    }
}

pub(super) struct Effects {
    pan: [f32; 2],
    gain: f32,
    drive: f32,
    drive_mode: usize,
    drive_normalization: f32,
    tone: f32,
    tone_state: [f32; 2],
    chorus: f32,
    chorus_voices: usize,
    chorus_increment: f64,
    chorus_phase: f64,
    chorus_delay: Delay,
    reverb: f32,
    reverb_feedback: f32,
    reverb_damping: f32,
    comb: [Delay; 4],
    allpass: [Delay; 2],
    sample_rate: f64,
}

impl Effects {
    pub(super) fn set_drive(&mut self, p: &Params, drive_modifier: f64) {
        let drive = if p[FxDriveOn] > 0.5 {
            (f64::from(p[FxDrive]) + drive_modifier).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        self.drive_mode = steps(p[FxDriveMode], 2.);
        self.tone = if p[FxDriveOn] > 0.5 {
            (p[FxTone] - 0.5) * 2.
        } else {
            0.
        };
        self.drive = drive;
        self.drive_normalization = 1.0 / tanh_precise((1.0 + drive * 8.0) * 0.7 + 1.0);
    }

    pub(super) fn set_chorus(&mut self, p: &Params) {
        self.chorus = if p[FxChorusOn] > 0.5 { p[FxChorus] } else { 0. };
        self.chorus_voices = 1 << steps(p[FxChorusVoices], 2.);
        self.chorus_increment = exp_map(p[FxChorusRate], 0.1, 6.) / self.sample_rate;
    }

    pub(super) fn set_reverb(&mut self, p: &Params) {
        let mode = steps(p[FxReverbMode], 2.);
        let feedback = [0.76, 0.86, 0.83][mode];
        self.reverb = if p[FxReverbOn] > 0.5 { p[FxReverb] } else { 0. };
        self.reverb_feedback = (feedback + (p[FxReverbSize] - 0.5) * 0.16).clamp(0.5, 0.96);
        self.reverb_damping = [0.45, 0.72, 0.18][mode];
    }

    pub(super) fn set_gain(&mut self, value: f32) {
        self.gain = value;
    }

    pub(super) fn set_pan(&mut self, value: f32) {
        let pan = (value - 0.5) * 2.;
        let angle = (pan + 1.) * 0.25 * std::f32::consts::PI;
        self.pan = [angle.cos(), angle.sin()];
    }

    pub(super) fn new(p: &Params, drive_modifier: f64, sample_rate: f64) -> Self {
        let delay = |length| Delay::new((length * sample_rate / 44_100.0) as usize + 1);
        let mut effects = Self {
            pan: [0.; 2],
            gain: p[Gain],
            drive: 0.,
            drive_mode: 0,
            drive_normalization: 1.,
            tone: 0.,
            tone_state: [0.0; 2],
            chorus: 0.,
            chorus_voices: 1,
            chorus_increment: 0.,
            chorus_phase: 0.0,
            chorus_delay: Delay::new((sample_rate * 0.05) as usize + 2),
            reverb: 0.,
            reverb_feedback: 0.,
            reverb_damping: 0.,
            comb: [1116.0, 1188.0, 1277.0, 1356.0].map(delay),
            allpass: [556.0, 441.0].map(delay),
            sample_rate,
        };
        effects.set_drive(p, drive_modifier);
        effects.set_pan(p[OutPan]);
        effects.set_chorus(p);
        effects.set_reverb(p);
        effects
    }

    pub(super) fn reset(&mut self) {
        self.tone_state = [0.0; 2];
        self.chorus_phase = 0.0;
        self.chorus_delay.clear();
        self.comb
            .iter_mut()
            .chain(&mut self.allpass)
            .for_each(Delay::clear);
    }

    pub(super) fn anchor(&mut self, frames: f64) {
        self.chorus_phase = (frames * self.chorus_increment).rem_euclid(1.0);
    }

    pub(super) fn tail_frames(&self) -> u64 {
        let seconds = if self.reverb > 1e-4 {
            REVERB_TAIL
        } else if self.chorus > 1e-4 || self.tone != 0.0 {
            SHORT_TAIL
        } else {
            0.0
        };
        (self.sample_rate * seconds).ceil() as u64
    }

    pub(super) fn tick(&mut self, input: [f32; 2]) -> [f32; 2] {
        let mut signal = input.map(|sample| sample * 0.4);
        if self.drive > 1e-4 {
            signal = signal.map(|sample| {
                let d = 1.0 + self.drive * 8.0;
                let scaled = sample * d;
                match self.drive_mode {
                    1 => {
                        let u = scaled + 0.35 * sample * sample * d;
                        (u / (1.0 + u.abs())) / (1.0 - 1.0 / (d * 0.7 + 2.0))
                    }
                    2 => (std::f32::consts::FRAC_PI_2 * scaled.clamp(-3.0, 3.0)).sin() * 0.8,
                    _ => tanh_precise(scaled) * self.drive_normalization,
                }
            });
        }
        if self.tone != 0.0 {
            for (sample, state) in signal.iter_mut().zip(&mut self.tone_state) {
                let a = 0.12 + 0.55 * (1.0 - self.tone.abs());
                *state += (*sample - *state) * a;
                *sample = if self.tone < 0.0 {
                    *state + (*sample - *state) * (1.0 + self.tone)
                } else {
                    *sample + (*sample - *state) * self.tone * 1.4
                };
            }
        }
        if self.chorus > 1e-4 {
            signal = self.chorus(signal);
        }
        if self.reverb > 1e-4 {
            let level = self.reverb(signal) * self.reverb;
            signal = signal.map(|sample| sample + level);
        }
        std::array::from_fn(|i| (signal[i] * self.pan[i]) * self.gain)
    }

    fn chorus(&mut self, input: [f32; 2]) -> [f32; 2] {
        let delay = &mut self.chorus_delay;
        let len = delay.buffer.len();
        if len < 4 {
            return input;
        }
        let write = delay.index;
        delay.push((input[0] + input[1]) * 0.5);
        self.chorus_phase = phase_wrap(self.chorus_phase + self.chorus_increment);
        let mut taps = [0.0; 2];
        for k in 0..self.chorus_voices {
            let phase = phase_wrap(self.chorus_phase + k as f64 / self.chorus_voices as f64);
            let frames = (0.008 + 0.006 * (TAU * phase).sin()) * self.sample_rate;
            let read = (write as f64 - frames).rem_euclid(len as f64);
            let next = read as usize;
            let from = delay.buffer[next % len];
            let to = delay.buffer[(next + 1) % len];
            taps[k % 2] += from + (to - from) * (read - next as f64) as f32;
        }
        if self.chorus_voices == 1 {
            taps[1] = taps[0];
        } else {
            taps = taps.map(|sample| sample / (self.chorus_voices / 2) as f32);
        }
        std::array::from_fn(|i| input[i] * (1.0 - self.chorus * 0.5) + taps[i] * self.chorus)
    }

    fn reverb(&mut self, input: [f32; 2]) -> f32 {
        let input = (input[0] + input[1]) * 0.015;
        let mut mix = 0.0;
        for comb in &mut self.comb {
            let out = comb.read();
            comb.store = out * (1.0 - self.reverb_damping) + comb.store * self.reverb_damping;
            comb.push(input + comb.store * self.reverb_feedback);
            mix += out;
        }
        for allpass in &mut self.allpass {
            let out = allpass.read();
            allpass.push(mix + out * 0.5);
            mix = -mix + out;
        }
        mix
    }
}
