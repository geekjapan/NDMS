// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::source::plugin_tests::{answer, answers_left};
use serde_json::json;

fn index(names: &[&str]) -> Vec<u8> {
    let packs: Vec<_> = names
        .iter()
        .map(|name| {
            json!({
                "id": name, "name": name, "author": "Test", "license": "CC0-1.0",
                "source": "https://github.com/example/audio", "kind": "one-shots",
                "description": "Synthetic",
                "versions": [{"version": "1.0", "asset": {
                    "url": "https://github.com/example/audio/archive/1.tar.gz",
                    "sha256": "11".repeat(32), "size": 9, "archive": "tar",
                    "files": 1, "unpackedSize": 64
                }}]
            })
        })
        .collect();
    serde_json::to_vec(&json!({"schema": 1, "packs": packs})).unwrap()
}

struct Registry {
    root: tempfile::TempDir,
    store: Store,
}

impl Registry {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(root.path().join("catalog"));
        Self { root, store }
    }

    fn load(&self, refresh: bool) -> Result<(Vec<String>, Option<Saved>), Error> {
        let loaded =
            self.store
                .public_catalog(Kind::SamplePack, refresh, &Cancellation::default())?;
        let names = loaded.packages().iter().map(|pack| pack.name.clone());
        Ok((names.collect(), loaded.saved()))
    }

    fn age(&self, hours: u64) -> SystemTime {
        let time = SystemTime::now() - Duration::from_secs(hours * 3600 + 60);
        let file = fs::File::options()
            .write(true)
            .open(self.store.index_path(Kind::SamplePack))
            .unwrap();
        file.set_modified(time).unwrap();
        time
    }
}

fn online(status: u16, bytes: Vec<u8>) {
    answer(source::index_url(Kind::SamplePack), Ok((status, bytes)));
}

fn offline() {
    answer(source::index_url(Kind::SamplePack), Err(()));
}

/// `RegistryClient.FetchIndexWithStatusAsync` and `CacheFreshFor` in Nota.
#[test]
fn f2080_the_list_of_a_registry_is_shown_for_a_day_without_the_network() {
    let registry = Registry::new();
    online(200, index(&["first"]));
    let (names, saved) = registry.load(false).unwrap();
    assert_eq!((names[0].as_str(), saved), ("first", None));

    // No answer is prepared here: another request would fail the test.
    let fetched = registry.age(23);
    let (names, saved) = registry.load(false).unwrap();
    assert_eq!(names, ["first"]);
    let saved = saved.expect("a saved copy");
    assert!(!saved.offline);
    let drift = saved.fetched.duration_since(fetched).unwrap_or_default();
    assert!(drift < Duration::from_secs(2));

    online(200, index(&["second"]));
    assert_eq!(registry.load(true).unwrap(), (vec!["second".into()], None));
    registry.age(24);
    online(200, index(&["third", "fourth"]));
    assert_eq!(registry.load(false).unwrap().0, ["third", "fourth"]);
    assert_eq!(answers_left(), 0);
    let files = fs::read_dir(registry.root.path().join("catalog")).unwrap();
    assert_eq!(files.count(), 1, "one saved list and no temporary file");
}

#[test]
fn f2080_the_saved_list_is_shown_while_the_registry_cannot_be_reached() {
    let registry = Registry::new();
    offline();
    assert!(registry.load(false).is_err(), "nothing is saved yet");
    online(200, index(&["kept"]));
    registry.load(false).unwrap();
    registry.age(24 * 90);
    let damaged = b"<html>not a list</html>".to_vec();
    for refresh in [false, true] {
        for answer in [None, Some((503, vec![])), Some((200, damaged.clone()))] {
            match answer {
                None => offline(),
                Some((status, bytes)) => online(status, bytes),
            }
            let (names, saved) = registry.load(refresh).unwrap();
            assert_eq!(names, ["kept"]);
            assert!(saved.unwrap().offline);
        }
    }
    // A registry that needs a newer program is not hidden behind an old list.
    online(200, br#"{"schema": 9, "packs": []}"#.to_vec());
    assert!(registry.load(true).is_err());

    let cancel = Cancellation::default();
    cancel.cancel();
    let cancelled = registry
        .store
        .public_catalog(Kind::SamplePack, true, &cancel);
    assert!(matches!(cancelled, Err(Error::Cancelled)));
}

#[test]
fn f2080_a_damaged_or_linked_saved_list_is_not_shown() {
    let registry = Registry::new();
    online(200, index(&["kept"]));
    registry.load(false).unwrap();
    let path = registry.store.index_path(Kind::SamplePack);
    fs::write(&path, b"{").unwrap();
    online(200, index(&["new"]));
    assert_eq!(registry.load(false).unwrap(), (vec!["new".into()], None));
    #[cfg(unix)]
    {
        let other = registry.root.path().join("other.json");
        fs::rename(&path, &other).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        offline();
        assert!(registry.load(false).is_err());
        online(200, index(&["third"]));
        assert_eq!(registry.load(false).unwrap().0, ["third"]);
        let kept = fs::read(&other).unwrap();
        assert_eq!(kept, index(&["new"]), "a link is replaced, not followed");
    }
    // The other registries do not see this list.
    answer(source::index_url(Kind::Skill), Err(()));
    let skills = registry
        .store
        .public_catalog(Kind::Skill, false, &Cancellation::default());
    assert!(skills.is_err());
}

/// `SavedIndexAsync` in Nota. No answer is prepared for the reads, so a request would fail here.
#[test]
fn f1687_a_saved_list_of_any_age_is_read_without_the_network() {
    let registry = Registry::new();
    let cancel = Cancellation::default();
    let read = |kind| registry.store.saved_catalog(kind, &cancel);
    assert!(read(Kind::SamplePack).is_none());
    online(200, index(&["kept"]));
    registry.load(false).unwrap();
    for hours in [0, 23, 24, 24 * 90] {
        registry.age(hours);
        let path = registry.store.index_path(Kind::SamplePack);
        let fetched = fs::metadata(path).unwrap().modified().unwrap();
        let list = read(Kind::SamplePack).unwrap();
        assert_eq!(list.packages()[0].name, "kept");
        assert_eq!(list.source(), &Source::nota(Kind::SamplePack));
        let offline = false;
        assert_eq!(list.saved(), Some(Saved { fetched, offline }));
        assert!(read(Kind::Plugin).is_none(), "each registry has its own");
    }
    fs::write(registry.store.index_path(Kind::SamplePack), b"damaged").unwrap();
    assert!(read(Kind::SamplePack).is_none());
    assert_eq!(answers_left(), 0);
}
