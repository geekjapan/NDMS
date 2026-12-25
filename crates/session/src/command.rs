// SPDX-License-Identifier: AGPL-3.0-only

use serde::{Deserialize, Serialize};

use crate::{ClipId, NoteId, TrackId};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Audio,
    Instrument,
    Return,
    Group,
}

impl TrackKind {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Audio => 0,
            Self::Instrument => 1,
            Self::Return => 2,
            Self::Group => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipKind {
    Midi,
    Audio,
}

impl ClipKind {
    pub(crate) fn field(self) -> &'static str {
        match self {
            Self::Midi => "midiClips",
            Self::Audio => "audioClips",
        }
    }

    pub(crate) fn track_kind(self) -> TrackKind {
        match self {
            Self::Midi => TrackKind::Instrument,
            Self::Audio => TrackKind::Audio,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpressionDimension {
    Bend,
    Pressure,
    Slide,
}

impl ExpressionDimension {
    pub(crate) fn field(self) -> &'static str {
        match self {
            Self::Bend => "bend",
            Self::Pressure => "pressure",
            Self::Slide => "slide",
        }
    }

    pub(crate) fn range(self) -> (f64, f64) {
        match self {
            Self::Bend => (-96., 96.),
            Self::Pressure | Self::Slide => (0., 1.),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    SetVolume {
        track: TrackId,
        value: f64,
    },
    SetPan {
        track: TrackId,
        value: f64,
    },
    SetMute {
        track: TrackId,
        value: bool,
    },
    SetSolo {
        track: TrackId,
        value: bool,
    },
    SetTempo {
        bpm: f64,
    },
    RenameTrack {
        track: TrackId,
        name: String,
    },
    CreateTrack {
        kind: TrackKind,
        name: String,
    },
    MoveTrack {
        track: TrackId,
        index: usize,
    },
    DeleteTrack {
        track: TrackId,
    },
    CreateMidiClip {
        track: TrackId,
        start_beat: f64,
        length_beats: f64,
    },
    CreateAudioClip {
        track: TrackId,
        start_beat: f64,
        sample: String,
    },
    MoveClip {
        clip: ClipId,
        track: TrackId,
        start_beat: f64,
    },
    DeleteClip {
        clip: ClipId,
    },
    MakeClipUnique {
        clip: ClipId,
    },
    DuplicateClip {
        clip: ClipId,
        track: TrackId,
        start_beat: f64,
        linked: bool,
    },
    CreateNote {
        clip: ClipId,
        pitch: u8,
        start: f64,
        length: f64,
        velocity: f64,
    },
    MoveNote {
        note: NoteId,
        start: f64,
    },
    DuplicateNote {
        note: NoteId,
        start: f64,
    },
    DeleteNote {
        note: NoteId,
    },
    SetNoteExpression {
        note: NoteId,
        dimension: ExpressionDimension,
        points: Vec<[f64; 2]>,
    },
}
