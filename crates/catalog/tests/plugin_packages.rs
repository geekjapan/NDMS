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
        ("url", json!("test.tar.bz2")),
        ("inner", json!("nested.exe")),
        ("inner", json!("nested.tar.bz2")),
        ("inner", json!("../nested.zip")),
        ("inner", json!(["nested.zip"])),
        ("bundles", json!([])),
        ("bundles", json!([BUNDLE, 1])),
        ("bundles", json!([BUNDLE, "other/test.vst3"])),
        (
            "bundles",
            json!([BUNDLE, format!("{BUNDLE}/Contents/Other.vst3")]),
        ),
        ("bundles", json!(["../Test.vst3"])),
        ("size", json!(64 * 1024 * 1024 + 1)),
    ] {
        let mut invalid = fixture.clone();
        let asset = &mut invalid["plugins"][0]["versions"][0]["assets"][platform()];
        if field == "url" {
            asset.as_object_mut().unwrap().remove("archive");
        }
        asset[field] = value;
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

const SECOND: &str = "release/Second.vst3";

fn tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (path, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        tar.append_data(&mut header, path, *bytes).unwrap();
    }
    tar.into_inner().unwrap()
}

fn gz(bytes: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

fn xz(bytes: &[u8]) -> Vec<u8> {
    let options = lzma_rust2::XzOptions::with_preset(1);
    let mut out = lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

fn zst(bytes: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(bytes, ruzstd::encoding::CompressionLevel::Fastest)
}

fn deb(data: &str, bytes: &[u8]) -> Vec<u8> {
    let mut out = b"!<arch>\n".to_vec();
    for (name, bytes) in [
        ("debian-binary", &b"2.0\n"[..]),
        ("control.tar.gz", b"odd"),
        (data, bytes),
    ] {
        out.extend(
            format!(
                "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                0,
                0,
                0,
                100644,
                bytes.len()
            )
            .bytes(),
        );
        out.extend(bytes);
        out.resize(out.len().next_multiple_of(2), b'\n');
    }
    out
}

fn two_bundles() -> [(String, &'static [u8]); 4] {
    let second = module().replace("Test", "Second");
    [
        (format!("{BUNDLE}/{}", module()), b"first module"),
        (format!("{SECOND}/{second}"), b"second module"),
        (format!("{SECOND}/Contents/Resources/ゲイン.json"), b"{}"),
        ("release/README.txt".into(), b"ignored"),
    ]
}

fn install(
    root: &Path,
    name: &str,
    bytes: &[u8],
    edit: impl FnOnce(&mut Value),
) -> (Store, Key, Result<Vec<ndms_catalog::Installed>, Error>) {
    fs::create_dir_all(root).unwrap();
    let mut index = index("1.0", bytes);
    let asset = &mut index["plugins"][0]["versions"][0]["assets"][platform()];
    asset.as_object_mut().unwrap().remove("archive");
    asset["url"] = json!(name);
    asset["bundles"] = json!([BUNDLE, SECOND]);
    edit(asset);
    fs::write(root.join(name), bytes).unwrap();
    fs::write(root.join("index.json"), index.to_string()).unwrap();
    let source = Source::file(&root.join("index.json")).unwrap();
    let catalog = Catalog::load(source, &Cancellation::default()).unwrap();
    let store = Store::new(root.join("store"));
    let key = catalog.packages()[0].key.clone();
    let result = store
        .plan_desktop_install(&catalog, std::slice::from_ref(&key))
        .and_then(|plan| store.apply(plan, "INSTALL", &Cancellation::default(), |_| {}));
    (store, key, result)
}

#[test]
fn f1687_every_registry_archive_installs_its_declared_bundles() {
    let root = tempfile::tempdir().unwrap();
    let files = two_bundles();
    let files: Vec<_> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), *bytes))
        .collect();
    let dotted: Vec<_> = files.iter().map(|(path, _)| format!("./{path}")).collect();
    let dotted: Vec<_> = dotted
        .iter()
        .map(String::as_str)
        .zip(files.iter().map(|f| f.1))
        .collect();
    let windows: Vec<_> = files
        .iter()
        .map(|(path, _)| path.replace('/', "\\"))
        .collect();
    let windows: Vec<_> = windows
        .iter()
        .map(String::as_str)
        .zip(files.iter().map(|f| f.1))
        .collect();
    let plain = tar(&files);
    let nested = |name: &str, bytes: &[u8]| {
        zip(
            &[
                ("Read me.txt", b"ignored"),
                (name, bytes),
                ("Other.vst3.zip", b"ignored"),
            ],
            false,
        )
    };
    for (name, inner, bytes) in [
        ("a.zip", None, zip(&files, false)),
        ("a.zip", None, zip(&windows, false)),
        ("a.tar", None, plain.clone()),
        ("a.tar.gz", None, gz(&plain)),
        ("a.tgz", None, gz(&tar(&dotted))),
        ("a.tar.xz", None, xz(&plain)),
        ("a.txz", None, xz(&plain)),
        ("a.deb", None, deb("data.tar.gz", &gz(&tar(&dotted)))),
        ("a.deb", None, deb("data.tar.xz/", &xz(&tar(&dotted)))),
        ("a.deb", None, deb("data.tar.zst", &zst(&tar(&dotted)))),
        (
            "a.zip",
            Some("linux/in.zip"),
            nested("linux/in.zip", &zip(&files, false)),
        ),
        ("a.zip", Some("in.tar.xz"), nested("in.tar.xz", &xz(&plain))),
        (
            "a.tar.gz",
            Some("in.deb"),
            gz(&tar(&[("in.deb", &deb("data.tar", &plain))])),
        ),
    ] {
        let case = format!("{name} {inner:?}");
        let dir = tempfile::tempdir_in(root.path()).unwrap();
        let (store, key, installed) = install(dir.path(), name, &bytes, |asset| {
            if let Some(inner) = inner {
                asset["inner"] = json!(inner);
            }
        });
        let installed = installed.unwrap_or_else(|error| panic!("{case}: {error}"));
        assert_eq!(
            installed[0].plugin_bundles().collect::<Vec<_>>(),
            ["Test.vst3", "Second.vst3"],
            "{case}"
        );
        for (path, bytes) in &files[..3] {
            let path = path.strip_prefix("release/").unwrap();
            let (bundle, file) = path.split_once('/').unwrap();
            let bundle = store
                .installed_plugin_bundle(&key, bundle)
                .unwrap()
                .unwrap();
            assert_eq!(
                fs::read(bundle.join(file)).unwrap(),
                *bytes,
                "{case} {path}"
            );
        }
        let folder = store.installed_plugin_path(&key).unwrap().unwrap();
        assert_eq!(
            fs::read_dir(folder.parent().unwrap()).unwrap().count(),
            2,
            "{case}"
        );
        assert_eq!(
            store.installed_plugin_bundle(&key, "Other.vst3").unwrap(),
            None
        );
        let second = store
            .installed_plugin_bundle(&key, "Second.vst3")
            .unwrap()
            .unwrap();
        fs::write(second.join("Contents/added"), b"changed").unwrap();
        assert!(
            store.installed_plugin_bundle(&key, "Second.vst3").is_err(),
            "{case}"
        );
        assert!(store.installed_plugin_path(&key).is_ok(), "{case}");
    }
}

