// SPDX-License-Identifier: AGPL-3.0-only

mod switch;

use super::*;
use serde_json::json;
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

const STEP: &str = "NDMS_SAVE_TEST_STEP";
const TEMP: &str = "NDMS_SAVE_TEST_WORKING_DIR";
const RESUME: &str = "NDMS_SAVE_TEST_RESUME";
const SCRIPT_ID: &str = "9296d77f-1728-4cca-95e3-f81b2442b416";
const SCRIPT: &str = "scripting/9296d77f-1728-4cca-95e3-f81b2442b416.js";

pub(crate) fn pause(step: &str, path: &Path) {
    if std::env::var(STEP).as_deref() != Ok(step) {
        return;
    }
    let dir = PathBuf::from(std::env::var_os(TEMP).unwrap());
    fs::write(dir.join("pending"), path.to_str().unwrap()).unwrap();
    fs::rename(dir.join("pending"), dir.join("ready")).unwrap();
    if std::env::var_os(RESUME).is_some() {
        let started = Instant::now();
        while !dir.join("resume").exists() {
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "resume timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        return;
    }
    std::thread::sleep(Duration::from_secs(30));
    panic!("save child was not terminated");
}

#[test]
fn a_disk_that_cannot_swap_folders_sends_the_owner_to_save_as() {
    let root = Path::new("/disk/Song.nota");
    for error in [Errno::INVAL, Errno::NOTSUP] {
        let message = exchange_error(root, error).to_string();
        assert!(message.contains("Save to a new destination"), "{message}");
    }
    let full = exchange_error(root, Errno::NOSPC);
    assert!(matches!(full, HistoryError::Io { .. }), "{full}");
}

fn change(doc: &ProjectDocument, bpm: u32) -> ProjectDocument {
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(bpm);
    doc.with_manifest(manifest).unwrap()
}

fn with_script(doc: &ProjectDocument, source: &str) -> ProjectDocument {
    let mut manifest = doc.manifest().clone();
    manifest["scripting"]["items"] = json!([{
        "id": SCRIPT_ID,
        "name": "Save probe",
        "kind": "script",
        "file": SCRIPT,
    }]);
    doc.with_manifest(manifest)
        .unwrap()
        .with_script_sidecar(SCRIPT, source.as_bytes())
        .unwrap()
}

fn initial(dir: &Path) -> ProjectDocument {
    let saved = save_version(
        &change(&ProjectDocument::new(), 120),
        &dir.join("Work.nota"),
        None,
    )
    .unwrap();
    fs::write(saved.root().join("layout.json"), b"{}").unwrap();
    saved
}

#[test]
fn validates_generation_and_retains_the_last_complete_copy() {
    let temp = tempfile::tempdir().unwrap();
    let doc = initial(temp.path());
    let target = WorkingCopy::from_saved(&doc).unwrap();
    let (next, backup) = target.save(&change(&doc, 137)).unwrap();
    assert_eq!(next.root(), doc.root());
    assert_eq!(next.manifest()["transport"]["bpm"], 137);
    assert_eq!(
        ProjectDocument::open(&backup).unwrap().manifest(),
        doc.manifest()
    );
    assert_eq!(read_history(&backup).unwrap().versions.len(), 1);
    assert_eq!(read_history(next.root()).unwrap().versions.len(), 2);
    for path in [&backup, &doc.root().to_owned()] {
        assert_eq!(fs::read(path.join("layout.json")).unwrap(), b"{}");
    }
    assert!(matches!(
        target.save(&doc),
        Err(HistoryError::ChangedProject(_))
    ));
    let target = WorkingCopy::from_saved(&next).unwrap();
    let (unchanged, _) = target.save(&next).unwrap();
    assert_eq!(read_history(unchanged.root()).unwrap().versions.len(), 2);
}

#[test]
fn external_edits_replaced_directories_and_busy_copies_are_not_overwritten() {
    let temp = tempfile::tempdir().unwrap();
    let doc = initial(temp.path());
    let target = WorkingCopy::from_saved(&doc).unwrap();
    let edit = change(&doc, 137);
    let lock = io::lock_directory(doc.root()).unwrap();
    assert!(matches!(target.save(&edit), Err(HistoryError::Busy(_))));
    drop(lock);
    let file = doc.root().join("layout.json");
    fs::write(&file, b"[]").unwrap();
    assert!(matches!(
        target.save(&edit),
        Err(HistoryError::ChangedProject(_))
    ));
    assert_eq!(fs::read(&file).unwrap(), b"[]");
    let target = WorkingCopy::from_saved(&doc).unwrap();
    let old = temp.path().join("moved.nota");
    fs::rename(doc.root(), &old).unwrap();
    let other = ndms_storage::save_as(&ProjectDocument::open(&old).unwrap(), doc.root()).unwrap();
    assert_eq!(doc.manifest()["uid"], other.manifest()["uid"]);
    assert!(matches!(
        target.save(&edit),
        Err(HistoryError::ChangedProject(_))
    ));
    assert_eq!(
        ProjectDocument::open(doc.root()).unwrap().manifest(),
        other.manifest()
    );
}

#[test]
fn interrupted_save_keeps_complete_history_and_sidecar() {
    if let Some(dir) = std::env::var_os(TEMP) {
        let doc = ProjectDocument::open(&PathBuf::from(dir).join("Work.nota")).unwrap();
        WorkingCopy::from_saved(&doc)
            .unwrap()
            .save(&with_script(&change(&doc, 137), "// revised\n"))
            .unwrap();
        panic!("save did not pause");
    }
    for step in ["before-version", "after-version", "before", "after"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let doc = save_version(
            &with_script(&change(&ProjectDocument::new(), 120), "// original\r\n"),
            &root.join("Work.nota"),
            None,
        )
        .unwrap();
        fs::write(doc.root().join("layout.json"), b"{}").unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "working_copy::tests::interrupted_save_keeps_complete_history_and_sidecar",
            ])
            .env(STEP, step)
            .env(TEMP, root)
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !root.join("ready").exists() {
            assert!(child.try_wait().unwrap().is_none(), "exited at {step}");
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "timeout at {step}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let current = read_history(doc.root()).unwrap();
        assert!(
            matches!(
                crate::annotate_version(
                    doc.root(),
                    &current,
                    current.head.as_deref().unwrap(),
                    &crate::VersionAnnotation::default(),
                ),
                Err(HistoryError::Busy(_))
            ),
            "{step}"
        );
        assert!(
            matches!(
                crate::commit_version(doc.root(), None),
                Err(HistoryError::Busy(_))
            ),
            "{step}"
        );
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        let saved = ProjectDocument::open(doc.root()).unwrap();
        let history = read_history(doc.root()).unwrap();
        let published = step == "after";
        assert_eq!(
            saved.manifest()["transport"]["bpm"],
            if published { 137 } else { 120 }
        );
        assert_eq!(history.versions.len(), if published { 2 } else { 1 });
        assert_eq!(
            history.head.as_ref(),
            Some(&history.versions.last().unwrap().id)
        );
        assert_eq!(fs::read(doc.root().join("layout.json")).unwrap(), b"{}");
        assert_eq!(
            fs::read_to_string(doc.root().join(SCRIPT)).unwrap(),
            if published {
                "// revised\n"
            } else {
                "// original\r\n"
            },
            "{step}"
        );
    }
}

