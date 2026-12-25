// SPDX-License-Identifier: AGPL-3.0-only
// Layout adapted from Nota's LevelHistory.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::{Frame, LayerWaves, observation::WaveWriter};

pub(super) const LENGTHS: [usize; 3] = [1536, 1536, 2048];

pub(super) struct EchoMeter {
    wave: WaveWriter<3>,
    count: usize,
    bucket: usize,
    column: [f32; 2],
    current: [f32; 3],
    pub peaks: [f32; 3],
    decay: f32,
}

impl EchoMeter {
    pub fn new(rate: f64) -> Self {
        let mut meter = Self {
            wave: WaveWriter::new(LENGTHS),
            count: 0,
            bucket: (rate * 0.004).round().max(1.0) as usize,
            column: [0.0; 2],
            current: [0.0; 3],
            peaks: [0.0; 3],
            decay: 0.0,
        };
        meter.reset();
        meter
    }

    pub fn begin(&mut self, frames: usize, rate: f64) {
        self.current = [0.0; 3];
        self.decay = (-(frames as f64) / (0.3 * rate)).exp() as f32;
        self.wave.begin();
    }

    pub fn push(&mut self, input: Frame, wet: Frame, output: Frame, wet_mono: f32, wet_gain: f32) {
        let peak = |frame: Frame| frame[0].abs().max(frame[1].abs());
        self.column[0] = self.column[0].max(peak(input));
        self.column[1] = self.column[1].max(peak(wet));
        self.wave.push(2, wet_mono);
        self.count += 1;
        if self.count >= self.bucket {
            for (channel, peak) in self.column.iter().enumerate() {
                self.wave.push(channel, 20.0 * peak.max(1e-6).log10());
            }
            self.column = [0.0; 2];
            self.count = 0;
        }
        self.current[0] = self.current[0].max(peak(wet) * wet_gain);
        self.current[1] = self.current[1].max(output[0].abs());
        self.current[2] = self.current[2].max(output[1].abs());
    }

    pub fn end(&mut self) {
        for (held, peak) in self.peaks.iter_mut().zip(self.current) {
            *held = peak.max(*held * self.decay);
        }
        self.wave.end();
    }

    pub fn silence(&mut self, frames: usize, rate: f64) {
        self.begin(frames, rate);
        for _ in 0..frames {
            self.push([0.0; 2], [0.0; 2], [0.0; 2], 0.0, 0.0);
        }
        self.end();
    }

    pub fn readback(&self) -> LayerWaves {
        self.wave.readback()
    }

    pub fn reset(&mut self) {
        self.count = 0;
        self.column = [0.0; 2];
        self.current = [0.0; 3];
        self.peaks = [0.0; 3];
        self.wave.fill([-120.0, -120.0, 0.0]);
    }
}
