// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(windows)]

use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn worker_refuses_before_reading_script_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ndms-script-host"))
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() >= Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("unsupported script worker waited for input");
        }
        // Leave the pipe open with no bytes available until the worker exits.
        thread::sleep(Duration::from_millis(10));
    }
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("script sandbox unavailable on this platform")
    );
}