#[test]
fn blocked_script_sidecar_keeps_the_last_working_copy_version() {
    let temp = tempfile::tempdir().unwrap();
    let doc = initial(temp.path());
    let edit = with_script(&change(&doc, 137), "// new script\n");
    let blocked = doc.root().join(SCRIPT);
    fs::create_dir_all(&blocked).unwrap();
    let companion = blocked.join("retained.bin");
    fs::write(&companion, b"opaque companion data").unwrap();
    let history = read_history(doc.root()).unwrap();
    let target = WorkingCopy::from_saved(&doc).unwrap();

    assert!(matches!(
        target.save(&edit),
        Err(HistoryError::Save(ndms_storage::SaveError::UnsafePath(path))) if path.ends_with(SCRIPT)
    ));
    assert_eq!(
        ProjectDocument::open(doc.root()).unwrap().manifest(),
        doc.manifest()
    );
    assert_eq!(read_history(doc.root()).unwrap(), history);
    assert_eq!(fs::read(&companion).unwrap(), b"opaque companion data");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires ACL enforcement on the macOS temporary filesystem"]
fn a_sidecar_permission_denial_leaves_the_working_copy_openable() {
    let temp = tempfile::tempdir().unwrap();
    let doc = initial(temp.path());
    let sidecar = doc.root().join("layout.json");
    let history = read_history(doc.root()).unwrap();
    let manifest = fs::read(doc.root().join("project.json")).unwrap();
    assert!(
        Command::new("/bin/chmod")
            .args(["+a", "everyone deny read"])
            .arg(&sidecar)
            .status()
            .unwrap()
            .success()
    );
    let save = WorkingCopy::from_saved(&doc).and_then(|target| target.save(&change(&doc, 137)));
    assert!(
        Command::new("/bin/chmod")
            .args(["-a#", "0"])
            .arg(&sidecar)
            .status()
            .unwrap()
            .success()
    );

    assert!(matches!(
        save,
        Err(HistoryError::Save(ndms_storage::SaveError::Io { path, source }))
            if path == sidecar && source.kind() == std::io::ErrorKind::PermissionDenied
    ));
    assert_eq!(fs::read(doc.root().join("project.json")).unwrap(), manifest);
    assert_eq!(
        ProjectDocument::open(doc.root()).unwrap().manifest(),
        doc.manifest()
    );
    assert_eq!(read_history(doc.root()).unwrap(), history);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    assert_eq!(fs::read(sidecar).unwrap(), b"{}");
}

#[test]
fn annotation_and_save_share_the_bundle_generation() {
    use crate::{VersionAnnotation, annotate_version, commit_version};

    const CASE: &str = "NDMS_SAVE_TEST_ANNOTATION_CASE";
    if let Some(dir) = std::env::var_os(TEMP) {
        let root = PathBuf::from(dir).join("Work.nota");
        let scenario = std::env::var(CASE).unwrap();
        let history = read_history(&root).unwrap();
        let id = history.head.as_deref().unwrap();
        let edit = VersionAnnotation {
            starred: Some(true),
            ..Default::default()
        };
        if scenario == "sidecar" {
            let doc = ProjectDocument::open(&root).unwrap();
            let mut target = WorkingCopy::from_saved(&doc).unwrap();
            assert!(matches!(
                target.annotate(&history, id, &edit),
                Err(HistoryError::ChangedProject(_))
            ));
            assert!(matches!(
                target.save(&doc),
                Err(HistoryError::ChangedProject(_))
            ));
        } else {
            let result = annotate_version(&root, &history, id, &edit);
            if scenario == "busy" {
                result.unwrap();
            } else {
                assert!(
                    matches!(result, Err(HistoryError::Changed(_))),
                    "{result:?}"
                );
            }
        }
        return;
    }

    for scenario in ["busy", "lock", "history", "bundle", "sidecar"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let doc = initial(dir);
        let history = read_history(doc.root()).unwrap();
        let target = WorkingCopy::from_saved(&doc).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        let phase = if scenario == "sidecar" {
            "annotation-published"
        } else {
            "annotation-locked"
        };
        command
            .args([
                "--exact",
                "working_copy::tests::annotation_and_save_share_the_bundle_generation",
            ])
            .env(STEP, phase)
            .env(TEMP, dir)
            .env(CASE, scenario)
            .env(RESUME, "1");
        let mut child = command.spawn().unwrap();
        let started = Instant::now();
        while !dir.join("ready").exists() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "annotation exited early"
            );
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "annotation timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let detached = dir.join("detached.nota");
        let busy = match scenario {
            "busy" => Some((
                target.save(&change(&doc, 137)),
                commit_version(doc.root(), None),
            )),
            "lock" => {
                let lock = doc.root().join(".history/.ndms-lock");
                fs::rename(&lock, &detached).unwrap();
                fs::write(&lock, b"").unwrap();
                None
            }
            "history" => {
                let original = doc.root().join(".history");
                fs::rename(&original, &detached).unwrap();
                fs::create_dir(&original).unwrap();
                fs::copy(
                    detached.join("versions.json"),
                    original.join("versions.json"),
                )
                .unwrap();
                None
            }
            "bundle" => {
                fs::rename(doc.root(), &detached).unwrap();
                ndms_storage::save_as(&ProjectDocument::open(&detached).unwrap(), doc.root())
                    .unwrap();
                fs::copy(
                    detached.join(".history/versions.json"),
                    doc.root().join(".history/versions.json"),
                )
                .unwrap();
                None
            }
            "sidecar" => {
                fs::write(doc.root().join("layout.json"), b"[]").unwrap();
                None
            }
            _ => unreachable!(),
        };
        fs::write(dir.join("resume"), b"").unwrap();
        assert!(child.wait().unwrap().success(), "{scenario}");
        if let Some((save, commit)) = busy {
            assert!(
                matches!(save, Err(HistoryError::Busy(_))),
                "save did not respect the annotation lock"
            );
            assert!(
                matches!(commit, Err(HistoryError::Busy(_))),
                "commit did not respect the annotation lock"
            );
        }
        let mut expected = history.clone();
        expected.versions[0].starred = matches!(scenario, "busy" | "sidecar");
        assert_eq!(read_history(doc.root()).unwrap(), expected, "{scenario}");
        let detached_index = match scenario {
            "history" => Some(detached.join("versions.json")),
            "bundle" => Some(detached.join(".history/versions.json")),
            _ => None,
        };
        if let Some(detached_index) = detached_index {
            let detached_history: HistoryIndex =
                serde_json::from_slice(&fs::read(detached_index).unwrap()).unwrap();
            assert_eq!(detached_history, history, "{scenario}");
        }
    }
}

