// SPDX-License-Identifier: AGPL-3.0-only

//! Musical positions are quarter-note beats. Transport segments keep the song's
//! position separate from the uninterrupted frame count of the output stream.
//! An [`Exchange`] carries what is playing from the render thread to a display.

mod exchange;
mod looped;
mod meter;
mod playback;
mod tempo;
mod tempo_mapping;

pub use exchange::Exchange;
pub use looped::LoopedTempo;
pub use meter::{ClickAccent, GridLine, MeterMap, MeterMarker, MeterRegion};
pub use playback::{BeatEvent, EventSchedule, PlaybackState, RenderSegment, Transport};
pub use tempo::{TapTempo, TempoMap, TempoPoint};
pub use tempo_mapping::{TempoMapping, TempoMappingCandidate, TempoMappingPreview};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeError {
    Tempo,
    Meter,
    SampleRate,
    Position,
    Loop,
    CountIn,
}

impl std::fmt::Display for TimeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Tempo => "invalid tempo or tempo automation",
            Self::Meter => "invalid meter markers",
            Self::SampleRate => "invalid sample rate",
            Self::Position => "invalid beat position",
            Self::Loop => "invalid loop range",
            Self::CountIn => "invalid count-in duration",
        })
    }
}

impl std::error::Error for TimeError {}

fn nonnegative_beat(beat: f64) -> bool {
    beat.is_finite() && (0.0..=1e8).contains(&beat)
}
