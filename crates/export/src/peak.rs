// SPDX-License-Identifier: AGPL-3.0-only
// Catmull-Rom export peak scan adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Frame;

#[derive(Default)]
pub(super) struct TruePeak {
    history: [Frame; 3],
    seen: usize,
    peak: f32,
}

impl TruePeak {
    pub fn feed(&mut self, frames: &[Frame]) {
        for &frame in frames {
            self.peak = self.peak.max(frame[0].abs()).max(frame[1].abs());
            if self.seen >= self.history.len() {
                for (channel, p3) in frame.into_iter().enumerate() {
                    let [p0, p1, p2] = self.history.map(|sample| sample[channel]);
                    let c1 = 0.5 * (p2 - p0);
                    let c2 = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
                    let c3 = 0.5 * (p3 - p0) + 1.5 * (p1 - p2);
                    for t in [0.25, 0.5, 0.75] {
                        let value = ((c3 * t + c2) * t + c1) * t + p1;
                        self.peak = self.peak.max(value.abs());
                    }
                }
            }
            self.history.rotate_left(1);
            self.history[2] = frame;
            self.seen = (self.seen + 1).min(self.history.len());
        }
    }

    pub fn gain(&self) -> f32 {
        if self.peak > 1e-6 {
            0.891_250_9 / self.peak
        } else {
            1.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_inter_sample_peaks_across_block_boundaries() {
        let mut peak = TruePeak::default();
        peak.feed(&[[0.0; 2], [0.5; 2]]);
        peak.feed(&[[0.5; 2]]);
        peak.feed(&[[0.0; 2]]);
        assert!((peak.gain() * 0.5625 - 0.891_250_9).abs() < 1e-6);
    }
}
