// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use ndms_history::{
    HistoryError, RecoveryStore, checkout_version, commit_version, read_history, save_version,
};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const SAMPLE_A: &str = "samples/0123456789abcdef0123456789abcdef.wav";
const SAMPLE_B: &str = "samples/11111111111111111111111111111111.wav";
const STATE: &str = "plugin-states/0123456789abcdef0123456789abcdef.bin";
const SCRIPT_ID: &str = "d56635d3-1655-49c2-88d4-c017b77257bc";
const SCRIPT: &str = "scripting/d56635d3-1655-49c2-88d4-c017b77257bc.js";
const SCRIPT_TEXT: &str = "throw new Error('a recovery script must stay inert');";

fn fixture(root: &Path, version: u32) -> ProjectDocument {
    for dir in ["samples", "plugin-states", "scripting", "opaque"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let mut manifest = json!({
        "formatVersion": version,
        "uid": "7d69097f-3b29-4ccd-a2ce-79c56fbcd49f",
        "tracks": [{"type": 0, "name": "A", "audioClips": [{"sample": SAMPLE_A}]}],
        "scripting": {"items": [{"id": SCRIPT_ID, "name": "Crash probe", "kind": "script", "file": SCRIPT, "enabled": true, "fingerprint": format!("{:x}", Sha256::digest(SCRIPT_TEXT))}]},
        "fixtureDevice": { "state": STATE, "unknown": 9007199254740993_u64 }
    });
    if version < 34 {
        manifest["transport"] = json!({"tempo":120,"tempoPoints":[{"beat":0,"bpm":120}]});
    }
    put_manifest(root, &manifest);
    Audio {
        sample_rate: 48000,
        frames: vec![[0.25, -0.25], [0.0, 0.0]],
    }
    .write_wav(&root.join(SAMPLE_A))
    .unwrap();
    Audio {
        sample_rate: 48000,
        frames: vec![[0.5, -0.5], [0.0, 0.0]],
    }
    .write_wav(&root.join(SAMPLE_B))
    .unwrap();
    fs::write(root.join(STATE), [0x4e, 0x44, 0x4d, 0x53]).unwrap();
    fs::write(root.join("window-layout.json"), "{\"layout\":\"A\"}").unwrap();
    fs::write(root.join(SCRIPT), SCRIPT_TEXT).unwrap();
    fs::write(root.join("opaque/state.bin"), [0x00, 0xff]).unwrap();
    ProjectDocument::open(root).unwrap()
}

fn put_manifest(root: &Path, manifest: &Value) {
    fs::write(
        root.join("project.json"),
        serde_json::to_vec_pretty(manifest).unwrap(),
    )
    .unwrap();
}

fn changed(document: &ProjectDocument, name: &str, sample: &str) -> ProjectDocument {
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["name"] = json!(name);
    manifest["tracks"][0]["audioClips"][0]["sample"] = json!(sample);
    document.with_manifest(manifest).unwrap()
}

#[test]
fn branches_and_history_only_samples_survive_explicit_saves() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let original = fixture(&source, 39);
    let a = commit_version(&source, Some("  version A  "))
        .unwrap()
        .unwrap();
    assert_eq!(a.note.as_deref(), Some("version A"));
    assert!(commit_version(&source, None).unwrap().is_none());
    let b_path = temp.path().join("b.nota");
    let b_doc = save_version(&changed(&original, "B", SAMPLE_B), &b_path, None).unwrap();
    let graph = read_history(&b_path).unwrap();
    let b = graph.versions.last().unwrap();
    assert_eq!(b.parent.as_deref(), Some(a.id.as_str()));
    assert_eq!(b.binaries, vec![STATE.to_owned(), SAMPLE_B.to_owned()]);
    assert!(b_path.join(SAMPLE_A).exists());
    assert_eq!(
        read_history(&source).unwrap().head.as_deref(),
        Some(a.id.as_str())
    );

    let a_copy = temp.path().join("historical-a.nota");
    let historical = checkout_version(&b_path, &a.id, &a_copy).unwrap();
    assert_eq!(&historical.manifest()["tracks"][0]["name"], "A");
    assert_eq!(
        read_history(&a_copy).unwrap().head.as_deref(),
        Some(a.id.as_str())
    );
    let c_path = temp.path().join("c.nota");
    let c_doc = save_version(&changed(&historical, "C", SAMPLE_A), &c_path, None).unwrap();
    let graph = read_history(&c_path).unwrap();
    let c = graph.versions.last().unwrap();
    assert_eq!(graph.versions.len(), 3);
    assert_eq!(graph.head.as_ref(), Some(&c.id));
    assert_eq!(c.parent.as_ref(), b.parent.as_ref());
    let saved_copy = temp.path().join("saved copy.nota");
    let copy = ndms_storage::save_as(&c_doc, &saved_copy).unwrap();
    assert_eq!(copy.manifest()["tracks"][0]["name"], "C");
    assert_eq!(read_history(&saved_copy).unwrap(), graph);
    let reopened_b =
        checkout_version(&saved_copy, &b.id, &temp.path().join("historical-b.nota")).unwrap();
    let reopened_a =
        checkout_version(&saved_copy, &a.id, &temp.path().join("oldest.nota")).unwrap();
    for (document, sample, frame) in [
        (&reopened_a, SAMPLE_A, [0.25, -0.25]),
        (&reopened_b, SAMPLE_B, [0.5, -0.5]),
    ] {
        let wav = Audio::read(&document.resolve_sample(sample).unwrap()).unwrap();
        assert_eq!(wav.frames[0], frame);
        assert_eq!(
            fs::read_to_string(document.root().join(SCRIPT)).unwrap(),
            SCRIPT_TEXT
        );
        assert_eq!(
            fs::read(document.root().join("opaque/state.bin")).unwrap(),
            [0x00, 0xff]
        );
    }
    assert!(
        commit_version(b_doc.root(), Some("second click"))
            .unwrap()
            .is_none()
    );
    assert!(save_version(&b_doc, &b_path, None).is_err());
}

