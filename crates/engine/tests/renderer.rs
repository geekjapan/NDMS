// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::PathBuf};

use ndms_engine::{RenderError, Renderer};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const FRAMES: usize = 8_192;
const GOLDEN: &[u8] = include_bytes!("../../../tests/reference/offline128.f32le");

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference")
}

fn reference() -> ProjectDocument {
    ProjectDocument::open(&fixture().join("source.nota")).unwrap()
}

fn variant(change: impl FnOnce(&mut Value)) -> ProjectDocument {
    let doc = reference();
    let mut manifest = doc.manifest().clone();
    change(&mut manifest);
    doc.with_manifest(manifest).unwrap()
}

fn golden() -> Vec<[f32; 2]> {
    GOLDEN
        .chunks_exact(8)
        .map(|bytes| {
            [
                f32::from_le_bytes(bytes[..4].try_into().unwrap()),
                f32::from_le_bytes(bytes[4..].try_into().unwrap()),
            ]
        })
        .collect()
}

fn assert_pcm(actual: &[[f32; 2]], expected: &[[f32; 2]]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        for channel in 0..2 {
            assert!(
                actual[channel].is_finite() && (actual[channel] - expected[channel]).abs() <= 1e-6,
                "frame {index}, channel {channel}: {} != {}",
                actual[channel],
                expected[channel]
            );
        }
    }
}

fn peaks(frames: &[[f32; 2]]) -> [usize; 2] {
    [0, 1].map(|channel| {
        frames
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a[channel].abs().total_cmp(&b[channel].abs()))
            .unwrap()
            .0
    })
}

#[test]
fn reference_pcm_matches_at_all_block_sizes_through_both_entry_points() {
    let org = reference();
    let golden = golden();
    let mut renderer = Renderer::prepare(&org, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 4_800);
    for block_size in [64, 128, 512] {
        renderer.seek(0);
        let offline = renderer.render(FRAMES, block_size).unwrap();
        assert_eq!(offline.sample_rate, RATE);
        assert_eq!(renderer.position(), FRAMES as u64);
        assert_pcm(&offline.frames, &golden);
        assert_eq!(peaks(&offline.frames), [257, 513]);
        assert!(offline.frames[257][0] > 0.0);
        assert!(offline.frames[513][1] < 0.0);

        renderer.seek(0);
        let mut buffered = vec![[f32::NAN; 2]; FRAMES];
        for block in buffered.chunks_mut(block_size) {
            renderer.process(block);
        }
        assert_eq!(buffered, offline.frames);
        assert!(buffered[4_800..].iter().all(|&frame| frame == [0.0; 2]));
    }
}

#[test]
fn pre_v17_audio_defaults_to_active_and_integer_wav_matches() {
    let folder = tempfile::tempdir().unwrap();
    let project = folder.path().join("legacy.nota");
    fs::create_dir_all(project.join("samples")).unwrap();
    fs::copy(
        fixture().join("impulse.wav"),
        project.join("samples/impulse.wav"),
    )
    .unwrap();
    let document = reference();
    let mut manifest = document.manifest().clone();
    manifest["formatVersion"] = json!(16);
    manifest.as_object_mut().unwrap().remove("mixer");
    let clip = manifest["tracks"][0]["audioClips"][0]
        .as_object_mut()
        .unwrap();
    clip.remove("active");
    clip.insert("sample".into(), json!("samples/impulse.wav"));
    fs::write(project.join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(&project).unwrap();
    assert_eq!(doc.original_version(), 16);
    assert_eq!(doc.manifest()["mixer"]["panLawLegacy"], true);
    let output = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &golden());
}

#[test]
fn zero_fader_and_inactive_clip_preserve_the_arrangement_end() {
    for doc in [
        variant(|m| m["tracks"][0]["volume"] = json!(0)),
        variant(|m| m["tracks"][0]["audioClips"][0]["active"] = json!(false)),
    ] {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        assert_eq!(renderer.duration_frames(), 4_800);
        renderer.seek(200);
        let mut output = [[1.0; 2]; 512];
        renderer.process(&mut output);
        assert_eq!(output, [[0.0; 2]; 512]);
        assert_eq!(renderer.position(), 712);
    }
}

#[test]
fn hard_left_balance_and_stereo_apply_distinct_native_matrices() {
    let mut expected = vec![[0.0; 2]; FRAMES];
    expected[257][0] = 0.25;
    for law in ["balance", "stereo"] {
        let doc = variant(|m| {
            m["tracks"][0]["pan"] = json!(-1);
            m["mixer"]["panLaw"] = json!(law);
        });
        if law == "stereo" {
            expected[257][0] = 0.125;
            expected[513][0] = -0.0625;
        }
        let output = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(FRAMES, 128)
            .unwrap();
        assert_pcm(&output.frames, &expected);
    }
}

#[test]
fn one_beat_delay_preserves_shifted_golden_and_seek_resumes_at_exact_frame() {
    let doc = variant(|m| m["tracks"][0]["audioClips"][0]["startBeat"] = json!(1));
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 28_800);
    let output = renderer.render(32_768, 128).unwrap();
    assert_eq!(peaks(&output.frames), [24_257, 24_513]);
    assert!(
        output.frames[..24_000]
            .iter()
            .all(|&frame| frame == [0.0; 2])
    );
    assert_pcm(&output.frames[24_000..32_192], &golden());
    assert!(
        output.frames[32_192..]
            .iter()
            .all(|&frame| frame == [0.0; 2])
    );
    renderer.seek(24_250);
    let mut block = [[f32::NAN; 2]; 512];
    renderer.process(&mut block);
    assert_eq!(block, output.frames[24_250..24_762]);
}

