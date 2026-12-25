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

fn cli(operation: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ndms"));
    cmd.arg(operation);
    cmd
}

#[test]
fn save_as_reopens_unknown_metadata_and_keeps_source_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let original = fixture().join("project.json");
    let before = fs::read(&original).unwrap();
    let saved = dir.path().join("別名.nota");
    let edited = success(ndms("save-as").arg(&saved).args([
        "--volume",
        "0.25",
        "--pan",
        "-0.5",
        "--bpm",
        "96",
        "--name",
        "テスト",
        "--mute",
        "false",
    ]));
    assert_eq!(edited["tracks"][0]["volume"], 0.25);
    assert_eq!(edited["bpm"], 96.);
    let after = success(cli("inspect").arg(&saved).arg("--manifest"));
    assert_eq!(after["manifest"]["extraProbe"], 7);
    assert_eq!(after["manifest"]["tracks"][0]["pan"], -0.5);
    assert_eq!(after["tracks"][0]["name"], "テスト");
    let prior_save = fs::read(saved.join("project.json")).unwrap();
    assert!(
        !ndms("save-as")
            .arg(&saved)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read(saved.join("project.json")).unwrap(), prior_save);
    assert_eq!(fs::read(original).unwrap(), before);
    let rejected = dir.path().join("invalid.nota");
    for args in [
        vec!["--volume", "2"],
        vec!["--track", "4", "--name", "x"],
        vec!["--bpm", "110", "--pan", "-3"],
    ] {
        assert!(
            !ndms("save-as")
                .arg(&rejected)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(!rejected.exists());
    }
}

#[test]
fn import_audio_record_versions_and_checkout_to_independent_copy() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("最初.nota");
    let input = fixture().parent().unwrap().join("impulse.wav");
    let first = success(cli("new").arg(&source).arg("--wav").arg(&input).args([
        "--volume",
        "0.5",
        "--version-note",
        "first",
    ]));
    assert_eq!(first["track_count"], 1);
    let latest = dir.path().join("最新.nota");
    success(cli("save-as").arg(&source).arg(&latest).args([
        "--volume",
        "0.125",
        "--version-note",
        "second",
    ]));
    let history = success(cli("history").arg(&latest));
    let versions = history["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0]["id"], versions[1]["parent"]);
    assert_eq!(history["head"], versions[1]["id"]);
    let restored = dir.path().join("復元.nota");
    let report = success(
        cli("checkout")
            .arg(&latest)
            .arg(versions[0]["id"].as_str().unwrap())
            .arg(&restored),
    );
    assert_eq!(report["tracks"][0]["volume"], 0.5);
    assert_eq!(success(cli("history").arg(&latest)), history);
    let pcm = dir.path().join("audio.pcm");
    success(
        cli("render")
            .arg(&restored)
            .arg(&pcm)
            .args(["--frames", "8192", "--format", "f32le"]),
    );
    let actual = fs::read(pcm).unwrap();
    let expected = include_bytes!("../../../tests/reference/offline128.f32le");
    assert_eq!(actual.len(), expected.len());
    assert!(
        actual
            .chunks_exact(4)
            .zip(expected.chunks_exact(4))
            .all(|(a, b)| {
                (f32::from_le_bytes(a.try_into().unwrap())
                    - f32::from_le_bytes(b.try_into().unwrap()))
                .abs()
                    <= 1e-6
            })
    );
}

#[test]
fn recover_reopens_an_interrupted_session_without_consuming_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("recovery");
    let doc = ndms_project::ProjectDocument::open(&fixture()).unwrap();
    let store = ndms_history::RecoveryStore::new(&root);
    let mut session = store.begin_session().unwrap();
    session.autosave(&doc, Some(doc.root())).unwrap();
    drop(session);
    let report = success(cli("recover").arg(&root));
    assert_eq!(report["original_path"], doc.root().to_str().unwrap());
    let restored = dir.path().join("recovered.nota");
    assert_eq!(
        success(cli("recover").arg(&root).arg(&restored))["track_count"],
        1
    );
    assert_eq!(report, success(cli("recover").arg(&root)));
}
