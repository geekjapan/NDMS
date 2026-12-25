// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ndms_engine::Renderer;
use ndms_export::{ExportError, ExportFormat, ExportOptions, export_mix, export_stems};
use ndms_import::{decode, decode_with_metadata};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;
use tempfile::TempDir;

const RATE: u32 = 48_000;
const FRAMES: usize = 6237;

fn impulses(root: &Path, tracks: usize, frames_per_track: usize) -> ProjectDocument {
    let mut manifest = ProjectDocument::new().manifest().clone();
    for index in 0..tracks {
        let mut frames = vec![[0.0; 2]; frames_per_track];
        frames[2048 + index * 3] = [0.35, -0.25];
        frames[2049 + index * 3] = [0.35, -0.25];
        frames[frames_per_track - 1] = [0.175, -0.125];
        let sample = format!("impulse-{index}.wav");
        Audio {
            sample_rate: RATE,
            frames,
        }
        .write_wav(&root.join(&sample))
        .unwrap();
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "name": format!("Impulse {index}"),
            "type": 0,
            "volume": 0.8,
            "pan": index as f64 * 0.2 - 0.25,
            "audioClips": [{
                "startBeat": 0.0,
                "lengthFrames": frames_per_track,
                "sample": sample,
                "active": true
            }]
        }));
    }
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(root).unwrap()
}

#[test]
fn float_export_matches_playback_and_frame_range() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    let raw = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 53)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["loopOn"] = json!(true);
    manifest["transport"]["metronomeOn"] = json!(true);
    let doc = doc.with_manifest(manifest).unwrap();
    let out = root.path().join("section.wav");
    let report = export_mix(
        &doc,
        &out,
        &ExportOptions {
            range: Some(123..FRAMES as u64 + 13),
            block_size: 129,
            ..Default::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    let audio = Audio::read(&out).unwrap();
    assert_eq!(audio.sample_rate, RATE);
    assert_eq!(audio.frames.len() as u64, report.frames);
    assert_eq!(audio.frames[..FRAMES - 123], raw.frames[123..]);
    assert_eq!(audio.frames[FRAMES - 123..], [[0.0; 2]; 13]);
    assert_eq!(doc.manifest()["transport"]["loopOn"], true);
    assert_eq!(doc.manifest()["transport"]["metronomeOn"], true);
}

#[test]
fn encoders_round_trip_and_dither_only_affects_sixteen_bits() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    let mix = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 52)
        .unwrap();
    let cancel = AtomicBool::new(false);
    for (wav, flac, bits) in [
        (ExportFormat::Wav16, ExportFormat::Flac16, 16),
        (ExportFormat::Wav24, ExportFormat::Flac24, 24),
    ] {
        let wav_path = root.path().join(format!("{bits}.wav"));
        let flac_path = root.path().join(format!("{bits}.flac"));
        let flac_dither = root.path().join(format!("dither-{bits}.flac"));
        let wav_dither = root.path().join(format!("dither-{bits}.wav"));
        for (format, path, dither) in [
            (wav, &wav_path, false),
            (flac, &flac_path, false),
            (wav, &wav_dither, true),
            (flac, &flac_dither, true),
        ] {
            export_mix(
                &doc,
                path,
                &ExportOptions {
                    format,
                    dither,
                    block_size: 113,
                    ..Default::default()
                },
                &cancel,
            )
            .unwrap();
        }
        let (audio, channels) = decode(&flac_path).unwrap();
        let flac_pcm = audio.frames;
        assert_eq!(channels, 2);
        assert_eq!(flac_pcm.len(), FRAMES);
        assert_eq!(decode(&wav_path).unwrap().0.frames, flac_pcm);
        let unit = (1 << (bits - 1)) as f32;
        for (actual, original) in flac_pcm.iter().flatten().zip(mix.frames.iter().flatten()) {
            let expected = (original * (unit - 1.0)).round_ties_even() / unit;
            assert_eq!(*actual, expected);
        }
        let dithered = decode(&flac_dither).unwrap().0.frames;
        assert_eq!(decode(&wav_dither).unwrap().0.frames, dithered);
        assert_eq!(dithered == flac_pcm, bits != 16);
        let single_frame = root.path().join(format!("one-frame-{bits}.flac"));
        export_mix(
            &doc,
            &single_frame,
            &ExportOptions {
                format: flac,
                range: Some(2048..2049),
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(decode(&single_frame).unwrap().0.frames, [flac_pcm[2048]]);
    }

    let out = root.path().join("test.mp3");
    export_mix(
        &doc,
        &out,
        &ExportOptions {
            format: ExportFormat::Mp3,
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    let decoded = decode_with_metadata(&out).unwrap();
    assert_eq!(decoded.metadata.channels, 2);
    assert!(decoded.metadata.delay_frames.is_some_and(|delay| delay > 0));
    assert!(
        decoded
            .metadata
            .padding_frames
            .is_some_and(|padding| padding > 0)
    );
    let pcm = decoded.audio.frames;
    assert_eq!(pcm.len(), FRAMES);
    for (decoded, original) in pcm[2048].into_iter().zip(mix.frames[2048]) {
        assert!((decoded - original).abs() < 0.08, "{decoded} vs {original}");
    }
}

#[test]
fn stems_sum_to_normalized_mix_and_tail_uses_final_meter() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 4, FRAMES);
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 1, "numerator": 6, "denominator": 8}
    ]);
    let doc = doc.with_manifest(manifest).unwrap();
    let options = ExportOptions {
        range: Some(0..96_000),
        one_bar_tail: true,
        normalize: true,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let mix = root.path().join("mix.wav");
    let stems = root.path().join("stems");
    let single = export_mix(&doc, &mix, &options, &cancel).unwrap();
    let set = export_stems(&doc, &stems, &options, &cancel).unwrap();
    assert_eq!(single.frames, 168_000);
    assert_eq!(single.frames, set.frames);
    assert_eq!(single.gain, set.gain);
    assert_eq!(set.files.len(), 4);
    let mut sum = vec![[0.0_f32; 2]; set.frames as usize];
    for file in set.files {
        let stem = Audio::read(&file).unwrap();
        assert_eq!(stem.frames.len(), sum.len());
        for (left, right) in sum.iter_mut().zip(stem.frames) {
            left[0] += right[0];
            left[1] += right[1];
        }
    }
    for (sum, actual) in sum
        .iter()
        .flatten()
        .zip(Audio::read(&mix).unwrap().frames.iter().flatten())
    {
        assert!((sum - actual).abs() < 1e-6, "{sum} vs {actual}");
    }

    let rendered = Audio::read(&mix).unwrap();
    let [p0, p1, p2, p3] = [2047, 2048, 2049, 2050].map(|frame| rendered.frames[frame][0]);
    let at_midpoint = (9.0 * (p1 + p2) - (p0 + p3)) / 16.0;
    assert!((20.0 * at_midpoint.log10() + 1.0).abs() < 0.1);
}

