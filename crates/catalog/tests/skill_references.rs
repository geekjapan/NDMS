// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_catalog::{Kind, Source, Store, sha256};
use serde_json::json;

#[test]
fn official_skill_snapshot_checks_origins_and_bytes_without_collecting_staging() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("catalog");
    let store = Store::new(path.clone());
    assert!(store.official_skill_snapshot().unwrap().is_empty());
    assert!(!path.exists());
    let stage = path.join(".package-abcdefghijkl");
    fs::create_dir_all(&stage).unwrap();

    let registry = Source::nota(Kind::Skill).description();
    let asset = "https://github.com/nota-daw/nota-skill-registry/releases/download/v1/test.zip";
    let mut items = Vec::new();
    for (i, (id, source, location)) in [
        ("valid", registry.as_str(), asset),
        ("local", "local.json", asset),
        (
            "foreign",
            &registry,
            "https://github.com/other/registry/releases/download/v1/test.zip",
        ),
        ("tampered", &registry, asset),
        ("missing", &registry, asset),
        ("oversized", &registry, asset),
    ]
    .into_iter()
    .enumerate()
    {
        let directory = format!(".package-{i:012}");
        let folder = path.join(&directory);
        fs::create_dir(&folder).unwrap();
        let text = if id == "oversized" {
            "x".repeat(256 * 1024 + 1)
        } else {
            id.to_owned()
        };
        if id != "missing" {
            fs::write(
                folder.join("SKILL.md"),
                if id == "tampered" { "changed" } else { &text },
            )
            .unwrap();
        }
        items.push(json!({
            "key":{"kind":"skill","id":id}, "name":id, "version":"1.0.0",
            "license":"CC-BY-4.0", "author":"Fixture", "attribution":"",
            "catalogSource":source, "assetSource":location, "publisherSource":asset,
            "catalogSha256":"11".repeat(32), "sha256":"22".repeat(32),
            "size":128, "installedAt":0, "directory":directory,
            "primarySha256":sha256(text.as_bytes()),
        }));
    }
    let file = path.join("installed.json");
    let data = json!({"installed":items}).to_string();
    fs::write(&file, &data).unwrap();
    let snapshot = store.official_skill_snapshot().unwrap();
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].0.key.id, "valid");
    assert_eq!(snapshot[0].1, "valid");
    assert_eq!(fs::read_to_string(&file).unwrap(), data);
    assert!(stage.is_dir());
    assert!(!path.join(".lock").exists());
    fs::write(&file, "{").unwrap();
    assert!(store.official_skill_snapshot().is_err());
}