#[test]
fn f1687_unsafe_or_incomplete_archives_install_nothing() {
    let root = tempfile::tempdir().unwrap();
    let files = two_bundles();
    let files: Vec<_> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), *bytes))
        .collect();
    let with = |change: &dyn Fn(&mut tar::Builder<Vec<u8>>)| {
        let mut out = tar::Builder::new(Vec::new());
        for (path, bytes) in &files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            out.append_data(&mut header, path, *bytes).unwrap();
        }
        change(&mut out);
        out.into_inner().unwrap()
    };
    let raw = |path: &str, kind: tar::EntryType, size: u64| {
        let mut header = tar::Header::new_gnu();
        header.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_entry_type(kind);
        header.set_link_name("/etc").unwrap();
        header.set_size(size);
        header.set_cksum();
        header
    };
    let entry = |path: &str, kind| {
        with(&|out| out.append(&raw(path, kind, 0), &b""[..]).map(drop).unwrap())
    };
    use tar::EntryType::{Char, Link, Regular, Symlink};
    let one_bundle = tar(&files[..1]);
    let cut = gz(&tar(&files));
    for (case, reason, name, inner, bytes) in [
        (
            "traversal",
            "unsafe path",
            "a.tar",
            None,
            entry("../escaped", Regular),
        ),
        (
            "absolute path",
            "unsafe path",
            "a.tar",
            None,
            entry("/escaped", Regular),
        ),
        (
            "repeated path",
            "exactly the declared",
            "a.tar",
            None,
            entry(BUNDLE, Regular),
        ),
        (
            "case collision",
            "case-colliding",
            "a.tar",
            None,
            entry("release/readme.TXT", Regular),
        ),
        (
            "symlink",
            "Links and special",
            "a.tar",
            None,
            entry("release/link", Symlink),
        ),
        (
            "hard link",
            "Links and special",
            "a.tar",
            None,
            entry("release/link", Link),
        ),
        (
            "device",
            "Links and special",
            "a.tar",
            None,
            entry("release/null", Char),
        ),
        (
            "undeclared bundle",
            "exactly the declared",
            "a.tar",
            None,
            entry("Third.vst3/module", Regular),
        ),
        (
            "expanded size",
            "size limit",
            "a.tar",
            None,
            with(&|out| {
                out.append(&raw("huge", Regular, 1 << 40), &b""[..])
                    .unwrap();
            }),
        ),
        ("missing bundle", "no module", "a.tar", None, one_bundle),
        (
            "truncated",
            "deflate",
            "a.tar.gz",
            None,
            cut[..cut.len() / 2].to_vec(),
        ),
        (
            "not a package",
            "fill whole buffer",
            "a.deb",
            None,
            b"!<arch>\n".to_vec(),
        ),
        ("damaged package", "damaged", "a.deb", None, tar(&files)),
        ("bzip2 data", "bzip2", "a.tar", None, b"BZh91AY&SY".to_vec()),
        (
            "missing nested archive",
            "no such nested",
            "a.zip",
            Some("in.tar"),
            zip(&files, false),
        ),
        (
            "nested traversal",
            "unsafe path",
            "a.zip",
            Some("in.tar"),
            zip(&[("in.tar", &entry("../escaped", Regular))], false),
        ),
        (
            "outer traversal",
            "unsafe path",
            "a.zip",
            Some("in.tar"),
            zip(&[("in.tar", &tar(&files)), ("../escaped", b"")], false),
        ),
    ] {
        let dir = tempfile::tempdir_in(root.path()).unwrap();
        let (store, key, result) = install(dir.path(), name, &bytes, |asset| {
            if let Some(inner) = inner {
                asset["inner"] = json!(inner);
            }
        });
        let error = result.unwrap_err().to_string();
        assert!(error.contains(reason), "{case}: {error}");
        assert!(store.installed().unwrap().is_empty(), "{case}");
        assert_eq!(store.installed_plugin_path(&key).unwrap(), None, "{case}");
        let left: Vec<_> = fs::read_dir(dir.path().join("store"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, [".lock"], "{case}");
        assert!(!dir.path().join("escaped").exists(), "{case}");
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn f1687_macos_archives_are_reference_only_on_other_systems() {
    let root = tempfile::tempdir().unwrap();
    for (name, inner) in [
        ("a.dmg", None),
        ("a.pkg", None),
        ("a.zip", Some("in.dmg")),
        ("a.zip", Some("in.pkg")),
    ] {
        let dir = root.path().join(format!("{name}{inner:?}"));
        let (_, _, result) = install(&dir, name, b"unused", |asset| {
            if let Some(inner) = inner {
                asset["inner"] = json!(inner);
            }
        });
        assert!(result.is_err(), "{name} {inner:?}");
        assert!(!dir.join("store/installed.json").exists());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn f1687_disk_images_and_installers_install_without_running() {
    use std::process::Command;
    let root = tempfile::tempdir().unwrap();
    let payload = root.path().join("payload");
    for (path, bytes) in two_bundles() {
        let path = payload.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    std::os::unix::fs::symlink("/Library", payload.join("Install here")).unwrap();
    let scripts = root.path().join("scripts");
    let ran = root.path().join("ran");
    fs::create_dir(&scripts).unwrap();
    let script = scripts.join("postinstall");
    fs::write(&script, format!("#!/bin/sh\ntouch '{}'\n", ran.display())).unwrap();
    let executable = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&script, executable).unwrap();
    let run = |command: &mut Command| assert!(command.status().unwrap().success());
    let image = root.path().join("a.dmg");
    run(Command::new("hdiutil")
        .args(["create", "-quiet", "-fs", "HFS+", "-srcfolder"])
        .args([&payload, &image]));
    let package = root.path().join("a.pkg");
    run(Command::new("pkgbuild")
        .args([
            "--quiet",
            "--identifier",
            "invalid.example.fixture",
            "--root",
        ])
        .arg(&payload)
        .arg("--scripts")
        .args([&scripts, &package]));
    let (image, package) = (fs::read(image).unwrap(), fs::read(package).unwrap());
    let in_package = |asset: &mut Value| {
        asset["bundles"] = json!([format!("Payload/{BUNDLE}"), format!("Payload/{SECOND}")]);
    };
    for (name, bytes, inner) in [
        ("a.dmg", image.clone(), None),
        ("a.pkg", package.clone(), None),
        ("a.zip", zip(&[("in.dmg", &image)], false), Some("in.dmg")),
        ("a.zip", zip(&[("in.pkg", &package)], false), Some("in.pkg")),
    ] {
        let dir = root.path().join(format!("{name}{inner:?}"));
        let (store, key, result) = install(&dir, name, &bytes, |asset| {
            if name == "a.pkg" || inner == Some("in.pkg") {
                in_package(asset);
            }
            if let Some(inner) = inner {
                asset["inner"] = json!(inner);
            }
        });
        let installed = result.unwrap_or_else(|error| panic!("{name} {inner:?}: {error}"));
        assert_eq!(installed[0].plugin_bundles().count(), 2, "{name} {inner:?}");
        let second = store
            .installed_plugin_bundle(&key, "Second.vst3")
            .unwrap()
            .unwrap();
        let module = second.join(module().replace("Test", "Second"));
        assert_eq!(fs::read(module).unwrap(), b"second module");
        assert!(!ran.exists(), "installer scripts must not run");
    }
}
