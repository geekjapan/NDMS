// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_analysis::Cancellation;

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn fixture() -> (tempfile::TempDir, Store, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("provider");
    fs::create_dir(&source).unwrap();
    let mut store = Store::new(&temp.path().join("state"));
    store.fixtures.insert(
        Package::Pitch,
        vec![Pin {
            name: "nmp.onnx",
            bytes: 3,
            sha256: ABC,
        }],
    );
    store.fixtures.insert(
        Package::Runtime,
        vec![Pin {
            name: "runtime",
            bytes: 5,
            sha256: HELLO,
        }],
    );
    for (name, data) in [
        ("nmp.onnx", "abc"),
        ("runtime", "hello"),
        ("LILT_Vibrato_v1.onnx", "abc"),
        ("LILT_Expression_v2.onnx", "hello"),
        ("unrelated", "never copy me"),
    ] {
        fs::write(source.join(name), data).unwrap();
    }
    (temp, store, source)
}

#[test]
fn managed_files_survive_reopen_and_share_the_runtime_until_the_last_removal() {
    let (_root, store, source) = fixture();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let pair = DecoderPair::from_provider([("3", ABC), ("5", HELLO)]).unwrap();
    let first = store
        .install(
            &Inventory::default(),
            Package::Pitch,
            None,
            &source,
            &mut job,
        )
        .unwrap();
    assert_eq!(first.status(Package::Pitch), AssetStatus::Verified);
    assert!(!store.folder.join("unrelated").exists());
    fs::remove_file(source.join("runtime")).unwrap();
    fs::write(store.folder.join("unrelated"), "owner data").unwrap();
    let both = store
        .install(&first, Package::Lilt, Some(pair.clone()), &source, &mut job)
        .unwrap();
    let reopened = store.inspect(&mut job).unwrap();
    assert_eq!(reopened, both);
    assert_eq!(reopened.pair.unwrap(), pair);
    assert!(store.remove(&first, Package::Pitch, &mut job).is_err());
    assert!(store.remove(&both, Package::Runtime, &mut job).is_err());
    let remaining = store.remove(&both, Package::Pitch, &mut job).unwrap();
    assert!(!store.folder.join("nmp.onnx").exists());
    assert_eq!(fs::read(source.join("nmp.onnx")).unwrap(), b"abc");
    assert_eq!(fs::read(store.folder.join("runtime")).unwrap(), b"hello");
    assert!(remaining.last_model());
    store.remove(&remaining, Package::Lilt, &mut job).unwrap();
    assert_eq!(store.inspect(&mut job).unwrap(), Inventory::default());
    for name in ["runtime", "LILT_Vibrato_v1.onnx", "LILT_Expression_v2.onnx"] {
        assert!(!store.folder.join(name).exists());
    }
    assert_eq!(
        fs::read(store.folder.join("unrelated")).unwrap(),
        b"owner data"
    );
    assert_eq!(
        fs::read(source.join("LILT_Expression_v2.onnx")).unwrap(),
        b"hello"
    );
}

#[test]
fn cancelled_incomplete_and_conflicting_copies_leave_no_partial_install() {
    let (_root, store, source) = fixture();
    let cancellation = Cancellation::default();
    let mut cancel = Job {
        cancellation: &cancellation,
        progress: &mut |p| {
            if p.total == 5 {
                cancellation.cancel()
            }
        },
    };
    let install = |job: &mut Job<'_>| {
        store.install(&Inventory::default(), Package::Pitch, None, &source, job)
    };
    assert!(install(&mut cancel).is_err());
    assert!(!store.folder.join("nmp.onnx").exists());
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    fs::write(source.join("runtime"), "wrong").unwrap();
    assert!(install(&mut job).is_err());
    assert!(!store.folder.join("nmp.onnx").exists());
    fs::write(source.join("runtime"), "hello").unwrap();
    fs::write(store.folder.join("runtime"), "owner runtime").unwrap();
    assert!(install(&mut job).is_err());
    assert_eq!(
        fs::read(store.folder.join("runtime")).unwrap(),
        b"owner runtime"
    );
    assert!(!store.folder.join("nmp.onnx").exists());
    assert!(!store.exists());
}

