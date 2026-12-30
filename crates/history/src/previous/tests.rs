// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Replacement, WorkingCopy, save_version};
use ndms_project::ProjectDocument;
use serde_json::json;
use std::process::Command;
use std::time::{Duration, Instant};

const STEP: &str = "NDMS_SAVE_TEST_STEP";
const TEMP: &str = "NDMS_SAVE_TEST_WORKING_DIR";
const SCRIPT_ID: &str = "9296d77f-1728-4cca-95e3-f81b2442b416";
const SCRIPT: &str = "scripting/9296d77f-1728-4cca-95e3-f81b2442b416.js";

pub(crate) fn change(doc: &ProjectDocument, bpm: u32) -> ProjectDocument {
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(bpm);
    doc.with_manifest(manifest).unwrap()
}

fn with_script(doc: &ProjectDocument, source: &str) -> ProjectDocument {
    let mut manifest = doc.manifest().clone();
    manifest["scripting"]["items"] = json!([{
        "id": SCRIPT_ID, "name": "Save probe", "kind": "script", "file": SCRIPT,
    }]);
    doc.with_manifest(manifest)
        .unwrap()
        .with_script_sidecar(SCRIPT, source.as_bytes())
        .unwrap()
}

/// A song with a recorded version, a note from its owner and a nested asset.
pub(crate) fn song(dir: &Path, name: &str, bpm: u32) -> ProjectDocument {
    let saved = save_version(&change(&ProjectDocument::new(), bpm), &dir.join(name), None).unwrap();
    fs::write(saved.root().join("Lyrics.txt"), b"first verse").unwrap();
    fs::create_dir_all(saved.root().join("sketches")).unwrap();
    fs::write(saved.root().join("sketches/idea.bin"), [7; 4096]).unwrap();
    saved
}

fn save(doc: &ProjectDocument, record: bool) -> (WorkingCopy, ProjectDocument, PathBuf) {
    let opened = ProjectDocument::open(doc.root()).unwrap();
    let copy = WorkingCopy::from_saved(&opened).unwrap();
    let (saved, previous) = copy.save_with_recording(doc, record).unwrap();
    (copy, saved, previous)
}

fn save_and_settle(doc: &ProjectDocument, record: bool) -> (ProjectDocument, Option<PathBuf>) {
    let (copy, saved, previous) = save(doc, record);
    let kept = copy.settle_previous(&previous).unwrap();
    assert_eq!(kept.is_some(), previous.exists());
    (saved, kept)
}

fn retained(doc: &ProjectDocument) -> Vec<RetainedCopy> {
    retained_copies(doc.root()).unwrap()
}

pub(crate) fn bpm(path: &Path) -> u64 {
    ProjectDocument::open(path).unwrap().manifest()["transport"]["bpm"]
        .as_u64()
        .unwrap()
}

/// Every file of a tree, to show that nothing in it changed.
pub(crate) fn tree(root: &Path) -> BTreeMap<PathBuf, (u64, [u8; 32])> {
    Contents::read(root).unwrap().0
}

#[test]
fn a_copy_that_the_project_and_its_history_hold_is_removed() {
    let temp = tempfile::tempdir().unwrap();
    let mut doc = song(temp.path(), "Work.nota", 120);
    for bpm in [130, 140, 150] {
        let before = tree(doc.root());
        let (saved, kept) = save_and_settle(&change(&doc, bpm), true);
        assert_eq!(kept, None);
        let after = tree(saved.root());
        for name in ["Lyrics.txt", "sketches/idea.bin"] {
            assert_eq!(after.get(Path::new(name)), before.get(Path::new(name)));
        }
        doc = saved;
    }
    assert_eq!(read_history(doc.root()).unwrap().versions.len(), 4);
    assert_eq!(folders(doc.root()).unwrap(), Vec::<PathBuf>::new());
    // A note on the unchanged version adds to the index without losing a version.
    let copy = WorkingCopy::from_saved(&doc).unwrap();
    let (_, previous) = copy.save_with_note(&doc, "ready").unwrap();
    assert_eq!(copy.settle_previous(&previous).unwrap(), None);
}

