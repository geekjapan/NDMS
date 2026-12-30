// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use super::*;
use crate::previous::tests::{bpm, change, song, tree};
use crate::{
    RecoveryStore, Replacement, RetainedKind, WorkingCopy, read_history, restore_interrupted_save,
    retained_copies,
};

const STEP: &str = "NDMS_SAVE_TEST_STEP";
const TEMP: &str = "NDMS_SAVE_TEST_WORKING_DIR";
const RESUME: &str = "NDMS_SAVE_TEST_RESUME";
const ACTION: &str = "NDMS_SAVE_TEST_ACTION";
const ACTIONS: [&str; 4] = ["save", "switch", "clear", "replace"];

/// A save in a process of its own that waits at one step.
struct Save {
    temp: TempDir,
    child: Child,
    project: PathBuf,
    /// Every file of the project before the save.
    before: BTreeMap<PathBuf, (u64, [u8; 32])>,
}

impl Save {
    fn start(action: &str, step: &str, resume: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let ours = song(temp.path(), "Work.nota", 120);
        let copy = WorkingCopy::from_saved(&ours).unwrap();
        let (_, first) = copy.save(&change(&ours, 130)).unwrap();
        copy.settle_previous(&first).unwrap();
        let project = if action == "replace" {
            let theirs = song(temp.path(), "Theirs.nota", 70);
            fs::write(theirs.root().join("Their notes.txt"), b"bridge").unwrap();
            theirs.root().to_owned()
        } else {
            ours.root().to_owned()
        };
        let before = tree(&project);
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "interrupted::tests::one_save"])
            .env(ACTION, action)
            .env(STEP, step)
            .env(TEMP, temp.path());
        if resume {
            command.env(RESUME, "1");
        }
        let mut child = command.spawn().unwrap();
        let start = Instant::now();
        while !temp.path().join("ready").exists() {
            assert!(child.try_wait().unwrap().is_none(), "exited at {step}");
            assert!(start.elapsed() < Duration::from_secs(30), "stuck at {step}");
            std::thread::sleep(Duration::from_millis(5));
        }
        Self {
            temp,
            child,
            project,
            before,
        }
    }

    fn stopped(action: &str, step: &str) -> Self {
        let mut save = Self::start(action, step, false);
        save.child.kill().unwrap();
        save.child.wait().unwrap();
        save
    }

    fn finish(&mut self) -> String {
        fs::write(self.temp.path().join("resume"), b"").unwrap();
        assert!(self.child.wait().unwrap().success());
        fs::read_to_string(self.temp.path().join("result")).unwrap()
    }

    /// The folder of this save. Folders of earlier saves are gone.
    fn folder(&self) -> PathBuf {
        let mut found: Vec<_> = fs::read_dir(self.temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with(previous::PREFIX)
            })
            .collect();
        assert_eq!(found.len(), 1, "{found:?}");
        found.pop().unwrap()
    }

    fn record(&self) -> PathBuf {
        record_path(&self.project).unwrap()
    }

    /// Every entry beside the project, to show that nothing moved or changed.
    fn everything(&self) -> BTreeMap<PathBuf, (u64, [u8; 32])> {
        tree(self.temp.path())
    }
}

/// Runs in the process that the tests below stop.
#[test]
fn one_save() {
    let Some(dir) = std::env::var_os(TEMP) else {
        return;
    };
    let Ok(action) = std::env::var(ACTION) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let ours = dir.join("Work.nota");
    let result = save_in_steps(|| {
        let (document, copy) = WorkingCopy::open(&ours)?;
        let history = read_history(&ours)?;
        match action.as_str() {
            "save" => copy.save(&change(&document, 140)),
            "switch" => copy.switch_version(&history, &history.versions[0].id),
            "clear" => copy.clear_history(&history),
            _ => Replacement::review(&dir.join("Theirs.nota"))?.save(&document, true, None),
        }
    });
    assert!(std::env::var_os(RESUME).is_some(), "the save did not wait");
    let result = match result {
        Ok(_) => "saved".to_owned(),
        Err(error) => format!("{error:?}"),
    };
    fs::write(dir.join("result"), result).unwrap();
}

