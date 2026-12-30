// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::{Path, PathBuf};

use ndms_project::{ProjectDocument, ProjectError, ScriptSidecarRebase};
use serde_json::json;

const STATE_NAME: &str = "plugin-states/ba7816bf8f01cfea414140de5dae2223.bin";

fn empty_bundle(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    fs::create_dir(&path).unwrap();
    fs::write(path.join("project.json"), b"{\"formatVersion\":39}").unwrap();
    path
}

#[test]
fn selected_sample_grants_only_one_absolute_path_and_survives_snapshot_edits() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let selected = root.join("selected.wav");
    let neighbor = root.join("neighbor.wav");
    fs::write(&selected, b"selected").unwrap();
    fs::write(&neighbor, b"neighbor").unwrap();

    let original = ProjectDocument::new();
    let granted = original.with_sample_file(root, &selected).unwrap();
    let selected = selected.canonicalize().unwrap();
    let neighbor = neighbor.canonicalize().unwrap();
    let canonical_root = root.canonicalize().unwrap();
    assert!(
        granted
            .sample_files()
            .eq([(canonical_root.as_path(), selected.as_path())])
    );
    assert!(granted.asset_roots().next().is_none());
    assert!(original.resolve_sample(selected.to_str().unwrap()).is_err());
    assert!(granted.resolve_sample(neighbor.to_str().unwrap()).is_err());
    assert!(granted.resolve_sample("selected.wav").is_err());
    assert!(
        granted
            .resolve_bundle_file(selected.to_str().unwrap())
            .is_err()
    );
    assert!(
        granted
            .resolve_sample(&format!("{}/./selected.wav", canonical_root.display()))
            .is_err()
    );
    let other_root = tempfile::tempdir().unwrap();
    assert!(matches!(
        granted.with_sample_file(other_root.path(), &neighbor),
        Err(ProjectError::UnsafeReference(_))
    ));

    let manifest = json!({
        "formatVersion": 39,
        "tracks": [{ "audioClips": [{ "sample": selected }, { "sample": neighbor }] }]
    });
    let edited = granted.with_manifest(manifest).unwrap();
    assert_eq!(edited.warnings().len(), 1);
    assert!(edited.warnings()[0].contains("neighbor.wav"));
    let saved = empty_bundle(root, "rebase.nota");
    let rebased = ProjectDocument::open(&saved)
        .unwrap()
        .with_ephemeral_assets_from(&edited)
        .unwrap()
        .with_manifest(edited.manifest().clone())
        .unwrap();
    assert_eq!(
        rebased.resolve_sample(selected.to_str().unwrap()).unwrap(),
        selected
    );
    assert!(rebased.resolve_sample(neighbor.to_str().unwrap()).is_err());
    assert_eq!(rebased.warnings(), edited.warnings());
}

#[cfg(unix)]
#[test]
fn selected_sample_grant_does_not_follow_a_replacement_link_to_a_neighbor() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let file = root.join("selected.wav");
    fs::write(&file, b"sample").unwrap();
    fs::write(root.join("neighbor.wav"), b"other material").unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(root, &file)
        .unwrap();
    let canonical = file.canonicalize().unwrap();
    fs::remove_file(&file).unwrap();
    symlink("neighbor.wav", &file).unwrap();
    assert!(matches!(
        document.resolve_sample(canonical.to_str().unwrap()),
        Err(ProjectError::UnsafeReference(_))
    ));
}