#[test]
fn save_retains_the_previous_tree_if_the_exchange_cannot_be_verified() {
    if let Some(dir) = std::env::var_os(TEMP) {
        let root = PathBuf::from(dir).join("Work.nota");
        let doc = ProjectDocument::open(&root).unwrap();
        let target = WorkingCopy::from_saved(&doc).unwrap();
        let result = target.save(&change(&doc, 137));
        if std::env::var(STEP).as_deref() == Ok("before") {
            assert!(
                matches!(result, Err(HistoryError::ChangedProject(_))),
                "{:?}",
                result.err()
            );
        } else {
            let Err(HistoryError::SaveUnverified { path, previous, .. }) = result else {
                panic!("save did not return the retained path: {:?}", result.err());
            };
            assert_eq!(path, doc.root());
            assert_eq!(fs::read(previous.join("layout.json")).unwrap(), b"{}");
            assert_eq!(read_history(&previous).unwrap().versions.len(), 1);
        }
        return;
    }

    for step in ["before", "after"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let doc = initial(dir);
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "working_copy::tests::save_retains_the_previous_tree_if_the_exchange_cannot_be_verified"])
            .env(STEP, step)
            .env(TEMP, dir)
            .env(RESUME, "1")
            .spawn().unwrap();
        let started = Instant::now();
        while !dir.join("ready").is_file() {
            assert!(child.try_wait().unwrap().is_none(), "save exited early");
            assert!(
                started.elapsed() < Duration::from_secs(15),
                "save timed out"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let layout = doc.root().join("layout.json");
        fs::write(&layout, b"[]").unwrap();
        fs::write(dir.join("resume"), b"").unwrap();
        assert!(child.wait().unwrap().success(), "{step}");
        assert_eq!(fs::read(layout).unwrap(), b"[]");
        assert_eq!(
            read_history(doc.root()).unwrap().versions.len(),
            if step == "before" { 1 } else { 2 }
        );
    }
}

