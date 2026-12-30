// SPDX-License-Identifier: AGPL-3.0-only
// What bounds a listening script: its time, its memory and the life of its process. Unlike Nota,
// which listens inside its own process (ScriptHost.Listeners.cs), each script has a sandboxed one.

#![cfg(all(
    target_os = "linux",
    target_pointer_width = "64",
    target_endian = "little",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]

use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    BundleScript, LISTENER_WORKER, ListenerSession, ScriptError, ScriptHost, review_bundle_script,
};
use ndms_session::ProjectSession;
use serde_json::json;

/// The host waits two seconds for an answer. A busy machine needs some more to act on that.
const ENDED: Duration = Duration::from_secs(4);

/// A listening script whose worker is a file of its own, so that `/proc` tells its processes from
/// those of the other tests.
struct Fixture {
    _scratch: tempfile::TempDir,
    session: ProjectSession,
    review: BundleScript,
    host: ScriptHost,
    worker: PathBuf,
}

impl Fixture {
    fn new(source: &str) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let bundle = scratch.path().join("synthetic.nota");
        fs::create_dir_all(bundle.join("scripting")).unwrap();
        fs::write(bundle.join("scripting/item.js"), source).unwrap();
        let manifest = json!({"formatVersion":38, "transport":{"bpm":120}, "scripting":{"items":[
            {"kind":"script", "id":"synthetic", "file":"scripting/item.js", "name":"Synthetic",
             "enabled":true}]}});
        fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
        let session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let worker = scratch.path().canonicalize().unwrap().join("worker");
        fs::copy(env!("CARGO_BIN_EXE_ndms-script-host"), &worker).unwrap();
        Self {
            review: review_bundle_script(session.document(), 0).unwrap(),
            host: ScriptHost::new(&worker).unwrap(),
            _scratch: scratch,
            session,
            worker,
        }
    }

    fn listen(&self) -> ListenerSession {
        self.host.approve(self.review.fingerprint());
        let cancel = Default::default();
        let run = self
            .host
            .prepare_bundle_inspection(&self.session, &self.review)
            .unwrap();
        let run = self.host.execute(run, &cancel).unwrap();
        let inspection = self.host.finish_inspection(run, &cancel).unwrap();
        self.host
            .start_listeners(&self.session, &self.review, &inspection)
            .unwrap()
    }

    fn beat(&self, listener: &ListenerSession) -> Result<(), ScriptError> {
        let run = listener
            .prepare_event(&self.host, &self.session, "beat", json!({"beat": 1}))?
            .expect("a matching listener");
        self.host.execute(run, listener.cancellation()).map(drop)
    }

    /// Put a worker in place that takes every event and never answers one.
    fn hang(&self) {
        fs::remove_file(&self.worker).unwrap();
        let script = "#!/bin/sh\nwhile :; do read -r line; sleep 0.01; done\n";
        fs::write(&self.worker, script).unwrap();
        fs::set_permissions(&self.worker, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn workers(&self) -> Vec<u32> {
        workers(&self.worker)
    }
}

fn workers(executable: &Path) -> Vec<u32> {
    let path = executable.as_os_str().as_encoded_bytes();
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|process: &u32| {
            fs::read(format!("/proc/{process}/cmdline"))
                .is_ok_and(|line| line.split(|&byte| byte == 0).any(|word| word == path))
        })
        .collect()
}

fn resident_bytes(process: u32) -> usize {
    let pages = fs::read_to_string(format!("/proc/{process}/statm")).unwrap();
    pages.split(' ').nth(1).unwrap().parse::<usize>().unwrap() * 4096
}

fn is_late(error: &ScriptError) -> bool {
    match error {
        ScriptError::Rejected(reason) => {
            reason == "time limit reached" || reason == "interpreter work limit reached"
        }
        error => matches!(error, ScriptError::Timeout),
    }
}

#[test]
fn f2337_an_endless_listener_ends_in_time_and_its_process_with_the_session() {
    let fixture = Fixture::new("on('beat', () => { for (;;); });");
    let listener = fixture.listen();
    // Inspecting the script used a process of its own.
    assert!(fixture.workers().is_empty());
    for _ in 0..3 {
        let from = Instant::now();
        let error = fixture.beat(&listener).unwrap_err();
        assert!(is_late(&error), "{error}");
        assert!(from.elapsed() < ENDED, "{:?}", from.elapsed());
        assert!(fixture.workers().len() <= 1);
    }
    drop(listener);
    assert!(fixture.workers().is_empty());
}