#[test]
fn plugin_state_is_content_named_and_only_its_exact_reference_accesses_the_copy() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = empty_bundle(directory.path(), "selected.nota");
    let original = ProjectDocument::open(&bundle).unwrap();
    let (document, reference) = original.with_plugin_state(b"abc").unwrap();
    assert_eq!(reference, STATE_NAME);
    assert!(original.staged_plugin_state(&reference).unwrap().is_none());
    assert!(!bundle.join(&reference).exists());
    let staged = document.staged_plugin_state(&reference).unwrap().unwrap();
    assert_eq!(fs::read(staged).unwrap(), b"abc");
    assert!(
        document
            .staged_plugin_states()
            .map(Result::unwrap)
            .eq([(reference.as_str(), staged)])
    );
    #[cfg(unix)]
    assert!(fs::metadata(staged).unwrap().permissions().readonly());

    for invalid in [
        &format!("./{reference}"),
        &reference.to_uppercase(),
        &reference.replace('/', "\\"),
        "plugin-states/../state.bin",
    ] {
        assert!(document.staged_plugin_state(invalid).unwrap().is_none());
        assert!(document.resolve_bundle_file(invalid).is_err());
    }
    assert!(document.resolve_sample(&reference).is_err());
    assert_eq!(document.resolve_bundle_file(&reference).unwrap(), staged);
    let (duplicate, duplicate_name) = document.with_plugin_state(b"abc").unwrap();
    assert_eq!(duplicate_name, reference);
    assert_eq!(
        duplicate.staged_plugin_state(&reference).unwrap(),
        Some(staged)
    );
}

#[test]
fn copying_plugin_state_preserves_snapshot_lifetime_and_refreshes_asset_warnings() {
    let source = ProjectDocument::new();
    let (staged, reference) = source.with_plugin_state(b"abc").unwrap();
    let temporary = staged
        .staged_plugin_state(&reference)
        .unwrap()
        .unwrap()
        .to_path_buf();
    let manifest = json!({
        "formatVersion": 39,
        "master": { "devices": [{ "pluginId": "fixture", "state": reference }] }
    });
    let before = source.with_manifest(manifest.clone()).unwrap();
    assert!(
        before
            .warnings()
            .iter()
            .any(|warning| warning.contains("master.devices[0].state"))
    );
    let after = staged.with_manifest(manifest).unwrap();
    assert!(
        !after
            .warnings()
            .iter()
            .any(|warning| warning.contains("master.devices[0].state"))
    );
    let copied = before.with_ephemeral_assets_from(&after).unwrap();

    drop(staged);
    drop(after);
    assert_eq!(copied.resolve_bundle_file(&reference).unwrap(), temporary);
    assert_eq!(fs::read(&temporary).unwrap(), b"abc");
    drop(copied);
    assert!(!temporary.exists());
}

#[test]
fn same_name_with_other_bundle_bytes_and_empty_plugin_state_are_refused() {
    let directory = tempfile::tempdir().unwrap();
    let bundle = empty_bundle(directory.path(), "collision.nota");
    fs::create_dir(bundle.join("plugin-states")).unwrap();
    let existing = bundle.join(STATE_NAME);
    fs::write(&existing, b"bad").unwrap();

    let document = ProjectDocument::open(&bundle).unwrap();
    assert!(matches!(
        document.with_plugin_state(b"abc"),
        Err(ProjectError::PluginStateCollision(reference)) if reference == STATE_NAME
    ));
    let (source, _) = ProjectDocument::new().with_plugin_state(b"abc").unwrap();
    assert!(matches!(
        document.with_ephemeral_assets_from(&source),
        Err(ProjectError::PluginStateCollision(reference)) if reference == STATE_NAME
    ));
    assert_eq!(fs::read(&existing).unwrap(), b"bad");
    assert!(matches!(
        source.with_plugin_state(b""),
        Err(ProjectError::PluginStateSize { size: 0, .. })
    ));

    fs::write(&existing, b"abc").unwrap();
    assert!(document.with_ephemeral_assets_from(&source).is_ok());
    assert!(document.with_plugin_state(b"abc").is_ok());
}

#[test]
fn oversized_plugin_state_is_refused_before_staging() {
    let bytes = vec![0; 128 * 1024 * 1024 + 1];
    assert!(matches!(
        ProjectDocument::new().with_plugin_state(&bytes),
        Err(ProjectError::PluginStateSize { size, maximum }) if size == maximum + 1
    ));
}

