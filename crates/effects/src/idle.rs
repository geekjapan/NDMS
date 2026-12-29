// SPDX-License-Identifier: AGPL-3.0-only

use crate::{Frame, ProcessContext, Sidechain};

/// The device call that Nota would make, followed across the shorter spans of this engine.
/// Nota judges silence and reads its block values once for each call.
#[derive(Default)]
pub(super) struct DeviceCall {
    announced: usize,
    offset: usize,
    span: usize,
    left: usize,
}

impl DeviceCall {
    /// Set the frames from the start of the next span to the end of its call.
    pub(super) fn announce(&mut self, frames: usize) {
        self.announced = frames;
    }

    /// Enter the next span. Returns the frames from its start to the end of the call.
    pub(super) fn enter(&mut self, frames: usize) -> usize {
        let remaining = crate::take_ramp_frames(&mut self.announced, frames).max(frames);
        self.offset = if self.left != 0 && self.left == remaining {
            self.offset + self.span
        } else {
            0
        };
        self.span = frames;
        self.left = remaining - frames;
        remaining
    }

    /// Frames of the call before the current span.
    pub(super) fn offset(&self) -> usize {
        self.offset
    }

    pub(super) fn starts(&self) -> bool {
        self.offset == 0
    }

    pub(super) fn ends(&self) -> bool {
        self.left == 0
    }
}

/// Nota's silence hold. A device falls asleep at the end of a silent call. When a later span of
/// a call wakes it, it first processes the silence that it has slept through since the call began.
#[derive(Default)]
pub(super) struct SleepGate {
    pub(super) call: DeviceCall,
    silent: bool,
    feed: f32,
    heard: bool,
    held_feed: f32,
    quiet: usize,
    asleep: bool,
    slept: usize,
}

impl SleepGate {
    /// Enter the next span. Returns the frames from its start to the end of the call.
    pub(super) fn enter(&mut self, frames: usize) -> usize {
        let remaining = self.call.enter(frames);
        if self.call.starts() {
            self.silent = true;
            self.feed = 0.0;
            self.heard = false;
            self.slept = 0;
        }
        remaining
    }

    pub(super) fn is_asleep(&self) -> bool {
        self.asleep
    }

    /// Whether the device sleeps in the current span if it is silent. A call that has already
    /// run a span runs to its end.
    pub(super) fn sleeps(&self) -> bool {
        self.asleep && (self.call.starts() || self.slept > 0)
    }

    /// Sleep through the current span.
    pub(super) fn sleep(&mut self) {
        self.slept += self.call.span;
    }

    /// Sleep through a span that the engine does not process.
    pub(super) fn skip(&mut self, frames: usize) {
        self.enter(frames);
        if self.sleeps() {
            self.sleep();
        }
    }

    /// Returns the frames of this call that the device has slept through. Pass them to [`replay`].
    pub(super) fn wake(&mut self) -> usize {
        std::mem::take(&mut self.slept)
    }

    /// Record whether the input, the key and the output of the current span were silent.
    pub(super) fn observe(&mut self, silent: bool) {
        self.observe_tail(silent, 0.0, 0);
    }

    /// Also wait until the peak `feed` of the lines has faded and `flight` frames have passed.
    pub(super) fn observe_tail(&mut self, silent: bool, feed: f32, flight: usize) {
        self.silent &= silent;
        self.feed = self.feed.max(feed);
        if self.call.ends() {
            self.held_feed = if self.feed > self.held_feed {
                self.feed
            } else {
                self.held_feed * 0.90
            };
            if self.silent && self.held_feed <= 1e-5 {
                self.quiet = self.quiet.saturating_add(self.call.offset + self.call.span);
                self.asleep = self.quiet > 16_384 + flight;
                return;
            }
        } else if self.silent {
            return;
        }
        self.stay_awake();
    }

    /// Like [`Self::observe_tail`], for a device that measures its tail only in calls without input.
    pub(super) fn observe_silent_tail(
        &mut self,
        input: bool,
        quiet: bool,
        feed: f32,
        flight: usize,
    ) {
        self.heard |= input;
        if self.heard {
            self.feed = 0.0;
        }
        self.observe_tail(quiet, if self.heard { 0.0 } else { feed }, flight);
    }

    pub(super) fn stay_awake(&mut self) {
        self.quiet = 0;
        self.asleep = false;
    }

    /// Wake the device for an edit and forget the tail that it has measured.
    pub(super) fn edited(&mut self) {
        self.stay_awake();
        self.held_feed = 0.0;
    }
}

/// Give `run` the silence that a device slept through, its context and the frames left in the call.
pub(super) fn replay(
    slept: usize,
    remaining: usize,
    context: ProcessContext<'_>,
    mut run: impl FnMut(&mut [Frame], ProcessContext<'_>, usize),
) {
    const LENGTH: usize = 256;
    static KEY: [Frame; LENGTH] = [[0.0; 2]; LENGTH];
    let mut silence = KEY;
    let mut left = slept;
    while left > 0 {
        let frames = &mut silence[..left.min(LENGTH)];
        frames.fill([0.0; 2]);
        let count = frames.len();
        let sidechain = context.sidechain.map(|key| Sidechain {
            frames: &KEY[..count],
            ..key
        });
        run(
            frames,
            ProcessContext {
                sidechain,
                ..context
            },
            remaining + left,
        );
        left -= count;
    }
}

#[derive(Default)]
pub(super) struct QuietFrames(usize);

impl QuietFrames {
    pub(super) fn observe(&mut self, count: usize, quiet: bool) {
        self.0 = if quiet {
            self.0.saturating_add(count)
        } else {
            0
        };
    }

    pub(super) fn elapsed(&self, flight: usize) -> bool {
        self.0 > 16_384 + flight
    }
}
