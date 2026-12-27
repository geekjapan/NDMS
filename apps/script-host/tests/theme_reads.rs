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

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost};
use ndms_session::ProjectSession;
use serde_json::json;

#[test]
fn approved_worker_checks_appearance_publication_before_execution_and_commit() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let cancel = Cancellation::default();
    let source = "tool({can:'read', run() { return nota.list_themes().worn; }})";
    let prepare = |session: &ProjectSession| host.prepare(session, source, json!({}));
    let stamp = session.stamp();
    let current = Arc::new(AtomicBool::new(true));
    let snapshot = json!({"listing":{"worn":"ndms-classic"},"files":null}).to_string();
    let attach = |session: &ProjectSession| {
        let current = Arc::clone(&current);
        prepare(session)?
            .with_shared_appearance(snapshot.clone(), move || current.load(Ordering::Acquire))
    };

    assert!(matches!(attach(&session), Err(ScriptError::Unapproved(_))));
    host.approve(Fingerprint::of(source).unwrap());
    assert!(matches!(
        host.execute(prepare(&session).unwrap(), &cancel),
        Err(ScriptError::Rejected(_))
    ));

    let run = attach(&session).unwrap();
    current.store(false, Ordering::Release);
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Input(_))
    ));
    assert!(matches!(attach(&session), Err(ScriptError::Input(_))));

    let stage = |session: &ProjectSession| host.execute(attach(session).unwrap(), &cancel).unwrap();
    current.store(true, Ordering::Release);
    let staged = stage(&session);
    current.store(false, Ordering::Release);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    current.store(true, Ordering::Release);
    let staged = stage(&session);
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        "ndms-classic"
    );
}