#[cfg(unix)]
#[test]
fn staged_state_resolution_rejects_a_replacement_symlink() {
    use std::os::unix::fs::symlink;

    let outside = tempfile::NamedTempFile::new().unwrap();
    fs::write(outside.path(), b"abc").unwrap();
    let (document, reference) = ProjectDocument::new().with_plugin_state(b"abc").unwrap();
    let staged = document.staged_plugin_state(&reference).unwrap().unwrap();
    fs::remove_file(staged).unwrap();
    symlink(outside.path(), staged).unwrap();
    assert!(matches!(
        document.resolve_bundle_file(&reference),
        Err(ProjectError::UnsafeReference(_))
    ));
}

#[test]
fn replacing_a_shared_plugin_state_preserves_the_duplicate_and_undo_snapshot() {
    let (staged, reference) = ProjectDocument::new().with_plugin_state(b"shared").unwrap();
    let mut manifest = staged.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 1, "instrument": {"kind": 18, "state": reference}},
        {"type": 1, "instrument": {"kind": 18, "state": reference}}
    ]);
    let snapshot = staged.with_manifest(manifest).unwrap();
    let updated = snapshot
        .with_replaced_plugin_state(Some(&reference), b"first", |manifest, next| {
            manifest["tracks"][0]["instrument"]["state"] = json!(next);
        })
        .unwrap();
    assert_eq!(
        fs::read(updated.resolve_bundle_file(&reference).unwrap()).unwrap(),
        b"shared"
    );
    let detached = updated
        .with_replaced_plugin_state(Some(&reference), b"second", |manifest, next| {
            manifest["tracks"][1]["instrument"]["state"] = json!(next);
        })
        .unwrap();
    assert!(detached.staged_plugin_state(&reference).unwrap().is_none());
    let first = detached.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    assert_eq!(
        fs::read(detached.resolve_bundle_file(first).unwrap()).unwrap(),
        b"first"
    );
    assert_eq!(
        detached.staged_plugin_bytes(first),
        Some(b"first".as_slice())
    );
    assert_eq!(
        fs::read(snapshot.resolve_bundle_file(&reference).unwrap()).unwrap(),
        b"shared"
    );
}

#[test]
fn long_custom_sample_survives_rebase_and_reuses_identical_sidecars() {
    use std::io::{Read, Seek, SeekFrom, Write};

    let directory = tempfile::tempdir().unwrap();
    let source_root = empty_bundle(directory.path(), "source.nota");
    let saved_root = empty_bundle(directory.path(), "saved.nota");
    let fingerprint = "a".repeat(64);
    let reference = format!("custom/samples/{fingerprint}.wav");
    let source_path = source_root.join(&reference);
    let saved_path = saved_root.join(&reference);
    let pcm_size = 16 * 1024 * 1024 + 4_u32;
    let wav_size = u64::from(pcm_size) + 44;
    let mut header = *b"RIFF\x00\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x03\x00\x01\x00\x80\xbb\x00\x00\x00\xee\x02\x00\x04\x00\x20\x00data\x00\x00\x00\x00";
    header[4..8].copy_from_slice(&(pcm_size + 36).to_le_bytes());
    header[40..44].copy_from_slice(&pcm_size.to_le_bytes());
    for (path, last) in [(&source_path, 0.25_f32), (&saved_path, 0.5_f32)] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = fs::File::create(path).unwrap();
        file.write_all(&header).unwrap();
        file.seek(SeekFrom::Start(wav_size - 4)).unwrap();
        file.write_all(&last.to_le_bytes()).unwrap();
    }

    let source = ProjectDocument::open(&source_root).unwrap();
    let mut manifest = source.manifest().clone();
    manifest["scripting"] = json!({
        "items": [],
        "samples": [{"fingerprint": fingerprint, "file": reference}]
    });
    let source = source.with_manifest(manifest).unwrap();
    let saved = ProjectDocument::open(&saved_root).unwrap();
    let rebased = saved.with_ephemeral_assets_from(&source).unwrap();
    let staged = rebased.staged_script_sidecar(&reference).unwrap();
    let mut file = fs::File::open(staged).unwrap();
    assert_eq!(file.metadata().unwrap().len(), wav_size);
    let mut actual_header = [0; 44];
    file.read_exact(&mut actual_header).unwrap();
    assert_eq!(actual_header, header);
    file.seek(SeekFrom::End(-4)).unwrap();
    let mut last = [0; 4];
    file.read_exact(&mut last).unwrap();
    assert_eq!(f32::from_le_bytes(last), 0.25);

    let identical = rebased
        .with_script_sidecar(&reference, &fs::read(&source_path).unwrap())
        .unwrap();
    assert_eq!(identical.staged_script_sidecar(&reference), Some(staged));
    let copied = source.with_ephemeral_assets_from(&identical).unwrap();
    assert_eq!(copied.staged_script_sidecar(&reference), Some(staged));
    assert!(
        rebased
            .without_staged_script_sidecar(&reference)
            .staged_script_sidecar(&reference)
            .is_none()
    );

    fs::copy(&source_path, &saved_path).unwrap();
    assert!(
        saved
            .with_ephemeral_assets_from(&source)
            .unwrap()
            .staged_script_sidecar(&reference)
            .is_none()
    );
    assert!(
        saved
            .with_ephemeral_assets_from_previous_bundle(&identical, &source_root)
            .unwrap()
            .staged_script_sidecar(&reference)
            .is_none()
    );
}

