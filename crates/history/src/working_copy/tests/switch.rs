// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn two_versions(directory: &Path) -> ProjectDocument {
    let a = initial(directory);
    WorkingCopy::from_saved(&a)
        .unwrap()
        .save(&change(&a, 137))
        .unwrap()
        .0
}

#[test]
fn clearing_reviewed_history_preserves_project_files_and_a_complete_backup() {
    let temp = tempfile::tempdir().unwrap();
    let doc = two_versions(temp.path());
    let root = doc.root();
    let manifest = fs::read(root.join("project.json")).unwrap();
    fs::create_dir(root.join("samples")).unwrap();
    fs::write(root.join("samples/pulse.raw"), [0, 1, 0]).unwrap();
    fs::write(root.join(".history/future"), b"preserve").unwrap();
    let history = read_history(root).unwrap();
    let working = WorkingCopy::from_saved(&doc).unwrap();
    let mut stale = history.clone();
    stale.versions[0].starred = true;
    assert!(matches!(
        working.clear_history(&stale),
        Err(HistoryError::Changed(_))
    ));
    assert_eq!(read_history(root).unwrap(), history);
    #[cfg(unix)]
    {
        let _lock = io::lock_directory(root).unwrap();
        assert!(matches!(
            working.clear_history(&history),
            Err(HistoryError::Busy(_))
        ));
    }
    let (clean, previous) = working.clear_history(&history).unwrap();
    assert_eq!(clean.manifest(), doc.manifest());
    assert_eq!(clean.root(), root);
    assert_eq!(read_history(root).unwrap(), HistoryIndex::default());
    assert!(!root.join(".history").exists());
    for copy in [root, &previous] {
        assert_eq!(fs::read(copy.join("project.json")).unwrap(), manifest);
        assert_eq!(fs::read(copy.join("samples/pulse.raw")).unwrap(), [0, 1, 0]);
        assert_eq!(fs::read(copy.join("layout.json")).unwrap(), b"{}");
    }
    assert_eq!(read_history(&previous).unwrap(), history);
    assert_eq!(
        fs::read(previous.join(".history/future")).unwrap(),
        b"preserve"
    );
    let restored = crate::checkout_version(
        &previous,
        &history.versions[0].id,
        &temp.path().join("restored.nota"),
    )
    .unwrap();
    assert_eq!(restored.manifest()["transport"]["bpm"], 120);
    assert!(matches!(
        working.clear_history(&history),
        Err(HistoryError::ChangedProject(_))
    ));
}

#[test]
fn stale_review_and_stale_disk_generation_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let doc = two_versions(temp.path());
    let working = WorkingCopy::from_saved(&doc).unwrap();
    let history = read_history(doc.root()).unwrap();
    let id = &history.versions[0].id;
    let mut stale = history.clone();
    stale.head = Some(id.clone());

    assert!(matches!(
        working.switch_version(&stale, id),
        Err(HistoryError::Changed(_))
    ));
    assert!(matches!(
        working.switch_version(&history, "missing version"),
        Err(HistoryError::UnknownVersion(_))
    ));
    let sidecar = doc.root().join("layout.json");
    fs::write(&sidecar, b"[]").unwrap();
    assert!(matches!(
        working.clear_history(&history),
        Err(HistoryError::ChangedProject(_))
    ));
    assert!(matches!(
        working.switch_version(&history, id),
        Err(HistoryError::ChangedProject(_))
    ));
    assert_eq!(read_history(doc.root()).unwrap(), history);
    assert_eq!(fs::read(sidecar).unwrap(), b"[]");
    assert_eq!(
        ProjectDocument::open(doc.root()).unwrap().manifest(),
        doc.manifest()
    );
}

