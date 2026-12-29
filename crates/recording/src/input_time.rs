// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::ops::Range;

/// The frames of an input beside the take's clock when each runs at its own rate.
/// Both count from the same instant, so rounding never adds up over a take.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputTime {
    clock: u32,
    input: u32,
}

impl InputTime {
    /// Both rates are nonzero.
    pub fn new(clock_rate: u32, input_rate: u32) -> Self {
        Self {
            clock: clock_rate,
            input: input_rate,
        }
    }

    pub fn input_rate(self) -> u32 {
        self.input
    }

    pub(crate) fn is_shared(self) -> bool {
        self.clock == self.input
    }

    /// The input frame nearest to a clock position. An open end stays open.
    pub fn input_frame(self, clock_frame: u64) -> u64 {
        if self.is_shared() || clock_frame == u64::MAX {
            return clock_frame;
        }
        let (clock, input) = (u128::from(self.clock), u128::from(self.input));
        saturate((2 * u128::from(clock_frame) * input + clock) / (2 * clock))
    }

    /// The last clock position whose input frames have all passed by `input_frame`.
    pub fn clock_frame(self, input_frame: u64) -> u64 {
        if self.is_shared() || input_frame == u64::MAX {
            return input_frame;
        }
        let (clock, input) = (u128::from(self.clock), u128::from(self.input));
        saturate(((2 * u128::from(input_frame) + 1) * clock - 1) / (2 * input))
    }

    /// Whole input frames from one clock position to another, which may be the earlier one.
    pub(crate) fn offset(self, from: u64, to: u64) -> i64 {
        let frames = i64::try_from(self.input_frame(from.abs_diff(to))).unwrap_or(i64::MAX);
        if to < from { -frames } else { frames }
    }

    /// The clock frames that a number of input frames lasts, and the rest of the last one.
    pub(crate) fn clock_position(self, input_frames: i64) -> (i64, f64) {
        let (clock, input) = (i128::from(self.clock), i128::from(self.input));
        let scaled = i128::from(input_frames) * clock;
        let frames = i64::try_from(scaled.div_euclid(input)).unwrap_or(i64::MAX);
        (
            frames,
            scaled.rem_euclid(input) as f64 / f64::from(self.input),
        )
    }

    /// The first clock position that leaves out no input before `input_frame`.
    pub(crate) fn clock_end(self, input_frame: u64) -> u64 {
        if self.is_shared() || matches!(input_frame, 0 | u64::MAX) {
            return input_frame;
        }
        let (clock, input) = (u128::from(self.clock), u128::from(self.input));
        saturate(((2 * u128::from(input_frame) - 1) * clock).div_ceil(2 * input))
    }

    pub(crate) fn input_range(self, clock: &Range<u64>) -> Range<u64> {
        self.input_frame(clock.start)..self.input_frame(clock.end)
    }

    /// Input frames that one clock frame can span. A take cut at the last observed input can be
    /// this much longer than the input that reached the disk.
    pub(crate) fn frames_per_clock(self) -> u64 {
        if self.is_shared() {
            0
        } else {
            u64::from(self.input.div_ceil(self.clock))
        }
    }
}

fn saturate(frame: u128) -> u64 {
    u64::try_from(frame).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_inverses_bracket_the_nearest_input_frame_at_every_rate_pair() {
        for clock_rate in [44_100, 48_000, 96_000] {
            for input_rate in [44_100, 48_000, 96_000] {
                let time = InputTime::new(clock_rate, input_rate);
                let hour = u64::from(input_rate) * 3_600;
                for frame in (0..400).chain(hour - 200..hour + 200) {
                    let last = time.clock_frame(frame);
                    assert!(time.input_frame(last) <= frame);
                    assert!(time.input_frame(last + 1) > frame);
                    let first = time.clock_end(frame);
                    assert!(time.input_frame(first) >= frame);
                    assert!(first == 0 || time.input_frame(first - 1) < frame);
                    assert!(time.input_frame(first) - frame <= time.frames_per_clock());
                }
                assert_eq!(
                    time.input_frame(u64::from(clock_rate) * 3_600),
                    hour,
                    "an hour of the clock is an hour of input"
                );
                assert_eq!(time.input_frame(u64::MAX), u64::MAX);
            }
        }
    }
}