#[test]
fn custom_sample_sidecar_limit_includes_only_the_wav_header_extra() {
    let directory = tempfile::tempdir().unwrap();
    let root = empty_bundle(directory.path(), "limit.nota");
    let digest = "b".repeat(64);
    let reference = format!("custom/samples/{digest}.wav");
    let path = root.join(&reference);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = fs::File::create(&path).unwrap();
    let limit = 128 * 1024 * 1024 + 44;
    assert_eq!(ndms_project::MAX_CUSTOM_SAMPLE_BYTES, limit - 44);
    file.set_len(limit as u64).unwrap();
    let document = ProjectDocument::open(&root).unwrap();
    // Windows keeps a writer from racing sidecar validation.
    #[cfg(windows)]
    assert!(matches!(
        document.with_script_sidecar(&reference, b"fixture"),
        Err(ProjectError::Io { source, .. }) if source.raw_os_error() == Some(32)
    ));
    drop(file);
    assert!(document.with_script_sidecar(&reference, b"fixture").is_ok());

    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(limit as u64 + 1)
        .unwrap();
    assert!(matches!(
        document.with_script_sidecar(&reference, b"fixture"),
        Err(ProjectError::InvalidManifest(_))
    ));
    let large_source = vec![b' '; 256 * 1024 + 1];
    for name in [
        format!("custom/{digest}.js"),
        "scripting/4e50fffe-43ae-4b2b-9599-1860d06cf441.patch.json".into(),
    ] {
        assert!(matches!(
            document.with_script_sidecar(&name, &large_source),
            Err(ProjectError::InvalidManifest(_))
        ));
    }
    assert!(matches!(
        document.with_script_sidecar(&format!("samples/{digest}.wav"), b"fixture"),
        Err(ProjectError::UnsafeReference(_))
    ));
}

#[cfg(unix)]
#[test]
fn custom_sample_sidecars_require_regular_files_inside_the_bundle() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().unwrap();
    let root = empty_bundle(directory.path(), "linked.nota");
    let reference = format!("custom/samples/{}.wav", "c".repeat(64));
    let path = root.join(&reference);
    fs::create_dir_all(&path).unwrap();
    let document = ProjectDocument::open(&root).unwrap();
    assert!(matches!(
        document.with_script_sidecar(&reference, b"fixture"),
        Err(ProjectError::NotFile(_))
    ));
    fs::remove_dir(&path).unwrap();
    let outside = directory.path().join("outside.wav");
    fs::write(&outside, b"fixture").unwrap();
    symlink(&outside, &path).unwrap();
    assert!(matches!(
        document.with_script_sidecar(&reference, b"fixture"),
        Err(ProjectError::UnsafeReference(_))
    ));

    fs::remove_file(&path).unwrap();
    fs::write(root.join("inside.wav"), b"fixture").unwrap();
    symlink("../../inside.wav", &path).unwrap();
    assert!(
        document
            .with_script_sidecar(&reference, b"fixture")
            .unwrap()
            .staged_script_sidecar(&reference)
            .is_none()
    );
}

