// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Cursor, Write},
    net::TcpListener,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use ndms_catalog::{Cancellation, Catalog, Error, Key, Kind, Source, Store};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        archive
            .start_file(
                *name,
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .unwrap();
        archive.write_all(data).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

fn skill(version: &str, additional: Option<(&str, &[u8])>) -> Vec<u8> {
    let text = format!(
        "---\nname: gain-staging\nkind: workflow\nversion: {version}\nlicense: CC-BY-4.0\n---\n\nRelease {version}"
    );
    let mut entries = vec![
        ("SKILL.md", text.as_bytes()),
        ("references/data.json", b"{\"answer\":42}"),
    ];
    entries.extend(additional);
    zip(&entries)
}

fn wav(sample: i16) -> Vec<u8> {
    let mut data = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data\x02\0\0\0".to_vec();
    data.extend(sample.to_le_bytes());
    data
}

fn make_index(version: &str, skill: &[u8], sample: &[u8]) -> Value {
    let sha = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
    json!({
        "schema": 1,
        "plugins": [{
            "id": "test-instrument", "name": "Test instrument", "developer": "Catalog Test",
            "description": "Fixture", "license": "MIT", "repo": "https://example.invalid/plugin",
            "kind": "instrument", "provides": [{"format":"VST3", "name":"Test instrument"}],
            "versions": [{"version": "1.0", "assets": {
                "macos-arm64": {"url": "fixture-arm.zip", "sha256": "00".repeat(32), "size": 7, "archive": "zip", "bundles": ["test.vst3"]},
                "macos-universal": {"url": "fixture-universal.zip", "sha256": "00".repeat(32), "size": 6},
                "linux-x64": {"url": "fixture-linux.zip", "sha256": "00".repeat(32), "size": 5}
            }}]
        }, {"id": "../invalid", "name": "Invalid"}],
        "packs": [{
            "id": "kit", "name": "試験ドラム", "author": "Catalog Test",
            "license": "CC0-1.0", "source": "synthetic", "kind": "one-shots",
            "description": "Synthetic kit", "tags": ["ＰＣＭ"], "attribution": "Generated for testing",
            "versions": [{"version": version, "asset": {
                "url": "kit.zip", "sha256": sha(sample), "size": sample.len(),
                "archive": "zip", "files": 1, "root": "kit-folder", "unpackedSize": 64, "formats": ["wav"]
            }}]
        }],
        "themes": [{
            "id": "local-theme", "name": "Local theme", "author": "Catalog Test",
            "license": "MIT", "source": "synthetic", "kind": "dark", "version": version,
            "theme": {"formatVersion": 1, "id":"local-theme", "name":"Local theme", "kind":"dark", "colors":{"BgApp": "#112233"}}
        }],
        "skills": [{
            "id": "gain-staging", "kind": "workflow", "version": version,
            "title": "Gain staging", "summary": "Synthetic skill", "author": "Catalog Test",
            "license": "CC-BY-4.0", "url": "gain.zip", "size": skill.len(), "sha256": sha(skill),
            "targets": {}, "requires": {"plugins":[], "packs":[]}
        }]
    })
}

fn local(write_to: &Path, version: &str, add: Option<(&str, &[u8])>) -> Value {
    let skill = skill(version, add);
    let sample = zip(&[
        (
            "kit-folder/打音.wav",
            &wav(if version == "2.0" { 0 } else { 100 }),
        ),
        ("kit-folder/README.txt", b"generated"),
        ("kit-folder/setup.sh", b"untrusted executable content"),
    ]);
    fs::write(write_to.join("gain.zip"), &skill).unwrap();
    fs::write(write_to.join("kit.zip"), &sample).unwrap();
    make_index(version, &skill, &sample)
}

fn catalog(folder: &Path, index: &Value) -> Catalog {
    let path = folder.join("index.json");
    fs::write(&path, serde_json::to_vec(index).unwrap()).unwrap();
    Catalog::load(Source::file(&path).unwrap(), &Cancellation::default()).unwrap()
}

fn keys() -> Vec<Key> {
    [
        (Kind::SamplePack, "kit"),
        (Kind::Skill, "gain-staging"),
        (Kind::Theme, "local-theme"),
    ]
    .into_iter()
    .map(|(kind, id)| Key {
        kind,
        id: id.into(),
    })
    .collect()
}

#[test]
fn desktop_packs_use_only_an_explicit_default_and_keep_existing_content() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let state = base.join("catalog");
    let home = base.join("Samples");
    let downloads = home.join("Downloaded");
    let existing = downloads.join("試験ドラム");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("own.wav"), wav(123)).unwrap();
    fs::write(downloads.join("試験ドラム (2)"), b"other").unwrap();
    let mut store = Store::new(state.clone());
    store.set_sample_folder(Some(&home));
    let selected = &keys()[..1];
    let cancel = Cancellation::default();
    let catalog1 = catalog(&base, &local(&base, "1.0", None));
    let plan = store.plan_desktop_install(&catalog1, selected).unwrap();
    let expected = downloads.join("試験ドラム (3)");
    assert!(!expected.exists());
    let items = store.apply(plan, "INSTALL", &cancel, |_| {}).unwrap();
    assert_eq!(store.data_path(&items[0]), expected);
    assert_eq!(fs::read(expected.join("打音.wav")).unwrap(), wav(100));
    assert_eq!(fs::read(expected.join(".nota-pack")).unwrap(), b"kit");
    assert!(!expected.join("setup.sh").exists());
    assert_eq!(Store::new(state.clone()).installed().unwrap(), items);
    assert!(store.plan_desktop_install(&catalog1, selected).is_err());
    assert!(store.plan_remove(selected).is_err());
    let next = catalog(&base, &local(&base, "2.0", None));
    let update = store.plan_desktop_install(&next, selected).unwrap();
    let other = base.join("Other");
    fs::create_dir(&other).unwrap();
    store.set_sample_folder(Some(&other));
    assert!(store.apply(update, "INSTALL", &cancel, |_| {}).is_err());
    assert!(store.plan_desktop_install(&next, selected).is_err());
    assert!(store.plan_desktop_remove(selected).is_err());
    assert!(!other.join("Downloaded").exists());

    store.set_sample_folder(Some(&home));
    let update = store.plan_desktop_install(&next, selected).unwrap();
    let offline = base.join("offline");
    fs::rename(&home, &offline).unwrap();
    assert!(store.apply(update, "INSTALL", &cancel, |_| {}).is_err());
    assert_eq!(store.installed().unwrap(), items);
    assert!(!home.exists());
    fs::rename(&offline, &home).unwrap();
    let update = store.plan_desktop_install(&next, selected).unwrap();
    let updated = store.apply(update, "INSTALL", &cancel, |_| {}).unwrap();
    assert_eq!(store.data_path(&updated[0]), expected);
    assert_eq!(fs::read(expected.join("打音.wav")).unwrap(), wav(0));

    let remove = store.plan_desktop_remove(selected).unwrap();
    fs::write(expected.join("打音.wav"), wav(2)).unwrap();
    assert!(store.apply(remove, "REMOVE", &cancel, |_| {}).is_err());
    assert_eq!(fs::read(expected.join("打音.wav")).unwrap(), wav(2));
    fs::write(expected.join("打音.wav"), wav(0)).unwrap();
    let remove = store.plan_desktop_remove(selected).unwrap();
    fs::write(expected.join("extra.wav"), wav(3)).unwrap();
    assert!(store.apply(remove, "REMOVE", &cancel, |_| {}).is_err());
    assert_eq!(fs::read(expected.join("extra.wav")).unwrap(), wav(3));
    assert_eq!(store.installed().unwrap(), updated);
    fs::remove_file(expected.join("extra.wav")).unwrap();
    let remove = store.plan_desktop_remove(selected).unwrap();
    assert!(
        store
            .apply(remove, "REMOVE", &cancel, |_| {})
            .unwrap()
            .is_empty()
    );
    assert!(!expected.exists());
    let mut retired = fs::read_dir(&downloads)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".ndms-retired-")
        })
        .map(|entry| fs::read(entry.path().join("打音.wav")).unwrap())
        .collect::<Vec<_>>();
    retired.sort();
    assert_eq!(retired, vec![wav(0), wav(100)]);
    assert_eq!(fs::read(existing.join("own.wav")).unwrap(), wav(123));
    assert_eq!(
        fs::read(downloads.join("試験ドラム (2)")).unwrap(),
        b"other"
    );
}

