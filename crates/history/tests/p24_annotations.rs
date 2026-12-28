// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;

use ndms_history::{
    HistoryError, VersionAnnotation, WorkingCopy, annotate_version, read_history, save_version,
};
use ndms_project::ProjectDocument;

#[test]
fn version_annotation_checks_the_reviewed_index_and_keeps_the_bundle_payload() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project.nota");
    save_version(&ProjectDocument::new(), &path, Some("first")).unwrap();
    let before = fs::read(path.join("project.json")).unwrap();
    let reviewed = read_history(&path).unwrap();
    let id = reviewed.head.as_deref().unwrap();
    let first = VersionAnnotation {
        label: Some(" First version ".into()),
        note: Some("  ".into()),
        starred: Some(true),
    };
    let annotated = annotate_version(&path, &reviewed, id, &first).unwrap();
    let version = &annotated.versions[0];
    assert_eq!(version.label.as_deref(), Some("First version"));
    assert!(version.note.is_none());
    assert!(version.starred);
    assert_eq!(version.files, reviewed.versions[0].files);
    assert_eq!(annotated.head, reviewed.head);

    assert!(matches!(
        annotate_version(&path, &reviewed, id, &VersionAnnotation::default()),
        Err(HistoryError::Changed(_))
    ));
    assert_eq!(read_history(&path).unwrap(), annotated);
    assert_eq!(fs::read(path.join("project.json")).unwrap(), before);
}

#[test]
fn tracked_annotation_keeps_imported_bundles_saveable_without_a_legacy_lock() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("project.nota");
    let doc = save_version(&ProjectDocument::new(), &path, None).unwrap();
    let legacy = path.join(".history/.ndms-lock");
    fs::remove_file(&legacy).unwrap();
    let mut target = WorkingCopy::from_saved(&doc).unwrap();
    let history = read_history(&path).unwrap();
    let id = history.head.as_deref().unwrap();
    let annotated = target
        .annotate(
            &history,
            id,
            &VersionAnnotation {
                starred: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!legacy.exists());
    let (saved, previous) = target.save(&doc).unwrap();
    assert!(annotated.versions[0].starred);
    assert_eq!(read_history(saved.root()).unwrap(), annotated);
    assert_eq!(read_history(&previous).unwrap(), annotated);
}

#[test]
fn pinned_annotation_refuses_another_bundle_with_the_same_index() {
    use std::os::unix::fs::MetadataExt;

    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first.nota");
    let second = root.path().join("second.nota");
    let saved = save_version(&ProjectDocument::new(), &first, None).unwrap();
    save_version(&saved, &second, None).unwrap();
    let index = read_history(&first).unwrap();
    assert_eq!(read_history(&second).unwrap(), index);
    let metadata = std::fs::metadata(&first).unwrap();
    let identity = (metadata.dev(), metadata.ino());
    let id = index.head.as_deref().unwrap();
    let annotation = VersionAnnotation {
        starred: Some(true),
        ..Default::default()
    };
    assert!(matches!(
        ndms_history::annotate_version_pinned(&second, identity, &index, id, &annotation),
        Err(HistoryError::ChangedProject(_))
    ));
    assert_eq!(read_history(&second).unwrap(), index);
    assert!(
        ndms_history::annotate_version_pinned(&first, identity, &index, id, &annotation)
            .unwrap()
            .versions[0]
            .starred
    );
}