fn interrupted(result: Result<Option<RestoredSave>, HistoryError>) -> Vec<PathBuf> {
    match result {
        Err(HistoryError::Interrupted { places, .. }) => places,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_save_that_stops_anywhere_leaves_one_complete_project() {
    for action in ACTIONS {
        for step in ["before", "journaled", "moved", "replaced", "finished"] {
            let at = format!("{action} at {step}");
            let mut save = Save::start(action, step, false);
            // Another process leaves a running save alone.
            let running = save.everything();
            if ["before", "finished"].contains(&step) {
                assert_eq!(restore_interrupted_save(&save.project).unwrap(), None);
            } else {
                assert!(
                    matches!(
                        restore_interrupted_save(&save.project),
                        Err(HistoryError::Busy(path)) if path == save.project
                    ),
                    "{at}"
                );
            }
            assert_eq!(save.everything(), running, "{at}");
            save.child.kill().unwrap();
            save.child.wait().unwrap();

            let project = save.project.clone();
            let folder = save.folder();
            let previous = folder.join(BUNDLE);
            let next = folder.join(NEXT);
            assert_eq!(project.exists(), step != "moved", "{at}");
            let after = tree(match step {
                "before" => &previous,
                "journaled" | "moved" => &next,
                _ => &project,
            });
            let restored = restore_interrupted_save(&project).unwrap();
            let expected = match step {
                "journaled" => Some((RestoredState::Previous, next)),
                "moved" | "replaced" => Some((RestoredState::New, previous.clone())),
                _ => None,
            };
            assert_eq!(
                restored,
                expected.map(|(state, other)| RestoredSave {
                    project: project.clone(),
                    state,
                    other: Some(other),
                }),
                "{at}"
            );
            let new = ["moved", "replaced", "finished"].contains(&step);
            let states = if new {
                (&after, &save.before)
            } else {
                (&save.before, &after)
            };
            assert_eq!(&tree(&project), states.0, "{at}");
            let copies = retained_copies(&project).unwrap();
            let kinds: Vec<_> = copies.iter().map(|copy| copy.kind).collect();
            // A project that another one replaced is named as such only once that happened.
            if action == "replace" && new {
                assert_eq!(kinds, [RetainedKind::Replaced], "{at}");
            } else {
                assert_eq!(kinds, [RetainedKind::Unrecorded], "{at}");
            }
            assert_eq!(&tree(&copies[0].path), states.1, "{at}");
            assert!(!save.record().exists(), "{at}");
            assert_eq!(restore_interrupted_save(&project).unwrap(), None, "{at}");

            // The project goes on, and later saves leave that copy alone.
            for forced in [false, true] {
                let (document, copy) = WorkingCopy::open(&project).unwrap();
                let work = || copy.save(&change(&document, 150 + u32::from(forced)));
                let (_, old) = if forced { save_in_steps(work) } else { work() }.unwrap();
                copy.settle_previous(&old).unwrap();
            }
            assert_eq!(bpm(&project), 151, "{at}");
            assert_eq!(&tree(&copies[0].path), states.1, "{at}");
        }
    }
}

#[test]
fn a_changed_folder_never_takes_the_place_of_the_project() {
    let edit = |bundle: &Path| fs::write(bundle.join("Lyrics.txt"), b"second verse").unwrap();
    let add = |bundle: &Path| fs::write(bundle.join("Added.txt"), b"new").unwrap();
    let cut = |bundle: &Path| fs::write(bundle.join("sketches/idea.bin"), []).unwrap();
    let harm: [&dyn Fn(&Path); 3] = [&edit, &add, &cut];
    for harm in harm {
        let save = Save::stopped("save", "moved");
        let next = save.folder().join(NEXT);
        harm(&next);
        let changed = tree(&next);
        let restored = restore_interrupted_save(&save.project).unwrap().unwrap();
        assert_eq!(restored.state, RestoredState::Previous);
        assert_eq!(restored.other.as_ref(), Some(&next));
        assert_eq!(tree(&save.project), save.before);
        assert_eq!(tree(&next), changed);

        let save = Save::stopped("save", "moved");
        let (kept, next) = (save.folder().join(BUNDLE), save.folder().join(NEXT));
        harm(&kept);
        let (changed, new) = (tree(&kept), tree(&next));
        let restored = restore_interrupted_save(&save.project).unwrap().unwrap();
        assert_eq!(restored.state, RestoredState::New);
        assert_eq!(tree(&save.project), new);
        assert_eq!(tree(&kept), changed);

        // With both changed, nobody but the owner can tell which one is right.
        let save = Save::stopped("save", "moved");
        let (kept, next) = (save.folder().join(BUNDLE), save.folder().join(NEXT));
        harm(&kept);
        harm(&next);
        let all = save.everything();
        for _ in 0..2 {
            assert_eq!(
                interrupted(restore_interrupted_save(&save.project)),
                [kept.clone(), next.clone(), save.record()]
            );
            assert_eq!(save.everything(), all);
        }
    }

    // One of the two folders is gone.
    for (gone, state, left) in [
        (NEXT, RestoredState::Previous, BUNDLE),
        (BUNDLE, RestoredState::New, NEXT),
    ] {
        let save = Save::stopped("save", "moved");
        let whole = tree(&save.folder().join(left));
        fs::rename(save.folder().join(gone), save.temp.path().join("gone")).unwrap();
        let restored = restore_interrupted_save(&save.project).unwrap().unwrap();
        assert_eq!((restored.state, restored.other), (state, None));
        assert_eq!(tree(&save.project), whole);
    }
    let save = Save::stopped("save", "moved");
    fs::rename(save.folder(), save.temp.path().join("gone")).unwrap();
    assert_eq!(
        interrupted(restore_interrupted_save(&save.project)),
        [save.record()]
    );
}

#[test]
fn an_edit_after_the_stop_stays_in_the_project() {
    for step in ["journaled", "replaced"] {
        let save = Save::stopped("save", step);
        let memo = save.project.join("Memo.txt");
        fs::write(&memo, b"call the singer").unwrap();
        let edited = tree(&save.project);
        assert!(restore_interrupted_save(&save.project).unwrap().is_some());
        assert_eq!(tree(&save.project), edited, "{step}");
    }
}

#[test]
fn whatever_took_the_place_of_the_project_stays_there() {
    let folder = |path: &Path| {
        fs::create_dir(path).unwrap();
        fs::write(path.join("holiday.jpg"), b"jpeg").unwrap();
    };
    let empty = |path: &Path| fs::create_dir(path).unwrap();
    let file = |path: &Path| fs::write(path, b"a file").unwrap();
    let other = |path: &Path| {
        let song = song(&path.with_file_name("elsewhere"), "Other.nota", 99);
        fs::rename(song.root(), path).unwrap();
    };
    let place: [&dyn Fn(&Path); 4] = [&folder, &empty, &file, &other];
    for put in place {
        let save = Save::stopped("save", "moved");
        fs::create_dir(save.temp.path().join("elsewhere")).unwrap();
        put(&save.project);
        let all = save.everything();
        assert_eq!(
            interrupted(restore_interrupted_save(&save.project)),
            [
                save.project.clone(),
                save.folder().join(BUNDLE),
                save.folder().join(NEXT),
                save.record(),
            ]
        );
        assert_eq!(save.everything(), all);
        // Once it is out of the way, the save finishes.
        let new = tree(&save.folder().join(NEXT));
        fs::rename(&save.project, save.temp.path().join("aside")).unwrap();
        let restored = restore_interrupted_save(&save.project).unwrap().unwrap();
        assert_eq!(restored.state, RestoredState::New);
        assert_eq!(tree(&save.project), new);
    }
}

#[test]
fn a_record_that_is_damaged_or_names_another_project_changes_nothing() {
    let rewrite = |key: &str, value: serde_json::Value| {
        let key = key.to_owned();
        move |bytes: Vec<u8>| {
            let mut record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            *record.pointer_mut(&key).unwrap() = value.clone();
            serde_json::to_vec(&record).unwrap()
        }
    };
    type Damage = Box<dyn Fn(Vec<u8>) -> Vec<u8>>;
    let damage: [(Damage, bool); 9] = [
        (Box::new(|bytes| bytes[..bytes.len() / 2].to_vec()), true),
        (Box::new(|_| Vec::new()), true),
        (Box::new(|bytes| vec![0; bytes.len()]), true),
        (Box::new(|_| vec![b' '; 1024 * 1024]), true),
        (Box::new(rewrite("/format", 2.into())), true),
        (Box::new(rewrite("/project", "Other.nota".into())), true),
        (Box::new(rewrite("/folder", "../elsewhere".into())), true),
        (Box::new(rewrite("/next/uid", "someone else".into())), false),
        (Box::new(rewrite("/next/contents", "0".into())), false),
    ];
    for (index, (damage, unreadable)) in damage.iter().enumerate() {
        let mut save = Save::stopped("save", "moved");
        let mut bytes = damage(fs::read(save.record()).unwrap());
        if !unreadable {
            // The other half of the record has to be wrong as well, or that folder returns.
            let key = ["/previous/uid", "/previous/contents"][index % 2];
            bytes = rewrite(key, "someone else".into())(bytes);
        }
        fs::write(save.record(), bytes).unwrap();
        let all = save.everything();
        let mut places = interrupted(restore_interrupted_save(&save.project));
        places.sort();
        let mut expected = [
            save.record(),
            save.folder().join(BUNDLE),
            save.folder().join(NEXT),
        ];
        expected.sort();
        assert_eq!(places, expected, "damage {index}");
        assert_eq!(save.everything(), all, "damage {index}");

        // The project can stand in its place all the same. It opens, but no save adds to the
        // confusion.
        fs::rename(save.folder().join(BUNDLE), &save.project).unwrap();
        save.before = tree(&save.project);
        let (document, copy) = WorkingCopy::open(&save.project).unwrap();
        let result = save_in_steps(|| copy.save(&change(&document, 150)));
        if *unreadable {
            assert!(matches!(result, Err(HistoryError::Interrupted { .. })));
            assert_eq!(tree(&save.project), save.before, "damage {index}");
        }
    }
}

#[test]
fn a_running_save_goes_back_when_it_cannot_take_its_last_step() {
    // The new project disappears between the two moves.
    let mut save = Save::start("save", "moved", true);
    fs::rename(save.folder().join(NEXT), save.temp.path().join("gone")).unwrap();
    let result = save.finish();
    assert!(result.contains("NotFound"), "{result}");
    assert_eq!(tree(&save.project), save.before);
    assert!(!save.record().exists());
    assert_eq!(restore_interrupted_save(&save.project).unwrap(), None);
    assert!(retained_copies(&save.project).unwrap().is_empty());

    // Something else takes the place between the two moves, so there is no way back either.
    let mut save = Save::start("save", "moved", true);
    fs::create_dir(&save.project).unwrap();
    fs::write(save.project.join("holiday.jpg"), b"jpeg").unwrap();
    let result = save.finish();
    assert!(result.starts_with("Interrupted"), "{result}");
    assert_eq!(fs::read(save.project.join("holiday.jpg")).unwrap(), b"jpeg");
    assert_eq!(tree(&save.folder().join(BUNDLE)), save.before);
    assert!(save.record().exists());

    // The project changes after the record was written.
    let mut save = Save::start("save", "journaled", true);
    fs::write(save.project.join("Lyrics.txt"), b"second verse").unwrap();
    let edited = tree(&save.project);
    let result = save.finish();
    assert!(result.starts_with("ChangedProject"), "{result}");
    assert_eq!(tree(&save.project), edited);
    assert!(!save.record().exists());
    assert_eq!(fs::read_dir(save.temp.path()).unwrap().count(), 4);
}

#[test]
fn an_edit_of_the_version_index_and_a_save_exclude_each_other() {
    let mut save = Save::start("save", "journaled", true);
    let lock = io::lock_file(&save.project.join(".history"), ".ndms-lock").unwrap();
    let result = save.finish();
    assert!(result.starts_with("Busy"), "{result}");
    drop(lock);
    assert_eq!(tree(&save.project), save.before);
    assert!(!save.record().exists());
}

/// Runs every other test of saving, switching, clearing and retained copies once more.
#[cfg(unix)]
#[test]
fn a_save_in_steps_follows_every_rule_of_a_swap() {
    let run = Command::new(std::env::current_exe().unwrap())
        .args(["previous::", "working_copy::", "--test-threads", "4"])
        .env(IN_STEPS_VARIABLE, "1")
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success(), "{report}");
    assert!(report.contains("previous::tests::unrecorded_saves_keep_only_the_newest_copy ... ok"));
    assert!(report.contains("switch::stale_review_and_stale_disk_generation_are_rejected ... ok"));
}

/// The next start knows the project only from this note, because no list names it.
#[test]
fn the_next_start_finds_a_save_whose_project_is_missing() {
    let save = Save::stopped("save", "moved");
    let state = tempfile::tempdir().unwrap();
    let store = RecoveryStore::new(&state.path().join("recovery"));
    let notes = || {
        fs::read_dir(state.path().join("recovery"))
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_str().unwrap().starts_with("saving-")
            })
            .count()
    };
    assert!(store.unfinished_saves().is_empty());

    // A save that ends takes its note back.
    let other = save.temp.path().join("Other.nota");
    drop(store.begin_save(&other).unwrap());
    assert_eq!(notes(), 0);

    // This process stopped before it could.
    std::mem::forget(store.begin_save(&save.project).unwrap());
    assert_eq!(notes(), 1);
    assert!(!save.project.exists());

    // With a damaged record nothing moves, and the note stays for a later start.
    let record = fs::read(save.record()).unwrap();
    fs::write(save.record(), b"{").unwrap();
    let all = save.everything();
    for _ in 0..2 {
        let mut found = store.unfinished_saves();
        let (project, result) = found.pop().unwrap();
        assert!(found.is_empty());
        assert_eq!(project, save.project);
        assert!(interrupted(result.map(Some)).contains(&save.record()));
        assert_eq!(save.everything(), all);
        assert_eq!(notes(), 1);
    }

    fs::write(save.record(), record).unwrap();
    let previous = save.folder().join(BUNDLE);
    let found = store.unfinished_saves();
    assert!(
        matches!(
            found.as_slice(),
            [(project, Ok(RestoredSave { state: RestoredState::New, other: Some(other), .. }))]
                if *project == save.project && *other == previous
        ),
        "{found:?}"
    );
    assert_eq!(tree(&previous), save.before);
    assert_eq!(bpm(&save.project), 140);
    assert_eq!(notes(), 0);
    assert!(store.unfinished_saves().is_empty());
}

#[test]
fn a_start_leaves_a_save_that_still_runs_alone() {
    let mut save = Save::start("save", "moved", true);
    let state = tempfile::tempdir().unwrap();
    let store = RecoveryStore::new(&state.path().join("recovery"));
    let note = store.begin_save(&save.project).unwrap();
    let all = save.everything();
    assert!(store.unfinished_saves().is_empty());
    assert_eq!(save.everything(), all);
    assert_eq!(save.finish(), "saved");
    // The note is still there, but nothing is left to do.
    assert!(store.unfinished_saves().is_empty());
    drop(note);
    assert_eq!(bpm(&save.project), 140);
}
