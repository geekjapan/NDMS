// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SongLfoClock.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::ProcessContext;

/// Keeps a free LFO on the song while the transport plays. A stopped LFO runs on by itself.
#[derive(Clone, Copy, Default)]
pub(crate) struct SongClock(Option<f64>);

impl SongClock {
    /// The samples in a beat, or 0 without a tempo. The second value is the song position in samples
    /// when the song starts or jumps here.
    pub(crate) fn update(
        &mut self,
        context: ProcessContext<'_>,
        rate: f64,
        frames: usize,
    ) -> (f64, Option<f64>) {
        let expected = self.0.take();
        if !(context.bpm > 0.0 && context.bpm.is_finite()) {
            return (0.0, None);
        }
        let samples_per_beat = rate * 60.0 / context.bpm;
        if !rolls(context) {
            return (samples_per_beat, None);
        }
        let jumped =
            expected.is_none_or(|next| (context.beat - next).abs() * samples_per_beat > 2.0);
        self.0 = Some(context.beat + frames as f64 / samples_per_beat);
        (
            samples_per_beat,
            jumped.then_some(context.beat * samples_per_beat),
        )
    }
}

/// Whether the song moves on from here.
pub(crate) fn rolls(context: ProcessContext<'_>) -> bool {
    context.playing && context.beat.is_finite()
}
