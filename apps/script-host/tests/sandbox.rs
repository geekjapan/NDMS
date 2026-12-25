// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

use std::path::Path;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost};
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic".into(),
            }],
        )
        .unwrap();
    session.mark_saved();
    session
}

#[test]
fn approved_nota_tool_edits_as_one_undoable_batch() {
    let host = host();
    let mut session = session();
    let before = session.document().manifest().clone();
    let source = r#"
        export default tool({
            can: 'change',
            params: { volume: number(0, 1, 0.25), name: text('Quiet') },
            run({ volume, name }) {
                const trackId = nota.get_overview().tracks[0].id;
                nota.set_track_volume({ trackId, volume });
                nota.rename_track({ trackId, name });
                nota.set_tempo({bpm: nota.get_transport().bpm + 10});
                log('staged');
                return { name, volume };
            }
        });
    "#;
    let fingerprint = Fingerprint::of(source).unwrap();
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(fingerprint);
    assert!(matches!(
        host.prepare(&session, &format!("{source}\n"), json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    let cancel = Cancellation::default();
    let staged = host
        .execute(
            host.prepare(&session, source, json!({"volume": 0.5}))
                .unwrap(),
            &cancel,
        )
        .unwrap();
    assert_eq!(session.document().manifest(), &before);
    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(outcome.fingerprint, fingerprint);
    assert_eq!(outcome.result, json!({"name": "Quiet", "volume": 0.5}));
    assert_eq!(outcome.log, ["staged"]);
    assert_eq!(session.document().manifest()["tracks"][0]["name"], "Quiet");
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.5);
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn rejected_runs_and_stale_results_leave_history_intact() {
    let host = host();
    let mut session = session();
    let before = session.stamp();
    let cancel = Cancellation::default();
    for script in [
        "nota.set_tempo({bpm: 140}); throw new Error('synthetic error');",
        "nota.set_tempo({bpm: 140}); try { nota.set_tempo({bpm: null}); } catch (_) {}",
        "on('not-a-nota-event', () => {}); nota.set_tempo({bpm: 140});",
        "tool({can: 'read', run() {try {nota.set_tempo({bpm: 140})} catch (_) {}}});",
        "nota.set_tempo({bpm: 140}); tool({can: 'read', run() {}});",
        "tool({run() {import('ndms-synthetic-missing'); return 42;}});",
        "nota.set_tempo({bpm: 140}); while (true) {}",
        "nota.set_tempo({bpm: 140}); (function again(){return again()})()",
        "nota.set_tempo({bpm: 140}); new ArrayBuffer(70 * 1024 * 1024)",
        "nota.set_tempo({bpm: 140}); try { new ArrayBuffer(70 * 1024 * 1024); } catch (_) {}",
    ] {
        host.approve(Fingerprint::of(script).unwrap());
        let run = host.prepare(&session, script, json!({})).unwrap();
        assert!(
            matches!(
                host.execute(run, &cancel),
                Err(ScriptError::Rejected(_) | ScriptError::Timeout)
            ),
            "{script}"
        );
        assert_eq!(session.stamp(), before);
        assert!(!session.is_dirty());
    }
    let script = "nota.set_tempo({bpm: 999});";
    host.approve(Fingerprint::of(script).unwrap());
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    assert_eq!(session.stamp(), before);

    let script = "nota.set_tempo({bpm: 140});";
    let fingerprint = Fingerprint::of(script).unwrap();
    host.approve(fingerprint);
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    session
        .apply(before, &[Command::SetTempo { bpm: 150. }])
        .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(_))
    ));
    assert_eq!(session.document().manifest()["transport"]["bpm"], 150.);
}

#[test]
fn cancelled_or_revoked_approval_cannot_commit() {
    let host = host();
    let mut session = session();
    let script = "nota.set_tempo({bpm: 140});";
    let fingerprint = Fingerprint::of(script).unwrap();
    host.approve(fingerprint);
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    host.revoke(fingerprint);
    host.approve(fingerprint);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Revoked(_))
    ));
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert!(!session.is_dirty());
}

#[test]
fn parent_interrupts_live_worker_and_next_run_recovers() {
    let host = host();
    let session = session();
    let script = "while (true) { /a+/.test('synthetic'); }";
    host.approve(Fingerprint::of(script).unwrap());
    let run = host.prepare(&session, script, json!({})).unwrap();
    let started = Arc::new(Barrier::new(2));
    let cancel = Cancellation::default();
    let handle = thread::spawn({
        let host = host.clone();
        let cancel = cancel.clone();
        let started = started.clone();
        move || {
            started.wait();
            host.execute(run, &cancel)
        }
    });
    started.wait();
    thread::sleep(Duration::from_millis(10));
    cancel.cancel();
    assert!(matches!(
        handle.join().unwrap(),
        Err(ScriptError::Cancelled)
    ));
    let script = "tool({run() {return 42;}});";
    host.approve(Fingerprint::of(script).unwrap());
    assert!(
        host.execute(
            host.prepare(&session, script, json!({})).unwrap(),
            &Cancellation::default()
        )
        .is_ok()
    );
}

#[test]
fn worker_exposes_no_io_or_native_module_api() {
    let host = host();
    let mut session = session();
    let script = r#"
        tool({run() {
            const absent = [typeof require, typeof fetch, typeof process, typeof std,
                            typeof os, typeof load, typeof XMLHttpRequest, typeof WebSocket,
                            typeof Deno, typeof Bun];
            return absent.every(value => value === 'undefined');
        }});
    "#;
    host.approve(Fingerprint::of(script).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, script, json!({})).unwrap(), &cancel)
        .unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        true
    );
    let script = "import * as sandbox from 'ndms-synthetic-missing';";
    host.approve(Fingerprint::of(script).unwrap());
    assert!(matches!(
        host.execute(host.prepare(&session, script, json!({})).unwrap(), &cancel),
        Err(ScriptError::Rejected(_))
    ));
}