#[test]
fn desktop_pack_keeps_a_missing_pack_path_reserved() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let home = base.join("Samples");
    fs::create_dir(&home).unwrap();
    let mut store = Store::new(base.join("catalog"));
    store.set_sample_folder(Some(&home));
    let mut index = local(&base, "1.0", None);
    let mut key = keys().remove(0);
    let cancel = Cancellation::default();
    let plan = store
        .plan_desktop_install(&catalog(&base, &index), std::slice::from_ref(&key))
        .unwrap();
    let items = store.apply(plan, "INSTALL", &cancel, |_| {}).unwrap();
    let original = store.data_path(&items[0]);
    let outside = base.join("Temporarily away");
    fs::rename(&original, &outside).unwrap();
    index["packs"][0]["id"] = json!("kit2");
    key.id = "kit2".into();
    let plan = store
        .plan_desktop_install(&catalog(&base, &index), &[key])
        .unwrap();
    let items = store.apply(plan, "INSTALL", &cancel, |_| {}).unwrap();
    assert_eq!(store.installed().unwrap(), items);
    assert!(!original.exists());
    fs::rename(outside, &original).unwrap();
    assert_eq!(fs::read(original.join(".nota-pack")).unwrap(), b"kit");
    assert_eq!(
        fs::read(store.data_path(&items[1]).join(".nota-pack")).unwrap(),
        b"kit2"
    );
}

