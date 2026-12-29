// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use serde_json::{Value, json};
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

/// ProjectService.cs 855-860.
#[test]
fn unreadable_meter_markers_warn_and_use_the_base_signature() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("meters.nota");
    fs::create_dir(&source).unwrap();
    let project = json!({"formatVersion":39,"transport":{"bpm":120,"timeSigNumerator":3,
        "timeSigDenominator":4,"meterMarkers":[{"bar":2,"numerator":5,"denominator":4}]}});
    fs::write(source.join("project.json"), project.to_string()).unwrap();
    let run = |operation: &str, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ndms"));
        success(command.arg(operation).arg(&source).args(args))
    };
    let time = run("time", &["--bar", "3"]);
    assert_eq!(
        (&time["beat"], &time["meter"]),
        (&json!(9.0), &json!([3, 4]))
    );
    let warnings = json!(["The project's time-signature markers could not be loaded."]);
    assert_eq!(run("inspect", &[])["warnings"], warnings);
    let output = dir.path().join("mix.wav");
    let render = run(
        "render",
        &[
            output.to_str().unwrap(),
            "--rate",
            "48000",
            "--frames",
            "64",
        ],
    );
    assert_eq!(render["warnings"], warnings);
}

#[test]
fn a_render_names_the_devices_with_damaged_settings() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("song.nota");
    fs::create_dir_all(source.join("plugin-states")).unwrap();
    fs::write(source.join("plugin-states/a.bin"), [0xa5; 7]).unwrap();
    fs::create_dir(source.join("samples")).unwrap();
    let pcm = [0x10_u8; 9600];
    let mut wav = b"RIFF\x00\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00".to_vec();
    wav[4..8].copy_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    wav.extend(48_000_u32.to_le_bytes());
    wav.extend(96_000_u32.to_le_bytes());
    wav.extend(b"\x02\x00\x10\x00data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(pcm);
    fs::write(source.join("samples/a.wav"), wav).unwrap();
    let clips = json!([{"sample":"samples/a.wav","startBeat":0}]);
    let project = json!({"formatVersion":39,"tracks":[
        {"type":0,"name":"Lead","audioClips":clips,
            "devices":[{"builtinKind":15,"state":"plugin-states/a.bin"}]},
        {"type":0,"audioClips":clips}]});
    fs::write(source.join("project.json"), project.to_string()).unwrap();
    for workers in [None, Some("2")] {
        let output = dir.path().join(format!("{}.wav", workers.is_some()));
        let mut command = Command::new(env!("CARGO_BIN_EXE_ndms"));
        command.arg("render").arg(&source).arg(&output);
        command.args(["--rate", "48000", "--frames", "4800"]);
        command.args(
            workers
                .map(|count| ["--workers", count])
                .into_iter()
                .flatten(),
        );
        let warnings = success(&mut command)["warnings"].clone();
        assert_eq!(warnings.as_array().unwrap().len(), 1, "{warnings}");
        let warning = warnings[0].as_str().unwrap();
        assert!(warning.starts_with("Track 1 \"Lead\": part of the recorded sound in Strata"));
    }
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
            .args(["--frames", "8192", "--format", "f32le"])
            .args(["--block-size", "128"]),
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

#[test]
fn compressed_formats_and_stems_can_be_reimported_without_the_source() {
    let dir = tempfile::tempdir().unwrap();
    for format in ["pcm24", "flac16", "flac24", "mp3"] {
        let out = dir.path().join(format!("信号-{format}"));
        let mut export = ndms("render");
        export
            .arg(&out)
            .args(["--format", format, "--normalize", "--block-size", "113"]);
        if format == "flac16" {
            export.arg("--dither");
        }
        let rendered = success(&mut export);
        assert_eq!(rendered["frames"], 4800);
        assert!(rendered["gain"].as_f64().unwrap() > 1.);
        let saved = dir.path().join(format!("{format}.nota"));
        let project = success(cli("new").arg(&saved).arg("--audio").arg(&out));
        assert_eq!(project["tracks"][0]["name"], format!("信号-{format}"));
        fs::remove_file(&out).unwrap();
        let stems = dir.path().join(format!("stems-{format}"));
        let mut command = cli("render");
        command.arg(&saved).arg(&stems).arg("--stems");
        let report = success(&mut command);
        assert_eq!(report["frames"], 4800);
        let stem = PathBuf::from(report["files"][0].as_str().unwrap());
        assert_eq!(stem.parent(), Some(stems.as_path()));
        let before = fs::read(&stem).unwrap();
        assert!(
            Audio::read(&stem)
                .unwrap()
                .frames
                .iter()
                .any(|frame| frame[0].abs() > 0.1)
        );
        assert!(!command.output().unwrap().status.success());
        assert_eq!(fs::read(&stem).unwrap(), before);
    }
}

#[test]
fn default_render_keeps_float_wav_and_the_exact_arrangement_until_tail_is_requested() {
    let dir = tempfile::tempdir().unwrap();
    for (name, args, frames) in [
        ("mix.wav", &[][..], 4800),
        ("stems", &["--stems"][..], 4800),
        ("tail.wav", &["--one-bar-tail"][..], 100_800),
    ] {
        let target = dir.path().join(name);
        let report = success(ndms("render").arg(&target).args(args));
        assert_eq!(report["frames"], frames);
        // AudioExporter.cs 17
        assert_eq!(report["block_size"], 8192);
        assert_eq!(report["gain"], 1.0);
        let file = if target.is_dir() {
            let mut files = fs::read_dir(target).unwrap();
            let stem = files.next().unwrap().unwrap().path();
            assert!(files.next().is_none());
            stem
        } else {
            target
        };
        let wav = ndms_media::WavReader::open(fs::File::open(file).unwrap()).unwrap();
        assert_eq!(wav.sample_rate(), 48_000);
        assert_eq!(wav.encoding(), ndms_media::WavEncoding::Float32);
        assert_eq!(wav.len(), frames);
    }
}

#[test]
fn export_tail_and_raw_range_preserve_position_and_unsupported_options_publish_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("one.f32le");
    let report = success(ndms("render").arg(&raw).args([
        "--format",
        "f32le",
        "--start-frame",
        "257",
        "--frames",
        "1",
        "--one-bar-tail",
        "--block-size",
        "128",
    ]));
    assert_eq!(report["frames"], 96001);
    let data = fs::read(&raw).unwrap();
    let expected = include_bytes!("../../../tests/reference/offline128.f32le");
    assert_eq!(&data[..8], &expected[257 * 8..258 * 8]);
    assert_eq!(data.len(), 96001 * 8);
    let missing = dir.path().join("bad");
    for args in [
        vec!["--dither", "--format", "mp3"],
        vec!["--format", "mp3", "--rate", "96000"],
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
}

#[test]
fn streamed_wav_matches_memory_for_mix_range_and_normalized_stems() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("stream.nota");
    let samples = bundle.join("samples");
    fs::create_dir_all(&samples).unwrap();
    Audio {
        sample_rate: 48_000,
        frames: (0..28_901)
            .map(|i| [(i % 23 - 11) as f32 / 37.0, (i % 29 - 14) as f32 / 46.0])
            .collect(),
    }
    .write_wav(&samples.join("fixture.wav"))
    .unwrap();
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(fixture().join("project.json")).unwrap()).unwrap();
    manifest["tracks"][0]["audioClips"][0]["sample"] = json!("samples/fixture.wav");
    let mut other = manifest["tracks"][0].clone();
    other["volume"] = json!(0.25);
    other["audioClips"][0]["startBeat"] = json!(0.125);
    manifest["tracks"].as_array_mut().unwrap().push(other);
    fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();

    for (case, args, frame_count) in [
        ("mix", &["--normalize"][..], 31_901),
        (
            "range",
            &[
                "--format",
                "f32le",
                "--start-frame",
                "8117",
                "--frames",
                "10093",
                "--one-bar-tail",
            ],
            106_093,
        ),
        (
            "stems",
            &[
                "--stems",
                "--normalize",
                "--format",
                "f32le",
                "--start-frame",
                "8117",
            ],
            23_784,
        ),
    ] {
        let memory = dir.path().join(format!("{case}-memory"));
        let disk = dir.path().join(format!("{case}-disk"));
        let report = success(
            cli("render")
                .arg(&bundle)
                .arg(&memory)
                .args(["--block-size", "769"])
                .args(args),
        );
        let streamed = success(
            cli("render")
                .arg(&bundle)
                .arg(&disk)
                .args(["--block-size", "769", "--stream-wav"])
                .args(args),
        );
        assert_eq!(report["frames"], frame_count);
        assert_eq!(report["frames"], streamed["frames"], "{case}");
        assert_eq!(report["gain"], streamed["gain"], "{case}");
        if case != "stems" {
            let parallel = dir.path().join(format!("{case}-parallel"));
            let result = success(
                cli("render")
                    .arg(&bundle)
                    .arg(&parallel)
                    .args(["--block-size", "769", "--workers", "2"])
                    .args(args),
            );
            assert_eq!(result["frames"], frame_count);
            assert_eq!(result["gain"], report["gain"]);
            assert!(
                fs::read(&memory).unwrap() == fs::read(&parallel).unwrap(),
                "{case} differs on workers"
            );
        }
        let memory = report["files"].as_array().unwrap();
        let disk = streamed["files"].as_array().unwrap();
        assert_eq!(memory.len(), if case == "stems" { 2 } else { 1 });
        assert_eq!(memory.len(), disk.len());
        for (memory, disk) in memory.iter().zip(disk) {
            assert!(
                fs::read(memory.as_str().unwrap()).unwrap()
                    == fs::read(disk.as_str().unwrap()).unwrap(),
                "{case} output differs"
            );
        }
    }

    let warped = &mut manifest["tracks"][0]["audioClips"][0];
    warped["warpEnabled"] = json!(1);
    warped["warpMode"] = json!(5);
    warped["warpBeats"] = json!(1.0);
    fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let memory = dir.path().join("warped-memory");
    let disk = dir.path().join("warped-disk");
    let expected = success(cli("render").arg(&bundle).arg(&memory));
    let actual = success(cli("render").arg(&bundle).arg(&disk).arg("--stream-wav"));
    assert_eq!(expected["frames"], actual["frames"]);
    assert!(fs::read(&memory).unwrap() == fs::read(&disk).unwrap());

    manifest["tracks"][0]["audioClips"][0]["warpBeats"] = json!(0.0);
    fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let missing = dir.path().join("missing-warp-geometry");
    let result = cli("render")
        .arg(&bundle)
        .arg(&missing)
        .arg("--stream-wav")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("streaming with clip warp"));
    assert!(!missing.exists());
}

