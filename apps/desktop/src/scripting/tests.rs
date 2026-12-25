// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::os::unix::fs::symlink;

use ndms_session::Command;
use serde_json::json;

use super::*;

fn fixture(source: &[u8]) -> (tempfile::TempDir, PathBuf, ProjectSession) {
    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("synthetic.nota");
    fs::create_dir_all(bundle.join("scripting")).unwrap();
    let path = bundle.join("scripting/example.js");
    fs::write(&path, source).unwrap();
    fs::write(
        bundle.join("project.json"),
        json!({
            "formatVersion": 38,
            "scripting": { "items": [{ "file": "scripting/example.js", "name": "Synthetic" }] }
        })
        .to_string(),
    )
    .unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    (directory, path, session)
}

#[test]
fn review_preserves_bytes_and_rejects_change_and_links_outside_scripting() {
    let (directory, path, session) = fixture(b"// synthetic\r\n\treturnValue = 1;\n");
    let review = Review::load(session.document(), 0).unwrap();
    assert_eq!(review.bundle.source().as_bytes(), fs::read(&path).unwrap());
    assert_eq!(
        display_source(review.bundle.source()),
        "// synthetic\\r\\n\n\\treturnValue = 1;\\n\n"
    );
    assert!(review.approval.is_none());
    assert!(review.verify(session.document()).is_ok());

    fs::write(&path, b"// changed").unwrap();
    assert!(review.verify(session.document()).is_err());

    fs::remove_file(&path).unwrap();
    let elsewhere = directory.path().join("outside.js");
    fs::write(&elsewhere, review.bundle.source().as_bytes()).unwrap();
    symlink(elsewhere, &path).unwrap();
    assert!(Review::load(session.document(), 0).is_err());
}

#[test]
fn refuses_sources_that_cannot_be_reviewed_in_full() {
    let (_directory, path, session) = fixture(&[0xff]);
    assert!(Review::load(session.document(), 0).is_err());
    fs::write(&path, [0]).unwrap();
    assert!(Review::load(session.document(), 0).is_err());
    fs::write(&path, vec![b'x'; 256 * 1024 + 1]).unwrap();
    assert!(Review::load(session.document(), 0).is_err());
}

#[test]
fn stale_intent_and_project_replacement_cannot_keep_a_review() {
    let (_directory, _, mut session) = fixture(b"// synthetic");
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    let stamp = session.stamp();
    session
        .apply(stamp, &[Command::SetTempo { bpm: 140.0 }])
        .unwrap();
    panel.dispatch(
        ScriptAction {
            stamp,
            intent: Intent::Review(0),
        },
        &session,
        &ctx,
    );
    assert!(panel.review.is_none());

    panel.dispatch(
        ScriptAction {
            stamp: session.stamp(),
            intent: Intent::Review(0),
        },
        &session,
        &ctx,
    );
    assert!(panel.review.is_some());
    assert!(panel.pending.is_none());
    let document = session.document().clone();
    session.replace(document);
    assert!(!panel.poll(&mut session, &ctx));
    assert!(panel.review.is_none());
}

#[test]
fn patch_review_keeps_original_json_and_shows_validation_errors() {
    let (_directory, path, session) = fixture(b"// synthetic");
    let patch_path = path.with_file_name("example.patch.json");
    let bundle = session.document();
    let mut manifest = bundle.manifest().clone();
    manifest["scripting"]["items"][0] = json!({
        "kind": "toolPatch", "file": "scripting/example.patch.json", "name": "Synthetic patch"
    });
    let bundle = bundle.with_manifest(manifest).unwrap();

    let patch = json!({
        "format": "nota.patch", "formatVersion": 1, "kind": "tool",
        "blocks": [{"id": "start", "type": "event.run"}], "wires": []
    })
    .to_string();
    fs::write(&patch_path, &patch).unwrap();
    let review = Review::load(&bundle, 0).unwrap();
    assert_eq!(review.bundle.source(), patch);
    assert!(review.validation_error.is_none());
    assert!(review.approval.is_none());

    fs::write(&patch_path, b"{}").unwrap();
    assert!(review.verify(&bundle).is_err());
    let invalid = Review::load(&bundle, 0).unwrap();
    assert!(invalid.validation_error.is_some());
    assert!(invalid.approval.is_none());
}
