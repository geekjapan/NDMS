// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

#[test]
fn f2155_the_log_has_one_file_for_each_utc_day_and_only_grows() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    for (time, level, message) in [
        ("2026-03-04T23:59:59.987Z", Level::Info, "one"),
        ("2026-03-05T00:00:00.004Z", Level::Warn, "two"),
        ("2026-03-05T08:30:00Z", Level::Error, "three · 3"),
    ] {
        append(&root, at(time), level, &message).unwrap();
    }
    let read = |name: &str| fs::read_to_string(root.join("logs").join(name)).unwrap();
    let end = if cfg!(windows) { "\r\n" } else { "\n" };
    // LogSink.cs:31, 40-41, 57-62.
    assert_eq!(
        read("ndms-20260304.log"),
        format!("2026-03-04T23:59:59.987Z INFO one{end}")
    );
    assert_eq!(
        read("ndms-20260305.log"),
        format!(
            "2026-03-05T00:00:00.004Z WARN two{end}2026-03-05T08:30:00.000Z ERROR three · 3{end}"
        )
    );
    assert_eq!(fs::read_dir(root.join("logs")).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn f2155_the_log_does_not_follow_a_link_and_is_for_its_owner_only() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let now = at("2026-03-04T12:00:00Z");
    let outside = root.join("outside.txt");
    fs::write(&outside, "mine").unwrap();
    fs::create_dir(root.join("logs")).unwrap();
    let file = root.join("logs/ndms-20260304.log");
    symlink(&outside, &file).unwrap();
    assert!(append(&root, now, Level::Info, &"text").is_err());
    fs::remove_file(&file).unwrap();
    append(&root, now, Level::Info, &"text").unwrap();
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let linked = root.join("linked");
    fs::create_dir(&linked).unwrap();
    symlink(root.join("logs"), linked.join("logs")).unwrap();
    assert!(append(&linked, now, Level::Info, &"text").is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "mine");
}

/// A process of its own, because the folder and the panic hook belong to the whole process.
#[test]
fn f2155_a_session_starts_the_log_and_a_panic_leaves_its_place_only() {
    const CHILD: &str = "NDMS_TEST_DAILY_LOG";
    if let Some(root) = std::env::var_os(CHILD) {
        start(Some(Path::new(&root)));
        start(Some(Path::new("/nowhere")));
        info("App started");
        let private = "private words";
        let _ = std::thread::Builder::new()
            .name("worker".into())
            .spawn(move || panic!("{private}"))
            .unwrap()
            .join();
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap().join("state");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "daily_log::tests::f2155_a_session_starts_the_log_and_a_panic_leaves_its_place_only",
        ])
        .env(CHILD, &root)
        .status()
        .unwrap();
    assert!(status.success());
    let files: Vec<_> = fs::read_dir(root.join("logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let text: String = files
        .iter()
        .map(|file| fs::read_to_string(file).unwrap())
        .collect();
    let messages: Vec<_> = text
        .lines()
        .map(|line| line.split_once("Z ").unwrap().1)
        .collect();
    assert_eq!(messages.len(), 3, "{text}");
    let system = format!("INFO --- session start · NDMS · {} ", std::env::consts::OS);
    assert!(messages[0].starts_with(&system) && messages[0].ends_with(" ---"));
    assert_eq!(messages[1], "INFO App started");
    assert!(messages[2].starts_with("ERROR Unhandled exception at tests.rs:"));
    assert!(messages[2].ends_with(" in thread worker"));
}
