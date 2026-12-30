// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use serde::{Deserialize, Serialize};

use crate::{InputTime, LoopRegion, RecordingConfig, RecordingSpan, spool::MAX_TAKES};

/// Project loop positions at the recording sample rate.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct ProjectLoop {
    pub start_frame: u64,
    /// Mapped audio position of the first input frame. MIDI follows the transport.
    pub audio_first_frame: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Passes {
    begin: u64,
    first_start: u64,
    loop_start: u64,
    first_frames: u64,
    loop_frames: u64,
}

impl Passes {
    /// The laps after a tempo edit on `frame`.
    pub(crate) fn landing(frame: u64, region: LoopRegion) -> Self {
        Self {
            begin: frame,
            first_start: region.landing,
            loop_start: region.start,
            first_frames: region.remaining,
            loop_frames: region.frames,
        }
    }

    pub(crate) fn begin(self) -> u64 {
        self.begin
    }

    pub(crate) fn pass_at(self, frame: u64) -> u64 {
        let offset = frame.saturating_sub(self.begin);
        if offset < self.first_frames {
            0
        } else {
            1 + (offset - self.first_frames) / self.loop_frames
        }
    }

    pub(crate) fn capture_start(self, pass: u64) -> Option<u64> {
        if pass == 0 {
            Some(self.begin)
        } else {
            self.begin
                .checked_add(self.first_frames)?
                .checked_add((pass - 1).checked_mul(self.loop_frames)?)
        }
    }

    pub(crate) fn arrangement_start(self, pass: u64) -> u64 {
        if pass == 0 {
            self.first_start
        } else {
            self.loop_start
        }
    }

    pub(crate) fn capacity(self, pass: u64) -> u64 {
        if pass == 0 {
            self.first_frames
        } else {
            self.loop_frames
        }
    }
}

/// The passes of one audio lane, counted in the frames of its input.
#[derive(Clone, Copy)]
pub(crate) struct LanePasses {
    clock: Passes,
    pub(crate) time: InputTime,
}

impl LanePasses {
    pub(crate) fn pass_at(self, frame: u64) -> u64 {
        self.clock.pass_at(self.time.clock_frame(frame))
    }

    pub(crate) fn capture_start(self, pass: u64) -> Option<u64> {
        Some(self.time.input_frame(self.clock.capture_start(pass)?))
    }

    /// Input frames from the start of a pass to its seam. Consecutive passes share the seam, so
    /// their lengths can differ by a frame and no input is lost or repeated between them.
    pub(crate) fn capacity(self, pass: u64) -> Option<u64> {
        Some(self.end(pass) - self.capture_start(pass)?)
    }

    pub(crate) fn end(self, pass: u64) -> u64 {
        self.clock
            .capture_start(pass)
            .and_then(|start| start.checked_add(self.clock.capacity(pass)))
            .map_or(u64::MAX, |end| self.time.input_frame(end))
    }
}

/// One capture frame's arrangement placement and the take that owns it.
pub struct TakeFrame {
    pub index: usize,
    pub start: u64,
    pub frame: u64,
    pub remaining: u64,
}

impl RecordingSpan {
    pub fn take_frame(self, frame: u64, audio: bool) -> Option<TakeFrame> {
        let begin = self.punch_in.unwrap_or(self.start);
        if frame < begin || self.punch_out.is_some_and(|end| frame >= end) {
            return None;
        }
        if self.loop_frames == Some(0)
            || self.project_loop.is_some_and(|region| {
                self.loop_frames
                    .and_then(|frames| region.start_frame.checked_add(frames))
                    .is_none_or(|end| region.audio_first_frame >= end || begin >= end)
            })
        {
            return None;
        }
        let passes = Passes::new(begin, self.loop_frames, self.project_loop, audio);
        let pass = passes.pass_at(frame);
        let index = usize::try_from(pass)
            .ok()
            .filter(|index| *index < MAX_TAKES)?;
        let offset = frame - passes.capture_start(pass)?;
        let start = passes.arrangement_start(pass);
        Some(TakeFrame {
            index,
            start,
            frame: start.checked_add(offset)?,
            remaining: passes.capacity(pass) - offset,
        })
    }
}

impl RecordingConfig {
    pub(crate) fn audio_passes(&self, lane: usize) -> LanePasses {
        LanePasses {
            clock: self.passes(true),
            time: self.audio[lane].time(self.sample_rate),
        }
    }

    pub(crate) fn midi_passes(&self) -> Passes {
        self.passes(false)
    }

    pub(crate) fn capture_passes(&self) -> Passes {
        self.passes(!self.audio.is_empty())
    }

    fn passes(&self, audio: bool) -> Passes {
        Passes::new(self.begin(), self.loop_frames, self.project_loop, audio)
    }
}

impl Passes {
    pub(crate) fn new(
        begin: u64,
        loop_frames: Option<u64>,
        project_loop: Option<ProjectLoop>,
        audio: bool,
    ) -> Self {
        let loop_frames = loop_frames.unwrap_or(u64::MAX);
        let (first_start, loop_start, first_frames) = if let Some(region) = project_loop {
            let first = if audio {
                region.audio_first_frame
            } else {
                begin
            };
            let end = region.start_frame + loop_frames;
            (first, region.start_frame, end - first)
        } else {
            (begin, begin, loop_frames)
        };
        Self {
            begin,
            first_start,
            loop_start,
            first_frames,
            loop_frames,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_frames_follow_the_selected_audio_or_midi_take_boundary() {
        let span = RecordingSpan {
            start: 12,
            punch_in: None,
            punch_out: None,
            loop_frames: Some(16),
            project_loop: Some(ProjectLoop {
                start_frame: 10,
                audio_first_frame: 20,
            }),
        };
        let map = |frame, audio| {
            let position = span.take_frame(frame, audio).unwrap();
            (
                position.index,
                position.start,
                position.frame,
                position.remaining,
            )
        };
        assert!(span.take_frame(11, true).is_none());
        assert_eq!(map(17, true), (0, 20, 25, 1));
        assert_eq!(map(18, true), (1, 10, 10, 16));
        assert_eq!(map(18, false), (0, 12, 18, 8));
        assert_eq!(map(26, false), (1, 10, 10, 16));
    }
}
