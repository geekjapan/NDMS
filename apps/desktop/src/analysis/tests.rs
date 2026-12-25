// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use ndms_analysis::{AnalysisError, AssetStatus, Cancellation, Job, Model, Stage, runtime_pin};
use ndms_media::Audio;

use super::jobs::{self, Operation, Output};

fn tone(path: &Path, frequency: f64, length: f64) -> Audio {
    let sample_rate = 44_100;
    let frames = (0..(length * f64::from(sample_rate)) as usize)
        .map(|index| {
            let seconds = index as f64 / f64::from(sample_rate);
            let envelope = ((seconds - 0.15) * 80.0)
                .min((length - seconds) * 70.0)
                .clamp(0.0, 1.0);
            let phase = seconds * frequency * std::f64::consts::TAU;
            let value = (envelope * 0.5 * (phase.sin() + 0.18 * (2.0 * phase).sin())) as f32;
            [value; 2]
        })
        .collect();
    let audio = Audio {
        sample_rate,
        frames,
    };
    audio.write_wav(path).unwrap();
    audio
}

#[test]
fn similarity_ranks_selected_calibration_and_preserves_inputs() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source.wav");
    let nearby = scratch.path().join("nearby.wav");
    let distant = scratch.path().join("distant.wav");
    let broken = scratch.path().join("broken.wav");
    tone(&source, 440.0, 1.0);
    tone(&nearby, 442.0, 1.0);
    tone(&distant, 4000.0, 1.0);
    fs::write(&broken, b"not audio").unwrap();
    let pristine = fs::read(&source).unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let output = jobs::run(
        Operation::Similarity,
        &source,
        &[distant, source.clone(), nearby, broken],
        None,
        &mut job,
    )
    .unwrap();
    let Output::Matches { rows, skipped } = output else {
        panic!("expected similarity results")
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].name, "nearby.wav");
    assert_eq!(rows[1].name, "distant.wav");
    assert!(rows[0].distance < rows[1].distance);
    assert_eq!(skipped, 2);
    assert_eq!(fs::read(source).unwrap(), pristine);
}

#[test]
fn compressed_calibration_uses_the_same_analysis_input() {
    let pulse_flac = include_bytes!("../../../../crates/import/tests/fixtures/impulses.flac");
    let pulse_mp3 = include_bytes!("../../../../crates/import/tests/fixtures/impulses.mp3");
    let scratch = tempfile::tempdir().unwrap();
    let flac = scratch.path().join("pulse.flac");
    let mp3 = scratch.path().join("pulse.mp3");
    fs::write(&flac, pulse_flac).unwrap();
    fs::write(&mp3, pulse_mp3).unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let result = jobs::run(Operation::Similarity, &flac, &[mp3], None, &mut job).unwrap();
    let Output::Matches { rows, skipped } = result else {
        panic!("expected similarity results")
    };
    assert_eq!(skipped, 0);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "pulse.mp3");
    assert!(rows[0].distance.is_finite());
}

#[test]
fn incomplete_assets_and_cancelled_audio_do_not_enable_inference() {
    let scratch = tempfile::tempdir().unwrap();
    fs::write(scratch.path().join(Model::BasicPitch.pin().name), b"broken").unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let assets = jobs::checked_assets(scratch.path().to_owned(), &mut job).unwrap();
    assert_eq!(assets.runtime, runtime_pin().map(|_| AssetStatus::Missing));
    assert!(matches!(
        assets.pitch,
        AssetStatus::LengthMismatch { actual: 6, .. }
    ));
    assert_eq!(assets.demucs, AssetStatus::Missing);
    assert!(!assets.ready(Model::BasicPitch) && !assets.ready(Model::HtDemucs));
    let source = scratch.path().join("source.wav");
    tone(&source, 440.0, 1.0);
    let before = fs::read(&source).unwrap();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |progress| {
            if progress.stage == Stage::PrepareAudio && progress.completed > 0 {
                cancellation.cancel();
            }
        },
    };
    assert!(matches!(
        jobs::run(
            Operation::Separation,
            &source,
            &[],
            Some(&assets.folder),
            &mut job
        ),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(fs::read(source).unwrap(), before);
}

#[test]
#[ignore = "requires approved local ONNX model and runtime files"]
fn real_pinned_models_create_editable_projects_and_leave_originals_intact() {
    let approved = std::env::var_os("NDMS_TEST_ANALYSIS_ASSETS")
        .expect("set the approved asset folder for this test");
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source.wav");
    let original_audio = tone(&source, 440.0, 1.1);
    let original_bytes = fs::read(&source).unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let assets = jobs::checked_assets(approved.into(), &mut job).unwrap();
    assert!(assets.ready(Model::BasicPitch));
    assert!(assets.ready(Model::HtDemucs));

    let transcription = jobs::run(
        Operation::Transcription,
        &source,
        &[],
        Some(&assets.folder),
        &mut job,
    )
    .unwrap();
    let Output::Midi(notes) = &transcription else {
        panic!("expected transcription")
    };
    assert!(notes.iter().any(|note| note.midi == 69
        && (note.start_seconds - 0.15).abs() < 0.2
        && note.end_seconds > 0.65));
    let midi_project = scratch.path().join("midi.nota");
    jobs::save(&transcription, &midi_project, &cancellation).unwrap();
    let midi_document = ndms_project::ProjectDocument::open(&midi_project).unwrap();
    let midi_events = midi_document.manifest()["tracks"][0]["midiClips"][0]["notes"]
        .as_array()
        .unwrap();
    assert!(midi_events.iter().any(|note| note["pitch"] == 69));

    let separation = jobs::run(
        Operation::Separation,
        &source,
        &[],
        Some(&assets.folder),
        &mut job,
    )
    .unwrap();
    let Output::Stems(stems) = &separation else {
        panic!("expected stereo stems")
    };
    assert!(stems.tracks.iter().all(|stem| {
        stem.sample_rate == original_audio.sample_rate
            && stem.frames.len() == original_audio.frames.len()
            && stem
                .frames
                .iter()
                .flatten()
                .all(|sample| sample.is_finite())
    }));
    assert!(
        stems
            .tracks
            .iter()
            .flat_map(|stem| stem.frames.iter().flatten())
            .any(|sample| sample.abs() > 1.0e-4)
    );
    let stem_project = scratch.path().join("stems.nota");
    jobs::save(&separation, &stem_project, &cancellation).unwrap();
    let stem_document = ndms_project::ProjectDocument::open(&stem_project).unwrap();
    let tracks = stem_document.manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 4);
    for (track, name) in tracks.iter().zip(["Drums", "Bass", "Other", "Vocals"]) {
        assert_eq!(track["name"], name);
        assert_eq!(
            track["audioClips"][0]["lengthFrames"],
            original_audio.frames.len()
        );
    }

    let marker = stem_project.join("existing-content");
    fs::write(&marker, b"keep this output").unwrap();
    assert!(jobs::save(&separation, &stem_project, &cancellation).is_err());
    let cancel_inference = Cancellation::default();
    let mut job = Job {
        cancellation: &cancel_inference,
        progress: &mut |progress| {
            if progress.stage == Stage::Inference {
                cancel_inference.cancel();
            }
        },
    };
    assert!(matches!(
        jobs::run(
            Operation::Separation,
            &source,
            &[],
            Some(&assets.folder),
            &mut job
        ),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(fs::read(marker).unwrap(), b"keep this output");
    assert_eq!(fs::read(source).unwrap(), original_bytes);
}
