// SPDX-License-Identifier: AGPL-3.0-only

use chrono::TimeZone;

use super::*;

/// LogSink.cs 14-68.
#[test]
fn f2155_a_file_for_each_day_takes_lines_in_the_form_of_nota() {
    let root = tempfile::tempdir().unwrap();
    let log = Log {
        folder: folder(root.path()).unwrap(),
    };
    let night = Utc.with_ymd_and_hms(2026, 12, 31, 23, 59, 59).unwrap();
    let morning = Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 7).unwrap();
    log.write(night, Level::Info, "App started").unwrap();
    log.write(night, Level::Warn, "Two\nlines").unwrap();
    log.write(morning, Level::Error, "Could not save project")
        .unwrap();
    let read = |day| fs::read_to_string(root.path().join(format!("logs/ndms-{day}.log"))).unwrap();
    assert_eq!(
        read("20261231"),
        "2026-12-31T23:59:59.000Z INFO App started\n2026-12-31T23:59:59.000Z WARN Two lines\n"
    );
    assert_eq!(
        read("20270101"),
        "2027-01-01T00:00:07.000Z ERROR Could not save project\n"
    );
}

#[cfg(unix)]
#[test]
fn f2155_the_log_does_not_follow_a_link_out_of_the_data_folder() {
    let root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), root.path().join("logs")).unwrap();
    assert!(folder(root.path()).is_err());
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

/// MainWindowViewModel.cs 143-301, McpAppServices.cs 209-214, RemoteService.cs 121-127.
#[test]
fn f2155_outputs_and_servers_are_written_when_they_change() {
    let quiet = Seen::default();
    let running = Seen {
        audio: Some((48_000, Some(256))),
        dropouts: 2,
        mcp: Some(5111),
        remote: None,
    };
    assert_eq!(quiet.changes(&quiet), []);
    let lines = |before: &Seen, now: &Seen| {
        before
            .changes(now)
            .into_iter()
            .map(|(_, line)| line)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        lines(&quiet, &running),
        [
            "Audio output · 48000 Hz · 256 frames",
            "Audio dropout #2",
            "MCP server listening on port 5111",
        ]
    );
    assert_eq!(lines(&running, &running), [""; 0]);
    let moved = Seen {
        audio: Some((44_100, None)),
        dropouts: 0,
        mcp: None,
        remote: Some(8420),
    };
    assert_eq!(
        lines(&running, &moved),
        [
            "Audio output · 44100 Hz",
            "MCP server stopped",
            "Remote listening on port 8420",
        ]
    );
    assert_eq!(
        lines(&moved, &quiet),
        ["Audio output closed", "Remote stopped"]
    );
}

/// The log is one for the process, so a process of its own writes this one.
#[test]
fn f2155_the_log_names_the_task_and_leaves_private_text_out() {
    const CHILD: &str = "NDMS_TEST_ACTIVITY_LOG";
    if let Some(root) = std::env::var_os(CHILD) {
        start(Path::new(&root));
        let mut app = Desktop::empty(None, vec![]);
        app.error("Could not save project", "/home/me/private-title/song.nota");
        app.log_changes();
        let died = std::thread::spawn(|| panic!("private-title")).join();
        assert!(died.is_err());
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "activity_log::tests::f2155_the_log_names_the_task_and_leaves_private_text_out",
        ])
        .env(CHILD, root.path())
        .status()
        .unwrap();
    assert!(status.success());
    let files: Vec<_> = fs::read_dir(root.path().join("logs"))
        .unwrap()
        .map(|file| fs::read_to_string(file.unwrap().path()).unwrap())
        .collect();
    let text = files.concat();
    for part in [
        "INFO --- session start · NDMS · ",
        concat!("INFO App started · v", env!("CARGO_PKG_VERSION")),
        "ERROR Could not save project\n",
        "ERROR Panic · desktop/src/activity_log/tests.rs:",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    assert!(!text.contains("private-title"), "{text}");
}