#[test]
fn parallel_mix_rejects_incompatible_inputs_without_creating_output() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("missing.wav");
    for args in [
        &["--workers", "1"][..],
        &["--workers", "33"],
        &["--workers", "2", "--stream-wav"],
        &["--workers", "2", "--stems"],
        &["--workers", "2"],
    ] {
        let result = cli("render")
            .arg(fixture())
            .arg(&target)
            .args(args)
            .output()
            .unwrap();
        assert!(!result.status.success(), "{args:?}");
        assert!(!target.exists());
    }
}

#[test]
fn standard_midi_file_is_a_playable_independent_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let midi = dir.path().join("打鍵.mid");
    // A single A4 test pulse on channel 3, one quarter at 96 PPQ.
    let data = b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x00\x60MTrk\x00\x00\x00\x0c\x00\x92\x45\x60\x60\x82\x45\x00\x00\xff\x2f\x00";
    fs::write(&midi, data).unwrap();
    let saved = dir.path().join("portable.nota");
    let mut command = cli("new");
    command.arg(&saved).arg("--midi").arg(&midi);
    assert!(
        !command
            .arg("--audio")
            .arg(fixture())
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!saved.exists());
    let report = success(cli("new").arg(&saved).arg("--midi").arg(&midi));
    assert_eq!(report["tracks"][0]["midi_clips"], 1);
    fs::remove_file(midi).unwrap();
    let out = dir.path().join("note.wav");
    success(
        cli("render")
            .arg(&saved)
            .arg(&out)
            .args(["--frames", "4096"]),
    );
    let audio = Audio::read(&out).unwrap();
    assert!(audio.frames.iter().any(|[l, r]| l.abs() + r.abs() > 0.001));
}

