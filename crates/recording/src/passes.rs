// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use serde::{Deserialize, Serialize};

use crate::RecordingConfig;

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

impl RecordingConfig {
    pub(crate) fn audio_passes(&self) -> Passes {
        self.passes(true)
    }

    pub(crate) fn midi_passes(&self) -> Passes {
        self.passes(false)
    }

    pub(crate) fn capture_passes(&self) -> Passes {
        self.passes(!self.audio.is_empty())
    }

    fn passes(&self, audio: bool) -> Passes {
        let begin = self.begin();
        let loop_frames = self.loop_frames.unwrap_or(u64::MAX);
        let (first_start, loop_start, first_frames) = if let Some(region) = self.project_loop {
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
        Passes {
            begin,
            first_start,
            loop_start,
            first_frames,
            loop_frames,
        }
    }
}
