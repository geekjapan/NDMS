// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;

use ndms_project::{ProjectDocument, ProjectError};
use serde_json::json;

fn assert_exact_warning(
    document: &ProjectDocument,
    location: &str,
    reference: &str,
    error: ProjectError,
) {
    assert_eq!(
        document.warnings(),
        &[format!("{location} {reference:?}: {error}")]
    );
}

#[test]
fn note_moves_refresh_bundle_diagnostics_after_files_and_directories_change() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("test.nota");
    let states = root.join("plugin-states");
    let state = states.join("voice.bin");
    let outside = tmp.path().join("outside");
    let alternate = states.join("new.bin");
    fs::create_dir_all(&states).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(&state, b"state").unwrap();
    fs::write(outside.join("voice.bin"), b"outside").unwrap();
    fs::write(&alternate, b"new data").unwrap();
    let reference = "plugin-states/voice.bin";
    fs::write(
        root.join("project.json"),
        serde_json::to_vec(&json!({
            "formatVersion": 39, "sections": [],
            "tracks": [{
                "instrument": {"kind": 0, "state": reference},
                "midiClips": [{"notes":[{"start":0,"length":1,"pitch":60,"velocity":1}]}]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut document = ProjectDocument::open(&root).unwrap();
    assert!(document.warnings().is_empty());
    assert_eq!(
        document
            .resolve_bundle_file("plugin-states//./voice.bin/")
            .unwrap(),
        state.canonicalize().unwrap()
    );

    symlink("plugin-states", root.join("alias")).unwrap();
    assert_eq!(
        document.resolve_bundle_file("alias/voice.bin").unwrap(),
        state.canonicalize().unwrap()
    );

    let location = "tracks[0].instrument.state";
    fs::remove_file(&state).unwrap();
    let mut undo = document.move_note_starts(0, 0, vec![(0, 1.)]).unwrap();
    let error = document.resolve_bundle_file(reference).unwrap_err();
    assert!(
        matches!(&error, ProjectError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound)
    );
    assert_exact_warning(&document, location, reference, error);
    document.exchange_note_starts(&mut undo).unwrap();
    assert!(
        document.warnings().is_empty(),
        "existing undo restores the prior warning receipt"
    );

    symlink("new.bin", &state).unwrap();
    document.move_note_starts(0, 0, vec![(0, 2.)]).unwrap();
    assert!(document.warnings().is_empty());
    assert_eq!(
        document.resolve_bundle_file(reference).unwrap(),
        alternate.canonicalize().unwrap()
    );

    fs::rename(&states, root.join("previous")).unwrap();
    symlink(&outside, &states).unwrap();
    document.move_note_starts(0, 0, vec![(0, 3.)]).unwrap();
    let error = document.resolve_bundle_file(reference).unwrap_err();
    assert!(matches!(&error, ProjectError::UnsafeReference(path) if path.ends_with(reference)));
    assert_exact_warning(&document, location, reference, error);

    fs::remove_file(&states).unwrap();
    fs::write(&states, b"not a directory").unwrap();
    document.move_note_starts(0, 0, vec![(0, 4.)]).unwrap();
    let error = document.resolve_bundle_file(reference).unwrap_err();
    assert!(matches!(&error, ProjectError::NotDirectory(path) if path.ends_with("plugin-states")));
    assert_exact_warning(&document, location, reference, error);
}

#[test]
fn note_moves_recheck_staged_file_and_keep_warning_order() {
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(b"original")
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "audioClips": [{"sample":"missing.wav","loop":true}],
        "instrument": {"kind":0,"state":reference},
        "midiClips": [{"notes":[{"start":0}]}]
    }]);
    let mut document = document.with_manifest(manifest).unwrap();
    let expected = document.warnings().to_owned();
    assert_eq!(expected.len(), 2);
    assert!(expected[0].starts_with("tracks[0].audioClips[0].sample"));
    assert!(expected[1].starts_with("tracks[0].audioClips[0].loop"));
    let staged = document
        .staged_plugin_state(&reference)
        .unwrap()
        .unwrap()
        .to_owned();
    fs::remove_file(&staged).unwrap();
    fs::write(&staged, b"modified").unwrap();
    assert!(matches!(
        document.with_plugin_state(b"original"),
        Err(ProjectError::PluginStateCollision(_))
    ));
    fs::write(staged, b"different length").unwrap();
    document.move_note_starts(0, 0, vec![(0, 1.)]).unwrap();
    let error = document.resolve_bundle_file(&reference).unwrap_err();
    assert!(matches!(&error, ProjectError::UnsafeReference(_)));
    assert_eq!(&document.warnings()[..2], &expected);
    assert_eq!(
        document.warnings()[2],
        format!("tracks[0].instrument.state {reference:?}: {error}")
    );
    assert!(document.resolve_bundle_file("../escape").is_err());
}