#[test]
fn a_copy_with_anything_that_is_not_kept_elsewhere_stays() {
    let temp = tempfile::tempdir().unwrap();
    // A replaced script source is in no version.
    let doc = song(temp.path(), "Script.nota", 120);
    let (doc, _) = save_and_settle(&with_script(&doc, "// one\n"), true);
    let (doc, kept) = save_and_settle(&with_script(&doc, "// two\n"), true);
    let script = kept.unwrap();
    assert_eq!(fs::read(script.join(SCRIPT)).unwrap(), b"// one\n");
    // No later save takes it away, even one that keeps only its newest copy.
    let (doc, kept) = save_and_settle(&change(&doc, 121), false);
    assert_eq!(kept, None);
    let (doc, kept) = save_and_settle(&change(&doc, 122), false);
    let newest = kept.unwrap();
    assert!(script.exists());
    assert_eq!(
        retained(&doc)
            .iter()
            .map(|copy| (copy.path.clone(), copy.kind))
            .collect::<Vec<_>>(),
        [(newest, RetainedKind::Saved), (script, RetainedKind::Saved)]
    );

    // Clearing the versions leaves them only in the copy.
    let doc = song(temp.path(), "Clear.nota", 120);
    let (doc, _) = save_and_settle(&change(&doc, 121), true);
    let copy = WorkingCopy::from_saved(&doc).unwrap();
    let index = read_history(doc.root()).unwrap();
    let (cleared, previous) = copy.clear_history(&index).unwrap();
    assert!(copy.settle_previous(&previous).unwrap().is_some());
    let mut doc = cleared;
    for bpm in [131, 132, 133] {
        doc = save_and_settle(&change(&doc, bpm), false).0;
    }
    assert_eq!(read_history(&previous).unwrap(), index);
}

#[test]
fn extra_files_keep_a_copy_until_the_project_holds_them() {
    let temp = tempfile::tempdir().unwrap();
    let doc = song(temp.path(), "Work.nota", 120);
    // The owner's note vanishes from the new project before NDMS looks at the copy.
    let (copy, saved, previous) = save(&change(&doc, 130), true);
    fs::remove_file(saved.root().join("Lyrics.txt")).unwrap();
    assert_eq!(
        copy.settle_previous(&previous).unwrap(),
        Some(previous.clone())
    );
    let mut doc = ProjectDocument::open(saved.root()).unwrap();
    for bpm in [131, 132, 133] {
        doc = save_and_settle(&change(&doc, bpm), false).0;
    }
    assert_eq!(
        fs::read(previous.join("Lyrics.txt")).unwrap(),
        b"first verse"
    );

    // The note differs in the new project.
    let (copy, saved, previous) = save(&change(&doc, 140), true);
    fs::write(saved.root().join("sketches/idea.bin"), [8; 4096]).unwrap();
    assert!(copy.settle_previous(&previous).unwrap().is_some());

    // Something that NDMS did not write stands beside the copy.
    let doc = ProjectDocument::open(saved.root()).unwrap();
    let (copy, _, previous) = save(&change(&doc, 150), true);
    let beside = previous.with_file_name("mine.txt");
    fs::write(&beside, b"mine").unwrap();
    assert!(matches!(
        copy.settle_previous(&previous),
        Err(HistoryError::UnsafePath(_))
    ));
    assert_eq!(fs::read(beside).unwrap(), b"mine");
    assert_eq!(bpm(&previous), 140);
}

#[test]
fn an_outside_change_keeps_every_copy() {
    let temp = tempfile::tempdir().unwrap();
    let doc = song(temp.path(), "Work.nota", 120);
    let (doc, first) = save_and_settle(&change(&doc, 121), false);
    assert_eq!(first, None, "the first state is a recorded version");
    let (doc, first) = save_and_settle(&change(&doc, 122), false);
    let first = first.unwrap();

    // An edited copy is no longer the one that NDMS recorded.
    fs::write(first.join("Lyrics.txt"), b"changed in the copy").unwrap();
    let before = tree(&first);
    let (doc, second) = save_and_settle(&change(&doc, 123), false);
    let second = second.unwrap();
    assert_eq!(tree(&first), before);
    let (doc, _) = save_and_settle(&change(&doc, 124), false);
    assert_eq!(tree(&first), before);
    assert!(!second.exists());

    // A change to the copy between the save and the check.
    let (copy, doc, previous) = save(&change(&doc, 125), true);
    fs::write(previous.join("Lyrics.txt"), b"late").unwrap();
    assert!(matches!(
        copy.settle_previous(&previous),
        Err(HistoryError::ChangedProject(_))
    ));
    assert_eq!(fs::read(previous.join("Lyrics.txt")).unwrap(), b"late");

    // An outside edit of the project still stops the save itself.
    let copy = WorkingCopy::from_saved(&doc).unwrap();
    fs::write(doc.root().join("Lyrics.txt"), b"second verse").unwrap();
    assert!(matches!(
        copy.save(&change(&doc, 126)),
        Err(HistoryError::ChangedProject(_))
    ));
    assert_eq!(bpm(doc.root()), 125);
    // Another process holds the project. Windows cannot lock a folder.
    #[cfg(unix)]
    {
        let doc = ProjectDocument::open(doc.root()).unwrap();
        let (copy, saved, previous) = save(&change(&doc, 127), true);
        let lock = io::lock_directory(saved.root()).unwrap();
        assert!(matches!(
            copy.settle_previous(&previous),
            Err(HistoryError::Busy(_))
        ));
        assert_eq!(bpm(&previous), 125);
        drop(lock);
    }
}