#[test]
fn an_unusable_index_leaves_source_and_existing_destination_intact() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let original = fixture(&source, 39);
    let version = commit_version(&source, None).unwrap().unwrap();
    let index = source.join(".history/versions.json");
    let index_before = fs::read(&index).unwrap();
    let mut data: Value = serde_json::from_slice(&index_before).unwrap();
    let object = version.files.get("project.json").unwrap();
    data["versions"][0]["files"]["../outside.txt"] = json!(object);
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "original").unwrap();
    let bad_bytes = serde_json::to_vec(&data).unwrap();
    fs::write(&index, &bad_bytes).unwrap();

    assert!(matches!(
        read_history(&source),
        Err(HistoryError::InvalidIndex(_))
    ));
    assert!(commit_version(&source, None).is_err());
    let bad_save = temp.path().join("must-not-appear.nota");
    assert!(save_version(&original, &bad_save, None).is_err());
    assert!(!bad_save.exists());
    assert_eq!(fs::read(&index).unwrap(), bad_bytes);
    assert_eq!(fs::read_to_string(&outside).unwrap(), "original");
    assert!(source.join(SAMPLE_A).exists());

    fs::write(&index, index_before).unwrap();
    let parts = object.split_at(2);
    let blob = source
        .join(".history/objects")
        .join(parts.0)
        .join(format!("{}.br", parts.1));
    fs::write(&blob, b"torn Brotli object").unwrap();
    assert!(checkout_version(&source, &version.id, &bad_save).is_err());
    assert!(!bad_save.exists());
    assert!(source.join(SAMPLE_A).exists());
}

#[test]
fn checkout_reports_a_changed_unversioned_script() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    fixture(&source, 39);
    let version = commit_version(&source, None).unwrap().unwrap();
    let script = source.join(SCRIPT);
    fs::write(&script, "// A later script body").unwrap();
    let output = temp.path().join("historical.nota");
    assert!(matches!(
        checkout_version(&source, &version.id, &output),
        Err(HistoryError::UnversionedState { .. })
    ));
    assert!(!output.exists());
    assert_eq!(
        fs::read_to_string(script).unwrap(),
        "// A later script body"
    );
}

#[test]
fn long_custom_sample_survives_named_save_and_checkout_and_detects_a_tampered_tail() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let document = fixture(&source, 39);
    let sample_dir = source.join("custom/samples");
    fs::create_dir_all(&sample_dir).unwrap();
    let pending = sample_dir.join("sample.wav");
    let pcm_bytes = 16_u32 * 1024 * 1024 + 4;
    let rate = 192_000_u32;
    let mut header = Vec::with_capacity(44);
    header.extend(b"RIFF");
    header.extend((pcm_bytes + 36).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16_u32.to_le_bytes());
    header.extend(3_u16.to_le_bytes());
    header.extend(1_u16.to_le_bytes());
    header.extend(rate.to_le_bytes());
    header.extend((rate * 4).to_le_bytes());
    header.extend(4_u16.to_le_bytes());
    header.extend(32_u16.to_le_bytes());
    header.extend(b"data");
    header.extend(pcm_bytes.to_le_bytes());
    fs::write(&pending, &header).unwrap();
    let bytes = u64::from(pcm_bytes) + 44;
    fs::OpenOptions::new()
        .write(true)
        .open(&pending)
        .unwrap()
        .set_len(bytes)
        .unwrap();
    let mut hash = Sha256::new();
    hash.update(&header);
    for _ in 0..(pcm_bytes / 4096) {
        hash.update([0_u8; 4096]);
    }
    hash.update([0_u8; 4]);
    let fingerprint = format!("{:x}", hash.finalize());
    let reference = format!("custom/samples/{fingerprint}.wav");
    fs::rename(pending, source.join(&reference)).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["scripting"]["samples"] = json!([{"file": reference, "fingerprint": fingerprint}]);
    put_manifest(&source, &manifest);

    let saved_path = temp.path().join("saved.nota");
    let document = ProjectDocument::open(&source).unwrap();
    save_version(&document, &saved_path, None).unwrap();
    let version = read_history(&saved_path).unwrap().head.unwrap();
    let restored_path = temp.path().join("restored.nota");
    let restored = checkout_version(&saved_path, &version, &restored_path).unwrap();
    assert_eq!(
        restored.manifest()["scripting"]["samples"][0]["file"],
        reference
    );
    assert_eq!(
        fs::metadata(restored_path.join(&reference)).unwrap().len(),
        bytes
    );

    let mut tampered = fs::OpenOptions::new()
        .write(true)
        .open(saved_path.join(&reference))
        .unwrap();
    tampered.seek(SeekFrom::End(-4)).unwrap();
    tampered.write_all(&1_f32.to_le_bytes()).unwrap();
    drop(tampered);
    let rejected = temp.path().join("rejected.nota");
    assert!(matches!(
        checkout_version(&saved_path, &version, &rejected),
        Err(HistoryError::UnversionedState { path, .. }) if path == Path::new(&reference)
    ));
    assert!(!rejected.exists());
    assert!(commit_version(&saved_path, None).unwrap().is_none());
}

#[test]
fn checkout_rejects_mismatched_sample_names_and_keeps_separate_size_limits() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let document = fixture(&source, 39);
    let sample_dir = source.join("custom/samples");
    fs::create_dir_all(&sample_dir).unwrap();
    let mut manifest = document.manifest().clone();
    let content = b"synthetic sidecar";
    let fingerprint = format!("{:x}", Sha256::digest(content));
    let reference = format!("custom/samples/{fingerprint}.wav");
    let rejected = temp.path().join("rejected.nota");
    fs::write(source.join(&reference), content).unwrap();
    let row = json!({"file":reference,"fingerprint":fingerprint});
    manifest["scripting"]["samples"] = json!([row, row]);
    put_manifest(&source, &manifest);
    let both = commit_version(&source, None).unwrap().unwrap();
    checkout_version(&source, &both.id, &temp.path().join("duplicate.nota")).unwrap();
    manifest["scripting"]["samples"][1]["fingerprint"] = json!("0".repeat(64));
    put_manifest(&source, &manifest);
    let bad = commit_version(&source, None).unwrap().unwrap();
    assert!(matches!(
        checkout_version(&source, &bad.id, &rejected),
        Err(HistoryError::UnversionedState { path, .. }) if path == Path::new(&reference)
    ));
    assert!(!rejected.exists());
    fs::remove_file(source.join(&reference)).unwrap();
    for alias in [
        format!("custom/samples/./{fingerprint}.wav"),
        format!("custom/samples/{}.wav", fingerprint.to_uppercase()),
        format!("custom/samples/{fingerprint}.js"),
    ] {
        fs::write(source.join(&alias), content).unwrap();
        manifest["scripting"]["samples"] = json!([{"file": alias, "fingerprint": fingerprint}]);
        put_manifest(&source, &manifest);
        let version = commit_version(&source, None).unwrap().unwrap();
        assert!(matches!(
            checkout_version(&source, &version.id, &rejected),
            Err(HistoryError::UnversionedState { path, .. }) if path == Path::new(&alias)
        ));
        assert!(!rejected.exists());
        fs::remove_file(source.join(&alias)).unwrap();
    }

    manifest["scripting"]["samples"][0]["file"] = json!(reference);
    put_manifest(&source, &manifest);
    let version = commit_version(&source, None).unwrap().unwrap();
    assert!(matches!(
        checkout_version(&source, &version.id, &rejected),
        Err(HistoryError::UnversionedState { path, .. }) if path == Path::new(&reference)
    ));
    assert!(!rejected.exists());

    fs::File::create(source.join(&reference))
        .unwrap()
        .set_len(ndms_project::MAX_CUSTOM_SAMPLE_BYTES as u64 + 45)
        .unwrap();
    assert!(matches!(
        checkout_version(&source, &version.id, &rejected),
        Err(HistoryError::SizeLimit(path)) if path.ends_with(&reference)
    ));
    assert!(!rejected.exists());

    fs::File::create(source.join(SCRIPT))
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    assert!(matches!(
        commit_version(&source, None),
        Err(HistoryError::SizeLimit(path)) if path.ends_with(SCRIPT)
    ));
}

