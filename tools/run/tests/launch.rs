// SPDX-License-Identifier: AGPL-3.0-only
//! Uses shell scripts in place of Cargo and the desktop app.
#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
    sync::Mutex,
};

// A program that starts on another thread inherits files still open for writing until its exec.
// Running such a file fails with ETXTBSY, so nothing starts while a test writes its programs.
static WRITE_OR_START: Mutex<()> = Mutex::new(());

fn script(path: &Path, text: &str) {
    fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn launch(folder: &Path, desktop: &str, cargo: &str) -> Output {
    let launcher = folder.join("ndms-run");
    let guard = WRITE_OR_START.lock().unwrap();
    script(&folder.join("ndms-desktop"), desktop);
    fs::copy(env!("CARGO_BIN_EXE_ndms-run"), &launcher).unwrap();
    script(&folder.join("cargo"), cargo);
    let song_folder = folder.join("songs");
    fs::create_dir(&song_folder).unwrap();
    let started = Command::new(launcher)
        .args(["My song.nota", "--safe-graphics"])
        .current_dir(song_folder)
        .env("CARGO", folder.join("cargo"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    drop(guard);
    started.unwrap().wait_with_output().unwrap()
}

#[test]
fn f2422_one_command_builds_every_program_and_opens_the_song() {
    let folder = tempfile::tempdir().unwrap();
    let output = launch(
        folder.path(),
        r#"printf '%s|' "$(basename "$PWD")" "$@"; exit 7"#,
        r#"echo "$@" > "$(dirname "$0")/built""#,
    );
    let built = fs::read_to_string(folder.path().join("built")).unwrap();
    assert!(built.starts_with("build --locked "), "{built}");
    for package in ["ndms-desktop", "ndms-plugin-host", "ndms-script-host"] {
        assert!(built.contains(&format!("-p {package}")), "{built}");
    }
    let shown = String::from_utf8(output.stdout).unwrap();
    assert_eq!(shown, "songs|My song.nota|--safe-graphics|");
    assert_eq!(output.status.code(), Some(7));
}

#[test]
fn f2422_a_failed_build_starts_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let output = launch(folder.path(), "echo started", "exit 101");
    assert!(output.stdout.is_empty());
    assert_eq!(output.status.code(), Some(101));
}
