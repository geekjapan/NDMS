// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's Oversampler.cpp, ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Polyphase allpass recurrence as in HIIR (Laurent de Soras, 2020, WTFPL v2).

use crate::Frame;

const STAGES: [&[f32]; 3] = [
    &[
        0.017_347_915,
        0.067_150_48,
        0.143_307_39,
        0.237_451_31,
        0.340_855_5,
        0.446_011_13,
        0.547_531_1,
        0.642_385_9,
        0.729_689_3,
        0.810_299_6,
        0.886_445_16,
        0.961_506_07,
    ],
    &[
        0.029_113_887,
        0.116_384_03,
        0.263_377_88,
        0.478_854_54,
        0.789_840_64,
    ],
    &[0.056_028_69, 0.243_895_2, 0.647_499_6],
];

#[derive(Default)]
struct Section([Frame; 14]);

impl Section {
    fn run(&mut self, mut pair: [Frame; 2], coeffs: &[f32]) -> [Frame; 2] {
        for (i, coefficient) in coeffs.iter().copied().enumerate() {
            let sample = &mut pair[i % 2];
            let last_input = self.0[i];
            let last_output = self.0[i + 2];
            self.0[i] = *sample;
            for channel in 0..2 {
                sample[channel] =
                    (sample[channel] - last_output[channel]) * coefficient + last_input[channel];
            }
        }
        self.0[coeffs.len()] = pair[coeffs.len() % 2];
        self.0[coeffs.len() + 1] = pair[1 - coeffs.len() % 2];
        pair
    }
}

#[derive(Default)]
pub(crate) struct Oversampler {
    up: [Section; 3],
    down: [Section; 3],
    stages: usize,
}

impl Oversampler {
    pub(crate) fn set(&mut self, stages: usize) {
        if self.stages != stages {
            *self = Self {
                stages,
                ..Self::default()
            };
        }
    }

    pub(crate) fn run(&mut self, frame: Frame, mut process: impl FnMut(Frame) -> Frame) -> Frame {
        let mut data = [[0.0; 2]; 8];
        data[0] = frame;
        for (stage, coefficients) in STAGES.iter().enumerate().take(self.stages) {
            let inputs = data;
            for (i, input) in inputs.into_iter().take(1 << stage).enumerate() {
                let [a, b] = self.up[stage].run([input, input], coefficients);
                data[2 * i] = a;
                data[2 * i + 1] = b;
            }
        }
        for frame in &mut data[..1 << self.stages] {
            *frame = process(*frame);
        }
        for stage in (0..self.stages).rev() {
            for i in 0..1 << stage {
                let [a, b] = self.down[stage].run([data[2 * i + 1], data[2 * i]], STAGES[stage]);
                data[i] = [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
            }
        }
        data[0]
    }
}
