// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::{Path, PathBuf};

use ndms_project::{ProjectDocument, ProjectError};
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
