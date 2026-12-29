// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Export peak measurement adapted from TruePeakScanner.cs in Nota at ea4778c2.

use crate::Frame;

/// The largest sample or Catmull-Rom value between two samples. The native limiter's meter
/// reads up to 1 dB more from a short pulse, but Nota does not normalize with it.
#[derive(Default)]
pub(super) struct TruePeak {
    last: [Frame; 3],
    seen: usize,
    peak: f32,
}

impl TruePeak {
    pub fn feed(&mut self, frames: &[Frame]) {
        for &frame in frames {
            let [first, second, third] = self.last;
            for (channel, &sample) in frame.iter().enumerate() {
                self.peak = self.peak.max(sample.abs());
                if self.seen >= 3 {
                    self.segment([first, second, third, frame].map(|frame| frame[channel]));
                }
            }
            self.last = [second, third, frame];
            self.seen = (self.seen + 1).min(3);
        }
    }

    fn segment(&mut self, [p0, p1, p2, p3]: [f32; 4]) {
        let c1 = 0.5 * (p2 - p0);
        let c2 = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
        let c3 = 0.5 * (p3 - p0) + 1.5 * (p1 - p2);
        for t in [0.25, 0.5, 0.75] {
            self.peak = self.peak.max((((c3 * t + c2) * t + c1) * t + p1).abs());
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
        peak.feed(&[[0.0; 2], [0.1, -0.5]]);
        peak.feed(&[[0.1, -0.5]]);
        // The segment needs the sample after it (TruePeakScanner.cs 41-46).
        assert_eq!(peak.gain(), 0.891_250_9 / 0.5);
        peak.feed(&[[0.0; 2]]);
        assert_eq!(peak.gain(), 0.891_250_9 / 0.5625);
    }
}
