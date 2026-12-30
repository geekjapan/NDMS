// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.LaneControl TrackPitchRange and DrawNotes at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

/// The lowest and highest pitch that share one height.
#[derive(Clone, Copy)]
pub(super) struct PitchScale {
    low: f32,
    high: f32,
}

impl PitchScale {
    /// `None` when there is no note to place.
    pub(super) fn spanning(pitches: impl IntoIterator<Item = f32>) -> Option<Self> {
        pitches.into_iter().fold(None, |scale, pitch| {
            let Self { low, high } = scale.unwrap_or(Self {
                low: pitch,
                high: pitch,
            });
            Some(Self {
                low: low.min(pitch),
                high: high.max(pitch),
            })
        })
    }

    /// One scale for every MIDI clip of a track, so a clip an octave up reads higher.
    pub(super) fn of_track<'a>(
        clips: impl IntoIterator<Item = &'a Clip>,
        take: Option<&MidiTake>,
    ) -> Option<Self> {
        let written = clips.into_iter().flat_map(|clip| match &clip.content {
            ClipContent::Midi(notes) => notes.as_slice(),
            ClipContent::Audio { .. } => &[],
        });
        let played = take.into_iter().flat_map(|take| take.pitches());
        Self::spanning(written.map(|note| note.pitch).chain(played))
    }

    /// The top and height of a pitch. The height stays visible on a wide scale.
    pub(super) fn place(self, area: Rect, pitch: f32) -> (f32, f32) {
        let step = (area.height() / (self.high - self.low + 1.0)).min(4.0);
        let top = area.bottom() - (pitch - self.low + 1.0) * step;
        (top.max(area.top()), step.max(1.0))
    }
}