#[test]
fn publishes_only_complete_outputs_and_keeps_existing_destinations() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 1, FRAMES);
    let existing = root.path().join("already.wav");
    fs::write(&existing, b"unchanged").unwrap();
    let options = ExportOptions::default();
    let cancel = AtomicBool::new(false);
    assert!(matches!(
        export_mix(&doc, &existing, &options, &cancel),
        Err(ExportError::DestinationExists(_))
    ));
    assert_eq!(fs::read(&existing).unwrap(), b"unchanged");

    let stems = root.path().join("stems");
    fs::create_dir(&stems).unwrap();
    assert!(matches!(
        export_stems(&doc, &stems, &options, &cancel),
        Err(ExportError::DestinationExists(_))
    ));

    let out = root.path().join("cancelled.wav");
    let deliberately_long = ExportOptions {
        range: Some(0..200_000_000),
        ..options.clone()
    };
    let before = fs::read_dir(root.path()).unwrap().count();
    std::thread::scope(|scope| {
        let job = scope.spawn(|| export_mix(&doc, &out, &deliberately_long, &cancel));
        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::read_dir(root.path()).unwrap().count() == before && !job.is_finished() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(job.join().unwrap(), Err(ExportError::Cancelled)));
    });
    assert!(!out.exists());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), before);

    cancel.store(false, Ordering::Relaxed);
    let fail = ExportOptions {
        format: ExportFormat::Mp3,
        sample_rate: 7_000,
        ..options
    };
    assert!(export_stems(&doc, &root.path().join("invalid"), &fail, &cancel).is_err());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), before);
    assert_eq!(fs::read(&existing).unwrap(), b"unchanged");
}