#[test]
fn shared_rebase_preserves_distinct_bundle_and_private_sidecar_variants() {
    let scratch = tempfile::tempdir().unwrap();
    let saved_root = empty_bundle(scratch.path(), "saved.nota");
    let older_root = empty_bundle(scratch.path(), "older.nota");
    let newer_root = empty_bundle(scratch.path(), "newer.nota");
    let id = "0d683091-381c-444d-8f0c-b08a90bacf3a";
    let reference = format!("scripting/{id}.js");
    let manifest = json!({
        "formatVersion": 39,
        "scripting": {"items": [{"id": id, "file": reference}]}
    });
    let write = |root: &Path, bytes: &[u8]| {
        let path = root.join(&reference);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        ProjectDocument::open(root)
            .unwrap()
            .with_manifest(manifest.clone())
            .unwrap()
    };
    let saved = write(&saved_root, b"saved");
    let older = write(&older_root, b"older");
    let newer = write(&newer_root, b"newer");
    let private = newer.with_script_sidecar(&reference, b"local").unwrap();
    let mut rebase = ScriptSidecarRebase::default();
    for (source, previous, expected) in [
        (&older, None, b"older"),
        (&newer, None, b"newer"),
        (&private, Some(newer_root.as_path()), b"local"),
        (&newer, None, b"newer"),
    ] {
        let rebased = saved
            .with_ephemeral_assets_for_rebase(source, previous, Some(&mut rebase))
            .unwrap();
        assert_eq!(
            fs::read(rebased.resolve_bundle_file(&reference).unwrap()).unwrap(),
            expected
        );
    }

    let file = fs::File::create(newer_root.join(&reference)).unwrap();
    file.set_len(256 * 1024 + 1).unwrap();
    drop(file);
    assert!(matches!(
        saved.with_ephemeral_assets_for_rebase(&newer, None, Some(&mut rebase)),
        Err(ProjectError::InvalidManifest(_))
    ));
}

#[test]
fn streamed_wav_blocks_match_resident_samples_and_reject_truncation_or_replacement() {
    use ndms_media::Audio;
    use ndms_project::{PreparedAudioInfo, StreamedAudio};

    let block = Audio {
        sample_rate: 48000,
        frames: vec![[0.125, -0.25]; 4097],
    };
    for channels in [1, 2] {
        let write = |file: &mut fs::File, frames| -> Result<(), ProjectError> {
            Audio::write_wav_header(&mut *file, 48000, frames, channels).unwrap();
            for _ in 0..2 {
                block.write_wav_pcm(&mut *file, channels).unwrap();
            }
            Ok(())
        };
        assert!(StreamedAudio::stage_wav_with(|file| write(file, 8195)).is_err());
        let asset = StreamedAudio::stage_wav_with(|file| write(file, 8194)).unwrap();
        let expected = Audio {
            sample_rate: 48000,
            frames: block.frames.repeat(2),
        };
        let info = PreparedAudioInfo::from_pcm(&expected, channels).unwrap();
        assert_eq!(
            asset.sample_reference().unwrap(),
            ndms_project::sample_reference(&info.digest)
        );
        let mut bytes = vec![];
        expected.write_wav_to(&mut bytes, channels).unwrap();
        assert_eq!(fs::read(asset.path()).unwrap(), bytes);
        asset.check_backing().unwrap();
        fs::write(asset.path(), b"changed").unwrap();
        assert!(asset.check_backing().is_err());
    }
    assert!(Audio::write_wav_header(Vec::new(), 48000, usize::MAX, 2).is_err());
    assert!(Audio::write_wav_header(Vec::new(), 48000, 1, 3).is_err());
}

