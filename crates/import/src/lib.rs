// SPDX-License-Identifier: AGPL-3.0-only

pub mod aurora;
mod codec;
mod facts;
mod measure;
mod stage;
mod tempo;
mod waveform;

use std::{fmt, io};

pub use codec::{
    AudioMetadata, DecodedAudio, DecodedChamberIr, ImportReader, InputFormat, Preview, decode,
    decode_chamber_ir, decode_file, decode_import, decode_mono, decode_mono_wav_prefix,
    decode_preview, decode_with_metadata,
};
pub use facts::{SampleFactSource, SampleFacts, SampleKey, SampleKeyMode, SampleKind};
pub use measure::{
    SampleMeasurements, SampleSummary, inspect_sample, measure_sample, sample_analysis_frames,
};
pub use stage::{
    ImportJob, ImportProgress, StagedImport, convert_to_wav, stage_import, stage_import_with_peaks,
    stage_import_with_progress, stage_library_sample,
};
pub use tempo::{TempoDetector, beat_markers, detect_tempo, detect_warp};
pub use waveform::{PEAK_BLOCK_FRAMES, Peak, PeakLevel, Waveform};

#[derive(Debug)]
pub enum ImportError {
    Io(io::Error),
    Wave(ndms_media::MediaError),
    Codec(symphonia::core::errors::Error),
    Unsupported(&'static str),
    InvalidAudio(&'static str),
    TooLarge,
    WorkerPanicked,
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Wave(error) => error.fmt(f),
            Self::Codec(error) => error.fmt(f),
            Self::Unsupported(reason) => write!(f, "unsupported audio: {reason}"),
            Self::InvalidAudio(reason) => write!(f, "invalid audio: {reason}"),
            Self::TooLarge => f.write_str("import exceeds the size or allocation limit"),
            Self::WorkerPanicked => f.write_str("audio import worker panicked"),
        }
    }
}

impl std::error::Error for ImportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Wave(error) => Some(error),
            Self::Codec(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for ImportError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ndms_media::MediaError> for ImportError {
    fn from(error: ndms_media::MediaError) -> Self {
        Self::Wave(error)
    }
}

impl From<symphonia::core::errors::Error> for ImportError {
    fn from(error: symphonia::core::errors::Error) -> Self {
        Self::Codec(error)
    }
}