#[test]
fn f2337_a_worker_that_does_not_answer_is_killed_in_time() {
    let fixture = Fixture::new("on('beat', () => {});");
    let listener = fixture.listen();
    fixture.hang();
    let from = Instant::now();
    let error = fixture.beat(&listener).unwrap_err();
    assert!(matches!(error, ScriptError::Timeout), "{error}");
    assert!(from.elapsed() >= Duration::from_secs(2));
    assert!(from.elapsed() < ENDED, "{:?}", from.elapsed());
    // The session is still there. Its worker is not.
    assert!(fixture.workers().is_empty());
}

#[test]
fn f2337_revoking_or_stopping_ends_a_running_event_and_its_process_at_once() {
    for revoke in [true, false] {
        let fixture = Fixture::new("on('beat', () => {});");
        let listener = fixture.listen();
        fixture.hang();
        let run = listener
            .prepare_event(&fixture.host, &fixture.session, "beat", json!({"beat": 1}))
            .unwrap()
            .expect("a matching listener");
        let cancel = listener.cancellation().clone();
        let host = &fixture.host;
        thread::scope(|scope| {
            let event = scope.spawn(|| host.execute(run, &cancel));
            let started = Instant::now();
            while fixture.workers().is_empty() {
                assert!(started.elapsed() < Duration::from_secs(1), "no worker");
                thread::sleep(Duration::from_millis(1));
            }
            assert!(!event.is_finished());
            let from = Instant::now();
            if revoke {
                fixture.host.revoke(fixture.review.fingerprint());
            } else {
                listener.cancellation().cancel();
            }
            let error = event.join().unwrap().map(drop).unwrap_err();
            // The limit of the worker would end it two seconds after its start.
            assert!(from.elapsed() < Duration::from_secs(1), "{revoke}");
            assert!(
                matches!(
                    error,
                    ScriptError::Cancelled | ScriptError::Revoked(_) | ScriptError::Unapproved(_)
                ),
                "{error}"
            );
        });
        assert!(fixture.workers().is_empty());
        assert!(fixture.beat(&listener).is_err());
        assert!(fixture.workers().is_empty());
    }
}

#[test]
fn f2337_what_a_listener_keeps_between_events_stays_within_its_memory_limit() {
    // Each event keeps one more megabyte.
    let fixture = Fixture::new(
        "const kept = []; on('beat', () => { kept.push('x'.repeat(1 << 20) + kept.length); });",
    );
    let listener = fixture.listen();
    let mut events = 0;
    let error = loop {
        match fixture.beat(&listener) {
            Ok(()) => events += 1,
            // Not the limit under test: the machine is busy.
            Err(error) if is_late(&error) => {}
            Err(error) => break error,
        }
        assert!(events < 40, "no memory limit after {events} events");
        for process in fixture.workers() {
            assert!(resident_bytes(process) < 64 << 20);
        }
    };
    assert!(matches!(&error, ScriptError::Rejected(reason) if reason == "memory limit reached"));
    assert!(events < 17, "{events}");
}

/// The application may end without a chance to stop its workers.
#[test]
fn f2337_a_worker_ends_when_its_host_is_gone() {
    let launch = || {
        Command::new(env!("CARGO_BIN_EXE_ndms-script-host"))
            .env_clear()
            .env(LISTENER_WORKER, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    // Between two events it reads the end of its input.
    let mut idle = launch();
    drop(idle.stdin.take());
    assert!(idle.wait().unwrap().success());
    // It does not wait for the rest of an event, or for another one after a message it cannot
    // read. In the middle of an event a timer of the kernel ends it (src/linux/tests.rs).
    for message in [&b"\x09\0\0\0{"[..], b"\x02\0\0\0{}"] {
        let mut worker = launch();
        let mut input = worker.stdin.take().unwrap();
        input.write_all(message).unwrap();
        let whole = message.ends_with(b"}");
        let open = whole.then_some(input);
        let mut answer = Vec::new();
        let mut output = worker.stdout.take().unwrap();
        output.read_to_end(&mut answer).unwrap();
        assert!(answer.is_empty());
        assert_eq!(worker.wait().unwrap().code(), Some(1));
        drop(open);
    }
}