#[test]
fn save_as_relinks_only_a_matching_wav_and_keeps_the_source_missing() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.nota");
    let copy = dir.path().join("コピー.nota");
    let sample = dir.path().join("original.wav");
    let audio = Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.5]; 4099],
    };
    audio.write_wav(&sample).unwrap();
    success(cli("new").arg(&source).arg("--audio").arg(&sample));
    let original_manifest = fs::read(source.join("project.json")).unwrap();
    let doc: Value = serde_json::from_slice(&original_manifest).unwrap();
    let reference = doc["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    let moved = dir.path().join("移動 した WAV.wav");
    fs::rename(source.join(reference), &moved).unwrap();
    let mismatch = Audio {
        sample_rate: 44_100,
        frames: audio.frames.clone(),
    };
    let wrong = dir.path().join("different-rate.wav");
    mismatch.write_wav(&wrong).unwrap();
    let restore = |wav: &std::path::Path| {
        let mut cmd = cli("save-as");
        cmd.arg(&source).arg(&copy).arg("--relink-sample").arg(wav);
        cmd
    };
    let failure = restore(&wrong).output().unwrap();
    assert!(!failure.status.success());
    assert!(String::from_utf8_lossy(&failure.stderr).contains("does not match"));
    assert!(!copy.exists());
    success(&mut restore(&moved));
    assert_eq!(
        fs::read(source.join("project.json")).unwrap(),
        original_manifest
    );
    assert!(!source.join(reference).exists());
    let restored = ndms_project::ProjectDocument::open(&copy).unwrap();
    assert!(restored.warnings().is_empty(), "{:?}", restored.warnings());
    assert_eq!(
        restored.manifest()["tracks"][0]["audioClips"][0]["sample"],
        reference
    );
    let path = restored.resolve_sample(reference).unwrap();
    assert!(path.starts_with(copy.canonicalize().unwrap()));
    assert_eq!(Audio::read(&path).unwrap().frames, audio.frames);
}