#[test]
fn copies_from_an_earlier_ndms_are_listed_and_never_removed() {
    let temp = tempfile::tempdir().unwrap();
    let doc = song(temp.path(), "Work.nota", 120);
    let other = song(temp.path(), "Other.nota", 90);
    // The old form: the same folder without a record. Its content is fully kept elsewhere.
    let mut earlier = Vec::new();
    for (name, source) in [("aaa", &doc), ("bbb", &doc), ("other", &other)] {
        let folder = temp.path().join(format!("{PREFIX}{name}"));
        fs::create_dir(&folder).unwrap();
        let bundle = folder.join(BUNDLE);
        ndms_storage::save_as(source, &temp.path().join("Copy.nota")).unwrap();
        fs::rename(temp.path().join("Copy.nota"), &bundle).unwrap();
        earlier.push((bundle.clone(), tree(&bundle)));
    }
    let mut doc = doc;
    for (bpm, record) in [
        (121, true),
        (122, false),
        (123, false),
        (124, false),
        (125, true),
    ] {
        doc = save_and_settle(&change(&doc, bpm), record).0;
        for (path, contents) in &earlier {
            assert_eq!(&tree(path), contents);
        }
    }
    let listed = retained(&doc);
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].kind, RetainedKind::Saved);
    for copy in &listed[1..] {
        assert_eq!(
            (copy.kind, &copy.created_at),
            (RetainedKind::Unrecorded, &None)
        );
        assert!(earlier[..2].iter().any(|(path, _)| *path == copy.path));
    }
}

#[test]
fn unrecorded_saves_keep_only_the_newest_copy() {
    let temp = tempfile::tempdir().unwrap();
    let doc = song(temp.path(), "Work.nota", 120);
    let other = song(temp.path(), "Other.nota", 90);
    let (_, kept) = save_and_settle(&change(&other, 91), false);
    assert_eq!(kept, None);
    let other = ProjectDocument::open(other.root()).unwrap();
    let (_, other_copy) = save_and_settle(&change(&other, 92), false);
    let (mut doc, _) = save_and_settle(&change(&doc, 121), false);
    for bpm in 122..126 {
        let (saved, kept) = save_and_settle(&change(&doc, bpm), false);
        let kept = kept.unwrap();
        assert_eq!(self::bpm(&kept), u64::from(bpm) - 1);
        let listed = retained(&saved);
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (&listed[0].path, listed[0].kind),
            (&kept, RetainedKind::Saved)
        );
        assert!(listed[0].created_at.is_some());
        doc = saved;
    }
    assert!(
        other_copy.unwrap().exists(),
        "another song's copy is not counted"
    );
}

#[test]
fn a_replaced_project_stays_beside_the_new_one() {
    let temp = tempfile::tempdir().unwrap();
    let doc = song(temp.path(), "Work.nota", 120);
    let other = song(temp.path(), "Other.nota", 90);
    let contents = tree(other.root());

    let review = Replacement::review(other.root()).unwrap();
    assert_eq!(review.root(), other.root());
    let (saved, previous) = review
        .save(&change(&doc, 130), true, Some("moved"))
        .unwrap();
    assert_eq!((saved.root(), bpm(saved.root())), (other.root(), 130));
    assert_eq!(saved.manifest()["uid"], doc.manifest()["uid"]);
    assert_eq!(bpm(doc.root()), 120);
    assert_eq!(tree(&previous), contents);

    // Later saves of either kind leave it alone and still tell where it is.
    let mut saved = ProjectDocument::open(saved.root()).unwrap();
    for (bpm, record) in [(131, true), (132, false), (133, false), (134, false)] {
        saved = save_and_settle(&change(&saved, bpm), record).0;
    }
    assert_eq!(tree(&previous), contents);
    let listed = retained(&saved);
    let replaced: Vec<_> = listed
        .iter()
        .filter(|copy| copy.kind == RetainedKind::Replaced)
        .collect();
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].path, previous);
    assert_eq!(listed.len(), 2);

    // The review is what the owner saw. A change after it stops the replacement.
    let target = song(temp.path(), "Third.nota", 70);
    let review = Replacement::review(target.root()).unwrap();
    fs::write(target.root().join("Lyrics.txt"), b"edited since").unwrap();
    assert!(matches!(
        review.save(&saved, true, None),
        Err(HistoryError::ChangedProject(_))
    ));
    assert_eq!(bpm(target.root()), 70);
    // A project never replaces itself, and a folder without a project is not one.
    let review = Replacement::review(target.root()).unwrap();
    let same = ProjectDocument::open(target.root()).unwrap();
    assert!(matches!(
        review.save(&same, true, None),
        Err(HistoryError::UnsafePath(_))
    ));
    let folder = temp.path().join("Photos.nota");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("holiday.jpg"), b"jpeg").unwrap();
    assert!(Replacement::review(&folder).is_err());
    assert_eq!(fs::read(folder.join("holiday.jpg")).unwrap(), b"jpeg");
}