#[test]
fn desktop_pack_reserved_names_do_not_invalidate_receipts() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let home = base.join("Samples");
    fs::create_dir(&home).unwrap();
    let mut store = Store::new(base.join("catalog"));
    store.set_sample_folder(Some(&home));
    let mut index = local(&base, "1.0", None);
    index["packs"][0]["id"] = json!("aux");
    index["packs"][0]["name"] = json!("NUL");
    let mut key = keys().remove(0);
    key.id = "aux".into();
    let plan = store
        .plan_desktop_install(&catalog(&base, &index), &[key])
        .unwrap();
    let items = store
        .apply(plan, "INSTALL", &Cancellation::default(), |_| {})
        .unwrap();
    assert_eq!(store.installed().unwrap(), items);
    assert_eq!(
        fs::read(store.data_path(&items[0]).join(".nota-pack")).unwrap(),
        b"aux"
    );
}

#[test]
fn desktop_pack_review_protects_late_collisions_and_legacy_installs() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let state = base.join("catalog");
    let home = base.join("Samples");
    let downloads = home.join("Downloaded");
    fs::create_dir(&home).unwrap();
    let mut store = Store::new(state.clone());
    store.set_sample_folder(Some(&home));
    let selected = &keys()[..1];
    let catalog1 = catalog(&base, &local(&base, "1.0", None));
    let cancel = Cancellation::default();
    let review = store.plan_desktop_install(&catalog1, selected).unwrap();
    assert!(!downloads.exists());
    let colliding = downloads.join("試験ドラム");
    fs::create_dir_all(&colliding).unwrap();
    assert!(store.apply(review, "INSTALL", &cancel, |_| {}).is_err());
    assert_eq!(fs::read_dir(&colliding).unwrap().count(), 0);
    assert!(store.installed().unwrap().is_empty());
    let old = Store::new(state.clone());
    let plan = old.plan_desktop_install(&catalog1, selected).unwrap();
    let legacy = old.apply(plan, "INSTALL", &cancel, |_| {}).unwrap();
    assert!(store.data_path(&legacy[0]).starts_with(&state));
    assert_eq!(store.installed().unwrap(), legacy);
    let next = catalog(&base, &local(&base, "2.0", None));
    let update = store.plan_desktop_install(&next, selected).unwrap();
    let items = store.apply(update, "INSTALL", &cancel, |_| {}).unwrap();
    assert!(store.data_path(&items[0]).starts_with(&state));
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 1);
}

