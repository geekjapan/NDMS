// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota Lens.cpp:695-702.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::TRACE;

/// The trace that Lens draws for the samples of one scope window.
pub fn lens_trace(samples: &[f32]) -> [f32; TRACE] {
    decimate(samples.len(), |index| samples[index])
}

/// The strongest sample of each column, so that a short peak stays visible.
pub(super) fn decimate(window: usize, sample: impl Fn(usize) -> f32) -> [f32; TRACE] {
    std::array::from_fn(|i| {
        let a = i * window / TRACE;
        let b = ((i + 1) * window / TRACE).max(a + 1).min(window);
        (a..b).map(&sample).fold(0.0_f32, |best, sample| {
            if sample.abs() > best.abs() {
                sample
            } else {
                best
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effect, HeldMeterClock, ProcessContext};

    #[test]
    fn the_samples_of_a_window_give_the_trace_that_lens_draws() {
        let _clock = HeldMeterClock::hold();
        let state = serde_json::json!({"builtinKind":22});
        let mut lens = Effect::prepare_with_state(&state, None, 48_000.0, 256).unwrap();
        let observer = lens.enable_observation().unwrap();
        for block in 0..28_usize {
            let mut frames: [[f32; 2]; 256] = std::array::from_fn(|index| {
                let phase = (256 * block + index) as f32 / 91.7;
                [0.6 * (std::f32::consts::TAU * phase).sin(); 2]
            });
            let context = ProcessContext {
                start_frame: (256 * block) as u64,
                beat: 0.0,
                bpm: 120.0,
                beats_per_bar: 4.0,
                playing: true,
                sidechain: None,
            };
            lens.process(&mut frames, context);
        }
        let mut samples = vec![0.0; super::super::RING];
        let count = observer.read_layer_wave(3, &mut samples);
        let mut trace = [0.0; TRACE];
        assert_eq!(observer.read_layer_wave(2, &mut trace), TRACE);
        assert!(count > TRACE && trace.iter().any(|sample| sample.abs() > 0.5));
        assert_eq!(lens_trace(&samples[..count]), trace);
    }
}
