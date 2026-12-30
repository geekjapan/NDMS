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
use ndms_scripts::{Cancellation, Fingerprint, HostContinuation, HostStep, ScriptHost};
use ndms_session::{Command, ProjectSession};
use serde_json::json;

const CHAIN: &str = r#"tool({can:"destroy", run(){
    log("before");
    const count=nota.export_stems({folder:"stems",totalBeats:1});
    log("after",count);
    const id=nota.export_master({path:"mix.wav",totalBeats:count});
    return [id,count];
}});"#;

struct Run {
    host: ScriptHost,
    session: ProjectSession,
    cancel: Cancellation,
    lease: Arc<()>,
    live: Arc<AtomicBool>,
}

impl Run {
    fn new() -> Self {
        Self {
            host: ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap(),
            session: ProjectSession::new(ProjectDocument::new()),
            cancel: Cancellation::default(),
            lease: Arc::new(()),
            live: Arc::new(AtomicBool::new(true)),
        }
    }

    fn confirm(&mut self, code: &str) -> HostContinuation {
        self.host.approve(Fingerprint::of(code).unwrap());
        let live = self.live.clone();
        let run = self
            .host
            .prepare(&self.session, code, json!({}))
            .unwrap()
            .with_shared_live("{}".into(), move |_| live.load(Ordering::Relaxed))
            .unwrap()
            .with_host_tools(
                &["export_stems", "export_master"],
                Arc::downgrade(&self.lease),
            )
            .unwrap();
        let staged = self.host.execute(run, &self.cancel).unwrap();
        assert_eq!(staged.host_request().unwrap().0, "export_stems");
        let (outcome, next) = self
            .host
            .authorize_with_continuation(&mut self.session, staged, &self.cancel)
            .unwrap();
        assert!(outcome.result.is_null());
        assert!(outcome.log.is_empty());
        next.unwrap()
    }
}

#[test]
fn each_approval_consumes_only_the_next_host_call() {
    let mut run = Run::new();
    let stamp = run.session.stamp();
    let HostStep::Review(review) = run.confirm(CHAIN).resume(json!(2)).unwrap() else {
        panic!()
    };
    let staged = review.at_completion(stamp).unwrap();
    let (name, args) = staged.host_request().unwrap();
    assert_eq!(name, "export_master");
    assert_eq!(args["totalBeats"], 2);
    let (_, next) = run
        .host
        .authorize_with_continuation(&mut run.session, staged, &run.cancel)
        .unwrap();
    let (result, log) = next.unwrap().finish(json!("export-1")).unwrap();
    assert_eq!(result, json!(["export-1", 2]));
    assert_eq!(log, ["before", "after 2"]);
    assert_eq!(run.session.stamp(), stamp);
    assert!(run.confirm(CHAIN).finish(json!(2)).is_err());
}

#[test]
fn a_follow_up_cannot_retarget_a_new_revision_or_use_a_revoked_grant() {
    for reason in [
        "stale receipt",
        "stale review",
        "revoked",
        "cancelled",
        "live",
        "lease",
    ] {
        let mut run = Run::new();
        let stamp = run.session.stamp();
        let HostStep::Review(review) = run.confirm(CHAIN).resume(json!(2)).unwrap() else {
            panic!()
        };
        if reason.starts_with("stale") {
            run.session
                .apply(stamp, &[Command::SetTempo { bpm: 111.0 }])
                .unwrap();
        }
        if reason == "stale receipt" {
            assert!(review.at_completion(run.session.stamp()).is_err());
            continue;
        }
        let staged = review.at_completion(stamp).unwrap();
        match reason {
            "stale review" => {}
            "revoked" => {
                let key = Fingerprint::of(CHAIN).unwrap();
                run.host.revoke(key);
                run.host.approve(key);
            }
            "cancelled" => run.cancel.cancel(),
            "live" => run.live.store(false, Ordering::Relaxed),
            "lease" => run.lease = Arc::new(()),
            _ => unreachable!(),
        }
        assert!(
            run.host
                .authorize_with_continuation(&mut run.session, staged, &run.cancel)
                .is_err(),
            "{reason}"
        );
    }
}

#[test]
fn no_result_after_failure_or_permission_loss() {
    for body in [
        "throw Error('failed after export');",
        "while(true){}",
        "return Promise.resolve(1);",
        "nota.set_tempo({bpm:90});",
        // A length of 0 is raised to 0.25 beats (ExportTools.cs:55), but a path is never accepted.
        "return nota.export_master({path:'../bad',totalBeats:1});",
    ] {
        let mut run = Run::new();
        let code = format!(
            "tool({{can:'destroy',run(){{nota.export_stems({{folder:'out',totalBeats:1}}); {body} }}}});"
        );
        assert!(run.confirm(&code).resume(json!(2)).is_err(), "{body}");
        assert!(!run.session.can_undo());
    }
    let mut run = Run::new();
    let next = run.confirm(CHAIN);
    run.live.store(false, Ordering::Relaxed);
    assert!(next.resume(json!(2)).is_err());
    let mut run = Run::new();
    let next = run.confirm(CHAIN);
    run.cancel.cancel();
    assert!(next.resume(json!(2)).is_err());
}

#[test]
fn changed_console_output_during_replay_cannot_request_another_export() {
    let mut run = Run::new();
    let source = r#"tool({can:"destroy", run(){
        try { nota.export_stems({folder:"stems",totalBeats:1}); }
        catch (e) { log("did not finish"); throw e; }
        log("finished");
        return nota.export_master({path:"mix.wav",totalBeats:2});
    }});"#;
    assert!(matches!(
        run.confirm(source).resume(json!(2)),
        Err(ndms_scripts::ScriptError::Input(_))
    ));
}