#[test]
fn recovery_restores_migrated_work_and_tracks_save_as_origin() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("legacy.nota");
    let original = fixture(&source, 33);
    assert_eq!(original.original_version(), 33);
    assert_eq!(original.manifest()["formatVersion"], 39);
    let new_origin = temp.path().join("new-origin.nota");
    let recovery = RecoveryStore::new(&temp.path().join("recovery"));
    assert!(recovery.discover().unwrap().is_none());

    let mut session = recovery.begin_session().unwrap();
    let edited = changed(&original, "unsaved", SAMPLE_A);
    assert!(session.autosave(&edited, Some(&source)).unwrap());
    assert!(!session.autosave(&edited, Some(&source)).unwrap());
    let updated_script = "throw new Error('this out-of-band script edit stays inert too');";
    fs::write(source.join(SCRIPT), updated_script).unwrap();
    assert!(session.autosave(&edited, Some(&source)).unwrap());
    let saved = ndms_storage::save_as(&edited, &new_origin).unwrap();
    assert_eq!(saved.manifest(), edited.manifest());
    assert!(session.autosave(&saved, Some(&new_origin)).unwrap());
    assert!(recovery.discover().unwrap().is_none());
    assert!(matches!(
        recovery.begin_session(),
        Err(HistoryError::Busy(_))
    ));
    drop(session);

    let candidate = recovery.discover().unwrap().unwrap();
    assert_eq!(
        candidate.original_path.as_deref(),
        Some(new_origin.as_path())
    );
    assert!(!candidate.saved_at.is_empty());
    assert!(new_origin.join("project.json").is_file());
    let restored = candidate
        .restore(&temp.path().join("restored.nota"))
        .unwrap();
    assert_eq!(restored.manifest()["tracks"][0]["name"], "unsaved");
    assert!(
        restored
            .warnings()
            .iter()
            .any(|warning| warning.contains("unapproved script"))
    );
    assert_eq!(
        restored.manifest()["fixtureDevice"],
        edited.manifest()["fixtureDevice"]
    );
    assert_eq!(
        fs::read_to_string(restored.root().join(SCRIPT)).unwrap(),
        updated_script
    );
    assert_eq!(
        fs::read(restored.root().join(STATE)).unwrap(),
        [0x4e, 0x44, 0x4d, 0x53]
    );
    let sample = restored.resolve_sample(SAMPLE_A).unwrap();
    assert!(sample.starts_with(restored.root()));
    assert_eq!(Audio::read(&sample).unwrap().frames[0], [0.25, -0.25]);
    assert_eq!(
        ProjectDocument::open(&source).unwrap().manifest()["tracks"][0]["name"],
        "A"
    );

    let mut session = recovery.begin_session().unwrap();
    session.dismiss_recovery().unwrap();
    drop(session);
    assert!(recovery.discover().unwrap().is_none());
    assert!(candidate.bundle_path().exists());
    let mut session = recovery.begin_session().unwrap();
    session.autosave(&edited, Some(&new_origin)).unwrap();
    session.end_clean().unwrap();
    assert!(recovery.discover().unwrap().is_none());
}