#[test]
fn reviewed_save_rechecks_the_live_history_before_publication() {
    if let Some(dir) = std::env::var_os(TEMP) {
        let dir = PathBuf::from(dir);
        let doc = ProjectDocument::open(&dir.join("Work.nota")).unwrap();
        let metadata = fs::metadata(doc.root()).unwrap();
        let reviewed = versions::ReviewedHistory {
            index: &read_history(doc.root()).unwrap(),
            identity: (metadata.dev(), metadata.ino()),
        };
        let result = versions::save_version_pinned(
            &change(&doc, 137),
            &dir.join("copy.nota"),
            None,
            Some(reviewed),
        );
        assert!(matches!(result, Err(HistoryError::Changed(_))));
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let doc = initial(dir);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "working_copy::tests::reviewed_save_rechecks_the_live_history_before_publication",
        ])
        .env(STEP, "before-version")
        .env(TEMP, dir)
        .env(RESUME, "1")
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !dir.join("ready").exists() {
        assert!(child.try_wait().unwrap().is_none(), "save exited early");
        assert!(start.elapsed() < Duration::from_secs(15), "save timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    let index = read_history(doc.root()).unwrap();
    let updated = versions::annotate_version(
        doc.root(),
        &index,
        index.head.as_deref().unwrap(),
        &VersionAnnotation {
            label: None,
            note: Some("Later review".into()),
            starred: None,
        },
    )
    .unwrap();
    fs::write(dir.join("resume"), b"").unwrap();
    assert!(child.wait().unwrap().success());
    assert!(!dir.join("copy.nota").exists());
    assert_eq!(read_history(doc.root()).unwrap(), updated);
}

#[test]
fn version_notes_follow_the_same_atomic_exchange_and_generation_checks_as_saves() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Noted.nota");
    let saved = save_version(&ProjectDocument::new(), &root, Some("first")).unwrap();
    let original = read_history(&root).unwrap();
    let copy = WorkingCopy::from_saved(&saved).unwrap();
    let (appended, backup) = copy.save_with_note(&saved, "  second  ").unwrap();
    assert_eq!(read_history(&backup).unwrap(), original);
    let index = read_history(&root).unwrap();
    assert_eq!(index.head, original.head);
    assert_eq!(index.versions.len(), 1);
    assert_eq!(index.versions[0].note.as_deref(), Some("first\nsecond"));
    assert!(matches!(
        copy.save_with_note(&saved, "stale"),
        Err(HistoryError::ChangedProject(_))
    ));
    assert_eq!(read_history(&root).unwrap(), index);

    let copy = WorkingCopy::from_saved(&appended).unwrap();
    let (_, backup) = copy
        .save_with_note(&change(&appended, 130), "faster")
        .unwrap();
    assert_eq!(read_history(&backup).unwrap(), index);
    let edited = read_history(&root).unwrap();
    assert_eq!(edited.versions.len(), 2);
    assert_eq!(edited.versions[1].parent, original.head);
    assert_eq!(edited.versions[1].note.as_deref(), Some("faster"));
}