#[test]
fn a_stop_at_any_stage_keeps_the_project_and_what_only_the_copy_holds() {
    if let Some(dir) = std::env::var_os(TEMP) {
        let dir = PathBuf::from(dir);
        let doc = ProjectDocument::open(&dir.join("Work.nota")).unwrap();
        let record = std::env::var(STEP).as_deref() != Ok("recorded");
        save_and_settle(&change(&doc, 140), record);
        panic!("save did not pause");
    }
    for step in [
        "before-version",
        "after-version",
        "before",
        "after",
        "settled",
        "recorded",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let doc = song(temp.path(), "Work.nota", 120);
        // One earlier copy holds the only trace of an unrecorded state.
        let (doc, _) = save_and_settle(&change(&doc, 129), false);
        // The project's last state is in a version only where the copy is to be removed.
        let (doc, earlier) = save_and_settle(&change(&doc, 130), step == "settled");
        let earlier = earlier.unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "previous::tests::a_stop_at_any_stage_keeps_the_project_and_what_only_the_copy_holds",
            ])
            .env(STEP, step)
            .env(TEMP, temp.path())
            .spawn()
            .unwrap();
        let start = Instant::now();
        while !temp.path().join("ready").exists() {
            assert!(child.try_wait().unwrap().is_none(), "exited at {step}");
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "timeout at {step}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        child.kill().unwrap();
        child.wait().unwrap();

        let published = ["after", "settled", "recorded"].contains(&step);
        assert_eq!(bpm(doc.root()), if published { 140 } else { 130 }, "{step}");
        assert_eq!(
            fs::read(doc.root().join("Lyrics.txt")).unwrap(),
            b"first verse"
        );
        assert_eq!(bpm(&earlier), 129, "{step}");
        let states: Vec<_> = folders(doc.root())
            .unwrap()
            .iter()
            .map(|folder| folder.join(BUNDLE))
            .filter(|path| path.join(MANIFEST).exists())
            .map(|path| bpm(&path))
            .collect();
        if published {
            assert!(states.contains(&130), "{step}: {states:?}");
        }

        // The next saves work and do not touch the copy of a save that did not finish.
        let left: Vec<_> = folders(doc.root())
            .unwrap()
            .into_iter()
            .filter(|folder| !folder.join(RECORD).exists() && folder.join(BUNDLE).exists())
            .map(|folder| (folder.clone(), tree(&folder)))
            .collect();
        let unfinished = !["before-version", "recorded"].contains(&step);
        assert_eq!(!left.is_empty(), unfinished, "{step}");
        let mut doc = ProjectDocument::open(doc.root()).unwrap();
        for bpm in [150, 151, 152] {
            doc = save_and_settle(&change(&doc, bpm), false).0;
        }
        for (folder, contents) in left {
            assert_eq!(tree(&folder), contents, "{step}");
        }
        assert_eq!(
            retained(&doc)
                .iter()
                .filter(|copy| copy.kind == RetainedKind::Saved)
                .count(),
            1,
            "{step}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_shared_folder_becomes_private_before_its_versions_are_switched() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let doc = song(temp.path(), "Work.nota", 120);
    let doc = save_and_settle(&change(&doc, 130), true).0;
    let root = doc.root().to_owned();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let index = read_history(&root).unwrap();
    let first = index.versions[0].id.clone();

    let (_, mut copy) = WorkingCopy::open(&root).unwrap();
    assert!(copy.switch_version(&index, &first).is_err());
    assert_eq!(bpm(&root), 130);
    assert_eq!(copy.make_private().unwrap(), None);
    assert_eq!(copy.make_private().unwrap(), None);
    let mode = fs::metadata(&root).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert_eq!(read_history(&root).unwrap(), index);
    assert_eq!(fs::read(root.join("Lyrics.txt")).unwrap(), b"first verse");

    let (switched, previous) = copy.switch_version(&index, &first).unwrap();
    assert_eq!(bpm(switched.root()), 120);
    // The note came after the first version. Only the copy has it in a project now, so it stays.
    assert!(!root.join("Lyrics.txt").exists());
    assert!(root.join("sketches/idea.bin").exists());
    assert_eq!(copy.settle_previous(&previous).unwrap(), Some(previous));
    let [kept] = &retained(&switched)[..] else {
        panic!("one copy stays");
    };
    assert_eq!(kept.kind, RetainedKind::Saved);
    let lyrics = fs::read(kept.path.join("Lyrics.txt")).unwrap();
    assert_eq!(lyrics, b"first verse");
}
