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

fn harmony(audio: &Audio, min_duration: f64) -> Result<Vec<ndms_analysis::Note>, AnalysisError> {
    ndms_analysis::detect_harmony(
        audio,
        min_duration,
        &mut Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        },
    )
}

#[test]
fn harmony_uses_the_recordings_tuning_before_estimating_voices() {
    // Measured with Nota ea4778c2 AudioHarmony.Detect on the same held
    // synthetic waveforms. Ordinary and detuned spectra have distinct levels.
    for (shift, levels) in [
        (0.0, [0.9030802, 0.9617798, 1.0]),
        (32.0, [0.8895054, 0.95798004, 1.0]),
    ] {
        let audio = signal(48_000, |t| {
            [261.625565, 329.6275569, 391.99543598]
                .iter()
                .map(|hz| (TAU * hz * 2.0f64.powf(shift / 1200.0) * t).sin() * 0.12)
                .sum()
        });
        let notes = harmony(&audio, 0.25).unwrap();
        assert_eq!(notes.len(), 3);
        for ((note, level), (key, end)) in
            notes
                .into_iter()
                .zip(levels)
                .zip([(60, 88576), (64, 89600), (67, 89600)])
        {
            assert_eq!(note.midi, key);
            assert_eq!(note.start_seconds, 7920.0 / 48000.0);
            assert_eq!(note.end_seconds, f64::from(end) / 48000.0);
            assert!((note.amplitude - level).abs() < 1e-6);
        }
    }
}

#[test]
fn harmony_suppresses_overtones_and_splits_a_repeated_attack() {
    let audio = signal(48_000, |t| {
        (1..=3)
            .map(|k| {
                let h = f64::from(k);
                (TAU * 220.0 * h * t).sin() * (0.16 / h)
            })
            .sum()
    });
    let notes = harmony(&audio, 0.25).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].midi, 57);
    let audio = signal(48_000, |t| {
        (TAU * 440.0 * t).sin() * if t < 1.0 { 0.024 } else { 0.12 }
    });
    let notes = harmony(&audio, 0.25).unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!((notes[0].midi, notes[1].midi), (69, 69));
    assert_eq!(notes[0].end_seconds, 47280.0 / 48000.0);
    assert_eq!(notes[1].start_seconds, notes[0].end_seconds);
    assert!((notes[0].amplitude - 0.7440266).abs() < 1e-6);
    assert_eq!(notes[1].amplitude, 1.0);
    assert_eq!(harmony(&audio, 1.0).unwrap().len(), 1);
    assert!(harmony(&audio, 2.0).unwrap().is_empty());
}

#[test]
fn interrupted_low_tones_do_not_add_a_spurious_frame_after_release() {
    // A gap can leave the maximum at the edge of a partial search band.
    // Nota ea4778c2 excludes candidates whose fitted peak falls below DC.
    let audio = Audio {
        sample_rate: 48_000,
        frames: (0..74_400)
            .map(|i| {
                let t = f64::from(i) / 48_000.0;
                let x = if t < 0.45 || (t > 0.54 && t < 1.001) || t > 1.25 {
                    0.21 * (t * TAU * 77.3).sin()
                } else {
                    0.0
                };
                [x as f32; 2]
            })
            .collect(),
    };
    let notes = harmony(&audio, 0.25).unwrap();
    assert_eq!(notes.len(), 3);
    for (note, (start, end)) in notes
        .iter()
        .zip([(0, 25200), (25200, 50688), (59280, 70144)])
    {
        assert_eq!(note.midi, 39);
        assert_eq!(note.start_seconds, f64::from(start) / 48_000.0);
        assert_eq!(note.end_seconds, f64::from(end) / 48_000.0);
    }
}

#[test]
fn harmony_handles_sparse_audio_invalid_settings_and_cancellation() {
    let mut audio = signal(8000, |_| 0.0);
    assert!(harmony(&audio, 0.25).unwrap().is_empty());
    assert!(matches!(
        harmony(&audio, f64::NAN),
        Err(AnalysisError::Controls(_))
    ));
    let cancel = Cancellation::default();
    let result = ndms_analysis::detect_harmony(
        &audio,
        0.25,
        &mut Job {
            cancellation: &cancel,
            progress: &mut |p| {
                if p.stage == Stage::Inference && p.completed > 0 {
                    cancel.cancel()
                }
            },
        },
    );
    assert!(matches!(result, Err(AnalysisError::Cancelled)));
    audio.frames.truncate(8191);
    assert!(harmony(&audio, 0.25).unwrap().is_empty());
}