#[test]
fn desktop_pack_batch_rolls_back_on_cancel_and_preserves_a_late_destination() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let home = base.join("Samples");
    let downloads = home.join("Downloaded");
    fs::create_dir_all(&downloads).unwrap();
    let mut store = Store::new(base.join("catalog"));
    store.set_sample_folder(Some(&home));
    let mut index = local(&base, "1.0", None);
    let mut second = index["packs"][0].clone();
    second["id"] = json!("kit2");
    index["packs"].as_array_mut().unwrap().push(second);
    let catalog1 = catalog(&base, &index);
    let picks = [
        keys()[0].clone(),
        Key {
            kind: Kind::SamplePack,
            id: "kit2".to_owned(),
        },
    ];
    let first = downloads.join("試験ドラム");
    let second = downloads.join("試験ドラム (2)");
    let plan = store.plan_desktop_install(&catalog1, &picks).unwrap();
    assert_eq!(plan.sample_path(&picks[0]), Some(first.as_path()));
    assert_eq!(plan.sample_path(&picks[1]), Some(second.as_path()));
    let cancel = Cancellation::default();
    assert!(matches!(
        store.apply(plan, "INSTALL", &cancel, |status| {
            if status.position == 2 {
                cancel.cancel();
            }
        }),
        Err(Error::Cancelled)
    ));
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 0);
    let plan = store.plan_desktop_install(&catalog1, &picks).unwrap();
    fs::create_dir(&second).unwrap();
    fs::write(second.join("keep.txt"), b"retained").unwrap();
    assert!(
        store
            .apply(plan, "INSTALL", &Cancellation::default(), |_| {})
            .is_err()
    );
    assert!(!first.exists());
    assert_eq!(fs::read(second.join("keep.txt")).unwrap(), b"retained");
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 1);
    assert!(store.installed().unwrap().is_empty());
    fs::write(second.join(".nota-pack"), b"kit\n").unwrap();
    assert!(store.plan_desktop_install(&catalog1, &picks[..1]).is_err());
    assert_eq!(fs::read(second.join("keep.txt")).unwrap(), b"retained");
}

#[cfg(unix)]
#[test]
fn desktop_pack_does_not_follow_a_replaced_downloads_directory() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let home = base.join("Samples");
    let other = base.join("Other");
    let downloads = home.join("Downloaded");
    fs::create_dir_all(&downloads).unwrap();
    fs::create_dir(&other).unwrap();
    let mut store = Store::new(base.join("catalog"));
    store.set_sample_folder(Some(&home));
    let catalog1 = catalog(&base, &local(&base, "1.0", None));
    let plan = store.plan_desktop_install(&catalog1, &keys()[..1]).unwrap();
    #[cfg(target_os = "linux")]
    {
        let moved = home.join("moved");
        let mut replaced = false;
        let result = store.apply(plan, "INSTALL", &Cancellation::default(), |_| {
            if !replaced {
                fs::rename(&downloads, &moved).unwrap();
                std::os::unix::fs::symlink(&other, &downloads).unwrap();
                replaced = true;
            }
        });
        assert!(replaced && result.is_err());
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&moved).unwrap().count(), 0);
        fs::remove_file(&downloads).unwrap();
        fs::rename(&moved, &downloads).unwrap();
    }
    #[cfg(target_os = "linux")]
    let plan = store.plan_desktop_install(&catalog1, &keys()[..1]).unwrap();
    fs::rename(&downloads, home.join("old")).unwrap();
    std::os::unix::fs::symlink(&other, &downloads).unwrap();
    assert!(
        store
            .apply(plan, "INSTALL", &Cancellation::default(), |_| {})
            .is_err()
    );
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
    assert!(store.installed().unwrap().is_empty());
}

