// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;

use ndms_history::{HistoryError, VersionAnnotation, annotate_version, read_history, save_version};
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