#[test]
fn migrated_recovery_keeps_the_legacy_version_audio_and_settings() {
    let temp = tempfile::tempdir().unwrap();
    let legacy = temp.path().join("legacy.nota");
    let document = fixture(&legacy, 33);
    let old = commit_version(&legacy, None).unwrap().unwrap();
    assert_eq!(old.project_format, 33);
    fs::write(legacy.join("window-layout.json"), b"{\"layout\":\"B\"}").unwrap();
    let current_path = temp.path().join("current.nota");
    let current = save_version(&changed(&document, "B", SAMPLE_B), &current_path, None).unwrap();
    let expected_history = read_history(&current_path).unwrap();
    let recovery = RecoveryStore::new(&temp.path().join("recovery"));
    let edit = changed(&current, "unsaved", SAMPLE_B);
    let mut session = recovery.begin_session().unwrap();
    session.autosave(&edit, Some(&current_path)).unwrap();
    drop(session);

    let restored = recovery
        .discover()
        .unwrap()
        .unwrap()
        .restore(&temp.path().join("restored.nota"))
        .unwrap();
    assert_eq!(read_history(restored.root()).unwrap(), expected_history);
    assert_eq!(restored.manifest()["tracks"][0]["name"], "unsaved");
    let prior = checkout_version(restored.root(), &old.id, &temp.path().join("old.nota")).unwrap();
    assert_eq!(prior.original_version(), 33);

    for (doc, sample, frame, layout) in [
        (&prior, SAMPLE_A, [0.25, -0.25], r#"{"layout":"A"}"#),
        (&restored, SAMPLE_B, [0.5, -0.5], r#"{"layout":"B"}"#),
    ] {
        assert_eq!(
            doc.manifest()["tracks"][0]["audioClips"][0]["sample"],
            sample
        );
        let path = doc.resolve_sample(sample).unwrap();
        assert!(path.starts_with(doc.root()));
        assert_eq!(Audio::read(&path).unwrap().frames[0], frame);
        assert_eq!(
            fs::read_to_string(doc.root().join("window-layout.json")).unwrap(),
            layout
        );
        assert_eq!(
            doc.manifest()["fixtureDevice"]["unknown"],
            9007199254740993_u64
        );
        assert_eq!(
            fs::read(doc.root().join(STATE)).unwrap(),
            [0x4e, 0x44, 0x4d, 0x53]
        );
    }
}

#[test]
fn autosave_captures_changed_staged_script_bytes_with_the_same_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let document = fixture(&source, 39);
    let lf = format!("{SCRIPT_TEXT}\n");
    let crlf = format!("{SCRIPT_TEXT}\r\n");
    let mut manifest = document.manifest().clone();
    manifest["scripting"]["items"][0]["fingerprint"] = json!(format!("{:x}", Sha256::digest(&lf)));
    let document = document.with_manifest(manifest).unwrap();
    let first = document.with_script_sidecar(SCRIPT, lf.as_bytes()).unwrap();
    let second = first.with_script_sidecar(SCRIPT, crlf.as_bytes()).unwrap();
    assert_eq!(first.manifest(), second.manifest());

    let recovery = RecoveryStore::new(&temp.path().join("recovery"));
    let mut session = recovery.begin_session().unwrap();
    assert!(session.autosave(&first, Some(&source)).unwrap());
    assert!(!session.autosave(&first, Some(&source)).unwrap());
    assert!(session.autosave(&second, Some(&source)).unwrap());
    drop(session);

    let restored = recovery
        .discover()
        .unwrap()
        .unwrap()
        .restore(&temp.path().join("restored.nota"))
        .unwrap();
    assert_eq!(
        fs::read(restored.root().join(SCRIPT)).unwrap(),
        crlf.as_bytes()
    );
    assert_eq!(
        fs::read(source.join(SCRIPT)).unwrap(),
        SCRIPT_TEXT.as_bytes()
    );
    assert!(
        restored
            .warnings()
            .iter()
            .any(|warning| warning.contains("unapproved script"))
    );
}

#[cfg(unix)]
#[test]
fn a_sidecar_failure_keeps_the_last_recoverable_bundle() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let doc = fixture(&source, 39);
    let safe_bundle = temp.path().join("safe.nota");
    save_version(&doc, &safe_bundle, None).unwrap();
    let state = RecoveryStore::new(&temp.path().join("recovery"));
    let mut session = state.begin_session().unwrap();
    session.autosave(&doc, Some(&source)).unwrap();
    let target = temp.path().join("outside.txt");
    fs::write(&target, "unchanged").unwrap();
    std::os::unix::fs::symlink(&target, source.join("opaque/broken-link")).unwrap();
    let broken_version = temp.path().join("incomplete.nota");
    let edited = changed(&doc, "bad write", SAMPLE_B);
    assert!(save_version(&edited, &broken_version, None).is_err());
    assert!(!broken_version.exists());
    assert!(session.autosave(&edited, Some(&source)).is_err());
    drop(session);
    let recovered = state.discover().unwrap().unwrap();
    let doc = ProjectDocument::open(recovered.bundle_path()).unwrap();
    assert_eq!(doc.manifest()["tracks"][0]["name"], "A");
    assert_eq!(fs::read_to_string(&target).unwrap(), "unchanged");
    assert_eq!(read_history(&safe_bundle).unwrap().versions.len(), 1);
}

#[test]
fn checkout_sidecar_write_conflict_keeps_the_last_complete_bundle() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    fixture(&source, 39);
    let first = commit_version(&source, None).unwrap().unwrap();
    let sidecar = source.join("window-layout.json");
    fs::remove_file(&sidecar).unwrap();
    fs::create_dir(&sidecar).unwrap();
    fs::write(sidecar.join("opaque"), b"current companion data").unwrap();
    let last = commit_version(&source, None).unwrap().unwrap();
    let index = fs::read(source.join(".history/versions.json")).unwrap();

    let destination = temp.path().join("checkout.nota");
    assert!(matches!(
        checkout_version(&source, &first.id, &destination),
        Err(HistoryError::Io { path, .. }) if path.ends_with("window-layout.json")
    ));
    assert!(!destination.exists());
    assert_eq!(
        fs::read(sidecar.join("opaque")).unwrap(),
        b"current companion data"
    );
    assert_eq!(
        fs::read(source.join(".history/versions.json")).unwrap(),
        index
    );
    assert_eq!(read_history(&source).unwrap().head.as_ref(), Some(&last.id));
    assert!(
        ProjectDocument::open(&source)
            .unwrap()
            .resolve_sample(SAMPLE_A)
            .is_ok()
    );
}

#[test]
fn reads_nota_recovery_and_keeps_its_files_after_dismissal() {
    let temp = tempfile::tempdir().unwrap();
    let recovery = RecoveryStore::new(temp.path());
    let bundle = temp.path().join("project.nota");
    fixture(&bundle, 39);
    let meta = json!({"OriginalPath":temp.path().join("saved.nota"), "SavedAt":"2026-12-25T12:34:56.0000000+00:00"});
    fs::write(
        temp.path().join("meta.json"),
        serde_json::to_vec(&meta).unwrap(),
    )
    .unwrap();
    assert!(recovery.discover().unwrap().is_none());
    fs::write(temp.path().join("session.active"), "active").unwrap();
    let pending = recovery.discover().unwrap().unwrap();
    assert_eq!(
        pending.original_path.unwrap(),
        temp.path().join("saved.nota")
    );
    assert_eq!(pending.saved_at, "2026-12-25T12:34:56.0000000+00:00");
    let mut session = recovery.begin_session().unwrap();
    session.dismiss_recovery().unwrap();
    drop(session);
    assert!(recovery.discover().unwrap().is_none());
    assert!(bundle.join(SCRIPT).is_file());
    assert!(temp.path().join("session.active").is_file());
}