#[test]
fn sample_revisions_reopen_without_guessing_update_order() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("catalog");
    let store = Store::new(state.clone());
    let mut index = local(dir.path(), "1.0", None);
    let sample = &keys()[..1];
    index["packs"][0]["versions"][0]["version"] = json!("4ac9d89");
    let original = catalog(dir.path(), &index);
    let pick = store.plan_install(&original, sample).unwrap();
    store
        .apply(pick, "INSTALL", &Cancellation::default(), |_| {})
        .unwrap();
    let reopened = Store::new(state);
    assert_eq!(reopened.installed().unwrap()[0].version, "4ac9d89");
    for version in ["f123abc", "2345678", "2.0.0"] {
        index["packs"][0]["versions"][0]["version"] = json!(version);
        let next = catalog(dir.path(), &index);
        let pack = next.search("", Some(Kind::SamplePack)).next().unwrap();
        assert!(!pack.is_newer_than("4ac9d89", ""));
        let mut prior = reopened.installed().unwrap().remove(0);
        prior.version = "1234567".into();
        assert_eq!(next.can_update(pack, &prior), version == "2345678");
        prior.catalog_source = Source::nota(Kind::SamplePack).description();
        assert!(!next.can_update(pack, &prior));
        assert!(reopened.plan_install(&next, sample).is_err());
    }
    let numeric = Store::new(dir.path().join("numeric"));
    index["packs"][0]["versions"][0]["version"] = json!("1234567");
    let old = catalog(dir.path(), &index);
    numeric
        .apply(
            numeric.plan_install(&old, sample).unwrap(),
            "INSTALL",
            &Cancellation::default(),
            |_| {},
        )
        .unwrap();
    index["packs"][0]["versions"][0]["version"] = json!("1234568");
    assert!(
        numeric
            .plan_install(&catalog(dir.path(), &index), sample)
            .is_ok()
    );
    index["packs"][0]["versions"][0]["version"] = json!("zzzzzzz");
    index["plugins"][0]["versions"][0]["version"] = json!("1.2.3.4444");
    index["skills"][0]["version"] = json!("4ac9d89");
    assert_eq!(catalog(dir.path(), &index).packages().len(), 1);
}

