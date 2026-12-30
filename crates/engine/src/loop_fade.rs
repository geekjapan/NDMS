// SPDX-License-Identifier: AGPL-3.0-only
// Loop seam fade adapted from Nota RenderBlockLoop.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f64::consts::PI;

use crate::MIX_FRAMES;

/// Main's 1.5 ms fade to silence before a loop seam and back up after it.
pub(crate) struct LoopFade {
    length: usize,
    /// Frames still to fade in since the last wrap.
    fade_in: usize,
    /// The gains down to the seam and back up from it.
    gains: [[f32; MIX_FRAMES]; 2],
}

impl LoopFade {
    pub(crate) fn new(rate: f64) -> Self {
        Self {
            length: ((rate * 0.0015) as usize).clamp(8, 96),
            fade_in: 0,
            gains: [[1.0; MIX_FRAMES]; 2],
        }
    }

    pub(crate) fn wrap(&mut self) {
        self.fade_in = self.length;
    }

    /// A seek or a stop leaves no seam to fade from.
    pub(crate) fn cancel(&mut self) {
        self.fade_in = 0;
    }

    pub(crate) fn continue_from(&mut self, previous: &Self) {
        if self.length == previous.length {
            self.fade_in = previous.fade_in;
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.fade_in > 0
    }

    /// Gains for the next `frames`, which end at or before the seam. The mix takes the fade down
    /// first and the fade up second, because a loop shorter than the fade has both on the same
    /// frame (RenderBlockLoop.cpp 650-660).
    pub(crate) fn gains(&mut self, frames: usize, until_wrap: Option<u64>) -> [Option<&[f32]>; 2] {
        let length = self.length;
        let gain = |distance: usize| {
            (0.5 - 0.5 * (PI * distance as f64 / (length + 1) as f64).cos()) as f32
        };
        let [down, up] = &mut self.gains;
        let down = until_wrap
            .and_then(|frames| usize::try_from(frames).ok())
            .filter(|&until_wrap| until_wrap < frames + length)
            .map(|until_wrap| {
                let gains = &mut down[..frames];
                gains.fill(1.0);
                for (i, value) in gains
                    .iter_mut()
                    .enumerate()
                    .take(until_wrap)
                    .skip(until_wrap.saturating_sub(length))
                {
                    *value = gain(until_wrap - i);
                }
                &*gains
            });
        let up = (self.fade_in > 0).then(|| {
            let gains = &mut up[..frames];
            gains.fill(1.0);
            let start = length - self.fade_in + 1;
            for (i, value) in gains.iter_mut().take(self.fade_in).enumerate() {
                *value = gain(start + i);
            }
            &*gains
        });
        self.fade_in -= self.fade_in.min(frames);
        [down, up]
    }
}