#[test]
fn restores_the_legacy_recovery_bundle_and_its_historical_assets() {
    let temp = tempfile::tempdir().unwrap();
    let recovery = RecoveryStore::new(temp.path());
    let bundle = temp.path().join("project.nota");
    let legacy = fixture(&bundle, 33);
    const VERSION: &str = "v-20261225-123456-102f";
    let mut objects = serde_json::Map::new();
    let mut added_bytes = 0;
    // Seed the pinned Nota v1 layout independently of commit_version.
    for name in ["project.json", "window-layout.json"] {
        let bytes = fs::read(bundle.join(name)).unwrap();
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let (prefix, suffix) = hash[..32].split_at(2);
        let dir = bundle.join(".history/objects").join(prefix);
        fs::create_dir_all(&dir).unwrap();
        let mut compressed = Vec::new();
        brotli::BrotliCompress(&mut bytes.as_slice(), &mut compressed, &Default::default())
            .unwrap();
        fs::write(dir.join(format!("{suffix}.br")), &compressed).unwrap();
        objects.insert(name.to_owned(), json!(&hash[..32]));
        added_bytes += compressed.len();
    }
    added_bytes += [SAMPLE_A, STATE]
        .iter()
        .map(|path| fs::metadata(bundle.join(path)).unwrap().len() as usize)
        .sum::<usize>();
    let index = json!({"historyFormat": 1, "head": VERSION, "versions": [{
        "id": VERSION, "createdAt": "2026-12-25T12:34:56.0000000+00:00",
        "appVersion": "Nota fixture", "projectFormat": 33, "starred": false,
        "addedBytes": added_bytes, "files": objects, "binaries": [STATE, SAMPLE_A]
    }]});
    fs::write(bundle.join(".history/versions.json"), index.to_string()).unwrap();
    let current = changed(&legacy, "unsaved B", SAMPLE_B);
    put_manifest(&bundle, current.manifest());
    fs::write(bundle.join("window-layout.json"), r#"{"layout":"B"}"#).unwrap();
    fs::write(temp.path().join("session.active"), "active").unwrap();
    let pending = recovery.discover().unwrap().unwrap();
    let restored = pending.restore(&temp.path().join("restored.nota")).unwrap();
    let historic = checkout_version(
        restored.root(),
        VERSION,
        &temp.path().join("historical.nota"),
    )
    .unwrap();
    assert_eq!(historic.original_version(), 33);
    for (doc, sample, frame, layout) in [
        (&restored, SAMPLE_B, [0.5, -0.5], r#"{"layout":"B"}"#),
        (&historic, SAMPLE_A, [0.25, -0.25], r#"{"layout":"A"}"#),
    ] {
        let reference = doc.manifest()["tracks"][0]["audioClips"][0]["sample"]
            .as_str()
            .unwrap();
        assert_eq!(reference, sample);
        let resolved = doc.resolve_sample(reference).unwrap();
        assert!(resolved.starts_with(doc.root()));
        assert_eq!(Audio::read(&resolved).unwrap().frames[0], frame);
        assert_eq!(
            fs::read_to_string(doc.root().join("window-layout.json")).unwrap(),
            layout
        );
        assert_eq!(
            fs::read(doc.root().join(STATE)).unwrap(),
            [0x4e, 0x44, 0x4d, 0x53]
        );
        assert_eq!(
            doc.manifest()["fixtureDevice"]["unknown"],
            9007199254740993_u64
        );
    }
}

#[test]
fn corrupt_recovery_pointer_keeps_the_snapshot_available_on_disk() {
    let temp = tempfile::tempdir().unwrap();
    let store = RecoveryStore::new(temp.path());
    let mut session = store.begin_session().unwrap();
    session.autosave(&ProjectDocument::new(), None).unwrap();
    drop(session);

    let existing = store.discover().unwrap().unwrap();
    let state = temp.path().join("ndms-recovery.json");
    let mut doc: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    doc["candidate"]["generation"] = json!("../outside");
    fs::write(&state, serde_json::to_vec(&doc).unwrap()).unwrap();
    assert!(matches!(
        store.discover(),
        Err(HistoryError::InvalidRecovery(_))
    ));
    assert!(existing.bundle_path().join("project.json").is_file());
}

#[test]
fn killed_session_leaves_a_discoverable_complete_snapshot() {
    if let Some(root) = std::env::var_os("NDMS_HISTORY_TEST_ROOT") {
        crash_child(PathBuf::from(root));
    }
    let temp = tempfile::tempdir().unwrap();
    let state_root = temp.path().join("recovery");
    let ready = temp.path().join("ready");
    let mut process = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "killed_session_leaves_a_discoverable_complete_snapshot",
            "--nocapture",
        ])
        .env("NDMS_HISTORY_TEST_ROOT", &state_root)
        .env("NDMS_HISTORY_TEST_READY", &ready)
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !ready.exists() && start.elapsed() < Duration::from_secs(10) {
        assert!(
            process.try_wait().unwrap().is_none(),
            "snapshot child exited before readiness"
        );
        thread::sleep(Duration::from_millis(20));
    }
    process.kill().unwrap();
    assert!(!process.wait().unwrap().success());
    assert!(
        ready.is_file(),
        "snapshot child did not publish its readiness"
    );
    let store = RecoveryStore::new(&state_root);
    let candidate = store.discover().unwrap().unwrap();
    let restored = candidate
        .restore(&temp.path().join("restored.nota"))
        .unwrap();
    assert_eq!(
        restored.manifest()["unsavedEdit"],
        "survived hard termination"
    );
    store.begin_session().unwrap().end_clean().unwrap();
    assert!(store.discover().unwrap().is_none());
}

fn crash_child(root: PathBuf) -> ! {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["unsavedEdit"] = json!("survived hard termination");
    let edited = document.with_manifest(manifest).unwrap();
    let mut session = RecoveryStore::new(&root).begin_session().unwrap();
    session.autosave(&edited, None).unwrap();
    fs::write(
        std::env::var_os("NDMS_HISTORY_TEST_READY").unwrap(),
        b"snapshot complete",
    )
    .unwrap();
    thread::sleep(Duration::from_secs(20));
    panic!("snapshot child was never stopped");
}

#[cfg(unix)]
#[test]
fn checkout_rejects_a_symlink_in_unversioned_directories() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    fixture(&source, 39);
    let version = commit_version(&source, None).unwrap().unwrap();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "external sentinel").unwrap();
    std::os::unix::fs::symlink(&outside, source.join("opaque/unsafe-link")).unwrap();

    let output = temp.path().join("checkout.nota");
    assert!(matches!(
        checkout_version(&source, &version.id, &output),
        Err(HistoryError::UnsafePath(_))
    ));
    assert!(!output.exists());
    assert_eq!(fs::read_to_string(outside).unwrap(), "external sentinel");
}

