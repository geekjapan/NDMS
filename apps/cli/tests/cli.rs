// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota")
}

fn ndms(operation: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ndms"));
    cmd.arg(operation).arg(fixture());
    cmd
}

fn success(command: &mut Command) -> Value {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn inspect_preserves_the_manifest_and_both_time_directions_agree() {
    let source = fixture().join("project.json");
    let before = fs::read(&source).unwrap();
    let report = success(ndms("inspect").arg("--manifest"));
    assert_eq!(report["original_version"], 39);
    assert_eq!(report["track_count"], 1);
    assert_eq!(report["tracks"][0]["volume"], 0.5);
    assert_eq!(report["manifest"]["extraProbe"], 7);
    let at_beat = success(ndms("time").args(["--beat", "4"]));
    assert_eq!(at_beat["frame"], 96000);
    assert_eq!(at_beat, success(ndms("time").args(["--frame", "96000"])));
    assert_eq!(at_beat, success(ndms("time").args(["--bar", "1"])));
    for args in [
        vec![],
        vec!["--beat", "NaN"],
        vec!["--frame", "20", "--bar", "0"],
        vec!["--beat", "3", "--rate", "0"],
    ] {
        assert!(!ndms("time").args(args).output().unwrap().status.success());
    }
    assert_eq!(fs::read(source).unwrap(), before);
}

#[test]
fn three_block_sizes_match_all_reference_samples() {
    let dir = tempfile::tempdir().unwrap();
    let expected = include_bytes!("../../../tests/reference/offline128.f32le");
    for size in ["64", "128", "512"] {
        let path = dir.path().join(format!("音声-{size}.raw"));
        let result = success(ndms("render").arg(&path).args([
            "--rate",
            "48000",
            "--frames",
            "8192",
            "--block-size",
            size,
            "--format",
            "f32le",
        ]));
        assert_eq!(result["frames"], 8192);
        let actual = fs::read(path).unwrap();
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.chunks_exact(4).zip(expected.chunks_exact(4)) {
            let difference = f32::from_le_bytes(a.try_into().unwrap())
                - f32::from_le_bytes(e.try_into().unwrap());
            assert!(difference.abs() <= 1e-6);
        }
    }
}

#[test]
fn partial_last_block_seek_and_no_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("範囲.wav");
    let result =
        success(
            ndms("render")
                .arg(&path)
                .args(["--start-frame", "257", "--frames", "257"]),
        );
    let audio = Audio::read(&path).unwrap();
    assert_eq!(result["frames"], 257);
    assert_eq!(audio.frames.len(), 257);
    assert!((audio.frames[0][0] - 0.17677669).abs() < 1e-6);
    assert!((audio.frames[256][1] + 0.088388346).abs() < 1e-6);
    let before = fs::read(&path).unwrap();
    assert!(!ndms("render").arg(&path).output().unwrap().status.success());
    assert_eq!(fs::read(&path).unwrap(), before);
    let missing = dir.path().join("invalid.wav");
    for args in [
        vec!["--frames", "0"],
        vec!["--block-size", "0"],
        vec!["--start-frame", "18446744073709551615", "--frames", "2"],
    ] {
        assert!(
            !ndms("render")
                .arg(&missing)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(!missing.exists());
    }
    let pcm = dir.path().join("native.wav");
    success(ndms("render").arg(&pcm).args(["--format", "pcm16"]));
    assert_eq!(Audio::read(&pcm).unwrap().frames.len(), 4800);
}
