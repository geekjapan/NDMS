// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::{TruePeakCoeffs, TruePeakMeter, true_peak_coeffs};

use crate::Frame;

pub(super) struct TruePeak {
    channels: [TruePeakMeter; 2],
    coefficients: TruePeakCoeffs,
    peak: f32,
}

impl Default for TruePeak {
    fn default() -> Self {
        Self {
            channels: [TruePeakMeter::default(); 2],
            coefficients: true_peak_coeffs(),
            peak: 0.0,
        }
    }
}

impl TruePeak {
    pub fn feed(&mut self, frames: &[Frame]) {
        for &frame in frames {
            for (meter, sample) in self.channels.iter_mut().zip(frame) {
                self.peak = self.peak.max(meter.detect(sample, &self.coefficients));
            }
        }
    }

    pub fn gain(mut self) -> f32 {
        // Drain the delayed FIR against silence beyond the exported range.
        self.feed(&[[0.0; 2]; 15]);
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
        // Nota's pinned native TruePeakMeter measures 0.631176293 for this pair.
        assert!((peak.gain() * 0.631_176_3 - 0.891_250_9).abs() < 1e-6);
    }
}