#[test]
fn checkout_keeps_all_later_versions_in_an_independent_bundle() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    fixture(&source, 39);
    for revision in 0..32 {
        fs::write(source.join("revision.txt"), revision.to_string()).unwrap();
        commit_version(&source, None).unwrap().unwrap();
    }
    let graph = read_history(&source).unwrap();
    let first = &graph.versions[0];
    let destination = temp.path().join("checkout.nota");
    checkout_version(&source, &first.id, &destination).unwrap();

    let restored = read_history(&destination).unwrap();
    assert_eq!(restored.head.as_deref(), Some(first.id.as_str()));
    assert_eq!(restored.versions, graph.versions);
    assert_eq!(
        fs::read_to_string(destination.join("revision.txt")).unwrap(),
        "0"
    );
    let next = temp.path().join("later.nota");
    let last = &restored.versions[31];
    checkout_version(&destination, &last.id, &next).unwrap();
    assert_eq!(fs::read_to_string(next.join("revision.txt")).unwrap(), "31");
    assert_eq!(read_history(&source).unwrap(), graph);
    assert_eq!(
        fs::read_to_string(source.join("revision.txt")).unwrap(),
        "31"
    );
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn failed_parallel_object_copy_never_publishes_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    fixture(&source, 39);
    let version = commit_version(&source, None).unwrap().unwrap();
    let objects = source.join(".history/objects");
    for prefix in 16..32 {
        fs::create_dir_all(objects.join(format!("{prefix:02x}"))).unwrap();
    }
    let sentinel = temp.path().join("outside");
    fs::write(&sentinel, "unchanged").unwrap();
    std::os::unix::fs::symlink(&sentinel, objects.join("10/probe.br")).unwrap();

    let destination = temp.path().join("checkout.nota");
    assert!(matches!(
        checkout_version(&source, &version.id, &destination),
        Err(HistoryError::UnsafePath(_))
    ));
    assert!(!destination.exists());
    assert_eq!(fs::read_to_string(sentinel).unwrap(), "unchanged");
    assert_eq!(
        read_history(&source).unwrap().head.as_deref(),
        Some(version.id.as_str())
    );
}

#[cfg(unix)]
#[test]
fn newly_saved_history_checkout_and_recovery_outputs_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let document = fixture(&source, 39);
    let saved = save_version(&document, &temp.path().join("saved.nota"), None).unwrap();
    let head = read_history(saved.root()).unwrap().head.unwrap();
    let restored =
        checkout_version(saved.root(), &head, &temp.path().join("restored.nota")).unwrap();
    let recovery = temp.path().join("new-state").join("recovery");
    let store = RecoveryStore::new(&recovery);
    let mut session = store.begin_session().unwrap();
    session.autosave(&document, Some(&source)).unwrap();
    drop(session);
    let candidate = store.discover().unwrap().unwrap();
    for bundle in [saved.root(), restored.root(), candidate.bundle_path()] {
        for path in [
            bundle.to_owned(),
            bundle.join(SCRIPT),
            bundle.join("project.json"),
        ] {
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o077,
                0,
                "{path:?}"
            );
        }
    }
    assert_eq!(
        fs::metadata(&recovery).unwrap().permissions().mode() & 0o077,
        0
    );
}

#[test]
fn recording_a_version_with_stale_script_fingerprint_never_publishes() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let document = fixture(&source, 39);
    commit_version(&source, None).unwrap();
    let manifest_before = fs::read(source.join("project.json")).unwrap();
    let index_before = fs::read(source.join(".history/versions.json")).unwrap();
    let edited = document
        .with_script_sidecar(SCRIPT, b"throw new Error('edited but unreviewed');\n")
        .unwrap();
    let destination = temp.path().join("should-not-exist.nota");
    assert!(matches!(
        save_version(&edited, &destination, None),
        Err(HistoryError::UnversionedState { path, .. }) if path == Path::new(SCRIPT)
    ));
    assert!(!destination.exists());
    assert_eq!(
        fs::read(source.join(SCRIPT)).unwrap(),
        SCRIPT_TEXT.as_bytes()
    );
    assert_eq!(
        fs::read(source.join("project.json")).unwrap(),
        manifest_before
    );
    assert_eq!(
        fs::read(source.join(".history/versions.json")).unwrap(),
        index_before
    );
}

#[test]
fn legacy_script_without_a_fingerprint_still_saves_and_records_history() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("legacy.nota");
    let document = fixture(&source, 33);
    let mut manifest = document.manifest().clone();
    manifest["scripting"]["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("fingerprint");
    manifest["formatVersion"] = json!(33);
    put_manifest(&source, &manifest);
    let legacy = ProjectDocument::open(&source).unwrap();
    let destination = temp.path().join("saved.nota");
    let saved = save_version(&legacy, &destination, None).unwrap();
    assert!(saved.manifest()["scripting"]["items"][0]["fingerprint"].is_null());
    assert!(read_history(&destination).unwrap().head.is_some());
    assert_eq!(
        fs::read(destination.join(SCRIPT)).unwrap(),
        SCRIPT_TEXT.as_bytes()
    );
}

