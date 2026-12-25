// SPDX-License-Identifier: AGPL-3.0-only

use ndms_analysis::{
    AnalysisError, Cancellation, Note, OutputError, Stem, Stems, save_stems, save_transcription,
};
use ndms_media::Audio;
use ndms_project::ProjectDocument;

fn calibration() -> Note {
    Note {
        midi: 69,
        start_seconds: 0.25,
        end_seconds: 1.5,
        amplitude: 0.75,
    }
}

#[test]
fn notes_keep_seconds_and_existing_bundles_survive_failed_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Notes.nota");
    let cancel = Cancellation::default();
    for broken in [
        Note {
            midi: 128,
            ..calibration()
        },
        Note {
            amplitude: f32::NAN,
            ..calibration()
        },
        Note {
            end_seconds: 0.1,
            ..calibration()
        },
        Note {
            start_seconds: f64::INFINITY,
            ..calibration()
        },
    ] {
        assert!(matches!(
            save_transcription(&[broken], &path, &cancel),
            Err(OutputError::Invalid)
        ));
        assert!(!path.exists());
    }
    save_transcription(&[calibration()], &path, &cancel).unwrap();
    let doc = ProjectDocument::open(&path).unwrap();
    let before = doc.manifest();
    assert_eq!(before["transport"]["bpm"].as_f64(), Some(120.0));
    let clip = &before["tracks"][0]["midiClips"][0];
    assert_eq!(clip["lengthBeats"], 3.0);
    assert_eq!(
        clip["notes"][0],
        serde_json::json!({"pitch":69,"start":0.5,"length":2.5,"velocity":0.75})
    );
    assert!(save_transcription(&[calibration()], &path, &cancel).is_err());
    assert_eq!(ProjectDocument::open(&path).unwrap().manifest(), before);
    cancel.cancel();
    let other = dir.path().join("Cancelled.nota");
    assert!(matches!(
        save_transcription(&[calibration()], &other, &cancel),
        Err(OutputError::Analysis(AnalysisError::Cancelled))
    ));
    assert!(!other.exists());
}

#[test]
fn four_stems_remain_aligned_and_self_contained_after_staging_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Stems.nota");
    let cancel = Cancellation::default();
    let mut stems = Stems {
        source_sample_rate: 44_100,
        source_frames: 257,
        tracks: std::array::from_fn(|id| {
            let mut frames = vec![[0.0, 0.0]; 257];
            frames[17 + id] = [0.5, -0.25];
            Audio {
                sample_rate: 44_100,
                frames,
            }
        }),
    };
    stems.tracks[3].frames.pop();
    assert!(matches!(
        save_stems(&stems, &path, &cancel),
        Err(OutputError::Invalid)
    ));
    assert!(!path.exists());
    stems.tracks[3].frames.push([0.0, 0.0]);
    save_stems(&stems, &path, &cancel).unwrap();
    let doc = ProjectDocument::open(&path).unwrap();
    let tracks = doc.manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 4);
    for (track, stem) in tracks.iter().zip(Stem::ALL) {
        assert_eq!(track["name"], stem.name());
        let clip = &track["audioClips"][0];
        assert_eq!(clip["startBeat"].as_f64(), Some(0.0));
        assert_eq!(clip["lengthFrames"], 257);
        let sample = doc
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        assert!(sample.starts_with(doc.root()));
        let saved = Audio::read(&sample).unwrap();
        assert_eq!(saved.sample_rate, 44_100);
        assert_eq!(saved.frames, stems.get(stem).frames);
    }
    cancel.cancel();
    let other = dir.path().join("Cancelled.nota");
    assert!(save_stems(&stems, &other, &cancel).is_err());
    assert!(!other.exists());
}

#[test]
fn stem_output_matches_the_source_length_rate_and_pcm24_range() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Resampled.nota");
    // 1,001 source frames round to 920 model frames at 44.1 kHz.
    let stems = Stems {
        source_sample_rate: 48_000,
        source_frames: 1_001,
        tracks: std::array::from_fn(|_| Audio {
            sample_rate: 44_100,
            frames: vec![[1.25, -1.5]; 920],
        }),
    };
    let doc = save_stems(&stems, &path, &Cancellation::default()).unwrap();
    for track in doc.manifest()["tracks"].as_array().unwrap() {
        let clip = &track["audioClips"][0];
        assert_eq!(clip["lengthFrames"], 1_001);
        let audio = Audio::read(
            &doc.resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(audio.sample_rate, 48_000);
        assert_eq!(audio.frames.len(), 1_001);
        let full_scale = 8_388_607.0 / 8_388_608.0;
        assert_eq!(audio.frames[500], [full_scale, -full_scale]);
        assert!(
            audio
                .frames
                .as_flattened()
                .iter()
                .all(|x| x.abs() <= full_scale)
        );
    }
}