// Nota names the track and the effect when a hosted plug-in has no identity
// (ProjectService.cs 258, 489 and 695).
#[test]
fn unidentified_plugin_warnings_name_the_track_and_the_device() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "master": {"devices": [{"builtinKind": -1, "pluginName": "Bus: Limiter"}]},
            "tracks": [
                {"name": "Drum bus", "devices": [
                    {"builtinKind": 4},
                    {"builtinKind": -1, "pluginId": "", "pluginName": "Warm Tape"},
                    {"builtinKind": -1, "pluginName": 7}
                ]},
                {"type": 1, "instrument": {"kind": -1, "pluginName": "Old Synth"}}
            ]
        }))
        .unwrap();
    assert_eq!(
        document.warnings(),
        [
            "Master: plug-in effect \"Bus: Limiter\": missing plug-in ID. Skipping this effect during playback.",
            "Track 1 \"Drum bus\": plug-in effect \"Warm Tape\": missing plug-in ID. Skipping this effect during playback.",
            "Track 1 \"Drum bus\": plug-in effect 3: missing plug-in ID. Skipping this effect during playback.",
            "Track 2: plug-in instrument \"Old Synth\": missing plug-in ID. Using the default synth for playback.",
        ]
    );
}

// Nota warns about each Rhythm voice whose sample cannot be reloaded (ProjectService.cs 1031).
#[test]
fn a_damaged_rhythm_sample_is_reported_without_blocking_the_project() {
    let directory = tempfile::tempdir().unwrap();
    let root = empty_bundle(directory.path(), "kit.nota");
    fs::create_dir(root.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 32],
    }
    .write_wav(&root.join("samples/good.wav"))
    .unwrap();
    let wav = fs::read(root.join("samples/good.wav")).unwrap();
    fs::write(root.join("samples/cut.wav"), &wav[..wav.len() - 9]).unwrap();
    let open = |voices| {
        let manifest = json!({"formatVersion": 39, "tracks": [
            {"type": 1, "instrument": {"kind": 12, "voiceSamples": voices}}]});
        fs::write(root.join("project.json"), manifest.to_string()).unwrap();
        ProjectDocument::open(&root).unwrap().warnings().to_vec()
    };
    let good = json!({"voice": 0, "sample": "samples/good.wav"});
    assert_eq!(open(json!([good])), Vec::<String>::new());
    let warnings = open(json!([good, {"voice": 1, "sample": "samples/cut.wav"}]));
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].starts_with(
            "tracks[0].instrument.voiceSamples[1].sample \"samples/cut.wav\": \
             couldn't reload this Rhythm voice sample"
        ),
        "{warnings:?}"
    );
}

#[test]
fn pruning_prepared_audio_keeps_the_paths_that_a_value_of_the_project_names() {
    let assets: Vec<_> = (0..7)
        .map(|index| {
            let audio = ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[index as f32 / 8.0; 2]; 16],
            };
            ndms_project::PreparedAudio::stage(std::sync::Arc::new(audio), 1).unwrap()
        })
        .collect();
    let mut document = ProjectDocument::new();
    for asset in &assets {
        document = document.with_prepared_audio_asset(asset.clone()).unwrap();
    }
    let path = |index: usize| assets[index].path().to_str().unwrap().to_owned();
    let mut manifest = json!({
        "formatVersion": 39,
        "tracks": [
            {"instrument": {"mosaicSamples": [{"sample": path(0)}, {"sample": path(1)}]}},
            {"notes": [[path(2)], format!("{}?", path(3))]}
        ]
    });
    // A key names no sample. Neither does part of a text.
    manifest["samples"] = json!({ path(4): 1 });
    let left = |document: &ProjectDocument| -> Vec<usize> {
        let left = |index: &usize| {
            let path = path(*index);
            let listed = document
                .sample_files()
                .any(|(_, file)| file == Path::new(&path));
            assert_eq!(listed, document.resolve_sample(&path).is_ok());
            listed
        };
        (0..assets.len()).filter(left).collect()
    };
    assert_eq!(left(&document), [0, 1, 2, 3, 4, 5, 6]);

    // The last one was there before this edit, so it stays although nothing names it.
    let introduced = (0..6).map(path).chain(["/not/there.wav".into()]).collect();
    document.prune_prepared_audio(&manifest, introduced);
    assert_eq!(left(&document), [0, 1, 2, 6]);
    let before = document.clone();
    document.prune_prepared_audio(&manifest, Default::default());
    assert_eq!(left(&document), left(&before));
}
