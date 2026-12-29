// SPDX-License-Identifier: AGPL-3.0-only

use std::f64::consts::TAU;

use ndms_analysis::{AnalysisError, Cancellation, Job, Stage, detect_melody};
use ndms_media::Audio;

#[test]
fn onset_offsets_match_the_energy_window_and_skip_quiet_short_clips() {
    use ndms_analysis::detect_onsets;
    let cancel = Cancellation::default();
    let audio = signal(48_000, |t| {
        (TAU * 440.0 * t).sin() * if t < 1.0 { 0.024 } else { 0.12 }
    });
    let samples = audio.frames.into_iter().map(|s| s[0]).collect::<Vec<_>>();
    assert_eq!(
        detect_onsets(&samples, 48_000, &cancel).unwrap(),
        [7920, 47280]
    );
    assert!(detect_onsets(&[0.0; 6], 8000, &cancel).unwrap().is_empty());
    assert_eq!(detect_onsets(&[0.25; 6], 8000, &cancel).unwrap(), [0]);
    assert!(detect_onsets(&[0.0; 10], 100, &cancel).unwrap().is_empty());
    assert!(detect_onsets(&[0.0; 10], 0, &cancel).is_err());
    assert!(detect_onsets(&[f32::NAN], 8000, &cancel).is_err());
    cancel.cancel();
    assert!(matches!(
        detect_onsets(&samples, 48_000, &cancel),
        Err(AnalysisError::Cancelled)
    ));
}

fn signal(rate: u32, sample: impl Fn(f64) -> f64) -> Audio {
    Audio {
        sample_rate: rate,
        frames: (0..2 * rate)
            .map(|i| {
                let t = f64::from(i) / f64::from(rate);
                let value = if (0.18..1.8).contains(&t) {
                    sample(t)
                } else {
                    0.0
                };
                [value as f32; 2]
            })
            .collect(),
    }
}

fn melody(audio: &Audio) -> Result<Vec<ndms_analysis::Note>, AnalysisError> {
    detect_melody(
        audio,
        &mut Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        },
    )
}

#[test]
fn melody_preserves_yin_frame_boundaries_and_peak_velocity() {
    // Nota ea4778c2, ConvertMelodyAsync, 440 Hz at 0.12 peak. The analysis
    // window sees the attack one hop before the first non-silent sample.
    for (rate, start, end, amplitude) in [
        (8_000, 1360, 14400, 0.5928179),
        (44_100, 7497, 79380, 0.5932081),
        (48_000, 8160, 86400, 0.5932148),
    ] {
        let audio = signal(rate, |t| (TAU * 440.0 * t).sin() * 0.12);
        let notes = melody(&audio).unwrap();
        assert_eq!(notes.len(), 1);
        let note = notes[0];
        assert_eq!(note.midi, 69);
        assert_eq!(note.start_seconds, f64::from(start) / f64::from(rate));
        assert_eq!(note.end_seconds, f64::from(end) / f64::from(rate));
        assert!((note.amplitude - amplitude).abs() < 1e-6);
    }
}

#[test]
fn melody_rejects_silence_dc_short_bursts_and_invalid_samples() {
    for value in [0.0, 0.5] {
        let audio = signal(8_000, |_| value);
        assert!(melody(&audio).unwrap().is_empty());
    }
    let mut audio = signal(8_000, |t| {
        (TAU * 220.0 * t).sin() * if t < 0.2 { 0.5 } else { 0.004 }
    });
    assert!(melody(&audio).unwrap().is_empty());
    audio.frames.truncate(200);
    assert!(melody(&audio).unwrap().is_empty());
    audio.frames[0][0] = f32::NAN;
    assert!(matches!(melody(&audio), Err(AnalysisError::Audio(_))));
}

#[test]
fn melody_cancellation_discards_partial_results() {
    let audio = signal(8_000, |t| (TAU * 220.0 * t).sin() * 0.8);
    let cancel = Cancellation::default();
    let result = detect_melody(
        &audio,
        &mut Job {
            cancellation: &cancel,
            progress: &mut |progress| {
                if progress.stage == Stage::Inference && progress.completed > progress.total / 2 {
                    cancel.cancel();
                }
            },
        },
    );
    assert!(matches!(result, Err(AnalysisError::Cancelled)));
}
