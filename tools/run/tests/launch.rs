// SPDX-License-Identifier: AGPL-3.0-only
//! Uses shell scripts in place of Cargo and the desktop app.
#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

fn script(path: &Path, text: &str) {
    fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn launch(folder: &Path, cargo: &str) -> Output {
    let launcher = folder.join("ndms-run");
    fs::copy(env!("CARGO_BIN_EXE_ndms-run"), &launcher).unwrap();
    script(&folder.join("cargo"), cargo);
    let song_folder = folder.join("songs");
    fs::create_dir(&song_folder).unwrap();
    Command::new(launcher)
        .args(["My song.nota", "--safe-graphics"])
        .current_dir(song_folder)
        .env("CARGO", folder.join("cargo"))
        .output()
        .unwrap()
}

#[test]
fn f2422_one_command_builds_every_program_and_opens_the_song() {
    let folder = tempfile::tempdir().unwrap();
    script(
        &folder.path().join("ndms-desktop"),
        r#"printf '%s|' "$(basename "$PWD")" "$@"; exit 7"#,
    );
    let output = launch(folder.path(), r#"echo "$@" > "$(dirname "$0")/built""#);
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
    script(&folder.path().join("ndms-desktop"), "echo started");
    let output = launch(folder.path(), "exit 101");
    assert!(output.stdout.is_empty());
    assert_eq!(output.status.code(), Some(101));
}
