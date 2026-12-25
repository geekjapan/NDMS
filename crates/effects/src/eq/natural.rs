// SPDX-License-Identifier: AGPL-3.0-only
// Half-band all-pass coefficients adapted from Nota's Oversampler.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Frame;

const COEFFICIENTS: [f32; 12] = [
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
];

#[derive(Default)]
struct HalfBand {
    history: [[Frame; 2]; 7],
}

impl HalfBand {
    fn process(&mut self, mut input: [Frame; 2]) -> [Frame; 2] {
        for (stage, coef) in COEFFICIENTS.chunks_exact(2).enumerate() {
            let previous_input = self.history[stage];
            let previous_output = self.history[stage + 1];
            self.history[stage] = input;
            for lane in 0..2 {
                for channel in 0..2 {
                    input[lane][channel] = coef[lane]
                        * (input[lane][channel] - previous_output[lane][channel])
                        + previous_input[lane][channel];
                }
            }
        }
        self.history[6] = input;
        input
    }
}

#[derive(Default)]
pub(crate) struct Natural {
    up: HalfBand,
    down: HalfBand,
}

impl Natural {
    pub(crate) fn upsample(&mut self, input: Frame) -> [Frame; 2] {
        self.up.process([input; 2])
    }

    pub(crate) fn downsample(&mut self, [even, odd]: [Frame; 2]) -> Frame {
        let [first, second] = self.down.process([odd, even]);
        [0.5 * (first[0] + second[0]), 0.5 * (first[1] + second[1])]
    }
}
