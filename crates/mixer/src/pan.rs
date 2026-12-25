// SPDX-License-Identifier: AGPL-3.0-only
// Pan gains adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::Frame;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Pan {
    left: Frame,
    right: Frame,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum PanLaw {
    Balance,
    Stereo,
}

impl Pan {
    pub(crate) fn diagonal(left: f32, right: f32) -> Self {
        Self {
            left: [left, 0.0],
            right: [0.0, right],
        }
    }

    pub(crate) fn track(pan: f32, gain: f32, law: PanLaw) -> Self {
        let pan = f64::from(pan.clamp(-1.0, 1.0));
        let (sin, cos) = ((pan + 1.0) * std::f64::consts::FRAC_PI_4).sin_cos();
        let (cross_left, cross_right) = match law {
            PanLaw::Balance => (0.0, 0.0),
            PanLaw::Stereo => ((-pan).max(0.0) * 0.5, pan.max(0.0) * 0.5),
        };
        Self {
            left: [(cos - cross_left) as f32 * gain, cross_left as f32 * gain],
            right: [cross_right as f32 * gain, (sin - cross_right) as f32 * gain],
        }
    }

    pub(crate) fn master(pan: f32, law: PanLaw) -> Self {
        if pan == 0.0 {
            return Self {
                left: [1.0, 0.0],
                right: [0.0, 1.0],
            };
        }
        let mut gains = Self::track(pan, std::f32::consts::SQRT_2, law);
        gains.left[0] = gains.left[0].min(1.0);
        gains.right[1] = gains.right[1].min(1.0);
        gains
    }

    pub(crate) fn apply_block(self, frames: &mut [Frame], finish: impl Fn(Frame) -> Frame) {
        if self.left[1] == 0.0 && self.right[0] == 0.0 {
            for [left, right] in frames {
                [*left, *right] = finish([self.left[0] * *left, self.right[1] * *right]);
            }
        } else {
            for frame in frames {
                *frame = finish(self.crossfeed(*frame));
            }
        }
    }

    pub(crate) fn apply(self, [left, right]: Frame) -> Frame {
        if self.left[1] == 0.0 && self.right[0] == 0.0 {
            return [self.left[0] * left, self.right[1] * right];
        }
        self.crossfeed([left, right])
    }

    fn crossfeed(self, [left, right]: Frame) -> Frame {
        [
            self.left[0] * left + self.left[1] * right,
            self.right[0] * left + self.right[1] * right,
        ]
    }
}
