// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(all(
    target_os = "linux",
    target_pointer_width = "64",
    target_endian = "little",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]

use std::{
    io::Write,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use ndms_scripts::{ScriptError, ScriptHost};

fn worker() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ndms-script-host"))
}

#[test]
fn rejects_file_ipc_bad_requests_and_unusable_workers() {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host")))
        .unwrap()
        .verify_sandbox()
        .unwrap();
    let file = tempfile::NamedTempFile::new().unwrap();
    let writer = Stdio::from(file.reopen().unwrap());
    assert!(
        !worker()
            .stdin(Stdio::piped())
            .stdout(writer)
            .status()
            .unwrap()
            .success()
    );
    let mut child = worker()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"invalid script request")
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    let host = ScriptHost::new(Path::new(file.path())).unwrap();
    let failure = host.verify_sandbox();
    assert!(
        matches!(failure, Err(ScriptError::Host(error)) if error.kind() == std::io::ErrorKind::Unsupported)
    );
}

#[test]
fn independent_wall_deadline_kills_a_worker_waiting_for_input() {
    let start = Instant::now();
    let mut child = worker()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep the write end open without sending an EOF or tickling the parent watchdog.
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() >= Duration::from_secs(8) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("worker did not enforce its wall-clock deadline");
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    assert!(start.elapsed() >= Duration::from_secs(4));
}

#[test]
fn a_listening_worker_waits_for_its_next_event_and_ends_with_its_pipe() {
    let mut child = worker()
        .env(ndms_scripts::LISTENER_WORKER, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Longer than the deadline of a single run.
    thread::sleep(Duration::from_millis(5500));
    assert!(child.try_wait().unwrap().is_none());
    drop(child.stdin.take());
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "worker stayed");
        thread::sleep(Duration::from_millis(5));
    };
    assert!(status.success(), "{status}");
}
