// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(all(
    any(target_os = "macos", target_os = "linux", target_os = "windows"),
    any(target_arch = "x86_64", target_arch = "aarch64"),
))]

use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
};

use ndms_catalog::{Cancellation, Catalog, Error, Key, Kind, Source, Store};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zip::{ZipWriter, write::SimpleFileOptions};

const BUNDLE: &str = "release/Test.vst3";

fn platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("windows", "aarch64") => "windows-arm64",
        ("windows", "x86_64") => "windows-x64",
        _ => unreachable!(),
    }
}

fn module() -> &'static str {
    match platform() {
        "macos-arm64" | "macos-x64" => "Contents/MacOS/Test",
        "linux-arm64" => "Contents/aarch64-linux/Test.so",
        "linux-x64" => "Contents/x86_64-linux/Test.so",
        "windows-arm64" => "Contents/arm64-win/Test.vst3",
        "windows-x64" => "Contents/x86_64-win/Test.vst3",
        _ => unreachable!(),
    }
}

fn zip(entries: &[(&str, &[u8])], symlink: bool) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().unix_permissions(0o755);
    for (path, bytes) in entries {
        zip.start_file(*path, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    if symlink {
        zip.add_symlink("release/link", "../elsewhere", options)
            .unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn index(version: &str, archive: &[u8]) -> Value {
    json!({
        "schema": 1,
        "plugins": [{
            "id":"example", "name":"Synthetic example", "license":"MIT",
            "developer":"Fixture publisher", "repo":"https://example.invalid/fixture",
            "provides":[{"format":"VST3","name":"Test"}],
            "versions":[{"version":version,"assets":{
                (platform()): {
                    "url":"test.zip", "archive":"zip", "size":archive.len(),
                    "sha256":format!("{:x}", Sha256::digest(archive)), "bundles":[BUNDLE]
                }
            }}]
        }]
    })
}

fn catalog(root: &Path, archive: &[u8], index: &Value) -> Catalog {
    let index_file = root.join("index.json");
    fs::write(root.join("test.zip"), archive).unwrap();
    fs::write(&index_file, serde_json::to_vec(index).unwrap()).unwrap();
    Catalog::load(Source::file(&index_file).unwrap(), &Cancellation::default()).unwrap()
}

#[test]
fn explicit_desktop_staging_updates_rolls_back_and_removes() {
    let root = tempfile::tempdir().unwrap();
    let store_dir = root.path().join("catalog");
    let store = Store::new(store_dir.clone());
    let module_entry = format!("{BUNDLE}/{}", module());
    let resource = format!("{BUNDLE}/Contents/Resources/preset.json");
    let archive = zip(
        &[
            (&module_entry, b"synthetic module v1"),
            (&resource, b"{}"),
            ("installer.exe", b"ignored"),
            ("release/setup.sh", b"ignored"),
        ],
        false,
    );
    let first = catalog(root.path(), &archive, &index("1.0", &archive));
    let plugin = &first.packages()[0];
    let key = &plugin.key;
    let selected = std::slice::from_ref(key);
    let cancel = Cancellation::default();

    assert_eq!(plugin.desktop_unavailable_reason(), None);
    assert!(plugin.unavailable_reason().is_some());
    assert!(matches!(
        store.plan_install(&first, selected),
        Err(Error::Unavailable)
    ));
    assert!(matches!(
        store.apply(
            store.plan_desktop_install(&first, selected).unwrap(),
            "",
            &cancel,
            |_| {}
        ),
        Err(Error::Confirmation("INSTALL"))
    ));
    assert!(store.installed().unwrap().is_empty());
    let installed = store
        .apply(
            store.plan_desktop_install(&first, selected).unwrap(),
            "INSTALL",
            &cancel,
            |_| {},
        )
        .unwrap();
    assert_eq!(installed[0].sha256, plugin.sha256().unwrap());
    assert_eq!(installed[0].license, "MIT");
    assert_eq!(installed[0].author, "Fixture publisher");
    let store = Store::new(store_dir.clone());
    let bundle = store.installed_plugin_path(key).unwrap().unwrap();
    assert_eq!(bundle.file_name().unwrap(), "Test.vst3");
    assert!(bundle.starts_with(&store_dir));
    assert_eq!(
        fs::read(bundle.join(module())).unwrap(),
        b"synthetic module v1"
    );
    let resource = bundle.join("Contents/Resources/preset.json");
    assert_eq!(fs::read(&resource).unwrap(), b"{}");
    assert_eq!(fs::read_dir(bundle.parent().unwrap()).unwrap().count(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(&resource).unwrap().permissions().mode() & 0o111,
            0
        );
        assert_eq!(
            fs::metadata(bundle.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    assert!(matches!(
        store.plan_remove(selected),
        Err(Error::Unavailable)
    ));
    assert!(store.plan_desktop_install(&first, selected).is_err());
    let stale_remove = store.plan_desktop_remove(selected).unwrap();

    let archive = zip(&[(&module_entry, b"synthetic module v2")], false);
    let mut broken = index("2.0", &archive);
    broken["plugins"][0]["versions"][0]["assets"][platform()]["sha256"] = json!("00".repeat(32));
    let broken = catalog(root.path(), &archive, &broken);
    assert!(
        store
            .apply(
                store.plan_desktop_install(&broken, selected).unwrap(),
                "INSTALL",
                &cancel,
                |_| {}
            )
            .is_err()
    );
    assert_eq!(store.installed().unwrap(), installed);
    assert_eq!(
        store.installed_plugin_path(key).unwrap().as_deref(),
        Some(bundle.as_path())
    );

    let update = catalog(root.path(), &archive, &index("2.0", &archive));
    let interrupted = Cancellation::default();
    let result = store.apply(
        store.plan_desktop_install(&update, selected).unwrap(),
        "INSTALL",
        &interrupted,
        |progress| {
            if progress.received != 0 {
                interrupted.cancel();
            }
        },
    );
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(store.installed().unwrap(), installed);
    let updated = store
        .apply(
            store.plan_desktop_install(&update, selected).unwrap(),
            "INSTALL",
            &cancel,
            |_| {},
        )
        .unwrap();
    assert_eq!(updated[0].version, "2.0");
    let replacement = store.installed_plugin_path(key).unwrap().unwrap();
    assert_eq!(
        fs::read(replacement.join(module())).unwrap(),
        b"synthetic module v2"
    );
    assert!(!bundle.exists());
    assert!(matches!(
        store.apply(stale_remove, "REMOVE", &cancel, |_| {}),
        Err(Error::Changed)
    ));
    assert!(matches!(
        store.apply(
            store.plan_desktop_remove(selected).unwrap(),
            "INSTALL",
            &cancel,
            |_| {}
        ),
        Err(Error::Confirmation("REMOVE"))
    ));
    store
        .apply(
            store.plan_desktop_remove(selected).unwrap(),
            "REMOVE",
            &cancel,
            |_| {},
        )
        .unwrap();
    assert!(store.installed().unwrap().is_empty());
    assert_eq!(store.installed_plugin_path(key).unwrap(), None);
    assert!(!replacement.exists());
}

#[test]
fn installed_providers_survive_reopening_and_modified_contents_fail_review() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path().join("store"));
    let archive = zip(
        &[
            (&format!("{BUNDLE}/{}", module()), b"fixture"),
            (&format!("{BUNDLE}/Contents/data.txt"), b"verified"),
        ],
        false,
    );
    let mut manifest = index("1.0", &archive);
    manifest["plugins"][0]["provides"] = json!([
        {"format":"VST3", "name":"Synth, Mono"},
        {"format":"VST3", "name":"Delay-1"},
        {"format":"AU", "name":"Unsupported"}
    ]);
    let catalog = catalog(root.path(), &archive, &manifest);
    let package = &catalog.packages()[0];
    assert_eq!(package.vst3_names, ["Synth, Mono", "Delay-1"]);
    let plan = store
        .plan_desktop_install(&catalog, std::slice::from_ref(&package.key))
        .unwrap();
    store
        .apply(plan, "INSTALL", &Cancellation::default(), |_| {})
        .unwrap();
    let reopened = Store::new(root.path().join("store"));
    assert_eq!(
        reopened.installed().unwrap()[0].vst3_names,
        package.vst3_names
    );
    let bundle = reopened
        .installed_plugin_path(&package.key)
        .unwrap()
        .unwrap();
    let resource = bundle.join("Contents/data.txt");
    fs::write(&resource, b"tampered").unwrap();
    assert!(reopened.installed_plugin_path(&package.key).is_err());
    fs::write(resource, b"verified").unwrap();
    assert!(
        reopened
            .installed_plugin_path(&package.key)
            .unwrap()
            .is_some()
    );
    fs::write(bundle.join("Contents/injected"), b"extra").unwrap();
    assert!(reopened.installed_plugin_path(&package.key).is_err());
    fs::remove_file(bundle.join("Contents/injected")).unwrap();
    fs::write(bundle.join(module()), b"changed").unwrap();
    assert!(reopened.installed_plugin_path(&package.key).is_err());
}

#[test]
fn unsafe_or_inconsistent_archives_leave_no_installed_bundle() {
    let root = tempfile::tempdir().unwrap();
    let store_dir = root.path().join("store");
    let store = Store::new(store_dir.clone());
    let module_entry = format!("{BUNDLE}/{}", module());
    let key = Key {
        kind: Kind::Plugin,
        id: "example".into(),
    };
    let selected = std::slice::from_ref(&key);
    let cancel = Cancellation::default();
    let archive = |extra| zip(&[(&module_entry, b"fixture"), (extra, b"extra")], false);

    let mut duplicate = zip(
        &[
            (&module_entry, b"fixture"),
            ("extra-A.txt", b"a"),
            ("extra-B.txt", b"b"),
        ],
        false,
    );
    let alternate_name = b"extra-B.txt";
    for offset in (0..=duplicate.len() - alternate_name.len()).rev() {
        if &duplicate[offset..offset + alternate_name.len()] == alternate_name {
            duplicate[offset..offset + alternate_name.len()].copy_from_slice(b"extra-A.txt");
        }
    }

    for (case, bytes) in [
        ("exact duplicate paths", duplicate),
        ("multiple bundles", archive("Other.vst3/Contents/module")),
        (
            "case collision",
            archive("release/Test.vst3/contents/Readme"),
        ),
        (
            "file conflicts with a directory",
            archive("release/Test.vst3/Contents"),
        ),
        (
            "nested bundle",
            archive("release/Test.vst3/Other.vst3/Contents/module"),
        ),
        ("traversal", archive("../escaped")),
        (
            "symlink outside declared bundle",
            zip(&[(&module_entry, b"fixture")], true),
        ),
        ("module empty", zip(&[(&module_entry, b"")], false)),
        (
            "module missing",
            zip(
                &[("release/Test.vst3/Contents/wrong-platform/Test", b"fixture")],
                false,
            ),
        ),
    ] {
        let catalog = catalog(root.path(), &bytes, &index("1.0", &bytes));
        let plan = store.plan_desktop_install(&catalog, selected).unwrap();
        assert!(
            store.apply(plan, "INSTALL", &cancel, |_| {}).is_err(),
            "{case}"
        );
        assert!(store.installed().unwrap().is_empty(), "{case}");
        assert!(!root.path().join("escaped").exists(), "{case}");
        assert!(
            fs::read_dir(&store_dir)
                .unwrap()
                .all(|entry| entry.unwrap().file_name() == ".lock"),
            "{case}"
        );
    }
}

#[test]
fn unsupported_plugin_manifests_are_reference_only() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path().join("store"));
    let archive = zip(&[(&format!("{BUNDLE}/{}", module()), b"fixture")], false);
    let fixture = index("1.0", &archive);
    for (field, value) in [
        ("archive", json!("msi")),
        ("inner", json!("nested.zip")),
        ("bundles", json!([])),
        ("bundles", json!([BUNDLE, "Other.vst3"])),
        ("bundles", json!(["../Test.vst3"])),
        ("size", json!(64 * 1024 * 1024 + 1)),
    ] {
        let mut invalid = fixture.clone();
        invalid["plugins"][0]["versions"][0]["assets"][platform()][field] = value;
        let catalog = catalog(root.path(), &archive, &invalid);
        let package = &catalog.packages()[0];
        assert!(package.desktop_unavailable_reason().is_some(), "{field}");
        assert!(
            store
                .plan_desktop_install(&catalog, std::slice::from_ref(&package.key))
                .is_err(),
            "{field}"
        );
    }

    let mut wrong_platform = fixture.clone();
    wrong_platform["plugins"][0]["versions"][0]["assets"] =
        json!({"other-platform": fixture["plugins"][0]["versions"][0]["assets"][platform()]});
    let mut missing_platform = fixture.clone();
    missing_platform["plugins"][0]["versions"][0]
        .as_object_mut()
        .unwrap()
        .remove("assets");
    let mut other_format = fixture.clone();
    other_format["plugins"][0]["provides"][0]["format"] = json!("AU");

    for invalid in [wrong_platform, missing_platform, other_format] {
        let catalog = catalog(root.path(), &archive, &invalid);
        let package = &catalog.packages()[0];
        assert!(package.desktop_unavailable_reason().is_some());
        assert!(
            store
                .plan_desktop_install(&catalog, std::slice::from_ref(&package.key))
                .is_err()
        );
    }
}
