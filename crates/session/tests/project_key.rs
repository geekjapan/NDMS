// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::{ProjectDocument, ProjectKey};
use ndms_session::{Command, ProjectSession};
use serde_json::json;

#[test]
fn project_key_roundtrips_in_the_original_transport_field_and_is_undoable() {
    let temp = tempfile::tempdir().unwrap();
    let mut original = ProjectDocument::new().manifest().clone();
    original["transport"]["key"] = json!("Eb");
    original["transport"]["opaqueProbe"] = json!({"id": 7});
    let document = ProjectDocument::new().with_manifest(original).unwrap();
    let source = ndms_storage::save_as(&document, &temp.path().join("source.nota")).unwrap();
    let mut session = ProjectSession::new(source.clone());

    let minor = ProjectKey::parse("F# minor").unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetProjectKey { key: Some(minor) }],
        )
        .unwrap();
    assert!(session.is_dirty());
    assert_eq!(session.document().manifest()["transport"]["key"], "F#m");
    let edited = session.stamp();
    session
        .apply(edited, &[Command::SetProjectKey { key: Some(minor) }])
        .unwrap();
    assert_eq!(session.stamp(), edited);
    session.undo(edited).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(session.document().project_key().unwrap().short(), "Eb");
    session.redo(session.stamp()).unwrap();

    let path = temp.path().join("copy.nota");
    let saved = ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.project_key(), Some(minor));
    assert_eq!(
        reopened.manifest()["transport"]["opaqueProbe"],
        json!({"id":7})
    );
    assert_eq!(
        ProjectDocument::open(source.root()).unwrap().manifest()["transport"]["key"],
        "Eb"
    );

    let mut session = ProjectSession::new(saved);
    session
        .apply(session.stamp(), &[Command::SetProjectKey { key: None }])
        .unwrap();
    let cleared =
        ndms_storage::save_as(session.document(), &temp.path().join("clear.nota")).unwrap();
    assert!(cleared.manifest()["transport"].get("key").is_none());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().project_key(), Some(minor));
}