#[cfg(unix)]
#[test]
fn read_only_and_non_private_bundles_are_rejected() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let doc = two_versions(temp.path());
    let root = doc.root();
    let history = read_history(root).unwrap();
    for mode in [0o500, 0o755] {
        fs::set_permissions(root, fs::Permissions::from_mode(mode)).unwrap();
        let working = WorkingCopy::from_saved(&doc).unwrap();
        assert!(matches!(
            working.clear_history(&history),
            Err(HistoryError::Io { source, .. }) if source.kind() == std::io::ErrorKind::PermissionDenied
        ));
        assert!(matches!(
            working.switch_version(&history, &history.versions[0].id),
            Err(HistoryError::Io { source, .. }) if source.kind() == std::io::ErrorKind::PermissionDenied
        ));
        assert_eq!(read_history(root).unwrap(), history);
        assert_eq!(
            ProjectDocument::open(root).unwrap().manifest(),
            doc.manifest()
        );
    }
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn interrupted_switch_keeps_one_complete_visible_generation() {
    if let Some(dir) = std::env::var_os(TEMP) {
        let root = PathBuf::from(dir).join("Work.nota");
        let doc = ProjectDocument::open(&root).unwrap();
        let history = read_history(&root).unwrap();
        let switched = WorkingCopy::from_saved(&doc)
            .unwrap()
            .switch_version(&history, &history.versions[0].id);
        if std::env::var_os(RESUME).is_some() {
            assert!(matches!(switched, Err(HistoryError::ChangedProject(_))));
            return;
        }
        switched.unwrap();
        panic!("switch did not pause");
    }

    for (step, race) in [("before", false), ("after", false), ("before", true)] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let doc = two_versions(dir);
        let root = doc.root();
        let history = read_history(root).unwrap();
        let mut process = Command::new(std::env::current_exe().unwrap());
        process
            .args([
                "--exact",
                "working_copy::tests::switch::interrupted_switch_keeps_one_complete_visible_generation",
            ])
            .env(STEP, step)
            .env(TEMP, dir);
        if race {
            process.env(RESUME, "1");
        }
        let mut child = process.spawn().unwrap();
        let start = Instant::now();
        while !dir.join("ready").exists() {
            assert!(child.try_wait().unwrap().is_none(), "exited at {step}");
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "timeout at {step}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        #[cfg(unix)]
        assert!(matches!(
            crate::commit_version(root, None),
            Err(HistoryError::Busy(_))
        ));
        if race {
            fs::write(root.join("layout.json"), b"external edit").unwrap();
            fs::write(dir.join("resume"), b"").unwrap();
            assert!(child.wait().unwrap().success());
        } else {
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
        }

        let mut expected = history.clone();
        let next = step == "after";
        if next {
            expected.head = Some(history.versions[0].id.clone());
            let retained = fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().path().join("project.nota"))
                .find(|path| read_history(path).is_ok_and(|index| index == history))
                .unwrap();
            assert_eq!(
                ProjectDocument::open(&retained).unwrap().manifest(),
                doc.manifest()
            );
            assert_eq!(fs::read(retained.join("layout.json")).unwrap(), b"{}");
        }
        assert_eq!(read_history(root).unwrap(), expected, "{step}");
        let visible = ProjectDocument::open(root).unwrap();
        assert_eq!(
            visible.manifest()["transport"]["bpm"],
            if next { 120 } else { 137 }
        );
        if next {
            assert!(!root.join("layout.json").exists());
        } else {
            let bytes: &[u8] = if race { b"external edit" } else { b"{}" };
            assert_eq!(fs::read(root.join("layout.json")).unwrap(), bytes);
        }
    }
}

#[test]
fn an_incompatible_unversioned_script_keeps_the_current_version() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Work.nota");
    let a = save_version(
        &with_script(&change(&ProjectDocument::new(), 120), "// A\n"),
        &root,
        None,
    )
    .unwrap();
    let (b, _) = WorkingCopy::from_saved(&a)
        .unwrap()
        .save(&with_script(&change(&a, 137), "// B\n"))
        .unwrap();
    let history = read_history(&root).unwrap();

    assert!(matches!(
        WorkingCopy::from_saved(&b)
            .unwrap()
            .switch_version(&history, &history.versions[0].id),
        Err(HistoryError::UnversionedState { path, .. }) if path.ends_with(SCRIPT)
    ));
    assert_eq!(read_history(&root).unwrap(), history);
    assert_eq!(
        ProjectDocument::open(&root).unwrap().manifest(),
        b.manifest()
    );
    assert_eq!(fs::read_to_string(root.join(SCRIPT)).unwrap(), "// B\n");
}
