// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "linux")]

use std::{fs, path::Path, process::Command};

#[test]
fn render_thread_joins_and_leaves_the_device_group() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("au-{}", std::process::id()));
    for name in [
        "CoreAudio/CoreAudio.h",
        "dispatch/dispatch.h",
        "mach/mach.h",
        "mach/mach_time.h",
        "mach/thread_policy.h",
        "os/workgroup.h",
    ] {
        let header = dir.join(name);
        fs::create_dir_all(header.parent().unwrap()).unwrap();
        fs::write(header, []).unwrap();
    }
    let test = dir.join("workgroup");
    let compiled = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-pthread", "-I"])
        .arg(&dir)
        .args(["tests/fixtures/au/workgroup.c", "-o"])
        .arg(&test)
        .status()
        .unwrap();
    assert!(compiled.success());
    assert!(Command::new(test).status().unwrap().success());
    fs::remove_dir_all(dir).unwrap();
}
