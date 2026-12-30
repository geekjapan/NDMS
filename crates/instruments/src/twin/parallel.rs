// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The conditions follow Twin.cpp:471-478 at Nota ea4778c2.

use super::{Twin, VOICES, voice};
use crate::helpers::{Helpers, for_each_in_groups};
use voice::{CONTROL, Voice, VoiceFrame};

pub(super) const GROUPS: usize = 4;
const MIN_VOICES: usize = 8;

/// One oversampled frame for each part.
type Mix = [[[f32; 2]; 2]; 2];

/// What one voice adds until its envelope or its fade ends.
#[derive(Clone, Copy)]
struct Signal {
    frames: [[[f32; 2]; 2]; CONTROL],
    rendered: usize,
}

impl Voice {
    fn render_alone(
        &mut self,
        frame: VoiceFrame,
        global: [f32; 3],
        fade_length: usize,
        lfo: &[f32],
    ) -> Signal {
        let mut signal = Signal {
            frames: [[[0.0; 2]; 2]; CONTROL],
            rendered: 0,
        };
        for (output, &lfo) in signal.frames.iter_mut().zip(lfo) {
            let mut fade = 1.0;
            if self.fade > 0 {
                self.fade -= 1;
                if self.fade == 0 {
                    self.end();
                    break;
                }
                fade = self.fade as f32 * (1.0 / fade_length as f32);
            }
            *output = self.tick(frame, global, fade, lfo);
            signal.rendered += 1;
            if !self.active {
                break;
            }
        }
        signal
    }
}

impl Twin {
    /// A stolen voice starts its next note inside a span, which can move the others.
    /// The sequencer can start one in any frame.
    pub(super) fn can_share_voices(&self, frames: usize) -> bool {
        let active = || self.voices.iter().filter(|voice| voice.active);
        frames == CONTROL
            && !self.sequence.needs_service(self.playing)
            && active().count() >= MIN_VOICES
            && active().all(|voice| voice.pending.is_none())
    }

    /// Render one whole control interval of every voice, and add them in slot order.
    pub(super) fn share_voices(
        &mut self,
        helpers: &dyn Helpers,
        frame: VoiceFrame,
    ) -> [Mix; CONTROL] {
        let lfos = self.parts.each_ref().map(|part| part.vibrato);
        let expressions = self.parts.each_ref().map(|part| part.expression);
        let fade_length = self.fade_length;
        type Job<'a> = (&'a mut Voice, usize, [f32; 3], Option<Signal>);
        let mut jobs: [Option<Job<'_>>; VOICES] = [const { None }; VOICES];
        let active = self.voices.iter_mut().filter(|voice| voice.active);
        let mut count = 0;
        for (job, voice) in jobs.iter_mut().zip(active) {
            let part = voice.part;
            let expression = voice.own.unwrap_or(expressions[part]);
            *job = Some((voice, part, expression, None));
            count += 1;
        }
        for_each_in_groups(helpers, &mut jobs[..count], GROUPS, |_, job| {
            if let Some((voice, part, expression, signal)) = job {
                *signal = Some(voice.render_alone(frame, *expression, fade_length, &lfos[*part]));
            }
        });
        let mut mixes = [Mix::default(); CONTROL];
        for (_, part, _, signal) in jobs[..count].iter().flatten() {
            let Some(signal) = signal else { continue };
            for (mix, signal) in mixes.iter_mut().zip(&signal.frames[..signal.rendered]) {
                for (sum, signal) in mix[*part].iter_mut().zip(signal) {
                    sum[0] += signal[0];
                    sum[1] += signal[1];
                }
            }
        }
        mixes
    }
}
