// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "macos")]

use std::ffi::{c_int, c_void};
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost};
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::json;

const READY_LIMIT: Duration = Duration::from_millis(700);
const STOP_LIMIT: Duration = Duration::from_millis(500);

const TOOL: &str = r#"
    tool({ can: 'change', params: { hold: yesNo(true) }, run({hold}) {
        const trackId = nota.get_overview().tracks[0].id;
        nota.rename_track({trackId, name: 'Worker edit'});
        nota.set_track_volume({trackId, volume: 0.25});
        const {name, volume} = nota.get_overview().tracks[0];
        if (name !== 'Worker edit' || volume !== 0.25) throw Error('edits were not staged');
        if (hold) {
            const bytes = new Uint8Array(40 * 1024 * 1024);
            const deadline = Date.now() + 1250;
            do { bytes.fill(0x5a); } while (Date.now() < deadline);
        }
        return {name, volume};
    }});
"#;

#[repr(C)]
#[derive(Default)]
struct RusageV0 {
    uuid: [u8; 16],
    before_resident_size: [u64; 6],
    resident_size: u64,
    phys_footprint: u64,
    start_abstime: u64,
    exit_abstime: u64,
}

unsafe extern "C" {
    fn proc_listchildpids(ppid: c_int, buffer: *mut c_void, bytes: c_int) -> c_int;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut RusageV0) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
}

fn worker_usage() -> Option<(c_int, u64)> {
    let mut pids = [0; 2];
    // This integration-test executable spawns only the one ScriptHost worker.
    let status = unsafe {
        proc_listchildpids(
            std::process::id() as c_int,
            pids.as_mut_ptr().cast(),
            size_of_val(&pids) as c_int,
        )
    };
    if status <= 0 || pids[0] <= 0 {
        return None;
    }
    assert_eq!(pids[1], 0, "expected one worker child");
    const RUSAGE_INFO_V0: c_int = 0;
    let mut usage = RusageV0::default();
    let status = unsafe { proc_pid_rusage(pids[0], RUSAGE_INFO_V0, &mut usage) };
    (status == 0 && usage.exit_abstime == 0).then_some((pids[0], usage.resident_size))
}

#[test]
#[ignore = "opt-in macOS latency probe; runs the installed sandbox binary"]
fn cancellation_restores_session_within_500_ms() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Before undo".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let undo_target = session.document().manifest().clone();

    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Current".into(),
            }],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "After redo".into(),
            }],
        )
        .unwrap();
    let redo_target = session.document().manifest().clone();
    let stamp = session.undo(session.stamp()).unwrap();
    session.mark_saved();
    assert!(session.can_undo() && session.can_redo());

    host.verify_sandbox().unwrap();
    host.approve(Fingerprint::of(TOOL).unwrap());
    let run = host.prepare(&session, TOOL, json!({"hold":true})).unwrap();
    let cancel = Cancellation::default();
    let launched = Instant::now();
    let (witness, stop, result) = thread::scope(|scope| {
        let job = scope.spawn(|| host.execute(run, &cancel));
        let witness = loop {
            if launched.elapsed() >= READY_LIMIT || job.is_finished() {
                break None;
            }
            // shortcut: the minimal fixture stays below 32 MiB before the post-edit
            // array is touched; replace the RSS witness if worker startup grows.
            if let Some((pid, rss)) = worker_usage()
                && rss >= 32 * 1024 * 1024
            {
                break Some((pid, rss, launched.elapsed()));
            }
            thread::sleep(Duration::from_millis(1));
        };
        let stop = Instant::now();
        cancel.cancel();
        (witness, stop, job.join().unwrap())
    });
    let (pid, rss, ready) = witness.expect("no live worker reached the post-edit workload");
    assert!(stop.duration_since(launched) <= READY_LIMIT);
    assert!(matches!(result, Err(ScriptError::Cancelled)));
    let cleaned = stop.elapsed();
    // Signal zero queries process existence without sending a signal.
    assert_eq!(unsafe { kill(pid, 0) }, -1, "worker still exists");
    const ESRCH: i32 = 3;
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(ESRCH));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.is_dirty());
    assert!(session.can_undo() && session.can_redo());
    let visible = stop.elapsed();
    eprintln!(
        "worker {pid} RSS {rss} bytes at {ready:?}; stop to execute return {cleaned:?}; stop to process and session checks {visible:?}"
    );
    assert!(
        visible <= STOP_LIMIT,
        "stop to restored session: {visible:?}"
    );

    let undo = session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &undo_target);
    let current = session.redo(undo).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let redo = session.redo(current).unwrap();
    assert_eq!(session.document().manifest(), &redo_target);
    session.undo(redo).unwrap();

    let fresh = Cancellation::default();
    let run = host.prepare(&session, TOOL, json!({"hold":true})).unwrap();
    let staged = host.execute(run, &fresh).unwrap();
    let result = host.commit(&mut session, staged, &fresh).unwrap();
    assert_eq!(result.result, json!({"name":"Worker edit", "volume":0.25}));
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Worker edit"
    );
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.25);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