#[test]
fn local_batch_rolls_back_and_reopens_with_bundled_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("catalog");
    let store = Store::new(state.clone());
    let settings = dir.path().join("settings.json");
    fs::write(&settings, b"existing preferences").unwrap();
    let chosen = keys();
    let default = Cancellation::default();
    let builtin = Some(("1.0.0", "Built-in text"));
    let index = local(dir.path(), "2.0", None);
    let first = catalog(dir.path(), &index);
    assert_eq!(first.skipped(), 1);
    assert_eq!(first.search("試験 pCm", None).count(), 1);
    assert_eq!(first.search("fixture", Some(Kind::Plugin)).count(), 1);
    let plugin = first
        .packages()
        .iter()
        .find(|p| p.key.kind == Kind::Plugin)
        .unwrap();
    assert!(plugin.unavailable_reason().is_some());
    let plugin_size = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some(7),
        ("macos", "x86_64") => Some(6),
        ("linux", "x86_64") => Some(5),
        _ => None,
    };
    assert_eq!(plugin.size(), plugin_size);
    assert!(matches!(
        store.apply(
            store.plan_install(&first, &chosen).unwrap(),
            "",
            &default,
            |_| {}
        ),
        Err(Error::Confirmation("INSTALL"))
    ));
    assert!(store.installed().unwrap().is_empty());
    let installed = store
        .apply(
            store.plan_install(&first, &chosen).unwrap(),
            "INSTALL",
            &default,
            |_| {},
        )
        .unwrap();
    assert_eq!(installed.len(), 3);
    let old = fs::read(state.join("installed.json")).unwrap();
    assert_eq!(Store::new(state.clone()).installed().unwrap(), installed);
    assert!(
        store
            .skill_text("gain-staging", builtin)
            .unwrap()
            .unwrap()
            .contains("Release 2.0")
    );
    assert!(
        store
            .theme_text("local-theme")
            .unwrap()
            .unwrap()
            .contains("#112233")
    );
    let sample = installed
        .iter()
        .find(|p| p.key.kind == Kind::SamplePack)
        .unwrap();
    assert_eq!(
        fs::read(store.data_path(sample).join("打音.wav")).unwrap(),
        wav(0)
    );
    assert!(!store.data_path(sample).join("setup.sh").exists());
    assert_eq!(sample.attribution, "Generated for testing");
    assert_eq!(sample.license, "CC0-1.0");
    assert_eq!(
        sample.asset_source,
        dir.path()
            .join("kit.zip")
            .canonicalize()
            .unwrap()
            .display()
            .to_string()
    );
    assert_eq!(
        sample.catalog_sha256,
        format!("{:x}", Sha256::digest(serde_json::to_vec(&index).unwrap()))
    );

    let broken = local(dir.path(), "3.0", Some(("../escape.txt", b"bad")));
    let plan = store
        .plan_install(&catalog(dir.path(), &broken), &chosen)
        .unwrap();
    assert!(matches!(
        store.apply(plan, "INSTALL", &default, |_| {}),
        Err(Error::Invalid("Archive contains an unsafe path"))
    ));
    assert!(!dir.path().join("escape.txt").exists());
    assert_eq!(fs::read(state.join("installed.json")).unwrap(), old);

    let mut broken = local(dir.path(), "3.0", None);
    broken["skills"][0]["sha256"] = json!("f0".repeat(32));
    let plan = store
        .plan_install(&catalog(dir.path(), &broken), &chosen)
        .unwrap();
    assert!(matches!(
        store.apply(plan, "INSTALL", &default, |_| {}),
        Err(Error::Invalid("Asset SHA-256 does not match the catalog"))
    ));
    assert_eq!(fs::read(state.join("installed.json")).unwrap(), old);

    let good = catalog(dir.path(), &local(dir.path(), "3.0", None));
    let stale = store.plan_remove(&[chosen[1].clone()]).unwrap();
    let cancel = Cancellation::default();
    let plan = store.plan_install(&good, &chosen).unwrap();
    assert!(matches!(
        store.apply(plan, "INSTALL", &cancel, |status| {
            if status.package == "Gain staging" && status.received > 0 {
                cancel.cancel();
            }
        }),
        Err(Error::Cancelled)
    ));
    assert_eq!(fs::read(state.join("installed.json")).unwrap(), old);
    assert_eq!(fs::read_dir(&state).unwrap().count(), 5);
    let updated = store
        .apply(
            store.plan_install(&good, &chosen).unwrap(),
            "INSTALL",
            &default,
            |_| {},
        )
        .unwrap();
    assert!(updated.iter().all(|item| item.version == "3.0"));
    assert!(!store.data_path(sample).exists());
    assert!(matches!(
        store.apply(stale, "REMOVE", &default, |_| {}),
        Err(Error::Changed)
    ));

    let skill = updated
        .iter()
        .find(|item| item.key.kind == Kind::Skill)
        .unwrap();
    fs::write(store.data_path(skill).join("SKILL.md"), b"locally changed").unwrap();
    assert!(matches!(
        store.skill_text("gain-staging", builtin),
        Err(Error::Invalid(
            "Stored package data no longer matches its verified SHA-256"
        ))
    ));
    let remove = store.plan_remove(&chosen).unwrap();
    assert!(
        store
            .apply(remove, "REMOVE", &default, |_| {})
            .unwrap()
            .is_empty()
    );
    let reopened = Store::new(state);
    assert!(reopened.installed().unwrap().is_empty());
    assert_eq!(
        reopened
            .skill_text("gain-staging", builtin)
            .unwrap()
            .unwrap(),
        "Built-in text"
    );
    assert!(reopened.theme_text("local-theme").unwrap().is_none());
    assert_eq!(fs::read(settings).unwrap(), b"existing preferences");
}

