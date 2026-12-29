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
            self.flush_column();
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

    pub fn push_silence(&mut self, frames: usize, rate: f64) {
        self.begin(frames, rate);
        self.wave.push_repeated(2, 0.0, frames);

        let until_column = self.bucket - self.count;
        if frames >= until_column {
            self.flush_column();
            let remaining = frames - until_column;
            let columns = remaining / self.bucket;
            for layer in 0..2 {
                self.wave
                    .push_repeated(layer, 20.0 * 1e-6_f32.log10(), columns);
            }
            self.count = remaining % self.bucket;
        } else {
            self.count += frames;
        }
        self.end();
    }

    fn flush_column(&mut self) {
        for (channel, peak) in self.column.iter().enumerate() {
            self.wave.push(channel, 20.0 * peak.max(1e-6).log10());
        }
        self.column = [0.0; 2];
        self.count = 0;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_history_scrolls_without_callbacks_and_clears_the_spectrum() {
        let mut meter = EchoMeter::new(1000.0);
        let history = meter.readback();
        meter.begin(4, 1000.0);
        for _ in 0..4 {
            meter.push([1.0; 2], [1.0; 2], [1.0; 2], 1.0, 1.0);
        }
        meter.end();
        let mut level = [0.0; 1];
        assert_eq!(history.read(0, &mut level), 1);
        assert_eq!(level, [0.0]);

        std::thread::sleep(std::time::Duration::from_millis(80));
        for layer in [0, 1] {
            assert_eq!(history.read(layer, &mut level), 1);
            assert_eq!(level, [-120.0]);
        }
        assert_eq!(history.read(2, &mut level), 1);
        assert_eq!(level, [0.0]);
    }

    #[test]
    fn silent_history_keeps_partial_columns_and_resumes_at_the_same_position() {
        let rate = 1000.0;
        let mut samplewise = EchoMeter::new(rate);
        let mut batched = EchoMeter::new(rate);

        for silent_frames in [0, 1, 3, 5, LENGTHS[2] + 17, LENGTHS[0] * 4 + 4] {
            for meter in [&mut samplewise, &mut batched] {
                meter.begin(1, rate);
                meter.push([0.25, -0.5], [-0.75, 0.25], [0.125, -0.25], -0.25, 0.5);
                meter.end();
            }
            samplewise.silence(silent_frames, rate);
            batched.push_silence(silent_frames, rate);

            assert_eq!(
                samplewise.peaks.map(f32::to_bits),
                batched.peaks.map(f32::to_bits)
            );
            for (layer, len) in LENGTHS.into_iter().enumerate() {
                let mut expected = vec![0.0; len];
                let mut actual = vec![0.0; len];
                assert_eq!(samplewise.readback().read(layer as i32, &mut expected), len);
                assert_eq!(batched.readback().read(layer as i32, &mut actual), len);
                assert!(
                    expected
                        .iter()
                        .zip(actual)
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
            }
        }
    }
}