#[test]
fn trims_source_frames_and_reuses_decoded_pcm_at_other_sample_rates() {
    let doc = variant(|m| {
        m["tracks"][0]["pan"] = json!(-1);
        let clip = &mut m["tracks"][0]["audioClips"][0];
        clip["sourceOffsetFrames"] = json!(100);
        clip["startBeat"] = json!(0.5);
        clip["lengthFrames"] = json!(400);
    });
    let mut renderer = Renderer::prepare(&doc, RATE * 2).unwrap();
    assert_eq!(renderer.sample_rate(), 96_000);
    assert_eq!(renderer.duration_frames(), 24_800);
    renderer.seek(24_000);
    let output = renderer.render(1_024, 127).unwrap();
    let mut expected = [[0.0; 2]; 1_024];
    expected[313][0] = 0.125;
    expected[314][0] = 0.25;
    expected[315][0] = 0.125;
    assert_pcm(&output.frames, &expected);
}

#[test]
fn tempo_lane_and_fractional_clip_start_use_the_same_sample_clock() {
    let doc = variant(|m| {
        m["master"]["automation"] = json!([{"target": 6, "points": [{"beat": 0, "value": 60}]}]);
        m["tracks"][0]["pan"] = json!(-1);
        let clip = &mut m["tracks"][0]["audioClips"][0];
        clip["startBeat"] = json!(1.0 + 0.25 / f64::from(RATE));
        clip["sourceOffsetFrames"] = json!(100.5);
        clip["lengthFrames"] = json!(1024);
    });
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 49_025);
    renderer.seek(48_000);
    let output = renderer.render(1_025, 127).unwrap();
    let mut expected = [[0.0; 2]; 1_025];
    expected[156][0] = 0.0625;
    expected[157][0] = 0.1875;
    assert_pcm(&output.frames, &expected);
}

#[test]
fn mixes_plain_tracks_and_respects_master_gain_mute_and_solo() {
    let doc = variant(|m| {
        let tracks = m["tracks"].as_array_mut().unwrap();
        let mut right = tracks[0].clone();
        tracks[0]["pan"] = json!(-1);
        tracks[0]["audioClips"][0]["gain"] = json!(0.5);
        right["pan"] = json!(1);
        right["volume"] = json!(0.25);
        tracks.push(right);
        m["transport"]["masterVolume"] = json!(0.5);
    });
    let mut expected = vec![[0.0; 2]; FRAMES];
    expected[257][0] = 0.0625;
    expected[513][1] = -0.03125;
    let output = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &expected);

    let mut muted = doc.manifest().clone();
    muted["tracks"][0]["mute"] = json!(true);
    let muted = doc.with_manifest(muted).unwrap();
    expected[257][0] = 0.0;
    let output = Renderer::prepare(&muted, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &expected);

    let mut solo = doc.manifest().clone();
    solo["tracks"][1]["solo"] = json!(true);
    solo["tracks"][1]["mute"] = json!(true);
    let solo = doc.with_manifest(solo).unwrap();
    let output = Renderer::prepare(&solo, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &expected);

    let mut pan = solo.manifest().clone();
    pan["master"]["pan"] = json!(-1);
    let pan = solo.with_manifest(pan).unwrap();
    let output = Renderer::prepare(&pan, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &vec![[0.0; 2]; FRAMES]);
}

#[test]
fn unsupported_devices_and_missing_samples_fail_preparation() {
    let active = variant(|m| m["tracks"][0]["devices"] = json!([{"builtinKind": 4}]));
    let error = Renderer::prepare(&active, RATE).unwrap_err();
    assert!(matches!(error, RenderError::Unsupported { .. }));
    assert!(error.to_string().contains("Utility"));

    let bypassed = variant(|m| {
        m["tracks"][0]["devices"] = json!([{"builtinKind": 4, "bypassed": true}]);
    });
    let output = Renderer::prepare(&bypassed, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    assert_pcm(&output.frames, &golden());

    let missing = variant(|m| {
        m["tracks"][0]["audioClips"][0]["sample"] = json!("samples/missing.wav");
    });
    let error = Renderer::prepare(&missing, RATE).unwrap_err();
    assert!(matches!(error, RenderError::SampleReference { .. }));
    assert!(error.to_string().contains("samples/missing.wav"));
}

#[test]
fn silent_empty_renderer_validates_rate_and_block_size() {
    let doc = ProjectDocument::new();
    assert!(matches!(
        Renderer::prepare(&doc, 0),
        Err(RenderError::InvalidSampleRate)
    ));
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.duration_frames(), 0);
    assert!(matches!(
        renderer.render(8, 0),
        Err(RenderError::InvalidBlockSize)
    ));
    assert_eq!(renderer.position(), 0);
    renderer.seek(u64::MAX - 1);
    let mut output = [[1.0; 2]; 3];
    renderer.process(&mut output);
    assert_eq!(output, [[0.0; 2]; 3]);
    assert_eq!(renderer.position(), u64::MAX);
}