#[test]
fn validates_license_sizes_and_archive_entries() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("store"));
    let ids = keys();
    let mut index = local(dir.path(), "2.0", None);
    index["packs"][0]["license"] = json!("unknown");
    assert!(matches!(
        store.plan_install(&catalog(dir.path(), &index), &ids[..1]),
        Err(Error::Unavailable)
    ));
    index["packs"][0]["license"] = json!("CC0-1.0");
    index["packs"][0]["versions"][0]["asset"]["unpackedSize"] = json!(1_u64 << 50);
    assert!(matches!(
        store.plan_install(&catalog(dir.path(), &index), &ids[..1]),
        Err(Error::Unavailable)
    ));
    index["packs"][0]["versions"][0]["asset"]["unpackedSize"] = json!(8);
    let cancel = Cancellation::default();
    assert!(matches!(
        store.apply(
            store
                .plan_install(&catalog(dir.path(), &index), &ids[..1])
                .unwrap(),
            "INSTALL",
            &cancel,
            |_| {}
        ),
        Err(Error::Invalid(
            "Sample file count or expanded size does not match the catalog"
        ))
    ));
    for (path, expected) in [
        (
            "run.sh",
            "Skill contains a hidden, oversized or unsupported file",
        ),
        (
            ".hidden.txt",
            "Skill contains a hidden, oversized or unsupported file",
        ),
        (
            "References/Data.json",
            "Archive has duplicate or case-colliding paths",
        ),
        ("cＯn.txt", "Archive contains an unsafe path"),
    ] {
        let index = local(dir.path(), "2.0", Some((path, b"{}")));
        let plan = store
            .plan_install(&catalog(dir.path(), &index), &ids[1..2])
            .unwrap();
        assert!(
            matches!(store.apply(plan, "INSTALL", &cancel, |_| {}), Err(Error::Invalid(reason)) if reason == expected)
        );
    }

    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .add_symlink(
            "reference.txt",
            "../outside-target",
            SimpleFileOptions::default(),
        )
        .unwrap();
    let skill_zip = writer.finish().unwrap().into_inner();
    let index = make_index("2.0", &skill_zip, b"unused");
    fs::write(dir.path().join("gain.zip"), skill_zip).unwrap();
    let plan = store
        .plan_install(&catalog(dir.path(), &index), &ids[1..2])
        .unwrap();
    assert!(matches!(
        store.apply(plan, "INSTALL", &cancel, |_| {}),
        Err(Error::Invalid(
            "Links and special files are forbidden in packages"
        ))
    ));
    assert!(store.installed().unwrap().is_empty());
}

type Routes = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

