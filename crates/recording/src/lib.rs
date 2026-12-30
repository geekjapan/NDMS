// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod capture;
mod controllers;
mod input_time;
mod loop_clock;
mod passes;
mod performance;
mod preview;
mod project;
mod slot_tempo;
mod spool;
mod stream;
mod tempo_lane;
mod wave;

pub use spool::{delete_journal, journal_size};

pub use capture::{
    AudioInput, CaptureStream, MidiInput, MonitorInput, MonitorOutput, Recorder, RecordingSpan,
    SessionInput, monitor_pair, open, open_arrangement_with_midi_previews, open_held_take,
    open_rolling, open_with_manual_tempo, open_with_take_preview,
};
pub use controllers::{controller_value_at, replace_controller, slice_controller};
pub use input_time::InputTime;
pub use loop_clock::{LoopClock, LoopRegion};
pub use passes::{ProjectLoop, TakeFrame};
pub use performance::{
    EXPRESSION_FIELDS, SessionSpan, SessionWrap, launch_beat, repetitions, unroll_midi,
};
pub use preview::{PreviewNote, TakePreview};
pub use project::{
    LeadIn, MidiReplay, ProjectTempo, RETURNED_NOTE_BEATS, SessionTempoAnchor,
    midi_recording_target, select_saved_audio_take,
};
pub use slot_tempo::SlotTempo;
pub use spool::{AudioTake, Recording, Take, recover};
pub use tempo_lane::{LaneLead, TempoLane};
pub use wave::WaveChannel;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Shorter held-note heads are carried over the loop seam without a separate attack.
pub const MIN_LOOP_HEAD_BEATS: f64 = 1.0 / 64.0;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum Source {
    /// Measured round-trip latency at the configured sample rate.
    Physical {
        input_frames: u32,
        output_frames: u32,
    },
    /// A physical input that runs at another rate than the take. Its frames, WAV files and
    /// losses count at its own rate. The latency still counts at the configured sample rate.
    DeviceRate {
        sample_rate: u32,
        input_frames: u32,
        output_frames: u32,
    },
    Internal,
}

impl Source {
    /// The same input when its device runs at another rate than the take.
    pub fn at_input_rate(self, time: InputTime) -> Self {
        match self {
            Self::Physical {
                input_frames,
                output_frames,
            } if !time.is_shared() => Self::DeviceRate {
                sample_rate: time.input_rate(),
                input_frames,
                output_frames,
            },
            source => source,
        }
    }

    fn delay(self) -> u64 {
        match self {
            Self::Physical {
                input_frames,
                output_frames,
            }
            | Self::DeviceRate {
                input_frames,
                output_frames,
                ..
            } => u64::from(input_frames) + u64::from(output_frames),
            Self::Internal => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct AudioRoute {
    pub track: usize,
    pub channels: u16,
    pub source: Source,
}

impl AudioRoute {
    fn time(&self, clock_rate: u32) -> InputTime {
        InputTime::new(
            clock_rate,
            match self.source {
                Source::DeviceRate { sample_rate, .. } => sample_rate,
                Source::Physical { .. } | Source::Internal => clock_rate,
            },
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum MidiMode {
    Overdub,
    Replace,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct MidiRoute {
    pub track: usize,
    pub mode: MidiMode,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RecordingConfig {
    /// Caller-owned stream layout generation. A changed layout needs a fresh recorder.
    pub generation: u64,
    pub sample_rate: u32,
    /// Monotonic capture-clock position at the start of count-in or recording.
    pub start_frame: u64,
    pub punch_in: Option<u64>,
    pub punch_out: Option<u64>,
    /// Nonzero frame length of a complete loop pass. Callback timestamps stay monotonic.
    pub loop_frames: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_loop: Option<ProjectLoop>,
    pub audio: Vec<AudioRoute>,
    pub midi: Vec<MidiRoute>,
    pub session_slots: bool,
    pub audio_queue_frames: usize,
    pub event_queue_capacity: usize,
}

impl RecordingConfig {
    fn arrangement_pickups(&self) -> bool {
        self.begin() == self.start_frame && !self.midi.is_empty()
    }

    fn begin(&self) -> u64 {
        self.punch_in.unwrap_or(self.start_frame)
    }

    fn end(&self, stop: u64) -> u64 {
        self.punch_out
            .map_or(stop, |end| stop.min(end))
            .max(self.begin())
    }

    fn validate(&self) -> Result<(), RecordingError> {
        use std::collections::HashSet;
        let mut tracks = HashSet::new();
        if !(1..=768_000).contains(&self.sample_rate)
            || self.begin() < self.start_frame
            || self.punch_out.is_some_and(|end| end <= self.begin())
            || self.loop_frames == Some(0)
            || self.project_loop.is_some_and(|region| {
                self.punch_in.is_some()
                    || self.punch_out.is_some()
                    || region.audio_first_frame < region.start_frame
                    || self
                        .loop_frames
                        .and_then(|step| region.start_frame.checked_add(step))
                        .is_none_or(|end| self.begin() >= end || region.audio_first_frame >= end)
            })
            || self.audio.len() + self.midi.len() > 256
            || self.audio.iter().any(|route| {
                !matches!(route.channels, 1 | 2)
                    || !tracks.insert(route.track)
                    || !(1..=768_000).contains(&route.time(self.sample_rate).input_rate())
            })
            || self.midi.iter().any(|route| !tracks.insert(route.track))
            || self.audio.is_empty() && self.midi.is_empty() && !self.session_slots
            || !self.audio.is_empty() && !(1..=1_048_576).contains(&self.audio_queue_frames)
            || usize::saturating_mul(self.audio.len(), self.audio_queue_frames) > 4_194_304
            || (!self.midi.is_empty() || self.session_slots)
                && !(1..=1_048_576).contains(&self.event_queue_capacity)
        {
            return Err(RecordingError::Config);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CaptureStats {
    pub stale_callbacks: u64,
    pub dropped_audio_frames: u64,
    pub dropped_midi_events: u64,
    pub dropped_session_events: u64,
    pub invalid_callbacks: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum RecordingError {
    #[error("invalid recording configuration")]
    Config,
    #[error("recording IO failed at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("recording journal {path} is invalid: {source}")]
    Journal {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("recording data is invalid: {0}")]
    Data(&'static str),
    #[error("recording exceeds the supported take size")]
    TakeSize,
    #[error("recording worker panicked")]
    Worker,
    #[error("use save_for_adoption to retain recording edits for Undo")]
    RequiresFullAdoption,
    #[error("nothing was recorded")]
    Empty,
    #[error("recording dropped MIDI or Session events ({0:?})")]
    EventLoss(CaptureStats),
    #[error(transparent)]
    Project(#[from] ndms_project::ProjectError),
    #[error("could not decode recorded Session sample {path}: {source}")]
    Media {
        path: PathBuf,
        #[source]
        source: ndms_media::MediaError,
    },

    #[error(transparent)]
    Session(#[from] ndms_session::SessionError),
    #[error(transparent)]
    Time(#[from] ndms_transport::TimeError),
    #[error(transparent)]
    Save(#[from] ndms_storage::SaveError),
}