#[test]
fn autosave_keeps_changes_to_an_exact_external_audio_grant() {
    let temp = tempfile::tempdir().unwrap();
    let media = temp.path().canonicalize().unwrap();
    let selected = media.join("selected.wav");
    let updated = media.join("new.wav");
    for (path, frames, level) in [(&selected, 2, 0.25), (&updated, 3, 0.5)] {
        Audio {
            sample_rate: 48_000,
            frames: vec![[level, -level]; frames],
        }
        .write_wav(path)
        .unwrap();
    }
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type": 0, "audioClips": [{"sample": selected}]}]);
    let unsaved = ProjectDocument::new()
        .with_sample_file(&media, &selected)
        .unwrap()
        .with_manifest(manifest)
        .unwrap();

    let state = RecoveryStore::new(&media.join("recovery"));
    let mut session = state.begin_session().unwrap();
    assert!(session.autosave(&unsaved, None).unwrap());
    fs::rename(&updated, &selected).unwrap();
    assert!(session.autosave(&unsaved, None).unwrap());
    assert!(!session.autosave(&unsaved, None).unwrap());
    drop(session);

    let candidate = state.discover().unwrap().unwrap();
    assert!(candidate.original_path.is_none());
    let destination = media.join("restored.nota");
    let restored = candidate.restore(&destination).unwrap();
    let reference = restored.manifest()["tracks"][0]["audioClips"][0]["sample"]
        .as_str()
        .unwrap();
    let sample = restored.resolve_sample(reference).unwrap();
    assert!(sample.starts_with(&destination));
    assert_eq!(Audio::read(&sample).unwrap().frames, vec![[0.5, -0.5]; 3]);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn switch_preserves_the_original_copy_both_branches_and_history_only_assets() {
    use ndms_history::WorkingCopy;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("original.nota");
    let original = fixture(&source, 39);
    let source_manifest = fs::read(source.join("project.json")).unwrap();
    let source_sidecar = fs::read(source.join("window-layout.json")).unwrap();
    let work = temp.path().join("Working copy.nota");

    let a = save_version(&original, &work, None).unwrap();
    let a_id = read_history(&work).unwrap().head.unwrap();
    let b = WorkingCopy::from_saved(&a)
        .unwrap()
        .save(&changed(&a, "B", SAMPLE_B))
        .unwrap()
        .0;
    let both = read_history(&work).unwrap();
    let b_id = both.head.clone().unwrap();

    let target = WorkingCopy::from_saved(&b).unwrap();
    let (switched, previous) = target.switch_version(&both, &a_id).unwrap();
    assert_eq!(switched.root(), work.canonicalize().unwrap());
    assert_eq!(switched.manifest()["tracks"][0]["name"], "A");
    assert_eq!(read_history(&previous).unwrap(), both);
    assert_eq!(
        ProjectDocument::open(&previous).unwrap().manifest(),
        b.manifest()
    );
    let mut selected = both;
    selected.head = Some(a_id.clone());
    assert_eq!(read_history(&work).unwrap(), selected);

    let target = WorkingCopy::from_saved(&switched).unwrap();
    let (unchanged, _) = target.save(&switched).unwrap();
    assert_eq!(read_history(&work).unwrap(), selected);
    let target = WorkingCopy::from_saved(&unchanged).unwrap();
    let (c, _) = target.save(&changed(&unchanged, "C", SAMPLE_A)).unwrap();
    let branches = read_history(&work).unwrap();
    assert_eq!(branches.versions.len(), 3);
    for version in &branches.versions[1..] {
        assert_eq!(version.parent.as_deref(), Some(a_id.as_str()));
    }

    let (reopened_b, _) = WorkingCopy::from_saved(&c)
        .unwrap()
        .switch_version(&branches, &b_id)
        .unwrap();
    assert_eq!(reopened_b.manifest()["tracks"][0]["name"], "B");
    for (sample, frame) in [(SAMPLE_A, [0.25, -0.25]), (SAMPLE_B, [0.5, -0.5])] {
        let wav = Audio::read(&reopened_b.resolve_sample(sample).unwrap()).unwrap();
        assert_eq!(wav.frames[0], frame);
    }
    assert_eq!(
        fs::read(work.join("opaque/state.bin")).unwrap(),
        [0x00, 0xff]
    );
    assert_eq!(
        fs::read(work.join(STATE)).unwrap(),
        [0x4e, 0x44, 0x4d, 0x53]
    );
    assert_eq!(fs::read_to_string(work.join(SCRIPT)).unwrap(), SCRIPT_TEXT);
    assert_eq!(
        fs::read(source.join("project.json")).unwrap(),
        source_manifest
    );
    assert_eq!(
        fs::read(source.join("window-layout.json")).unwrap(),
        source_sidecar
    );
    assert!(!source.join(".history").exists());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn f0100_reviewed_removal_preserves_surviving_branches_and_independent_copies() {
    use ndms_history::WorkingCopy;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let original = fixture(&source, 39);
    let a = commit_version(&source, None).unwrap().unwrap();
    let b_path = temp.path().join("b.nota");
    let b_doc = save_version(&changed(&original, "B", SAMPLE_B), &b_path, None).unwrap();
    let b = read_history(&b_path).unwrap().head.unwrap();
    let fork = checkout_version(&b_path, &a.id, &temp.path().join("fork.nota")).unwrap();
    let c = save_version(
        &changed(&fork, "C", SAMPLE_A),
        &temp.path().join("c.nota"),
        None,
    )
    .unwrap();
    let d = save_version(
        &changed(&c, "D", SAMPLE_B),
        &temp.path().join("d.nota"),
        None,
    )
    .unwrap();
    let root = d.root();
    let expected = read_history(root).unwrap();
    let manifest = fs::read(root.join("project.json")).unwrap();
    let sample = fs::read(root.join(SAMPLE_A)).unwrap();
    let c_id = expected.versions[2].id.clone();
    let d_id = expected.head.clone().unwrap();
    let mut stale_handle = WorkingCopy::from_saved(&d).unwrap();
    let mut working = WorkingCopy::from_saved(&d).unwrap();

    assert!(
        working
            .remove_versions(&expected, &[a.id.clone(), d_id.clone()])
            .is_err()
    );
    assert!(
        working
            .remove_versions(&expected, &[a.id.clone(), "missing".into()])
            .is_err()
    );
    assert_eq!(read_history(root).unwrap(), expected);

    let updated = working.remove_versions(&expected, &[c_id, a.id]).unwrap();
    assert_eq!(read_history(root).unwrap(), updated);
    assert_eq!(updated.head.as_deref(), Some(d_id.as_str()));
    assert_eq!(
        updated
            .versions
            .iter()
            .map(|v| (v.id.as_str(), v.parent.as_deref()))
            .collect::<Vec<_>>(),
        [(b.as_str(), None), (d_id.as_str(), None)]
    );
    assert_eq!(fs::read(root.join("project.json")).unwrap(), manifest);
    assert_eq!(fs::read(root.join(SAMPLE_A)).unwrap(), sample);
    assert!(
        stale_handle
            .remove_versions(&updated, std::slice::from_ref(&b))
            .is_err()
    );
    assert!(
        working
            .remove_versions(&expected, std::slice::from_ref(&b))
            .is_err()
    );
    assert_eq!(read_history(root).unwrap(), updated);

    let loaded = checkout_version(root, &b, &temp.path().join("restored.nota")).unwrap();
    assert_eq!(loaded.manifest()["tracks"][0]["name"], "B");
    assert_eq!(
        Audio::read(&loaded.resolve_sample(SAMPLE_B).unwrap())
            .unwrap()
            .frames[0],
        [0.5, -0.5]
    );
    assert_eq!(read_history(c.root()).unwrap().versions.len(), 3);
    assert_eq!(read_history(b_doc.root()).unwrap().versions.len(), 2);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn f0100_removal_refuses_a_replaced_history_index() {
    use ndms_history::WorkingCopy;
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let original = fixture(&source, 39);
    let a = commit_version(&source, None).unwrap().unwrap();
    let b = save_version(
        &changed(&original, "B", SAMPLE_B),
        &temp.path().join("b.nota"),
        None,
    )
    .unwrap();
    let expected = read_history(b.root()).unwrap();
    let mut working = WorkingCopy::from_saved(&b).unwrap();
    let index = b.root().join(".history/versions.json");
    let other = temp.path().join("external-index.json");
    fs::rename(&index, &other).unwrap();
    let bytes = fs::read(&other).unwrap();
    symlink(&other, &index).unwrap();
    assert!(working.remove_versions(&expected, &[a.id]).is_err());
    assert_eq!(fs::read(other).unwrap(), bytes);
    assert!(index.is_symlink());
}

#[test]
fn reviewed_version_copies_require_the_approved_history_before_publication() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let doc = fixture(&source, 39);
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(&source).unwrap();
        (metadata.dev(), metadata.ino())
    };
    let old = read_history(&source).unwrap();
    let old = ndms_history::ReviewedHistory {
        index: &old,
        #[cfg(unix)]
        identity,
    };
    let version = commit_version(&source, Some("First")).unwrap().unwrap();
    let dest = temp.path().join("copy.nota");
    assert!(matches!(
        ndms_history::save_version_pinned(&doc, &dest, None, Some(old)),
        Err(HistoryError::Changed(_))
    ));
    assert!(!dest.exists());
    assert!(matches!(
        ndms_history::checkout_version_pinned(&source, &version.id, &dest, Some(old)),
        Err(HistoryError::Changed(_))
    ));
    assert!(!dest.exists());
    let reviewed = read_history(&source).unwrap();
    let reviewed = ndms_history::ReviewedHistory {
        index: &reviewed,
        #[cfg(unix)]
        identity,
    };
    #[cfg(unix)]
    {
        let replaced = ndms_history::ReviewedHistory {
            identity: (identity.0, identity.1.wrapping_add(1)),
            ..reviewed
        };
        assert!(matches!(
            ndms_history::save_version_pinned(&doc, &dest, None, Some(replaced)),
            Err(HistoryError::Changed(_))
        ));
        assert!(!dest.exists());
        assert!(matches!(
            ndms_history::checkout_version_pinned(&source, &version.id, &dest, Some(replaced)),
            Err(HistoryError::Changed(_))
        ));
        assert!(!dest.exists());
    }
    ndms_history::checkout_version_pinned(&source, &version.id, &dest, Some(reviewed)).unwrap();
    assert_eq!(read_history(&dest).unwrap().head, Some(version.id));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn checkout_into_an_empty_folder_is_atomic_and_only_for_a_version_copy() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source.nota");
    let document = fixture(&source, 39);
    let first = commit_version(&source, None).unwrap().unwrap();
    let newer = temp.path().join("newer.nota");
    save_version(&changed(&document, "B", SAMPLE_B), &newer, None).unwrap();
    let before = read_history(&newer).unwrap();
    let destination = temp.path().join("empty.NOTA");
    fs::create_dir(&destination).unwrap();
    let original = fs::metadata(&destination).unwrap();
    let reviewed = ndms_history::ReviewedHistory {
        index: &before,
        identity: {
            let info = fs::metadata(&newer).unwrap();
            (info.dev(), info.ino())
        },
    };
    assert!(save_version(&document, &destination, None).is_err());
    assert!(
        ndms_history::checkout_version_pinned(&newer, &first.id, &destination, Some(reviewed))
            .is_err()
    );

    let existing = temp.path().join("existing.nota");
    fs::write(&existing, b"keep").unwrap();
    let link = temp.path().join("link.nota");
    symlink(&destination, &link).unwrap();
    let alias = temp.path().join("alias");
    symlink(temp.path(), &alias).unwrap();
    fs::create_dir(temp.path().join("inner")).unwrap();
    let nested = newer.join("nested.nota");
    fs::create_dir(&nested).unwrap();
    for path in [
        &newer,
        &nested,
        &existing,
        &link,
        &temp.path().join("other"),
        &nested.join("../outside.nota"),
        &alias.join("inner/copy.nota"),
    ] {
        assert!(
            checkout_version(&newer, &first.id, path).is_err(),
            "{path:?}"
        );
    }
    assert_eq!(fs::read(&existing).unwrap(), b"keep");
    assert!(link.is_symlink());
    assert!(!newer.join("outside.nota").exists());
    fs::set_permissions(&destination, fs::Permissions::from_mode(0o500)).unwrap();
    assert!(checkout_version(&newer, &first.id, &destination).is_err());
    fs::set_permissions(&destination, original.permissions()).unwrap();
    let hidden = destination.join(".keep");
    fs::write(&hidden, b"occupied").unwrap();
    assert!(checkout_version(&newer, &first.id, &destination).is_err());
    assert_eq!(fs::read(&hidden).unwrap(), b"occupied");
    fs::remove_file(hidden).unwrap();

    let sample = newer.join(SAMPLE_A);
    let data = fs::read(&sample).unwrap();
    fs::remove_file(&sample).unwrap();
    assert!(
        matches!(checkout_version(&newer, &first.id, &destination), Err(HistoryError::Io { path, .. }) if path.ends_with(SAMPLE_A))
    );
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    assert_eq!(fs::metadata(&destination).unwrap().ino(), original.ino());
    fs::write(&sample, &data).unwrap();

    let copy = checkout_version(&newer, &first.id, &destination).unwrap();
    assert_eq!(copy.manifest()["tracks"][0]["name"], "A");
    assert_eq!(fs::read(destination.join(SAMPLE_A)).unwrap(), data);
    let restored = read_history(&destination).unwrap();
    assert_eq!(restored.head, Some(first.id));
    assert_eq!(restored.versions, before.versions);
    assert_eq!(read_history(&newer).unwrap(), before);
    assert_eq!(
        ProjectDocument::open(&newer).unwrap().manifest()["tracks"][0]["name"],
        "B"
    );
    assert_eq!(fs::metadata(&destination).unwrap().mode() & 0o077, 0);
}