/// `ModelStore.cs` 158-176 at ea4778c2. NDMS stages in the models folder, so each file needs
/// its space once.
#[test]
fn f1697_an_install_without_room_is_refused_before_any_file_is_read() {
    const MB: u64 = 1 << 20;
    let (_root, mut store, source) = fixture();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let runtime = store.fixtures[&Package::Runtime].clone();
    let large = |name| {
        vec![Pin {
            name,
            bytes: 100 * MB,
            sha256: ABC,
        }]
    };
    store.fixtures.insert(Package::Stems, large("stems.onnx"));
    store.fixtures.insert(Package::Runtime, large("runtime"));
    store.free = Some(209 * MB);
    let none = Inventory::default();
    let mut asked = 0;
    let refused = store.download(
        &none,
        Package::Stems,
        |_| {
            asked += 1;
            Err("offline".into())
        },
        &mut job,
    );
    assert_eq!(
        refused.unwrap_err(),
        "Installing this model needs 210 MB of free disk space, and there is 209 MB."
    );
    assert_eq!(asked, 0);
    assert!(!store.folder.join("stems.onnx").exists());

    // A runtime that is already installed needs no more space.
    store.fixtures.insert(Package::Runtime, runtime);
    store.free = Some(8);
    let first = store.install(&none, Package::Pitch, None, &source, &mut job);
    let first = first.unwrap();
    store.free = Some(104 * MB);
    let refused = store.install(&first, Package::Stems, None, &source, &mut job);
    assert_eq!(
        refused.unwrap_err(),
        "Installing this model needs 105 MB of free disk space, and there is 104 MB."
    );
    store.free = Some(105 * MB);
    let read = store.install(&first, Package::Stems, None, &source, &mut job);
    assert_eq!(read.unwrap_err(), "stems.onnx · select a regular file.");
    // The folder's own disk answers when no test value is set.
    assert!(ndms_catalog::free_space(&store.folder).is_some_and(|free| free > 0));
}

#[test]
fn cancelled_removal_restores_files_and_record_even_after_staging() {
    let (_root, store, source) = fixture();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let installed = store
        .install(
            &Inventory::default(),
            Package::Pitch,
            None,
            &source,
            &mut job,
        )
        .unwrap();
    let path = store.folder.join("nmp.onnx");
    let cancellation = Cancellation::default();
    let mut cancel = Job {
        cancellation: &cancellation,
        progress: &mut |_| {
            if !path.exists() {
                cancellation.cancel();
            }
        },
    };
    assert!(
        store
            .remove(&installed, Package::Pitch, &mut cancel)
            .is_err()
    );
    assert!(cancellation.is_cancelled());
    assert_eq!(store.inspect(&mut job).unwrap(), installed);
    assert_eq!(fs::read(path).unwrap(), b"abc");
}

#[test]
fn removal_rechecks_the_record_and_each_file_including_the_last_runtime() {
    let (_root, store, source) = fixture();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let first = store
        .install(
            &Inventory::default(),
            Package::Pitch,
            None,
            &source,
            &mut job,
        )
        .unwrap();
    fs::write(store.folder.join("runtime"), "wrong").unwrap();
    assert_eq!(
        store.inspect(&mut job).unwrap().status(Package::Runtime),
        AssetStatus::DigestMismatch
    );
    assert!(store.remove(&first, Package::Pitch, &mut job).is_err());
    assert_eq!(fs::read(store.folder.join("runtime")).unwrap(), b"wrong");
    fs::write(store.folder.join("runtime"), "hello").unwrap();
    fs::write(&store.receipt, b"{\"Pitch\":[[3,\"bogus\"]]}").unwrap();
    assert!(store.remove(&first, Package::Pitch, &mut job).is_err());
    assert_eq!(fs::read(store.folder.join("nmp.onnx")).unwrap(), b"abc");
}

#[cfg(unix)]
#[test]
fn symlinks_never_make_source_or_external_files_managed() {
    use std::os::unix::fs::symlink;

    let (_root, store, source) = fixture();
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let install = |job: &mut Job<'_>| {
        store.install(&Inventory::default(), Package::Pitch, None, &source, job)
    };
    let path = source.join("nmp.onnx");
    fs::rename(&path, source.join("actual")).unwrap();
    symlink(source.join("actual"), &path).unwrap();
    assert!(install(&mut job).is_err());
    fs::remove_file(&path).unwrap();
    fs::rename(source.join("actual"), &path).unwrap();
    let installed = install(&mut job).unwrap();
    let managed = store.folder.join("nmp.onnx");
    fs::remove_file(&managed).unwrap();
    symlink(&path, &managed).unwrap();
    assert!(store.remove(&installed, Package::Pitch, &mut job).is_err());
    assert!(managed.is_symlink());
    fs::rename(&store.folder, store.folder.with_file_name("previous")).unwrap();
    symlink(&source, &store.folder).unwrap();
    assert!(store.remove(&installed, Package::Pitch, &mut job).is_err());
    assert_eq!(fs::read(path).unwrap(), b"abc");
}

#[test]
fn catalog_requires_both_search_files_and_the_runtime_notices() {
    assert_eq!(Package::ALL.len(), 5);
    let search = Package::Manual.files(None).unwrap();
    assert_eq!(search.iter().map(|f| f.bytes).sum::<u64>(), 135_390_915);
    assert_eq!(search[1].name, "tokenizer.json");
    assert!(Package::Lilt.files(None).is_none());
    if let Some(files) = Package::Runtime.files(None) {
        assert_eq!(files[1].name, "license.txt");
        assert_eq!(files[2].name, "third-party-notices.txt");
    }
}

#[cfg(unix)]
#[test]
fn a_finished_model_change_releases_the_store_while_another_process_inherits_it() {
    let (_root, store, _) = fixture();
    let lock = store.lock().unwrap();
    let _inherited = lock.try_clone().unwrap();
    assert!(store.lock().is_err());
    drop(lock);
    store.lock().unwrap();
}
