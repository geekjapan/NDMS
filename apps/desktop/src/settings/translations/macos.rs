// SPDX-License-Identifier: AGPL-3.0-only
// App-specific language preference adapted from Nota ea4778c2, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{
    path::Path,
    process::{Command, Stdio},
};

fn write_command(exe: &Path, code: &str) -> Option<Command> {
    if !exe.ends_with("NDMS.app/Contents/MacOS/ndms-desktop") || !super::valid_code(code) {
        return None;
    }
    let mut cmd = Command::new("/usr/bin/defaults");
    cmd.args([
        "write",
        "io.github.geekjapan.ndms",
        "AppleLanguages",
        "-array",
        code,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    Some(cmd)
}

#[cfg(not(test))]
pub(super) fn set(code: &str) {
    use std::time::{Duration, Instant};
    let Some(mut child) = std::env::current_exe()
        .ok()
        .and_then(|exe| write_command(&exe, code))
        .and_then(|mut cmd| cmd.spawn().ok())
    else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn f2138_macos_targets_only_the_packaged_ndms_domain_and_a_valid_language() {
    let exe = Path::new("/Applications/NDMS.app/Contents/MacOS/ndms-desktop");
    for code in ["en", "ja", "fr-ca"] {
        let cmd = write_command(exe, code).unwrap();
        assert_eq!(cmd.get_program(), "/usr/bin/defaults");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "write",
                "io.github.geekjapan.ndms",
                "AppleLanguages",
                "-array",
                code
            ]
        );
    }
    for code in ["", "../fr", "fr en", "-globalDomain"] {
        assert!(write_command(exe, code).is_none());
    }
    for path in [
        "target/debug/ndms-desktop",
        "/Applications/Nota.app/Contents/MacOS/ndms-desktop",
    ] {
        assert!(write_command(Path::new(path), "fr").is_none());
    }
}
