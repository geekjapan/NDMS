// SPDX-License-Identifier: AGPL-3.0-only

use ndms_history::{RecoveryStore, checkout_version, read_history, save_version};
use ndms_project::ProjectDocument;
use serde_json::json;
use std::fs;

#[test]
fn staged_state_survives_version_and_recovery_roundtrips() {
    let root = tempfile::tempdir().unwrap();
    let bytes = b"versioned state\0\xff";
    let (doc, state) = ProjectDocument::new().with_plugin_state(bytes).unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["master"]["devices"] =
        json!([{"builtinKind": -1, "pluginId":"uninstalled-probe", "state":state}]);
    manifest["future"] = json!({"persisted": state});
    let doc = doc.with_manifest(manifest).unwrap();

    let version_path = root.path().join("version.nota");
    let versioned = save_version(&doc, &version_path, Some("device changed")).unwrap();
    let graph = read_history(&version_path).unwrap();
    assert_eq!(
        graph.versions.last().unwrap().binaries,
        std::slice::from_ref(&state)
    );
    let checked = checkout_version(
        &version_path,
        graph.head.as_ref().unwrap(),
        &root.path().join("checked.nota"),
    )
    .unwrap();

    let storage = RecoveryStore::new(&root.path().join("recovery"));
    {
        let mut session = storage.begin_session().unwrap();
        assert!(session.autosave(&doc, None).unwrap());
        assert!(!session.autosave(&doc, None).unwrap());
    }
    let restored = storage
        .discover()
        .unwrap()
        .unwrap()
        .restore(&root.path().join("recovered.nota"))
        .unwrap();
    for output in [versioned, checked, restored] {
        assert_eq!(output.manifest()["master"]["devices"][0]["state"], state);
        assert_eq!(output.manifest()["future"]["persisted"], state);
        assert_eq!(
            fs::read(output.resolve_bundle_file(&state).unwrap()).unwrap(),
            bytes
        );
        assert!(output.staged_plugin_state(&state).unwrap().is_none());
    }
}

#[test]
fn recovery_materializes_retained_instrument_state() {
    let root = tempfile::tempdir().unwrap();
    let bytes = b"retained Twin state";
    let doc = ProjectDocument::new()
        .with_replaced_plugin_state(None, bytes, |manifest, reference| {
            manifest["tracks"] =
                json!([{"type": 1, "instrument": {"kind": 18, "state": reference}}]);
        })
        .unwrap();
    let reference = doc.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap()
        .to_owned();
    let storage = RecoveryStore::new(&root.path().join("recovery"));
    assert!(
        storage
            .begin_session()
            .unwrap()
            .autosave(&doc, None)
            .unwrap()
    );
    drop(doc);
    let restored = storage
        .discover()
        .unwrap()
        .unwrap()
        .restore(&root.path().join("recovered.nota"))
        .unwrap();
    assert_eq!(
        restored.manifest()["tracks"][0]["instrument"]["state"],
        reference
    );
    assert_eq!(
        fs::read(restored.resolve_bundle_file(&reference).unwrap()).unwrap(),
        bytes
    );
}
