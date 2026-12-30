// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The conditions follow ConsortDsp.cpp:273 at Nota ea4778c2.

use super::{Consort, Span, VOICES, voice::Voice};
use crate::helpers::{Helpers, for_each_in_groups};

pub(super) const GROUPS: usize = 8;
/// Frames between two looks at the sequencer's focus voice.
pub(super) const FRAMES: usize = 64;
const MIN_VOICES: usize = 6;
const MIN_FRAMES: usize = 16;

/// Up to four oversampled samples for each frame.
type Mix = [[[f32; 2]; 4]; FRAMES];

impl Consort {
    /// A stolen voice starts its next note inside a span and takes the focus. The
    /// sequencer can start one in any frame.
    pub(super) fn can_share_voices(&self, frames: usize) -> bool {
        let active = || self.voices.iter().filter(|voice| voice.active);
        frames >= MIN_FRAMES
            && self.is_poly()
            && !self.sequence.running()
            && active().count() >= MIN_VOICES
            && active().all(|voice| voice.fade == 0 || voice.pending.is_none())
    }

    /// Render the spans of every voice, and add them in slot order.
    pub(super) fn share_voices(&mut self, helpers: &dyn Helpers, spans: &[Span]) -> Mix {
        let (circuit, patch) = (&self.circuit, &self.patch);
        let mut signals: [Mix; VOICES] = [[[[0.0; 2]; 4]; FRAMES]; VOICES];
        let mut jobs: [Option<(&mut Voice, &mut Mix)>; VOICES] = [const { None }; VOICES];
        let active = self.voices.iter_mut().filter(|voice| voice.active);
        let mut count = 0;
        for ((job, voice), signal) in jobs.iter_mut().zip(active).zip(&mut signals) {
            *job = Some((voice, signal));
            count += 1;
        }
        for_each_in_groups(helpers, &mut jobs[..count], GROUPS, |_, job| {
            let Some((voice, signal)) = job else { return };
            for (span, output) in spans.iter().zip(signal.iter_mut()) {
                let mut fade = 1.0;
                if voice.fade > 0 {
                    voice.fade -= 1;
                    fade = voice.fade as f32 / circuit.steal_frames as f32;
                    if voice.fade == 0 {
                        voice.end();
                        break;
                    }
                }
                let noise = &span.noise[..circuit.os];
                let output = &mut output[..circuit.os];
                voice.tick(circuit, &span.control, patch, noise, output, fade);
                if !voice.active {
                    break;
                }
            }
        });
        let mut mixes: Mix = [[[0.0; 2]; 4]; FRAMES];
        for signal in &signals[..count] {
            for (mix, signal) in mixes.iter_mut().zip(signal).take(spans.len()) {
                for (sum, signal) in mix.iter_mut().zip(signal) {
                    sum[0] += signal[0];
                    sum[1] += signal[1];
                }
            }
        }
        mixes
    }
}
