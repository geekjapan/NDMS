// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// DSP adapted from instruments/wavetable/WavetableSynth.{cpp,h} at Nota ea4778c2.

use crate::helpers::{Helpers, for_each};

use super::{Aurora, IDLE_SAMPLES, Modulation, Patch, Stage, VOICES, Voice, VoiceEngine};

#[cfg(test)]
static VOICE_WORKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

const MIN_VOICES: usize = 12;
const MIN_FRAMES: usize = 32;
const CHUNK_FRAMES: usize = 256;
/// Voices per task: four tasks for a full instrument, as in WavetableSynth.cpp:622.
pub(super) const GROUP: usize = 4;

struct VoiceSamples {
    frames: [[f32; 2]; CHUNK_FRAMES],
    rendered: usize,
    /// Rendered frames before the voice's envelope ended.
    active: usize,
}

impl Aurora {
    pub(super) fn can_render_parallel(&self, frames: usize) -> bool {
        frames >= MIN_FRAMES && self.active_voices().is_some_and(|n| n >= MIN_VOICES)
    }

    pub(super) fn render_parallel(
        &mut self,
        mut output: &mut [[f32; 2]],
        increment: [f64; 2],
        helpers: &dyn Helpers,
    ) {
        let mut modulation = [Modulation::default(); CHUNK_FRAMES];
        let mut samples: [_; VOICES] = std::array::from_fn(|_| VoiceSamples {
            frames: [[0.0; 2]; CHUNK_FRAMES],
            rendered: 0,
            active: 0,
        });
        loop {
            // The quiet gate can only close after this many more frames.
            let chunk = output
                .len()
                .min(CHUNK_FRAMES)
                .min(IDLE_SAMPLES - self.quiet_frames);
            if !self.can_render_parallel(chunk) {
                self.render_linear(output, increment);
                return;
            }
            for frame in &mut modulation[..chunk] {
                *frame = self.tick_modulation(increment);
            }
            let (patch, global, wheel, tables) =
                (&self.patch, self.global, self.mod_wheel, self.tables);
            let voices = self.voices.chunks_mut(GROUP);
            let mut groups: [_; VOICES.div_ceil(GROUP)] = std::array::from_fn(|_| None);
            for (group, pair) in groups.iter_mut().zip(voices.zip(samples.chunks_mut(GROUP))) {
                *group = Some(pair);
            }
            for_each(helpers, &mut groups, |_, group| {
                if let Some((voices, samples)) = group {
                    let modulation = &modulation[..chunk];
                    patch.render_voice_batch(voices, samples, modulation, global, wheel, tables);
                }
            });
            let active_frames = samples.iter().map(|voice| voice.active).max().unwrap_or(0);

            // Preserve the serial floating-point sum in voice-slot order.
            let mut mix = [[0.0; 2]; CHUNK_FRAMES];
            for voice in &samples {
                for (frame, voice_frame) in mix.iter_mut().zip(&voice.frames[..voice.rendered]) {
                    frame[0] += voice_frame[0];
                    frame[1] += voice_frame[1];
                }
            }
            let (frames, remaining) = output.split_at_mut(chunk);
            for (i, (frame, mix)) in frames.iter_mut().zip(mix.iter().copied()).enumerate() {
                if !self.mix_frame(frame, mix, i < active_frames) {
                    return;
                }
            }
            output = remaining;
        }
    }
}

impl Patch {
    fn render_voice_batch(
        &self,
        voices: &mut [Voice],
        samples: &mut [VoiceSamples],
        modulation: &[Modulation],
        global: [f32; 3],
        mod_wheel: f32,
        tables: &[f32],
    ) {
        for (voice, samples) in voices.iter_mut().zip(samples) {
            samples.rendered = 0;
            samples.active = 0;
            if voice.envelope[0].stage == Stage::Off {
                continue;
            }
            for (&controls, frame) in modulation.iter().zip(&mut samples.frames) {
                *frame = self.voice_sample(voice, controls, global, mod_wheel, tables);
                samples.rendered += 1;
                if voice.envelope[0].stage == Stage::Off {
                    break;
                }
            }
            let ended = voice.envelope[0].stage == Stage::Off;
            samples.active = samples.rendered - usize::from(ended);
            #[cfg(test)]
            if samples.active > 0
                && let Some(index) = rayon_core::current_thread_index()
                && let Some(bit) = 1usize.checked_shl(index as u32)
            {
                VOICE_WORKERS.fetch_or(bit, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
#[path = "parallel_tests.rs"]
mod tests;