#[test]
#[ignore = "Run in release mode to measure the P16 ten-second export budget"]
fn four_track_wav_export_budget() {
    const TEN_SECONDS: usize = RATE as usize * 10;
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 4, TEN_SECONDS);
    let expected = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(TEN_SECONDS, 256)
        .unwrap();
    let cancel = AtomicBool::new(false);
    let mut measures = Vec::new();
    for draw in 0..5 {
        let path = root.path().join(format!("timed-{draw}.wav"));
        let start = Instant::now();
        let report = export_mix(&doc, &path, &ExportOptions::default(), &cancel).unwrap();
        let conversion = start.elapsed();
        let output = Audio::read(&path).unwrap();
        let reopened = start.elapsed();
        assert_eq!(report.frames, TEN_SECONDS as u64);
        assert_eq!(output.frames, expected.frames);
        assert!(conversion < Duration::from_secs(2), "{conversion:?}");
        assert!(reopened < Duration::from_secs(4), "{reopened:?}");
        measures.push((conversion, reopened));
    }
    println!("{measures:?}");
}

#[test]
fn bounce_captures_pre_fader_and_freeze_preserves_playback_and_edit_state() {
    use ndms_export::{bounce_range, freeze_track};

    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 2, FRAMES);
    let original = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 113)
        .unwrap();
    let cancel = AtomicBool::new(false);
    let bounce = bounce_range(&doc, 0, 2045..2052, RATE, &cancel).unwrap();
    assert_eq!(bounce.frames.len(), 7);
    assert_eq!(bounce.frames[3], [0.35, -0.25]);
    assert_ne!(bounce.frames[3], original.frames[2048]);

    let frozen = freeze_track(&doc, 0, FRAMES as u64, RATE, &cancel).unwrap();
    assert_eq!(frozen.audio().frames.len(), FRAMES + 2 * RATE as usize);
    let playback = frozen.prepare(RATE).unwrap().render(FRAMES, 123).unwrap();
    assert_eq!(playback.frames, original.frames);
    assert_eq!(frozen.unfreeze().manifest(), doc.manifest());

    cancel.store(true, Ordering::Relaxed);
    assert!(matches!(
        freeze_track(&doc, 0, FRAMES as u64, RATE, &cancel),
        Err(ExportError::Cancelled)
    ));
}

#[test]
fn stems_preserve_group_and_return_paths() {
    let root = TempDir::new().unwrap();
    let doc = impulses(root.path(), 4, FRAMES);
    let mut manifest = doc.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    for track in tracks.iter_mut() {
        track["groupId"] = json!(4);
        track["sends"] = json!([0.25]);
    }
    tracks.push(json!({"type": 3, "name": "Group", "volume": 0.65}));
    tracks.push(json!({"type": 2, "name": "Return", "returnIndex": 0, "volume": 0.75}));
    let doc = doc.with_manifest(manifest).unwrap();

    let cancel = AtomicBool::new(false);
    let options = ExportOptions::default();
    let mix_path = root.path().join("mix.wav");
    export_mix(&doc, &mix_path, &options, &cancel).unwrap();
    let stem_root = root.path().join("stems");
    let report = export_stems(&doc, &stem_root, &options, &cancel).unwrap();
    assert_eq!(report.files.len(), 4);
    let mix = Audio::read(&mix_path).unwrap();
    let mut sum = vec![[0.0; 2]; mix.frames.len()];
    for path in report.files {
        let stem = Audio::read(&path).unwrap();
        assert_eq!(stem.frames.len(), sum.len());
        for (sum, value) in sum
            .as_flattened_mut()
            .iter_mut()
            .zip(stem.frames.as_flattened())
        {
            *sum += value;
        }
    }
    for (sum, mix) in sum.as_flattened().iter().zip(mix.frames.as_flattened()) {
        assert!((sum - mix).abs() < 1e-6, "stem sum {sum} vs mix {mix}");
    }
}