#[test]
fn loopback_batch_can_cancel_and_commit_and_refuses_redirects() {
    let pending = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", pending.local_addr().unwrap());
    pending.set_nonblocking(true).unwrap();
    let cancel_server = Cancellation::default();
    let server_cancel = cancel_server.clone();
    let routes = Routes::default();
    let server_routes = routes.clone();
    let server = std::thread::spawn(move || {
        while server_cancel.check().is_ok() {
            let Ok((mut socket, _)) = pending.accept() else {
                std::thread::sleep(Duration::from_millis(3));
                continue;
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = String::new();
            let mut reader = BufReader::new(&socket);
            if reader.read_line(&mut request).is_err() {
                continue;
            }
            let mut header = String::new();
            loop {
                header.clear();
                if !matches!(reader.read_line(&mut header), Ok(1..)) || header == "\r\n" {
                    break;
                }
            }
            let path = request.split_whitespace().nth(1).unwrap_or("");
            if path == "/redirect" {
                let _ = socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /index.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            } else if let Some(body) = server_routes.lock().unwrap().get(path) {
                let _ = write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(body);
            } else {
                let _ = socket.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("store"));
    let sample = zip(&[("kit-folder/hit.wav", &wav(100))]);
    for version in ["2.0", "3.0"] {
        let skill = skill(version, None);
        let index = make_index(version, &skill, &sample);
        *routes.lock().unwrap() = BTreeMap::from([
            (
                "/index.json".to_owned(),
                serde_json::to_vec(&index).unwrap(),
            ),
            ("/gain.zip".to_owned(), skill),
            ("/kit.zip".to_owned(), sample.clone()),
        ]);
        let default = Cancellation::default();
        let catalog = Catalog::load(
            Source::loopback(&format!("{endpoint}/index.json")).unwrap(),
            &default,
        )
        .unwrap();
        let selected = keys();
        let before = store.installed().unwrap();
        let cancel = Cancellation::default();
        assert!(matches!(
            store.apply(
                store.plan_install(&catalog, &selected).unwrap(),
                "INSTALL",
                &cancel,
                |status| {
                    if status.package == "Gain staging" && status.received > 0 {
                        cancel.cancel();
                    }
                }
            ),
            Err(Error::Cancelled)
        ));
        assert_eq!(store.installed().unwrap(), before);
        let installed = store
            .apply(
                store.plan_install(&catalog, &selected).unwrap(),
                "INSTALL",
                &default,
                |_| {},
            )
            .unwrap();
        assert!(
            installed
                .iter()
                .all(|item| item.version == version && item.asset_source.starts_with(&endpoint))
        );
    }
    let default = Cancellation::default();
    assert!(
        Catalog::load(
            Source::loopback(&format!("{endpoint}/redirect")).unwrap(),
            &default
        )
        .is_err()
    );
    assert!(Source::loopback("http://localhost:9000/index").is_err());
    assert!(Source::loopback("http://user:pass@127.0.0.1:9000/index").is_err());
    assert!(Source::loopback("http://192.0.2.10:9000/index").is_err());
    store
        .apply(
            store.plan_remove(&keys()).unwrap(),
            "REMOVE",
            &default,
            |_| {},
        )
        .unwrap();
    assert!(
        Store::new(dir.path().join("store"))
            .installed()
            .unwrap()
            .is_empty()
    );
    cancel_server.cancel();
    server.join().unwrap();
}

// Explicit opt-in only. The two indexes and a small workflow guide are public files.
#[test]
#[ignore = "uses public Nota theme and skill indexes and the gain-staging guide ZIP"]
fn public_registry_installs_verified_data_and_reopens_without_a_signed_url() {
    let root = tempfile::tempdir().unwrap();
    let cancel = Cancellation::default();
    for kind in [Kind::Theme, Kind::Skill] {
        let source = Source::nota(kind);
        let index = Catalog::load(source.clone(), &cancel).unwrap();
        let store = Store::new(root.path().to_owned());
        let entry = index
            .packages()
            .iter()
            .find(|package| {
                index.desktop_unavailable_reason(package).is_none()
                    && if kind == Kind::Skill {
                        package.key.id == "gain-staging"
                            && package.size().is_some_and(|size| size <= 32 * 1024)
                    } else {
                        package.inline_theme_text().is_ok()
                    }
            })
            .unwrap();
        let key = std::slice::from_ref(&entry.key);
        let plan = store.plan_desktop_install(&index, key).unwrap();
        let saved = store.apply(plan, "INSTALL", &cancel, |_| {}).unwrap();
        assert_eq!(saved.len(), 1);
        let receipt = &saved[0];
        assert_eq!(receipt.key, entry.key);
        assert_eq!(receipt.catalog_source, source.description());
        assert_eq!(receipt.sha256, entry.sha256().unwrap());
        assert!(!receipt.asset_source.contains('?'));
        let reopened = Store::new(root.path().to_owned());
        assert_eq!(reopened.installed().unwrap(), saved);
        if kind == Kind::Skill {
            assert_eq!(Some(receipt.asset_source.as_str()), entry.asset_location());
            assert!(
                reopened
                    .skill_text(&entry.key.id, None)
                    .unwrap()
                    .is_some_and(|text| !text.is_empty())
            );
        } else {
            assert_eq!(
                reopened.theme_text(&entry.key.id).unwrap().as_deref(),
                Some(entry.inline_theme_text().unwrap())
            );
        }
        let remove = reopened.plan_desktop_remove(key).unwrap();
        assert!(
            reopened
                .apply(remove, "REMOVE", &cancel, |_| {})
                .unwrap()
                .is_empty()
        );
        eprintln!(
            "{kind:?} verified {} bytes, reopened and removed",
            receipt.size
        );
    }
}
