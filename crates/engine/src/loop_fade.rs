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
    gains: [f32; MIX_FRAMES],
}

impl LoopFade {
    pub(crate) fn new(rate: f64) -> Self {
        Self {
            length: ((rate * 0.0015) as usize).clamp(8, 96),
            fade_in: 0,
            gains: [1.0; MIX_FRAMES],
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

    /// Gains for the next `frames`, which end at or before the seam, or `None` away from it.
    pub(crate) fn gains(&mut self, frames: usize, until_wrap: Option<u64>) -> Option<&[f32]> {
        let until_wrap = until_wrap
            .and_then(|frames| usize::try_from(frames).ok())
            .filter(|&until_wrap| until_wrap < frames + self.length);
        if self.fade_in == 0 && until_wrap.is_none() {
            return None;
        }
        let gains = &mut self.gains[..frames];
        gains.fill(1.0);
        let gain = |distance: usize| {
            (0.5 - 0.5 * (PI * distance as f64 / (self.length + 1) as f64).cos()) as f32
        };
        if let Some(until_wrap) = until_wrap {
            for (i, value) in gains
                .iter_mut()
                .enumerate()
                .take(until_wrap)
                .skip(until_wrap.saturating_sub(self.length))
            {
                *value = gain(until_wrap - i);
            }
        }
        // A loop shorter than the fade fades both ways on the same frame.
        let start = self.length - self.fade_in + 1;
        for (i, value) in gains.iter_mut().take(self.fade_in).enumerate() {
            *value *= gain(start + i);
        }
        self.fade_in -= self.fade_in.min(frames);
        Some(gains)
    }
}
